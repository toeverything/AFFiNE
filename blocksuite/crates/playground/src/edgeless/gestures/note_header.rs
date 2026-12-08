//! Note header interactions, collapse and expand mutations, lock guards, and Page navigation.

use std::collections::{HashMap, HashSet};

use blocksuite_editor::edgeless::EdgelessCanvasState;
use blocksuite_playground_doc::read::{BlockContent, BlockNode, PageSnapshot, SurfaceElementKind};
use ui::{Context, Window};
use y_octo::{Any, SessionValue};

use crate::{
    PlaygroundMode, PlaygroundView,
    directory::EditorDocId,
    editor_session::{DocPoint, DocumentSelection},
};

use super::{note_collapse, note_collapsed_height, note_scale, prop_bool};

const TITLE_ONLY_COLLAPSED_HEIGHT: f64 = EdgelessCanvasState::PAGE_NOTE_HEADER_HEIGHT as f64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum NoteCollapseMode {
    TitleOnly,
    ContentClip,
    ExpandForEdit,
}

/// Reads the lock of a Note from the current snapshot: its own `lockedBySelf` flag or the flag
/// of any Group above it, across every Surface in the tree. A Group cycle ends the walk.
fn snapshot_note_is_locked(snap: &PageSnapshot, note_id: &str) -> bool {
    let Some(root) = snap.root.as_ref() else {
        return false;
    };
    if snap
        .block(note_id)
        .is_some_and(|n| prop_bool(n, "prop:lockedBySelf", false))
    {
        return true;
    }
    let mut parent_group: HashMap<&str, (&str, bool)> = HashMap::new();
    for node in root.walk() {
        let BlockContent::Surface { elements, .. } = &node.content else {
            continue;
        };
        for el in elements {
            if let SurfaceElementKind::Group { children, .. } = &el.kind {
                for cid in children {
                    parent_group.insert(cid.as_str(), (el.id.as_str(), el.locked_by_self));
                }
            }
        }
    }
    let mut visited = HashSet::new();
    let mut cur = note_id;
    while let Some(&(gid, locked)) = parent_group.get(cur) {
        if locked {
            return true;
        }
        if !visited.insert(gid) {
            return false;
        }
        cur = gid;
    }
    false
}

impl PlaygroundView {
    pub(crate) const PAGE_NOTE_HEADER_HEIGHT: f32 = EdgelessCanvasState::PAGE_NOTE_HEADER_HEIGHT;

    /// Lock state at write time. A collaborator can lock or unlock the Note or a parent Group
    /// after the last paint, so this reads the current snapshot and never the painted items.
    pub(crate) fn is_note_locked(&self, note_id: &str) -> bool {
        self.snapshot
            .as_deref()
            .is_some_and(|snap| snapshot_note_is_locked(snap, note_id))
    }

    pub(crate) fn handle_edgeless_header_bar_mouse_down(
        &mut self,
        block_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.editor_focus.focus(window, cx);
        if self.dismiss_edgeless_element_popovers() {
            cx.notify();
        }
        if self
            .edgeless
            .authoring
            .editing_spatial_block()
            .is_some_and(|(id, _)| id == block_id)
        {
            let now_ms = self.now_ms(cx);
            self.overlays.pointer_pressed(now_ms);
            cx.notify();
            return;
        }
        if self.edgeless.authoring.inline_edit.is_some() {
            self.edgeless_commit_inline_edit(window, cx);
        }
        let select_id = self
            .edgeless
            .authoring
            .painted_items
            .iter()
            .find(|i| i.id == block_id)
            .and_then(|i| i.parent_group_id.as_ref())
            .filter(|gid| {
                !self.edgeless.authoring.selection.contains(*gid)
                    && !self.edgeless.authoring.selection.contains(block_id)
            })
            .cloned()
            .unwrap_or_else(|| block_id.to_string());
        if !self.edgeless.authoring.selection.contains(&select_id) {
            self.edgeless_set_selection([select_id], cx);
        } else {
            cx.notify();
        }
    }

    pub(crate) fn toggle_note_header_collapse(
        &mut self,
        note_id: &str,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) -> bool {
        self.toggle_note_collapse_with_mode(note_id, NoteCollapseMode::TitleOnly, window, cx)
    }

    pub(crate) fn toggle_note_more_collapse(
        &mut self,
        note_id: &str,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) -> bool {
        self.toggle_note_collapse_with_mode(note_id, NoteCollapseMode::ContentClip, window, cx)
    }

