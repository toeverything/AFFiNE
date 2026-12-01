//! Inline comment anchors written into stored documents.

use blocksuite_playground_doc::comment::{comment_spans, inline_comment_key};
use playground::CommentSelection;
use y_octo::{Any, TextAttributes};

use super::{DesktopDocStore, LiveDocEntry};

impl DesktopDocStore {
    /// Mark the selected text with comment `id` in its stored document without adding an undo
    /// step and queue the update for the connected session. Returns whether the document changed.
    pub(crate) fn attach_comment(&mut self, selection: &CommentSelection, id: &str) -> bool {
        let doc_id = selection.document_id.as_str();
        self.commit_comment_edit(doc_id, |entry| {
            matches!(selection.attach(&mut entry.session, id), Ok(Some(_)))
        })
    }

    /// Update or remove all inline comment marks for `id` in the stored document without adding
    /// an undo step and queue the diff for the connected session. Returns whether the document
    /// changed.
    pub(crate) fn update_comment_mark(
        &mut self,
        doc_id: &str,
        id: &str,
        open: Option<bool>,
    ) -> bool {
        let key = inline_comment_key(id);
        let value = match open {
            Some(true) => Any::True,
            Some(false) => Any::False,
            None => Any::Null,
        };
        self.commit_comment_edit(doc_id, |entry| {
            let spans = entry
                .snapshot
                .root
                .as_ref()
                .map(|root| comment_spans(root, &key, &value))
                .unwrap_or_default();
            if spans.is_empty() {
                return false;
            }
            let commit = entry.session.untracked_edit(|page| {
                for (block, start, length) in &spans {
                    page.format_text_untracked(
                        block,
                        "prop:text",
                        *start,
                        *length,
                        TextAttributes::from([(key.clone(), value.clone())]),
                    )?;
                }
                Ok(())
            });
            matches!(commit, Ok(Some(_)))
        })
    }

    fn commit_comment_edit(
        &mut self,
        doc_id: &str,
        edit: impl FnOnce(&mut LiveDocEntry) -> bool,
    ) -> bool {
        if self.is_readonly_sqlite() {
            return false;
        }
        let Some(entry) = self
            .docs
            .get_mut(doc_id)
            .filter(|entry| !entry.meta.trashed)
        else {
            return false;
        };
        let Ok(before) = entry.session.encode_state_vector_v1() else {
            return false;
        };
        if !edit(entry) {
            return false;
        }
        let Ok(snapshot) = entry.session.read_page_snapshot() else {
            return false;
        };
        entry.snapshot = snapshot;
        entry.revision = entry.session.revision();
        let delta = entry.session.encode_diff_v1(&before).ok();
        if let Some(delta) = delta {
            self.enqueue_doc_update(doc_id, delta);
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use blocksuite_playground_doc::{
        comment::inline_comments,
        schema::{BlockSpec, ParagraphType},
    };
    use ui_tokens::ThemeMode;
    use y_octo::{Any, TextAttributes, TextDeltaOp};

    use crate::state::DesktopAppState;

    #[test]
    fn stored_comment_mark_updates_stay_untracked_and_preserve_redo() {
        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-07");
        let doc_id = state
            .split
            .active()
            .active_route()
            .doc_id()
            .expect("active doc")
            .to_string();
        let entry = state.store.docs.get_mut(&doc_id).expect("doc entry");
        let note_id = entry.note_id.clone();
        entry
            .session
            .add_block(
                "c-para",
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: "hello world".into(),
                },
                Some(&note_id),
                None,
                10,
            )
            .expect("add paragraph");
        entry
            .session
            .format_text(
                "c-para",
                "prop:text",
                0,
                5,
                TextAttributes::from([
                    ("comment-t1".into(), Any::True),
                    ("bold".into(), Any::True),
                ]),
                11,
            )
            .expect("seed comment mark");
        entry.session.stop_capturing().expect("isolate setup");
        entry
            .session
            .insert_text("c-para", "prop:text", 11, "!", 20)
            .expect("tracked typing");
        assert!(entry.session.undo().expect("undo typing").is_some());
        assert!(entry.session.can_redo());
        entry.snapshot = entry.session.read_page_snapshot().expect("snapshot");

        for (open, expected) in [(Some(false), vec![("t1", false)]), (None, vec![])] {
            assert!(state.store.update_comment_mark(&doc_id, "t1", open));
            let entry = state.store.docs.get_mut(&doc_id).expect("doc entry");
            assert!(entry.session.can_redo());
            let (rich, _) = entry
                .session
                .read_editable_text("c-para")
                .expect("read text");
            let comments: Vec<_> = rich
                .delta
                .iter()
                .filter_map(|op| match op {
                    TextDeltaOp::Insert {
                        format: Some(attrs),
                        ..
                    } => Some(inline_comments(attrs).collect::<Vec<_>>()),
                    _ => None,
                })
                .flatten()
                .collect();
            assert_eq!(comments, expected);
        }

        let entry = state.store.docs.get_mut(&doc_id).expect("doc entry");
        assert!(entry.session.redo().expect("redo typing").is_some());
        let (rich, _) = entry.session.read_editable_text("c-para").expect("redone");
        assert_eq!(rich.plain, "hello world!");
    }
}
