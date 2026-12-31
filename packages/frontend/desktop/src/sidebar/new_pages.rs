//! The documents that the sidebar tree creates: a tagged document below a tag, and a linked
//! document below a document.

use affine_store::{directory::DocMode, workspace_db::derive_page_id_for_op};
use blocksuite_playground_doc::{
    schema::{BlockSpec, ParagraphType},
    session::PageDocSession,
    try_random_client_id,
};
use y_octo::{Any, TextAttributes, TextDeltaOp, TextInsert};

pub(super) fn create_tagged_page(state: &mut crate::DesktopAppState, tag: &str) -> bool {
    if state.store.views().tag(tag).is_none() {
        return false;
    }
    let id = state.create_new_doc(DocMode::Page);
    if id.is_empty() {
        return false;
    }
    let now = state.logical_clock_ms;
    let Some(tags) = state.store.mutate_doc_tags(&id, now, &[], |tags| {
        if !tags.iter().any(|existing| existing == tag) {
            tags.push(tag.to_owned());
        }
    }) else {
        state.trash_doc(&id);
        return false;
    };
    if let Some(doc) = state.store.docs.get_mut(&id) {
        doc.meta.tags = tags;
        state.store.touch_meta();
    }
    true
}

pub(super) fn create_linked_page(
    state: &mut crate::DesktopAppState,
    parent: &str,
) -> Option<String> {
    if state.store.is_readonly_sqlite()
        || !state.is_openable_doc(parent)
        || !state.store.ensure_doc_hydrated(parent).ok()?
    {
        return None;
    }
    let entry = state.store.get_doc(parent)?;
    let note = entry.note_id.clone();
    if note.is_empty() {
        return None;
    }
    let client_id = try_random_client_id().ok()?;
    let mut page = PageDocSession::new(parent, client_id).ok()?;
    page.apply_remote_update_v1(&entry.try_session()?.encode_update_v1().ok()?)
        .ok()?;

    let intent = format!("sidebar-link-{client_id:x}");
    let child = derive_page_id_for_op(&state.store.active_workspace().id, &intent);
    state.logical_clock_ms += 10;
    let now_ms = state.logical_clock_ms;
    let now = now_ms.max(0) as u64;
    let block = format!("p-{client_id:x}");
    let commit = page
        .structural_edit(now, |page| {
            page.add_block(
                &block,
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: String::new(),
                },
                Some(&note),
                None,
                now,
            )?;
            page.apply_text_delta(
                &block,
                "prop:text",
                &[TextDeltaOp::Insert {
                    insert: TextInsert::Text(" ".into()),
                    format: Some(TextAttributes::from([(
                        "reference".into(),
                        Any::Object(Box::new(
                            [
                                ("type".into(), Any::String("LinkedPage".into())),
                                ("pageId".into(), Any::String(child.clone())),
                            ]
                            .into_iter()
                            .collect(),
                        )),
                    )])),
                }],
                now,
            )?;
            Ok(())
        })
        .ok()??;

    let id = state
        .store
        .create_linked_doc(String::new(), DocMode::Page, now_ms, &intent);
    if id.is_empty() {
        return None;
    }
    if state.store.apply_remote_doc_update(parent, &commit.update) {
        return Some(id);
    }
    state.trash_doc(&id);
    None
}
