//! Note header interactions, collapse and expand mutations, lock guards, and Page navigation.

use std::collections::{HashMap, HashSet};

use blocksuite_editor::edgeless::{
    CanvasCardScale, EMBED_SYNCED_HEADER_HEIGHT, EdgelessCanvasState, embed_synced_pre_fold_height,
};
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

/// Reads the block lock from the current snapshot: its `lockedBySelf` flag or the flag
/// of any Group above it, across every Surface in the tree. A Group cycle ends the walk.
fn snapshot_block_is_locked(snap: &PageSnapshot, note_id: &str) -> bool {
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
            .is_some_and(|snap| snapshot_block_is_locked(snap, note_id))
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

    pub(crate) fn toggle_embed_synced_doc_fold(
        &mut self,
        id: &str,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.is_edgeless_write_readonly() {
            return false;
        }
        let Some(snapshot) = self.snapshot.as_deref() else {
            return false;
        };
        let Some(node) = snapshot.block(id) else {
            return false;
        };
        if !matches!(node.content, BlockContent::EmbedSyncedDoc { .. })
            || snapshot_block_is_locked(snapshot, id)
        {
            return false;
        }
        let Some([x, y, w, h]) = node
            .props
            .get("prop:xywh")
            .and_then(serde_json::Value::as_str)
            .and_then(|xywh| serde_json::from_str::<[f64; 4]>(xywh).ok())
        else {
            return false;
        };
        let (height, pre_fold_height) = match embed_synced_pre_fold_height(node) {
            Some(saved) => (saved, 0.0),
            None => {
                let Some(scale) =
                    CanvasCardScale::for_block(node).and_then(CanvasCardScale::stored_render_scale)
                else {
                    return false;
                };
                (f64::from(EMBED_SYNCED_HEADER_HEIGHT * scale), h)
            }
        };
        let now_ms = self.now_ms(cx) as u64;
        let Some(commit) = self.page_mut().ok().and_then(|page| {
            page.structural_edit(now_ms, |page| {
                page.set_block_xywh(id, [x, y, w, height], now_ms)?;
                page.set_block_prop(
                    id,
                    "prop:preFoldHeight",
                    SessionValue::Any(Any::Float64(pre_fold_height.into())),
                    now_ms,
                )?;
                Ok(())
            })
            .ok()
            .flatten()
        }) else {
            return false;
        };
        self.did_edgeless_doc_commit(commit, cx);
        cx.notify();
        true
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
        if !matches!(key, "up" | "down") {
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
            "down" if focus.block_id == title.block_id => {
                let caret = title.caret_rect(focus.caret)?;
                let last_line =
                    title.caret_rect(DocPoint::new(&title.block_id, title_end).caret)?;
                let first = first?;
                (caret.y == last_line.y).then(|| DocPoint::new(&first.block_id, 0))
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
            .unwrap_or_else(|| {
                blocksuite_editor::i18n::Key::EditorCommonUntitled
                    .t(self.locale)
                    .to_string()
            })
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

    fn header_fixture() -> DocState {
        use blocksuite_playground_doc::schema::ParagraphType;

        let title = "A long Page Note title wraps through several visual lines";
        let mut state = DocState::new("headers", 901).unwrap();
        state.workspace.create_page(HOME_PAGE_ID, title, 1).unwrap();
        state
            .workspace
            .create_page("linked", "Linked document", 1)
            .unwrap();
        let page = state.workspace.ensure_page(HOME_PAGE_ID).unwrap();
        page.add_block(
            "root",
            BlockSpec::Page {
                title: title.into(),
            },
            None,
            None,
            1,
        )
        .unwrap();
        page.add_block("surf", BlockSpec::Surface, Some("root"), None, 2)
            .unwrap();
        page.add_block(
            "narrow",
            BlockSpec::Note {
                xywh: Some("[80,80,160,500]".into()),
            },
            Some("root"),
            None,
            3,
        )
        .unwrap();
        page.add_block(
            "body",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "Body".into(),
            },
            Some("narrow"),
            None,
            4,
        )
        .unwrap();
        page.add_block(
            "embed",
            BlockSpec::EmbedSyncedDoc {
                page_id: "linked".into(),
                caption: String::new(),
            },
            Some("surf"),
            None,
            5,
        )
        .unwrap();
        page.set_block_xywh("embed", [420.0, 100.0, 360.0, 240.0], 6)
            .unwrap();
        state
    }

    fn open_headers() -> (
        std::rc::Rc<HeadlessPlatform>,
        ui::ApplicationHandle,
        ui::WindowHandle<PlaygroundView>,
    ) {
        let platform = HeadlessPlatform::new(1280, 800, 1.0);
        let app = ui::Application::with_platform(platform.clone()).run_embedded(|cx| {
            crate::register_bundled_fonts(cx).unwrap();
        });
        let win = app
            .update(|cx| {
                cx.open_window(ui::WindowOptions::default(), |_w, cx| {
                    cx.new(|cx| {
                        let mut view = PlaygroundView::with_options(
                            PlaygroundOptions {
                                mode: PlaygroundMode::Edgeless,
                                ..Default::default()
                            },
                            cx,
                        );
                        view.set_document(header_fixture(), cx);
                        view.set_edgeless_camera(0.0, 0.0, 1.0, cx);
                        view
                    })
                })
            })
            .unwrap();
        platform.windows()[0].request_frame();
        (platform, app, win)
    }

    fn header_bounds(
        app: &ui::ApplicationHandle,
        win: ui::WindowHandle<PlaygroundView>,
        id: &str,
    ) -> ui::SnapshotRect {
        app.update(|cx| {
            win.update(cx, |_, window, _| {
                window
                    .frame_snapshot()
                    .elements
                    .get(id)
                    .unwrap_or_else(|| panic!("missing snapshot {id}"))
                    .bounds
            })
        })
        .unwrap()
    }

    fn press(hw: &ui::HeadlessWindow, position: ui::Point<ui::Pixels>) {
        hw.dispatch_input(ui::PlatformInput::MouseDown(ui::MouseDownEvent {
            position,
            button: ui::MouseButton::Left,
            modifiers: ui::Modifiers::default(),
            click_count: 1,
            first_mouse: false,
        }));
    }

    fn move_left(hw: &ui::HeadlessWindow, position: ui::Point<ui::Pixels>) {
        hw.dispatch_input(ui::PlatformInput::MouseMove(ui::MouseMoveEvent {
            position,
            pressed_button: Some(ui::MouseButton::Left),
            modifiers: ui::Modifiers::default(),
        }));
    }

    fn release(hw: &ui::HeadlessWindow, position: ui::Point<ui::Pixels>) {
        hw.dispatch_input(ui::PlatformInput::MouseUp(ui::MouseUpEvent {
            position,
            button: ui::MouseButton::Left,
            modifiers: ui::Modifiers::default(),
            click_count: 1,
        }));
    }

    #[test]
    fn narrow_page_note_info_remains_available_outside_peek_only() {
        let (platform, app, win) = open_headers();
        let hw = &platform.windows()[0];
        for inside_peek in [false, true] {
            app.update(|cx| {
                win.update(cx, |view, _, cx| {
                    view.set_edgeless_inside_peek(inside_peek);
                    cx.notify();
                })
            })
            .unwrap();
            hw.request_frame();
            app.update(|cx| {
                win.update(cx, |_, window, _| {
                    let elements = &window.frame_snapshot().elements;
                    let bounds = elements["edgeless.note.narrow.header"].bounds;
                    for name in ["toggle", "view_in_page", "link", "info"] {
                        let id = format!("edgeless.note.narrow.header.{name}");
                        if name == "info" && inside_peek {
                            assert!(!elements.contains_key(&id));
                        } else {
                            let button = elements[&id].bounds;
                            assert!(
                                button.x >= bounds.x
                                    && button.x + button.width <= bounds.x + bounds.width
                            );
                        }
                    }
                    assert!(!elements.contains_key("edgeless.block.embed.header.info"));
                })
            })
            .unwrap();
            if !inside_peek {
                let info = header_bounds(&app, win, "edgeless.note.narrow.header.info");
                hw.simulate_click(ui::point(
                    ui::px(info.x + info.width / 2.0),
                    ui::px(info.y + info.height / 2.0),
                ));
                platform.run_until_parked();
                app.update(|cx| {
                    win.update(cx, |view, _, cx| {
                        assert_eq!(view.doc_panel_tab(), Some(crate::DocPanelTab::Info));
                        view.set_doc_panel_tab(None, cx);
                    })
                })
                .unwrap();
            }
        }
    }

    #[test]
    fn folded_headers_drag_and_locked_headers_select_without_marquee() {
        use crate::edgeless::{EdgelessGesture, parse_xywh};

        let (platform, app, win) = open_headers();
        let hw = &platform.windows()[0];
        app.update(|cx| {
            win.update(cx, |view, window, cx| {
                assert!(view.toggle_note_header_collapse("narrow", Some(window), cx));
                assert!(view.toggle_embed_synced_doc_fold("embed", cx));
            })
        })
        .unwrap();

        for (id, header, offset) in [
            ("narrow", "edgeless.note.narrow.header", 60.0),
            ("embed", "edgeless.block.embed.header", 150.0),
        ] {
            let xywh = |view: &PlaygroundView| {
                let node = view.page_snapshot().unwrap().block(id).unwrap();
                parse_xywh(node.props["prop:xywh"].as_str().unwrap()).unwrap()
            };
            hw.request_frame();
            let header_pos = || {
                let b = header_bounds(&app, win, header);
                ui::point(ui::px(b.x + offset), ui::px(b.y + b.height / 2.0))
            };
            let initial = app
                .update(|cx| win.update(cx, |view, _, _| xywh(view)))
                .unwrap();
            let start = header_pos();
            press(hw, start);
            app.update(|cx| {
                win.update(cx, |view, _, _| {
                    assert!(view.edgeless.authoring.selection.contains(id));
                    assert!(matches!(
                        view.edgeless.authoring.gesture,
                        Some(EdgelessGesture::DragSelection { .. })
                    ));
                })
            })
            .unwrap();
            let end = ui::point(start.x + ui::px(48.0), start.y);
            move_left(hw, end);
            release(hw, end);
            platform.run_until_parked();
            app.update(|cx| {
                win.update(cx, |view, _, cx| {
                    let moved = xywh(view);
                    assert!(
                        (moved.x - initial.x - 48.0).abs() <= 1.0,
                        "{id} position: {moved:?}"
                    );
                    let commit = view
                        .page_mut()
                        .unwrap()
                        .set_block_prop(id, "prop:lockedBySelf", SessionValue::Any(Any::True), 200)
                        .unwrap()
                        .unwrap();
                    view.did_edgeless_doc_commit(commit, cx);
                    view.edgeless_set_selection([], cx);
                })
            })
            .unwrap();

            hw.request_frame();
            let b = header_bounds(&app, win, header);
            let pos = ui::point(ui::px(b.x + 24.0), ui::px(b.y + b.height / 2.0));
            press(hw, pos);
            app.update(|cx| {
                win.update(cx, |view, _, _| {
                    assert!(view.edgeless.authoring.selection.contains(id));
                    assert!(view.edgeless.authoring.gesture.is_none());
                })
            })
            .unwrap();
            release(hw, pos);
            app.update(|cx| {
                win.update(cx, |view, _, _| {
                    assert!(view.edgeless.authoring.selection.contains(id));
                })
            })
            .unwrap();
        }
    }

    #[test]
    fn synced_doc_resize_clamps_to_scaled_header_and_undoes_fold_state() {
        use crate::edgeless::parse_xywh;

        let (platform, app, win) = open_headers();
        let hw = &platform.windows()[0];
        let dimensions = |view: &PlaygroundView| {
            let node = view.page_snapshot().unwrap().block("embed").unwrap();
            (
                parse_xywh(node.props["prop:xywh"].as_str().unwrap())
                    .unwrap()
                    .h,
                super::embed_synced_pre_fold_height(node),
            )
        };
        app.update(|cx| {
            win.update(cx, |view, _, cx| {
                let commit = view
                    .page_mut()
                    .unwrap()
                    .set_block_prop(
                        "embed",
                        "prop:scale",
                        SessionValue::Any(Any::from(1.25)),
                        200,
                    )
                    .unwrap()
                    .unwrap();
                view.did_edgeless_doc_commit(commit, cx);
                view.edgeless_set_selection(["embed".into()], cx);
            })
        })
        .unwrap();
        let drag = |dy: f32, height: f32, saved: Option<f64>| {
            hw.request_frame();
            let b = header_bounds(&app, win, "edgeless.selection_box");
            let start = ui::point(ui::px(b.x + b.width / 2.0), ui::px(b.y + b.height));
            let end = ui::point(start.x, start.y + ui::px(dy));
            press(hw, start);
            move_left(hw, end);
            hw.request_frame();
            app.update(|cx| {
                win.update(cx, |view, _, _| {
                    let item = view
                        .edgeless
                        .authoring
                        .painted_items
                        .iter()
                        .find(|item| item.id == "embed")
                        .unwrap();
                    assert!(
                        (item.rect.h - height).abs() < 0.1,
                        "live height: {}",
                        item.rect.h
                    );
                })
            })
            .unwrap();
            release(hw, end);
            platform.run_until_parked();
            app.update(|cx| {
                win.update(cx, |view, _, _| {
                    let (actual, actual_saved) = dimensions(view);
                    assert!((actual - height).abs() < 0.1, "committed height: {actual}");
                    assert_eq!(actual_saved, saved);
                })
            })
            .unwrap();
        };
        drag(-230.0, 60.0, Some(240.0));
        drag(36.0, 96.0, None);
        app.update(|cx| {
            win.update(cx, |view, window, cx| {
                view.history(false, window, cx).unwrap();
                assert_eq!(dimensions(view), (60.0, Some(240.0)));
                view.history(false, window, cx).unwrap();
                assert_eq!(dimensions(view), (240.0, None));
            })
        })
        .unwrap();
    }

    #[test]
    fn narrow_page_note_retains_core_controls_and_arrow_down_uses_visual_lines() {
        use crate::editor_session::{DocPoint, DocumentSelection};

        let (platform, app, win) = open_headers();
        app.update(|cx| {
            win.update(cx, |view, window, cx| {
                let frame = window.frame_snapshot();
                let header = frame.elements["edgeless.note.narrow.header"].bounds;
                assert_eq!(header.width, 160.0);
                for control in ["toggle", "view_in_page", "link"] {
                    let control =
                        frame.elements[&format!("edgeless.note.narrow.header.{control}")].bounds;
                    assert!(
                        control.x >= header.x
                            && control.x + control.width <= header.x + header.width
                    );
                }
                assert!(view.edgeless_begin_inline_edit("narrow", window, cx));
                view.change_selection(
                    DocumentSelection::caret(DocPoint::new("root", 0)),
                    window,
                    cx,
                );
            })
        })
        .unwrap();
        platform.windows()[0].request_frame();
        let down = ui::KeyDownEvent {
            keystroke: ui::Keystroke {
                key: "down".into(),
                key_char: None,
                modifiers: ui::Modifiers::default(),
            },
            is_held: false,
            prefer_character_input: false,
        };
        app.update(|cx| {
            win.update(cx, |view, window, cx| {
                let layout = view.flow_layout().unwrap();
                let title = layout.block("root").unwrap();
                let y = |caret| title.caret_rect(caret).unwrap().y;
                let end = title.body.plain.encode_utf16().count() as u64;
                view.editor_key_down(&down, window, cx);
                let focus = &view.editor.selection.as_ref().unwrap().focus;
                assert_eq!(focus.block_id, "root");
                assert_eq!(
                    y(focus.caret),
                    y(DocPoint::new("root", 0).caret) + title.caret_rect(focus.caret).unwrap().h
                );
                view.change_selection(
                    DocumentSelection::caret(DocPoint::new("root", end)),
                    window,
                    cx,
                );
                view.editor_key_down(&down, window, cx);
                assert_eq!(
                    view.editor.selection.as_ref().unwrap().focus,
                    DocPoint::new("body", 0)
                );
            })
        })
        .unwrap();
    }

    #[test]
    fn synced_doc_header_is_inline_and_fold_restores_height_in_one_undo() {
        let (platform, app, win) = open_headers();
        let assert_height = |height| {
            app.update(|cx| {
                win.update(cx, |view, window, _| {
                    let frame = window.frame_snapshot();
                    let header = frame.elements["edgeless.block.embed.header"].bounds;
                    let item = view
                        .edgeless
                        .authoring
                        .painted_items
                        .iter()
                        .find(|item| item.id == "embed")
                        .unwrap();
                    assert_eq!(header.height, 48.0);
                    assert_eq!(item.rect.h, height);
                })
            })
            .unwrap();
        };
        assert_height(240.0);
        let fold = |expected| {
            app.update(|cx| {
                win.update(cx, |view, _, cx| {
                    assert!(view.toggle_embed_synced_doc_fold("embed", cx));
                    let snapshot = view.page_snapshot().unwrap();
                    let node = snapshot.block("embed").unwrap();
                    assert_eq!(super::embed_synced_pre_fold_height(node), expected);
                })
            })
            .unwrap();
            platform.windows()[0].request_frame();
        };
        fold(Some(240.0));
        assert_height(48.0);
        fold(None);
        assert_height(240.0);
        app.update(|cx| {
            win.update(cx, |view, window, cx| {
                view.history(false, window, cx).unwrap();
                let node = view.page_snapshot().unwrap().block("embed").unwrap();
                assert_eq!(super::embed_synced_pre_fold_height(node), Some(240.0));
            })
        })
        .unwrap();
        platform.windows()[0].request_frame();
        assert_height(48.0);
    }

    #[test]
    fn header_info_routes_document_ids_and_links_show_clipboard_feedback() {
        use std::{cell::RefCell, rc::Rc};

        let (platform, app, win) = open_headers();
        let info_docs = Rc::new(RefCell::new(Vec::new()));
        app.update(|cx| {
            win.update(cx, |view, _, cx| {
                let info_docs = info_docs.clone();
                view.set_on_open_doc_info(Box::new(move |id| {
                    info_docs.borrow_mut().push(id.to_owned())
                }));
                cx.notify();
            })
        })
        .unwrap();
        let hw = platform.windows()[0].clone();
        hw.request_frame();
        let click = |id: &str| {
            let bounds = header_bounds(&app, win, id);
            hw.simulate_click(ui::point(
                ui::px(bounds.x + bounds.width / 2.0),
                ui::px(bounds.y + bounds.height / 2.0),
            ));
            platform.run_until_parked();
            hw.request_frame();
        };
        click("edgeless.block.embed.header.info");
        assert_eq!(&*info_docs.borrow(), &["linked"]);
        app.update(|cx| win.update(cx, |view, _, _| assert!(view.doc_panel_tab().is_none())))
            .unwrap();
        click("edgeless.note.narrow.header.link");
        app.update(|cx| {
            win.update(cx, |view, _, cx| {
                assert_eq!(
                    view.overlays.context_toast_message(),
                    Some("Copied link to clipboard")
                );
                let link = cx
                    .read_from_clipboard()
                    .unwrap()
                    .text()
                    .unwrap()
                    .to_string();
                assert_eq!(
                    link,
                    view.workspace_link_url(
                        HOME_PAGE_ID,
                        Some("edgeless"),
                        &["narrow"],
                        &[] as &[&str]
                    )
                );
            })
        })
        .unwrap();

        app.update(|cx| {
            win.update(cx, |view, _, cx| {
                view.set_edgeless_inside_peek(true);
                cx.notify();
            })
        })
        .unwrap();
        hw.request_frame();
        app.update(|cx| {
            win.update(cx, |_, window, _| {
                let elements = &window.frame_snapshot().elements;
                assert!(!elements.contains_key("edgeless.block.embed.header.info"));
                assert!(elements.contains_key("edgeless.block.embed.header.open"));
            })
        })
        .unwrap();
    }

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
