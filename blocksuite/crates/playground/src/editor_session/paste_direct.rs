//! Direct write for a plain multi-line paste into one paragraph or list block.

use blocksuite_playground_doc::session::LeafPaste;
use y_octo::{TextDeltaOp, TextInsert};

use super::edit_ops::PasteEntry;
use crate::layout_splice::FlowSpliceOp;

/// Block properties that plain pasted text can carry.
const PLAIN_PROPS: [&str; 4] = ["text", "type", "checked", "collapsed"];

/// Make the [`LeafPaste`] of a paste that keeps no suffix in its first block, or `None` when
/// the paste needs the structural edit. `narrow` tells that the paste is a text selection in
/// one block that uses the block for the first line and leaves no block out.
pub(super) fn leaf_paste<'a>(
    narrow: bool,
    block_id: &'a str,
    (from, end): (u64, u64),
    dest: Option<&'a (String, usize)>,
    entries: &'a [PasteEntry<'_>],
) -> Option<LeafPaste<'a>> {
    let (parent_id, slot) = dest.filter(|_| narrow)?;
    let ((first, target, None, true, _), leaves) = entries.split_first()? else {
        return None;
    };
    if target != block_id || leaves.is_empty() || !plain_block(first) {
        return None;
    }
    let mut out = Vec::with_capacity(leaves.len());
    for (block, id, parent, existing, props) in leaves {
        if parent.is_some() || *existing || !plain_block(block) {
            return None;
        }
        let version = block
            .version
            .and_then(|n| i32::try_from(n).ok())
            .unwrap_or(1);
        out.push((
            id.as_str(),
            block.flavour.as_str(),
            version,
            props.as_slice(),
        ));
    }
    Some(LeafPaste {
        block_id,
        parent_id,
        slot: *slot as u64,
        from,
        end,
        head: first.delta(),
        leaves: out,
    })
}

/// The layout splice that lays out `paste` without a page pass: the leaves follow the anchor
/// block right before them.
pub(super) fn insert_batch_splice_candidate(
    paste: &LeafPaste<'_>,
) -> Option<(String, usize, FlowSpliceOp)> {
    let anchor_slot = usize::try_from(paste.slot).ok()?.checked_sub(1)?;
    Some((
        paste.parent_id.to_owned(),
        anchor_slot,
        FlowSpliceOp::InsertBatch {
            anchor_id: paste.block_id.to_owned(),
            before: false,
            inserted_ids: paste
                .leaves
                .iter()
                .map(|(id, ..)| (*id).to_owned())
                .collect(),
        },
    ))
}

/// A paragraph or list block without children, marks, embeds or other properties.
fn plain_block(block: &crate::clipboard::SliceBlock) -> bool {
    matches!(block.flavour.as_str(), "affine:paragraph" | "affine:list")
        && block.children.is_empty()
        && block.props.keys().all(|k| PLAIN_PROPS.contains(&k.as_str()))
        && block.delta().iter().all(|op| {
            matches!(op, TextDeltaOp::Insert { insert: TextInsert::Text(s), format: None } if !s.is_empty())
        })
}

#[cfg(test)]
mod tests {
    use blocksuite_editor::editor_session::{DocPoint, DocumentSelection};
    use blocksuite_playground_doc::schema::{BlockSpec, ParagraphType};

    use crate::{DocState, HOME_PAGE_ID, PlaygroundOptions, clipboard::Slice, tests::open};

    const ANCHOR: &str = "An editable 😀 paragraph.";

    /// A document that the view opens from a stored update, with no validation copy.
    fn loaded_doc() -> DocState {
        let mut built = DocState::new("paste", 9).unwrap();
        built
            .workspace
            .create_page(HOME_PAGE_ID, "Paste", 0)
            .unwrap();
        let page = built.workspace.page_mut(HOME_PAGE_ID).unwrap();
        page.untracked_edit(|p| {
            p.add_block(
                "root",
                BlockSpec::Page {
                    title: "Paste".into(),
                },
                None,
                None,
                0,
            )?;
            p.add_block(
                "note",
                BlockSpec::Note { xywh: None },
                Some("root"),
                None,
                0,
            )?;
            for n in 0..3 {
                let text = if n == 1 {
                    ANCHOR.into()
                } else {
                    format!("p{n}")
                };
                let spec = BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text,
                };
                p.add_block(format!("p{n}"), spec, Some("note"), None, 0)?;
            }
            Ok(())
        })
        .unwrap();
        let bytes = page.encode_update_v1().unwrap();
        let mut doc = DocState::new("paste", 22).unwrap();
        doc.workspace.create_page(HOME_PAGE_ID, "Paste", 0).unwrap();
        let page = doc.workspace.page_mut(HOME_PAGE_ID).unwrap();
        page.apply_remote_update_v1(&bytes).unwrap();
        assert!(!page.has_validation_shadow());
        doc
    }

    #[test]
    fn plain_50_line_paste_writes_directly_like_the_structural_edit_and_keeps_old_snapshots() {
        let len = ANCHOR.encode_utf16().count() as u64;
        let text: String = (0..50)
            .map(|n| format!("Pasted paragraph line {n}."))
            .collect::<Vec<_>>()
            .join("\n");
        let session = open(900, 600, PlaygroundOptions::default());
        session.frame();
        session.app.update(|cx| {
            session
                .window
                .update(cx, |view, window, cx| {
                    for (from, end) in [(5, 5), (len, len), (3, 9)] {
                        let mut runs = Vec::new();
                        for structural in [false, true] {
                            let mut doc = loaded_doc();
                            if structural {
                                let _ = doc.workspace.page_mut(HOME_PAGE_ID).unwrap().inner_mut();
                            }
                            view.set_document(doc, cx);
                            let selection = DocumentSelection {
                                anchor: DocPoint::new("p1", from),
                                focus: DocPoint::new("p1", end),
                            };
                            view.select_document_range(selection.clone(), window, cx);
                            let before = view.shared_page_snapshot().unwrap();
                            let kept = (*before).clone();
                            view.paste_slice(Slice::from_plain(&text), false, window, cx)
                                .unwrap();
                            assert_eq!(*before, kept, "an old snapshot stays as it was");
                            let after = view.shared_page_snapshot().unwrap();
                            assert_eq!(after.block("note").unwrap().children.len(), 3 + 49);
                            let page = view.page().unwrap();
                            assert_eq!(page.has_validation_shadow(), structural);
                            let run = (
                                page.export_doc_json().unwrap(),
                                page.encode_update_v1().unwrap(),
                                view.document_selection().cloned(),
                            );
                            view.history(false, window, cx).unwrap();
                            assert_eq!(view.shared_page_snapshot().unwrap(), before);
                            assert_eq!(view.document_selection(), Some(&selection));
                            view.history(true, window, cx).unwrap();
                            assert_eq!(view.shared_page_snapshot().unwrap(), after);
                            runs.push(run);
                        }
                        assert_eq!(runs[0], runs[1], "{from}..{end}");
                    }
                })
                .unwrap();
        });
    }
}