    pub(crate) fn page_note_with_header(root: &BlockNode) -> Option<&BlockNode> {
        EdgelessCanvasState::page_note(root)
    }

    pub(crate) fn expand_page_note_for_edit(
        &mut self,
        note_id: &str,
        snapshot: &PageSnapshot,
        cx: &mut Context<Self>,
    ) {
        if snapshot
            .root
            .as_ref()
            .and_then(Self::page_note_with_header)
            .is_some_and(|note| note.id == note_id && note_collapse(note))
        {
            self.toggle_note_collapse_with_mode(note_id, NoteCollapseMode::ExpandForEdit, None, cx);
        }
    }

    pub(crate) fn note_is_title_only(collapse: bool, height: Option<f64>) -> bool {
        collapse && height.is_some_and(|h| (h - TITLE_ONLY_COLLAPSED_HEIGHT).abs() < 1.0)
    }

    fn toggle_note_collapse_with_mode(
        &mut self,
        note_id: &str,
        mode: NoteCollapseMode,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.is_edgeless_write_readonly() || self.is_note_locked(note_id) {
            return false;
        }
        let Some((xywh, scale, collapse, saved_collapsed_h)) = self
            .snapshot
            .as_deref()
            .and_then(|s| s.root.as_ref())
            .and_then(|r| r.children.iter().find(|n| n.id == note_id))
            .and_then(|node| {
                let xywh = node
                    .props
                    .get("prop:xywh")
                    .and_then(|v| v.as_str())
                    .and_then(|xywh| serde_json::from_str::<[f64; 4]>(xywh).ok())?;
                Some((
                    xywh,
                    note_scale(node),
                    note_collapse(node),
                    note_collapsed_height(node),
                ))
            })
        else {
            return false;
        };

        let (clip_height, write_height) = match mode {
            NoteCollapseMode::TitleOnly
                if Self::note_is_title_only(collapse, saved_collapsed_h) =>
            {
                (None, false)
            }
            NoteCollapseMode::TitleOnly => (Some(TITLE_ONLY_COLLAPSED_HEIGHT), true),
            NoteCollapseMode::ContentClip if !collapse => {
                let Some(height) = saved_collapsed_h else {
                    return false;
                };
                (Some(height), false)
            }
            NoteCollapseMode::ContentClip | NoteCollapseMode::ExpandForEdit => (None, false),
        };
        let next_collapse = clip_height.is_some();
        let now_ms = self.now_ms(cx) as u64;
        if next_collapse
            && self
                .edgeless
                .authoring
                .editing_spatial_block()
                .is_some_and(|(id, _)| id == note_id)
        {
            self.edgeless_commit_inline_edit_inner(window, cx);
        }

        let commit = self.page_mut().ok().and_then(|page| {
            page.structural_edit(now_ms, |page| {
                page.set_note_edgeless_prop(
                    note_id,
                    &["collapse"],
                    SessionValue::Any(Any::from(next_collapse)),
                    now_ms,
                )?;
                if let Some(height) = clip_height {
                    let [x, y, w, _] = xywh;
                    let xywh = [x, y, w, height * f64::from(scale)];
                    page.set_block_xywh(note_id, xywh, now_ms)?;
                    if write_height {
                        page.set_note_edgeless_prop(
                            note_id,
                            &["collapsedHeight"],
                            SessionValue::Any(Any::Float64(height.into())),
                            now_ms,
                        )?;
                    }
                }
                Ok(())
            })
            .ok()
            .flatten()
        });
        if let Some(commit) = commit {
            if next_collapse || mode == NoteCollapseMode::ContentClip {
                self.edgeless_set_selection([], cx);
            }
            self.did_edgeless_doc_commit(commit, cx);
            cx.notify();
            true
        } else {
            false
        }
    }

    pub(crate) fn open_note_in_page(
        &mut self,
        note_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let anchor_id = self
            .snapshot
            .as_deref()
            .and_then(|snap| snap.root.as_ref())
            .and_then(|root| {
                root.children
                    .iter()
                    .find(|n| n.id == note_id)
                    .and_then(|note| note.children.first().map(|c| c.id.clone()))
                    .or_else(|| Some(root.id.clone()))
            });
        self.edgeless_commit_inline_edit(window, cx);
        self.set_mode(PlaygroundMode::Page, window, cx);
        self.reading_anchor = anchor_id.map(|id| (id, 72.0));
        cx.notify();
        true
    }

