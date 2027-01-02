//! Linked-document entries of the Edgeless element toolbar `More` menu: opening a selected
//! linked or synced card, `Turn into linked doc` for one note, and `Create linked doc` for any
//! other selection (BlockSuite `0.27.5` `more.ts` `d.conversions` and `render-linked-doc.ts`).

use std::collections::BTreeSet;

use blocksuite_playground_doc::{
    DocResult,
    read::{BlockContent, BlockNode, PageSnapshot, SurfaceElementKind},
    schema::BlockSpec,
    session::PageDocSession,
};
use serde_json::Value;
use ui::Context;
use y_octo::{Any, SessionValue};

use crate::{PlaygroundView, directory::EditorDocMode, overlays::LinkedDocSource};

use super::{EdgelessMoreDocActions, SpatialItemKind, find_block, paste_convert::json_to_any};

/// Size of the linked document card that `Create linked doc` puts at the center of the
/// moved items (`more.ts`).
const LINKED_CARD_SIZE: (f64, f64) = (364.0, 390.0);

fn surface_id(snapshot: &PageSnapshot) -> Option<String> {
    snapshot
        .root
        .as_ref()?
        .children
        .iter()
        .find(|child| matches!(child.content, BlockContent::Surface { .. }))
        .map(|surface| surface.id.clone())
}

/// The text of the first paragraph of `note` after its empty paragraphs, which prefills the
/// title dialog (`more.ts`).
fn note_title(note: &BlockNode) -> String {
    for child in &note.children {
        match &child.content {
            BlockContent::Paragraph { text, .. } if text.plain.is_empty() => {}
            BlockContent::Paragraph { text, .. } => return text.plain.clone(),
            _ => break,
        }
    }
    String::new()
}