    pub(crate) fn compute_page_note_header_bounds(
        rect: (f32, f32, f32, f32),
        scale: f32,
        zoom: f32,
    ) -> Option<(f32, f32, f32, f32)> {
        let (x, y, width, height) = rect;
        if !(width.is_finite() && height.is_finite() && width > 0.0 && height > 0.0) {
            return None;
        }
        let header_height = (Self::PAGE_NOTE_HEADER_HEIGHT * scale * zoom)
            .min(height)
            .min(width);
        Some((x, y, width, header_height))
    }

    pub(crate) fn page_note_navigation_target(&self, key: &str) -> Option<DocPoint> {
        if !matches!(key, "up" | "down" | "enter") {
            return None;
        }
        let selection = self.editor.selection.as_ref()?;
        if !selection.empty() {
            return None;
        }
        let layout = self.flow_layout()?;
        let mut editable = layout.blocks.iter().filter(|block| block.editable());
        let title = editable.next().filter(|block| block.is_title_block)?;
        let first = editable.next();
        let focus = &selection.focus;
        let title_end = self.block_text(&title.block_id)?.encode_utf16().count() as u64;
        match key {
            "down" if focus.block_id == title.block_id => Some(DocPoint::new(&first?.block_id, 0)),
            "enter" if focus.block_id == title.block_id && focus.offset() == title_end => {
                Some(DocPoint::new(&first?.block_id, 0))
            }
            "up" => {
                let first = first.filter(|block| block.block_id == focus.block_id)?;
                let caret = first.caret_rect(focus.caret)?;
                let first_line = first.caret_rect(DocPoint::new(&first.block_id, 0).caret)?;
                (caret.y == first_line.y).then(|| DocPoint::new(&title.block_id, title_end))
            }
            _ => None,
        }
    }

    pub(crate) fn navigate_page_note(
        &mut self,
        event: &ui::KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.editor.preedit.is_some()
            || event.prefer_character_input
            || event.keystroke.modifiers.number_of_modifiers() != 0
            || self.table_cell.is_some()
            || self.caption_editor.is_some()
            || self.database_input.is_some()
        {
            return false;
        }
        let Some(target) = self.page_note_navigation_target(event.keystroke.key.as_str()) else {
            return false;
        };
        if !self.overlay_key_down(event, window, cx) {
            self.change_selection(DocumentSelection::caret(target), window, cx);
        }
        true
    }

    pub(crate) fn resolve_embed_doc_title(&self, page_id: &str) -> String {
        let doc_id = EditorDocId::from(page_id);
        self.doc_directory()
            .doc_preview(&doc_id)
            .map(|p| p.title)
            .filter(|s| !s.trim().is_empty())
            .or_else(|| {
                self.page_titles
                    .get(page_id)
                    .filter(|s| !s.trim().is_empty())
                    .cloned()
            })
            .or_else(|| {
                self.snapshot
                    .as_deref()
                    .filter(|_| self.page_id.as_deref() == Some(page_id))
                    .and_then(|s| s.root.as_ref())
                    .and_then(|r| match &r.content {
                        BlockContent::Page { title } => Some(title.plain.clone()),
                        _ => None,
                    })
                    .filter(|s| !s.trim().is_empty())
            })
            .unwrap_or_else(|| "Untitled".to_string())
    }
}

#[cfg(test)]
mod tests {
    use blocksuite_playground_doc::{
        read::PageSnapshot,
        schema::{BlockSpec, SurfaceElementSpec},
        session::PageDocSession,
    };
    use ui::{AppContext, HeadlessPlatform};
    use y_octo::{Any, SessionValue};

    use super::note_collapse;
    use crate::{
        HOME_PAGE_ID, PlaygroundMode, PlaygroundOptions, PlaygroundView, room_client::DocState,
    };

    /// Lock owners of the test Note: the Note, its Group in `surf`, and the Group in `surf2`
    /// that holds that Group.
    #[derive(Clone, Copy, Debug)]
    enum Lock {
        Note,
        InnerGroup,
        OuterGroup,
    }

    fn set_lock(page: &mut PageDocSession, lock: Lock, on: bool, now: u64) {
        let value = SessionValue::Any(if on { Any::True } else { Any::False });
        match lock {
            Lock::Note => page.set_block_prop("note", "prop:lockedBySelf", value, now),
            Lock::InnerGroup => {
                page.set_surface_element_field("surf", "g-inner", "lockedBySelf", value, now)
            }
            Lock::OuterGroup => {
                page.set_surface_element_field("surf2", "g-outer", "lockedBySelf", value, now)
            }
        }
        .unwrap();
    }

    /// A Note inside `g-inner` (Surface `surf`), inside `g-outer` (Surface `surf2`). With
    /// `cycle`, `g-inner` also lists `g-outer` as a child.
    fn build_doc(locked: Option<Lock>, cycle: bool) -> DocState {
        let mut state = DocState::new("w", 903).unwrap();
        state
            .workspace
            .create_page(HOME_PAGE_ID, "Locks", 1)
            .unwrap();
        let page = state.workspace.ensure_page(HOME_PAGE_ID).unwrap();
        let title = "Locks".into();
        page.add_block("root", BlockSpec::Page { title }, None, None, 1)
            .unwrap();
        for surface in ["surf", "surf2"] {
            page.add_block(surface, BlockSpec::Surface, Some("root"), None, 2)
                .unwrap();
        }
        let xywh = Some("[100,100,400,240]".into());
        page.add_block("note", BlockSpec::Note { xywh }, Some("root"), None, 3)
            .unwrap();
        let mut inner_children = vec!["note".to_string()];
        if cycle {
            inner_children.push("g-outer".into());
        }
        let groups = [
            ("surf", "g-inner", "a0", inner_children),
            ("surf2", "g-outer", "a1", vec!["g-inner".to_string()]),
        ];
        for (surface, id, index, children) in groups {
            let title = id.to_string();
            let spec = SurfaceElementSpec::Group {
                seed: 1,
                title,
                children,
            };
            page.add_surface_element(surface, id, index, spec, 4)
                .unwrap();
        }
        if let Some(lock) = locked {
            set_lock(page, lock, true, 5);
        }
        state
    }

    fn note_is_collapsed(snap: &PageSnapshot) -> bool {
        note_collapse(snap.block("note").unwrap())
    }

    #[test]
    fn note_fold_reads_current_note_and_group_locks_across_surfaces_and_cycles() {
        // (lock at paint, lock change after paint, Group cycle, fold applies)
        let cases = [
            (None, Some((Lock::Note, true)), false, false),
            (None, Some((Lock::InnerGroup, true)), false, false),
            (None, Some((Lock::OuterGroup, true)), false, false),
            (None, Some((Lock::OuterGroup, true)), true, false),
            (Some(Lock::Note), Some((Lock::Note, false)), false, true),
            (
                Some(Lock::OuterGroup),
                Some((Lock::OuterGroup, false)),
                false,
                true,
            ),
            (None, None, true, true),
        ];
        for (case, (painted_lock, change, cycle, folds)) in cases.into_iter().enumerate() {
            let platform = HeadlessPlatform::new(1280, 800, 1.0);
            let app = ui::Application::with_platform(platform.clone()).run_embedded(|cx| {
                crate::register_bundled_fonts(cx).unwrap();
            });
            let state = build_doc(painted_lock, cycle);
            let win = app
                .update(|cx| {
                    cx.open_window(ui::WindowOptions::default(), |_w, cx| {
                        cx.new(|cx| {
                            let options = PlaygroundOptions {
                                mode: PlaygroundMode::Edgeless,
                                ..Default::default()
                            };
                            let mut view = PlaygroundView::with_options(options, cx);
                            view.set_document(state, cx);
                            view
                        })
                    })
                })
                .unwrap();
            platform.windows()[0].request_frame();
            app.update(|cx| {
                win.update(cx, |v, _, cx| {
                    let painted_locked = |v: &PlaygroundView| {
                        let items = &v.edgeless.authoring.painted_items;
                        items.iter().find(|i| i.id == "note").map(|i| i.locked)
                    };
                    assert_eq!(
                        painted_locked(v),
                        Some(painted_lock.is_some()),
                        "case {case}"
                    );
                    if let Some((lock, on)) = change {
                        let commit = v
                            .page_mut()
                            .unwrap()
                            .structural_edit(50, |p| {
                                set_lock(p, lock, on, 50);
                                Ok(())
                            })
                            .unwrap()
                            .unwrap();
                        v.did_edgeless_doc_commit(commit, cx);
                    }
                    // The paint is stale: no frame ran after the lock change.
                    assert_eq!(
                        painted_locked(v),
                        Some(painted_lock.is_some()),
                        "case {case}"
                    );
                    let applied = v.toggle_note_header_collapse("note", None, cx);
                    assert_eq!(applied, folds, "case {case}");
                    let snap = v.snapshot.clone().unwrap();
                    assert_eq!(note_is_collapsed(&snap), folds, "case {case}");
                })
            })
            .unwrap();
        }
    }
}