impl PlaygroundView {
    pub(super) fn edgeless_linked_doc_target<'a>(
        &self,
        snapshot: &'a PageSnapshot,
    ) -> Option<(&'a str, Option<&'a serde_json::Value>)> {
        let node = snapshot.block(&self.edgeless.authoring.single_selected()?.id)?;
        match &node.content {
            BlockContent::EmbedLinkedDoc { page_id, .. }
            | BlockContent::EmbedSyncedDoc { page_id, .. }
                if !page_id.is_empty() =>
            {
                Some((page_id, node.props.get("prop:params")))
            }
            _ => None,
        }
    }

    pub(super) fn edgeless_more_doc_actions(
        &self,
        snapshot: &PageSnapshot,
        window: &ui::Window,
    ) -> EdgelessMoreDocActions {
        use crate::block_flow::FlowLayout;

        let (turn_into_linked_doc, create_linked_doc) =
            self.edgeless_linked_doc_conversions(snapshot);
        let conversions = EdgelessMoreDocActions {
            turn_into_linked_doc,
            create_linked_doc,
            scroll_y: self.edgeless_more_menu_scroll,
            ..EdgelessMoreDocActions::default()
        };
        let Some((page_id, _)) = self.edgeless_linked_doc_target(snapshot) else {
            return conversions;
        };
        let layout = std::rc::Rc::new(FlowLayout {
            blocks: Vec::new(),
            width: 0.0,
            height: 0.0,
            direction: ui::Direction::Ltr,
            stats: Default::default(),
            lookup: Default::default(),
        });
        let collapsed = Default::default();
        let mut scene = self.overlay_scene(snapshot, &layout, ui::Direction::Ltr, None, &collapsed);
        let width = f32::from(window.viewport_size().width);
        scene.pane_origin.x = ui::px(0.0);
        scene.window.0 = width;
        let (new_tab, split_view, center_peek) = self.overlays.open_doc_destinations(&scene);
        EdgelessMoreDocActions {
            can_open: true,
            same_doc: self.active_doc_id() == Some(page_id),
            split_view: split_view && width >= 640.0,
            new_tab,
            center_peek,
            ..conversions
        }
    }

    /// Whether `(Turn into linked doc, Create linked doc)` apply to the current selection: one
    /// note turns into a linked document, and any other unlocked selection except one linked
    /// or synced card moves into a new Edgeless document.
    pub(super) fn edgeless_linked_doc_conversions(&self, snapshot: &PageSnapshot) -> (bool, bool) {
        let authoring = &self.edgeless.authoring;
        if self.is_edgeless_write_readonly()
            || authoring.selection.is_empty()
            || authoring.selection_is_locked()
        {
            return (false, false);
        }
        let Some(single) = authoring.single_selected() else {
            return (false, true);
        };
        let card = find_block(snapshot, &single.id).is_some_and(|node| {
            matches!(
                node.content,
                BlockContent::EmbedLinkedDoc { .. } | BlockContent::EmbedSyncedDoc { .. }
            )
        });
        let note = single.kind == SpatialItemKind::Note;
        (note, !note && !card)
    }

    /// Open the title dialog of `Turn into linked doc` for the selected note.
    pub(crate) fn edgeless_turn_note_into_linked_doc(&mut self, cx: &mut Context<Self>) {
        let Some(snapshot) = self.snapshot.clone() else {
            return;
        };
        if !self.edgeless_linked_doc_conversions(&snapshot).0 {
            return;
        }
        let Some(note) = self
            .edgeless
            .authoring
            .single_selected()
            .and_then(|item| find_block(&snapshot, &item.id))
        else {
            return;
        };
        let now = self.now_ms(cx);
        self.overlays.open_linked_doc_title_prompt(
            note.id.clone(),
            LinkedDocSource::Note(note.id.clone()),
            note_title(note),
            now,
        );
        cx.notify();
    }

    /// Open the title dialog of `Create linked doc` for the selected canvas items.
    pub(crate) fn edgeless_create_linked_doc_from_selection(&mut self, cx: &mut Context<Self>) {
        let Some(snapshot) = self.snapshot.clone() else {
            return;
        };
        if !self.edgeless_linked_doc_conversions(&snapshot).1 {
            return;
        }
        let ids: Vec<String> = self.edgeless.authoring.selection.iter().cloned().collect();
        let Some(anchor) = ids.first().cloned() else {
            return;
        };
        let now = self.now_ms(cx);
        self.overlays.open_linked_doc_title_prompt(
            anchor,
            LinkedDocSource::Elements(ids),
            String::new(),
            now,
        );
        cx.notify();
    }

    /// Move the note `note_id` into a new linked page titled `title` and put an
    /// `affine:embed-synced-doc` card with the note's frame and index in its place. Connectors
    /// of the note move to the card. The source canvas takes one undo step.
    pub(crate) fn edgeless_move_note_into_linked_doc(
        &mut self,
        note_id: &str,
        title: &str,
        cx: &mut Context<Self>,
    ) {
        let Some(snapshot) = self.snapshot.clone() else {
            return;
        };
        let unlocked =
            self.edgeless.authoring.painted_items.iter().any(|item| {
                item.id == note_id && item.kind == SpatialItemKind::Note && !item.locked
            });
        if self.is_edgeless_write_readonly() || !unlocked {
            return;
        }
        let note_id = note_id.to_owned();
        let (Some(note), Some(surface)) = (find_block(&snapshot, &note_id), surface_id(&snapshot))
        else {
            return;
        };
        let lock_index = crate::editor_session::SnapshotLockIndex::new(&snapshot);
        if lock_index.is_block_locked(&note_id)
            || crate::editor_session::any_locked_in_subtree(note, &lock_index)
        {
            return;
        }
        let frame = ["prop:xywh", "prop:index"].map(|key| {
            note.props
                .get(key)
                .and_then(Value::as_str)
                .map(|value| Any::String(value.to_owned()))
        });
        let mut rewired = Vec::new();
        let elements = snapshot
            .root
            .iter()
            .flat_map(|root| root.walk())
            .filter_map(|node| match &node.content {
                BlockContent::Surface { elements, .. } => Some(elements),
                _ => None,
            })
            .flatten();
        for element in elements {
            if !matches!(element.kind, SurfaceElementKind::Connector(_)) {
                continue;
            }
            for field in ["source", "target"] {
                if let Some(Value::Object(endpoint)) = element.props.get(field)
                    && endpoint.get("id").and_then(Value::as_str) == Some(note_id.as_str())
                {
                    rewired.push((element.id.clone(), field, Value::Object(endpoint.clone())));
                }
            }
        }
        let ids = BTreeSet::from([note_id.clone()]);
        let Some(mut batch) = self.edgeless_batch_for_ids(&snapshot, &ids, (0.0, 0.0), None) else {
            return;
        };
        for block in &mut batch.blocks {
            block
                .node
                .entries
                .retain(|(key, _)| key != "prop:displayMode");
            block.node.entries.push((
                "prop:displayMode".into(),
                SessionValue::Any(Any::String("both".into())),
            ));
        }
        let now = self.now_ms(cx) as u64;
        let Ok(summary) =
            self.create_seeded_linked_doc(title, EditorDocMode::Page, now, |page, _, _| {
                page.paste_edgeless_batch_with_parents(Vec::new(), None, batch.blocks, now)
                    .map(drop)
            })
        else {
            return;
        };
        let card = self.fresh_block_id();
        let Ok(page) = self.page_mut() else {
            return;
        };
        let edit = |page: &mut PageDocSession| -> DocResult {
            page.add_block(
                &card,
                BlockSpec::EmbedSyncedDoc {
                    page_id: summary.id.as_str().to_owned(),
                    caption: String::new(),
                },
                Some(&surface),
                None,
                now,
            )?;
            for (key, value) in ["prop:xywh", "prop:index"].into_iter().zip(&frame) {
                if let Some(value) = value {
                    page.set_block_prop(&card, key, SessionValue::Any(value.clone()), now)?;
                }
            }
            for (connector, field, endpoint) in &rewired {
                let mut endpoint = endpoint.clone();
                endpoint["id"] = Value::String(card.clone());
                page.set_surface_element_field(
                    &surface,
                    connector,
                    field.to_string(),
                    SessionValue::Any(json_to_any(&endpoint)),
                    now,
                )?;
            }
            page.delete_blocks_and_elements_with_connectors(&[note_id.as_str()], &[], now)
                .map(drop)
        };
        if let Ok(Some(commit)) = page.structural_edit(now, edit) {
            self.edgeless.authoring.selection = BTreeSet::from([card]);
            self.did_edgeless_doc_commit(commit, cx);
            self.emit_linked_doc_created_notice(cx);
        }
    }

    /// Move the canvas items `ids` with their frame and group members into a new linked
    /// Edgeless document titled `title`, and put an `affine:embed-linked-doc` card at the center
    /// of their bounds. The source canvas takes one undo step.
    pub(crate) fn edgeless_move_elements_into_linked_doc(
        &mut self,
        ids: &[String],
        title: &str,
        cx: &mut Context<Self>,
    ) {
        let Some(snapshot) = self.snapshot.clone() else {
            return;
        };
        if self.is_edgeless_write_readonly() {
            return;
        }
        let Some(surface) = surface_id(&snapshot) else {
            return;
        };
        let ids =
            self.expand_selection_with_containers(&ids.iter().cloned().collect::<BTreeSet<_>>());
        let lock_index = crate::editor_session::SnapshotLockIndex::new(&snapshot);
        if self
            .edgeless
            .authoring
            .painted_items
            .iter()
            .any(|item| item.locked && ids.contains(&item.id))
            || ids.iter().any(|id| {
                lock_index.node_or_group_is_locked(id)
                    || lock_index.is_block_locked(id)
                    || snapshot.block(id).is_some_and(|node| {
                        crate::editor_session::any_locked_in_subtree(node, &lock_index)
                    })
            })
        {
            return;
        }
        let bounds = self
            .edgeless
            .authoring
            .painted_items
            .iter()
            .filter(|item| ids.contains(&item.id))
            .map(|item| {
                let r = item.rect;
                [r.x, r.y, r.x + r.w, r.y + r.h].map(f64::from)
            })
            .reduce(|a, b| {
                [
                    a[0].min(b[0]),
                    a[1].min(b[1]),
                    a[2].max(b[2]),
                    a[3].max(b[3]),
                ]
            });
        let Some([x0, y0, x1, y1]) = bounds else {
            return;
        };
        let Some(batch) = self.edgeless_batch_for_ids(&snapshot, &ids, (0.0, 0.0), None) else {
            return;
        };
        let now = self.now_ms(cx) as u64;
        let Ok(summary) =
            self.create_seeded_linked_doc(title, EditorDocMode::Edgeless, now, |page, _, _| {
                page.paste_edgeless_batch_with_parents(batch.elements, None, batch.blocks, now)
                    .map(drop)
            })
        else {
            return;
        };
        let (w, h) = LINKED_CARD_SIZE;
        let xywh = PageDocSession::format_xywh([(x0 + x1 - w) / 2.0, (y0 + y1 - h) / 2.0, w, h]);
        let card = self.fresh_block_id();
        let plan = self.edgeless_delete_plan(&snapshot, &ids, false);
        let Ok(page) = self.page_mut() else {
            return;
        };
        let edit = |page: &mut PageDocSession| -> DocResult {
            plan.apply(page, now)?;
            page.add_block(
                &card,
                BlockSpec::EmbedLinkedDoc {
                    page_id: summary.id.as_str().to_owned(),
                    style: "vertical".into(),
                    caption: String::new(),
                },
                Some(&surface),
                None,
                now,
            )?;
            page.set_block_prop(
                &card,
                "prop:xywh",
                SessionValue::Any(Any::String(xywh.clone())),
                now,
            )
            .map(drop)
        };
        if let Ok(Some(commit)) = page.structural_edit(now, edit) {
            self.edgeless.authoring.selection = BTreeSet::from([card]);
            self.did_edgeless_doc_commit(commit, cx);
            self.emit_linked_doc_created_notice(cx);
        }
    }
}
