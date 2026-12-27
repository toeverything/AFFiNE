//! The page chrome of the shell: the immersive chrome of a landscape Edgeless page
//! (`0.27.5` `mobile-detail-page.immersive.ts`), the header actions that run host requests, and
//! the embedded editor of the `Page` route.
//!
//! A tap on the canvas shows or hides the header and the tab bar, and shown chrome hides again
//! after [`IMMERSIVE_CHROME_HIDE_MS`]. The toolbars of the canvas stop their presses, so a press
//! that reaches the editor host is a press on the canvas.

use std::time::Duration;

use ui::{Context, InteractiveElement, MouseButton, Window, px};

use crate::{
    a11y::{DATABASE_PREFIX, KEYBOARD_TOOLBAR_PREFIX, PaintedPage, measure_page_content},
    state::{IMMERSIVE_CHROME_HIDE_MS, ImmersiveTap, MobileRoute, MobileSheet},
};

use super::{A11yBoundsMap, MobileShellView, NativeSelectionUi};

/// Accessibility ID of the `Share` button of the page header.
pub(crate) const PAGE_SHARE_ID: &str = "mobile.page.share_btn";
/// Accessibility ID of the action that shows the hidden chrome of an immersive page.
pub(crate) const PAGE_SHOW_CHROME_ID: &str = "mobile.page.show_chrome";

/// Whether the shown page is immersive and whether it hides its chrome, from the full window
/// size. The header, the tab bar, the canvas taps, and the accessibility tree all read it.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct PageChrome {
    pub(crate) immersive: bool,
    pub(crate) hidden: bool,
}

impl MobileShellView {
    pub fn page_editor(&self) -> Option<&ui::Entity<playground::PlaygroundView>> {
        self.page_editor.entity()
    }

    /// The embedded editor, also while the page of the route has no content to show.
    pub fn mounted_page_editor(&self) -> Option<&ui::Entity<playground::PlaygroundView>> {
        self.page_editor.mounted()
    }

    /// Let the native host draw the selection UI of the embedded editor (see
    /// [`NativeSelectionUi`]).
    pub fn set_native_selection_ui(&mut self, selection_ui: NativeSelectionUi) {
        self.page_editor.set_selection_ui(selection_ui);
    }

    pub fn ingest_media_into_active_page(
        &mut self,
        input: &affine_client::PickedMediaInput,
        block_id: &str,
        now_ms: i64,
        cx: &mut Context<Self>,
    ) -> Option<affine_client::InsertedMediaBlock> {
        let inserted =
            self.page_editor
                .ingest_media(&mut self.state, input, block_id, now_ms, cx)?;
        #[cfg(not(target_family = "wasm"))]
        self.store_imported_media(cx);
        Some(inserted)
    }

    /// Keep the immersive chrome of the shown route and resolve it for the window size.
    pub(super) fn resolve_page_chrome(&mut self, width: f32, height: f32) -> PageChrome {
        self.state.sync_immersive_chrome();
        PageChrome {
            immersive: self
                .state
                .page_doc_id()
                .is_some_and(|doc_id| self.state.page_immersive(doc_id, width, height)),
            hidden: self.state.page_chrome_hidden(width, height),
        }
    }

    /// Hide the immersive chrome that the show of `generation` made visible, once
    /// [`IMMERSIVE_CHROME_HIDE_MS`] passed on the scheduler clock.
    pub(crate) fn schedule_immersive_hide(&mut self, generation: u64, cx: &mut Context<Self>) {
        let delay = cx
            .background_executor()
            .timer(Duration::from_millis(IMMERSIVE_CHROME_HIDE_MS));
        cx.spawn(async move |view, cx| {
            delay.await;
            let _ = view.update(cx, |shell, cx| {
                if shell.state.hide_immersive_chrome(generation) {
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Accessibility actions of the page header that run host requests, and the action that
    /// shows the hidden chrome of an immersive page. That chrome stays until the next canvas
    /// tap, so a screen reader reaches `Back` and the tab bar.
    pub(crate) fn perform_page_chrome_a11y_action(
        &mut self,
        node_id: &str,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.state.active_sheet != MobileSheet::None {
            return false;
        }
        let Some(doc_id) = self.state.page_doc_id().map(str::to_string) else {
            return false;
        };
        match node_id {
            PAGE_SHARE_ID if self.state.page_shows_share(&doc_id) => {
                self.open_share_action(&doc_id, cx);
                true
            }
            PAGE_SHOW_CHROME_ID => {
                let (width, height) = self.last_viewport;
                self.state.page_chrome_hidden(width, height)
                    && self.state.toggle_immersive_chrome().is_some()
            }
            _ => false,
        }
    }

    /// Measure the semantic content of the embedded editor of the shown page, clipped to the
    /// window above the tab bar.
    pub(super) fn measure_page_semantics(
        &mut self,
        measured: &A11yBoundsMap,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let MobileRoute::Page(doc_id) = &self.state.route else {
            return;
        };
        // Without an editor the page shows a placeholder, also when the shell still has blocks of
        // a page whose stored content is damaged.
        if let Some(editor) = self.page_editor() {
            let painted = painted_page(Some(editor), doc_id, measured, window, cx);
            measure_page_content(&mut self.published_a11y_tree, &self.state, doc_id, painted);
        }
        if self.state.focused_a11y_id.as_deref().is_some_and(|id| {
            (id.starts_with(DATABASE_PREFIX) || id.starts_with(KEYBOARD_TOOLBAR_PREFIX))
                && !self.published_a11y_tree.nodes.contains_key(id)
        }) {
            self.state.focused_a11y_id = None;
        }
    }
}

pub(super) fn painted_page<'a>(
    editor: Option<&ui::Entity<playground::PlaygroundView>>,
    doc_id: &str,
    measured: &A11yBoundsMap,
    window: &'a Window,
    cx: &'a ui::App,
) -> Option<PaintedPage<'a>> {
    let entity = editor?;
    let editor = entity.read(cx);
    if editor.active_page_id() != Some(doc_id) {
        return None;
    }
    let (origin, size) = editor.canvas_rect(window);
    let clip = ui::Bounds::new(origin, size).intersect(&window.visual_viewport_bounds());
    let bottom = measured
        .borrow()
        .get("mobile.tab.home")
        .map_or(clip.bottom(), |tab| px(tab.y).min(clip.bottom()));
    let clip = ui::Bounds::new(
        clip.origin,
        ui::size(clip.size.width, (bottom - clip.origin.y).max(px(0.0))),
    );
    Some(PaintedPage {
        editor,
        editor_id: entity.entity_id().as_u64(),
        window,
        clip,
    })
}

/// Listen for canvas taps on the editor host of an immersive page.
pub(super) fn immersive_canvas_taps(
    host: ui::Stateful<ui::Div>,
    cx: &mut Context<MobileShellView>,
) -> ui::Stateful<ui::Div> {
    host.on_mouse_down(
        MouseButton::Left,
        cx.listener(|this, event: &ui::MouseDownEvent, _, _| {
            this.state
                .press_immersive_canvas(event.position.x.into(), event.position.y.into());
        }),
    )
    .on_mouse_up(
        MouseButton::Left,
        cx.listener(|this, event: &ui::MouseUpEvent, _, cx| {
            let selection = this
                .page_editor()
                .is_some_and(|editor| !editor.read(cx).edgeless_selection().is_empty());
            let (x, y) = (event.position.x.into(), event.position.y.into());
            match this.state.release_immersive_canvas(x, y, selection) {
                ImmersiveTap::Ignored => {}
                ImmersiveTap::Shown(generation) => {
                    this.schedule_immersive_hide(generation, cx);
                    cx.notify();
                }
                ImmersiveTap::Hidden => cx.notify(),
            }
        }),
    )
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, rc::Rc, time::Duration};

    use affine_client::AccessibilityTree;
    use ui::{
        Application, Bounds, HeadlessPlatform, HeadlessWindow, WindowBounds, WindowHandle,
        WindowOptions, point, prelude::*, px, size,
    };
    use ui_tokens::ThemeMode;

    use crate::{
        Locale, MobileDocBlock, MobileDocRecord, MobileRoute, MobileShellView,
        a11y::build_accessibility_tree_with_layout, seed_showcase_state, state::DocMode,
        validate_accessibility_tree,
    };

    const BLOCK: &str = "mobile.page.block.";

    struct Host {
        app: ui::ApplicationHandle,
        platform: Rc<HeadlessPlatform>,
        headless: HeadlessWindow,
        window: WindowHandle<MobileShellView>,
    }

    impl Host {
        fn open(blocks: usize, mode: DocMode) -> Self {
            let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-10");
            state
                .active_workspace_mut()
                .docs_mut()
                .push(MobileDocRecord {
                    id: "long".into(),
                    title: "Long".into(),
                    body_preview: String::new(),
                    tags: Vec::new(),
                    updated_date_ms: Some(1),
                    updated_at_ms: 1,
                    is_favorite: false,
                    trashed: false,
                    journal_date: None,
                    primary_mode: mode,
                    clock: 1,
                    outgoing_edges: Vec::new(),
                    blocks: (0..blocks)
                        .map(|i| MobileDocBlock::Paragraph {
                            id: format!("p{i}"),
                            text: format!("Line {i}"),
                        })
                        .collect(),
                });
            state.route = MobileRoute::Page("long".into());
            Self::from_state(state)
        }

        fn from_state(state: crate::MobileAppState) -> Self {
            let platform = HeadlessPlatform::new(390, 844, 2.0);
            let handle: Rc<RefCell<Option<WindowHandle<MobileShellView>>>> = Rc::default();
            let handle_out = handle.clone();
            let app = Application::with_platform(platform.clone()).run_embedded(move |cx| {
                crate::register_mobile_fonts(cx).expect("register mobile fonts");
                let bounds = Bounds::new(point(px(0.0), px(0.0)), size(px(390.0), px(844.0)));
                let options = WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    ..WindowOptions::default()
                };
                let win = cx
                    .open_window(options, move |_, cx| {
                        cx.new(|cx| MobileShellView::new(state, cx))
                    })
                    .expect("open mobile window");
                *handle_out.borrow_mut() = Some(win);
            });
            let window = handle.borrow_mut().take().expect("window handle");
            let headless = platform.windows().into_iter().next().expect("window");
            let host = Self {
                app,
                platform,
                headless,
                window,
            };
            host.pump();
            host
        }

        fn pump(&self) {
            for _ in 0..2 {
                self.headless.request_frame();
                self.platform.run_until_parked();
            }
        }

        fn update<R>(
            &self,
            f: impl FnOnce(&mut MobileShellView, &mut ui::Context<MobileShellView>) -> R,
        ) -> R {
            self.update_window(|view, _, cx| f(view, cx))
        }

        fn update_window<R>(
            &self,
            f: impl FnOnce(
                &mut MobileShellView,
                &mut ui::Window,
                &mut ui::Context<MobileShellView>,
            ) -> R,
        ) -> R {
            self.app
                .update(|cx| self.window.update(cx, f))
                .expect("update shell")
        }

        fn tree(&self) -> AccessibilityTree {
            self.update(|view, _| view.published_a11y_tree().clone())
        }

        fn remeasure_tree(&self, previous: AccessibilityTree) -> AccessibilityTree {
            self.update_window(|view, window, cx| {
                let measured = view.a11y_bounds.clone();
                view.published_a11y_tree = previous;
                view.measure_page_semantics(&measured, window, cx);
                view.published_a11y_tree().clone()
            })
        }
    }

    fn main_block_ids(tree: &AccessibilityTree) -> Vec<String> {
        tree.nodes["app.main"]
            .children
            .iter()
            .filter(|id| id.starts_with(BLOCK))
            .cloned()
            .collect()
    }

    fn database_state(mixed_page: bool, records: usize) -> crate::MobileAppState {
        use blocksuite_playground_doc::{
            schema::{
                BlockSpec, DatabaseColumnSpec, DatabaseSpec, DatabaseViewSpec, ParagraphType,
            },
            session::PageDocSession,
        };
        use serde_json::json;

        let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-10");
        let mut page = PageDocSession::new("database-page", 11).unwrap();
        page.add_block(
            "root",
            BlockSpec::Page {
                title: String::new(),
            },
            None,
            None,
            1,
        )
        .unwrap();
        page.add_block(
            "note",
            BlockSpec::Note { xywh: None },
            Some("root"),
            None,
            1,
        )
        .unwrap();
        let columns = [
            ("title", "title", "Title"),
            ("notes", "rich-text", "Notes"),
            ("detail", "rich-text", "Detail"),
        ]
        .map(|(id, kind, name)| DatabaseColumnSpec {
            id: id.into(),
            column_type: kind.into(),
            name: name.into(),
            data: json!({}),
        });
        page.add_block(
            "database",
            BlockSpec::Database(DatabaseSpec {
                title: "Database".into(),
                columns: columns.into(),
                views: vec![DatabaseViewSpec {
                    id: "table-view".into(),
                    name: "Table View".into(),
                    mode: "table".into(),
                    raw: json!({"columns": [{"id": "title", "width": 220}, {"id": "notes", "width": 180}, {"id": "detail", "width": 180}]}),
                }],
                cells: Default::default(),
            }),
            Some("note"),
            None,
            1,
        ).unwrap();
        for index in 0..records {
            let text = match index {
                0 => "GApple".into(),
                1 => "SQL".into(),
                _ => format!("Record {index}"),
            };
            page.add_block(
                &format!("row-{index}"),
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text,
                },
                Some("database"),
                None,
                index as u64 + 2,
            )
            .unwrap();
        }
        if mixed_page {
            page.add_block(
                "river",
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: "River".into(),
                },
                Some("note"),
                None,
                records as u64 + 2,
            )
            .unwrap();
        }
        let workspace = state.active_workspace_mut();
        workspace.docs_mut().push(MobileDocRecord {
            id: "database-page".into(),
            title: String::new(),
            body_preview: if mixed_page {
                "River".into()
            } else {
                String::new()
            },
            tags: Vec::new(),
            updated_date_ms: Some(1),
            updated_at_ms: 1,
            is_favorite: false,
            trashed: false,
            journal_date: None,
            primary_mode: DocMode::Page,
            clock: 1,
            outgoing_edges: Vec::new(),
            blocks: if mixed_page {
                vec![MobileDocBlock::Paragraph {
                    id: "river".into(),
                    text: "River".into(),
                }]
            } else {
                Vec::new()
            },
        });
        workspace.set_doc_crdt_update("database-page", page.encode_update_v1().unwrap());
        state.route = MobileRoute::Page("database-page".into());
        state
    }

    fn named<'a>(tree: &'a AccessibilityTree, name: &str) -> &'a affine_client::AccessibilityNode {
        tree.nodes
            .values()
            .find(|node| node.name == name)
            .unwrap_or_else(|| panic!("missing {name}"))
    }

    fn record_count(host: &Host) -> usize {
        use blocksuite_playground_doc::read::BlockContent;
        host.update(|view, cx| {
            let editor = view.page_editor().unwrap().read(cx);
            let db = editor.page_snapshot().unwrap().block("database").unwrap();
            let BlockContent::Database(data) = &db.content else {
                panic!("database block");
            };
            data.rows.len()
        })
    }

    #[test]
    fn live_database_page_accessibility_publishes_visible_controls_and_text() {
        use affine_client::AccessibilityRole;
        for mixed_page in [false, true] {
            let host = Host::from_state(database_state(mixed_page, 2));
            let tree = host.tree();
            assert!(validate_accessibility_tree(&tree).is_empty());
            assert!(!tree.nodes.contains_key("mobile.page.block.body"));
            assert_eq!(
                tree.nodes.contains_key("mobile.page.block.river"),
                mixed_page
            );
            let tab = named(&tree, "Table View");
            let first = named(&tree, "GApple");
            let second = named(&tree, "SQL");
            let add = named(&tree, "New Record");
            let database = named(&tree, "Database");
            assert_eq!(tab.role, AccessibilityRole::Tab);
            assert!(tab.state.selected);
            assert_eq!(first.role, AccessibilityRole::Document);
            assert_eq!(add.role, AccessibilityRole::Button);
            assert!(!add.state.disabled);
            assert!(tab.bounds.y < first.bounds.y);
            assert!(first.bounds.y < second.bounds.y);
            assert!(second.bounds.y < add.bounds.y);
            for node in [tab, first, second, add] {
                assert!(node.bounds.width > 0.0 && node.bounds.height > 0.0);
                assert!(database.children.contains(&node.id));
                assert!(node.bounds.x + node.bounds.width <= 390.0);
                assert!(node.bounds.y + node.bounds.height <= named(&tree, "Home").bounds.y);
            }
            assert!(tree.nodes.values().all(|node| node.name != "Detail"));

            host.update(|view, cx| {
                let editor = view.page_editor().unwrap().clone();
                editor.update(cx, |view, cx| view.scroll_database_x("database", 370.0, cx));
            });
            host.pump();
            let scrolled = host.tree();
            assert_eq!(named(&scrolled, "Table View").id, tab.id);
            assert_eq!(named(&scrolled, "New Record").id, add.id);
            assert!(named(&scrolled, "Detail").bounds.width > 0.0);
            assert!(!scrolled.nodes.contains_key(&first.id));
        }
    }

    #[test]
    fn live_database_page_accessibility_adds_once_undoes_and_rejects_stale_controls() {
        let host = Host::from_state(database_state(false, 2));
        let add = named(&host.tree(), "New Record").id.clone();
        host.update_window(|view, window, cx| {
            view.published_a11y_tree
                .nodes
                .get_mut(&add)
                .unwrap()
                .state
                .disabled = true;
            assert_eq!(
                view.activate_editor_a11y_control(&add, window, cx),
                Some(false)
            );
            view.published_a11y_tree
                .nodes
                .get_mut(&add)
                .unwrap()
                .state
                .disabled = false;
            assert_eq!(
                view.activate_editor_a11y_control(&add, window, cx),
                Some(true)
            );
            assert!(
                view.page_editor()
                    .unwrap()
                    .read(cx)
                    .wants_software_keyboard()
            );
            assert_eq!(
                view.activate_editor_a11y_control(&add, window, cx),
                Some(false)
            );
        });
        host.pump();
        assert_eq!(record_count(&host), 3);

        host.update_window(|view, window, cx| {
            let editor = view.page_editor().unwrap().clone();
            editor
                .update(cx, |view, cx| view.history(false, window, cx))
                .unwrap();
        });
        host.pump();
        assert_eq!(record_count(&host), 2);
        host.update_window(|view, window, cx| {
            assert!(view.state.toggle_page_readonly());
            assert_eq!(
                view.activate_editor_a11y_control(&add, window, cx),
                Some(false)
            );
            cx.notify();
        });
        host.pump();
        assert_eq!(record_count(&host), 2);
        assert!(!host.tree().nodes.contains_key(&add));
        assert_eq!(named(&host.tree(), "GApple").name, "GApple");
        host.update(|view, cx| {
            assert!(view.state.toggle_page_readonly());
            cx.notify();
        });
        host.pump();
        let reopened_add = named(&host.tree(), "New Record").id.clone();
        host.update_window(|view, window, cx| {
            view.state.switch_tab(crate::MobileTab::Home, 0.0);
            assert_eq!(
                view.activate_editor_a11y_control(&reopened_add, window, cx),
                Some(false)
            );
            cx.notify();
        });
        host.pump();
        assert!(!host.tree().nodes.contains_key(&reopened_add));
        host.update(|view, cx| {
            let next = view
                .state
                .active_workspace()
                .docs()
                .iter()
                .find(|doc| doc.id != "database-page" && !doc.trashed)
                .unwrap()
                .id
                .clone();
            view.state.open_document(&next, 0.0);
            assert_eq!(view.state.page_doc_id(), Some(next.as_str()));
            cx.notify();
        });
        host.pump();
        host.update_window(|view, window, cx| {
            assert_eq!(
                view.activate_editor_a11y_control(&reopened_add, window, cx),
                Some(false)
            );
        });
    }

    #[test]
    fn live_database_page_accessibility_rejects_old_table_action_before_board_repaint() {
        let host = Host::from_state(database_state(false, 2));
        host.update(|view, cx| {
            let editor = view.page_editor().unwrap().clone();
            editor.update(cx, |view, cx| {
                view.edit_page(cx, |page| {
                    page.add_database_view(
                        "database",
                        serde_json::json!({"id": "board", "name": "Board", "mode": "kanban"}),
                        2,
                    )
                })
                .unwrap();
            });
        });
        host.pump();
        let tree = host.tree();
        let add = named(&tree, "New Record").id.clone();
        let board = named(&tree, "Board").id.clone();
        let revisions = || {
            host.update(|view, cx| {
                let editor = view.page_editor().unwrap().read(cx);
                (editor.doc_rev(), editor.local_commits())
            })
        };
        let before = revisions();
        let accepted = host.update_window(|view, window, cx| {
            assert_eq!(
                view.activate_editor_a11y_control(&board, window, cx),
                Some(true)
            );
            view.activate_editor_a11y_control(&add, window, cx)
        });
        assert_eq!(
            (accepted, record_count(&host), revisions()),
            (Some(false), 2, before)
        );
        host.pump();
        let tree = host.tree();
        assert!(named(&tree, "Board").state.selected);
        assert!(!tree.nodes.contains_key(&add));
    }

    #[test]
    fn live_database_page_accessibility_adds_one_dated_row_and_rejects_stale_calendar_actions() {
        use blocksuite_playground_doc::{
            read::BlockContent,
            schema::{BlockSpec, DatabaseColumnSpec, ParagraphType},
        };
        use playground::database::DatabaseHitKind;
        use serde_json::json;

        const DAY_MS: i64 = 86_400_000;
        const FIRST_DAY: i64 = 20_802;
        let host = Host::from_state(database_state(false, 2));
        let table_add = named(&host.tree(), "New Record").id.clone();
        host.update(|view, cx| {
            view.page_editor()
                .unwrap()
                .clone()
                .update(cx, |editor, cx| {
                    editor.set_calendar_clock(Some(Rc::new(|| (FIRST_DAY * DAY_MS, 0))));
                    editor.set_calendar_offset_at(|_| 0, cx);
                    editor
                        .edit_page(cx, |page| {
                            page.add_database_column(
                                "database",
                                None,
                                DatabaseColumnSpec {
                                    id: "date".into(),
                                    column_type: "date".into(),
                                    name: "Date".into(),
                                    data: json!({}),
                                },
                                None,
                                10,
                            )?;
                            page.add_database_view(
                                "database",
                                json!({
                                    "id": "calendar.view", "name": "Calendar", "mode": "calendar",
                                    "date": {"startColumnId": "date"}
                                }),
                                10,
                            )?;
                            for index in 0..32 {
                                page.add_block(
                                    format!("tail-{index}"),
                                    BlockSpec::Paragraph {
                                        paragraph_type: ParagraphType::Text,
                                        text: format!("Line {index}"),
                                    },
                                    Some("note"),
                                    None,
                                    10,
                                )?;
                            }
                            Ok(())
                        })
                        .unwrap();
                });
        });
        host.pump();
        let table = named(&host.tree(), "Table View").id.clone();
        let calendar = named(&host.tree(), "Calendar").id.clone();
        host.update_window(|view, window, cx| {
            assert_eq!(
                view.activate_editor_a11y_control(&calendar, window, cx),
                Some(true)
            );
        });
        host.pump();
        let first_add = named(&host.tree(), "New row").id.clone();
        for next_month in [true, false] {
            let previous_add = named(&host.tree(), "New row").id.clone();
            host.update_window(|view, window, cx| {
                view.page_editor()
                    .unwrap()
                    .clone()
                    .update(cx, |editor, cx| {
                        let hit = editor
                            .database_hits("database")
                            .iter()
                            .find(|hit| {
                                if next_month {
                                    matches!(hit.kind, DatabaseHitKind::CalendarNextMonth)
                                } else {
                                    matches!(hit.kind, DatabaseHitKind::CalendarToday)
                                }
                            })
                            .unwrap()
                            .rect;
                        assert!(editor.click_database_point(
                            "database",
                            hit.x + hit.w / 2.0,
                            hit.y + hit.h / 2.0,
                            Some(window),
                            cx
                        ));
                    });
                assert_eq!(
                    view.perform_platform_a11y_action(
                        &previous_add,
                        crate::MobileA11yAction::Activate,
                        window,
                        cx
                    ),
                    Some(false)
                );
            });
            host.pump();
            assert!(!host.tree().nodes.contains_key(&previous_add));
            assert_eq!(record_count(&host), 2);
        }
        assert_eq!(named(&host.tree(), "New row").id, first_add);
        let selected_day = FIRST_DAY + 1;
        host.update_window(|view, window, cx| {
            view.page_editor().unwrap().clone().update(cx, |editor, cx| {
                let hit = editor.database_hits("database").iter().find(|hit| {
                    matches!(hit.kind, DatabaseHitKind::CalendarSelectDay { day_index } if day_index == selected_day)
                }).unwrap().rect;
                assert!(editor.click_database_point(
                    "database", hit.x + hit.w / 2.0, hit.y + hit.h / 2.0, Some(window), cx
                ));
            });
            assert_eq!(view.activate_editor_a11y_control(&first_add, window, cx), Some(false));
        });
        assert_eq!(record_count(&host), 2);
        host.pump();
        let add = named(&host.tree(), "New row").id.clone();
        assert_ne!(first_add, add);
        host.update_window(|view, window, cx| {
            assert!(view.state.toggle_page_readonly());
            assert_eq!(
                view.activate_editor_a11y_control(&add, window, cx),
                Some(false)
            );
            assert!(view.state.toggle_page_readonly());
            assert_eq!(
                view.activate_editor_a11y_control(&add, window, cx),
                Some(true)
            );
            assert_eq!(
                view.activate_editor_a11y_control(&add, window, cx),
                Some(false)
            );
            let editor = view.page_editor().unwrap().read(cx);
            let sheet = editor.database_record_sheet().unwrap();
            let snapshot = editor.page_snapshot().unwrap();
            let BlockContent::Database(data) = &snapshot.block("database").unwrap().content else {
                panic!("Calendar database");
            };
            assert_eq!(data.rows.len(), 3);
            assert_eq!(
                data.cell(&sheet.row_id, "date")
                    .and_then(|value| value.as_i64()),
                Some(selected_day * DAY_MS),
            );
        });
        host.update_window(|view, window, cx| {
            view.page_editor()
                .unwrap()
                .clone()
                .update(cx, |editor, cx| {
                    assert!(editor.close_database_record_sheet(cx));
                    editor.history(false, window, cx).unwrap();
                });
        });
        host.pump();
        assert_eq!(record_count(&host), 2);

        host.update_window(|view, window, cx| {
            assert_eq!(
                view.activate_editor_a11y_control(&table, window, cx),
                Some(true)
            );
            assert_eq!(
                view.activate_editor_a11y_control(&add, window, cx),
                Some(false)
            );
        });
        host.pump();
        assert_eq!(named(&host.tree(), "New Record").id, table_add);
        host.update_window(|view, window, cx| {
            assert_eq!(
                view.activate_editor_a11y_control(&calendar, window, cx),
                Some(true)
            );
        });
        host.pump();
        let stale_tree = host.tree();
        let add = named(&stale_tree, "New row").id.clone();
        host.headless
            .dispatch_input(ui::PlatformInput::Scroll(ui::ScrollEvent {
                position: point(px(195.0), px(400.0)),
                delta: ui::ScrollDelta::Pixels(point(px(0.0), px(-20_000.0))),
                modifiers: ui::Modifiers::default(),
                touch_phase: ui::TouchPhase::Moved,
                source: ui::ScrollSource::Pointer,
            }));
        host.pump();
        assert!(!host.tree().nodes.contains_key(&add));
        host.update_window(|view, window, cx| {
            view.published_a11y_tree = stale_tree;
            assert_eq!(
                view.activate_editor_a11y_control(&add, window, cx),
                Some(false)
            );
        });
        assert_eq!(record_count(&host), 2);
    }

    #[test]
    fn live_database_page_accessibility_rejects_failed_inserts_and_pointer_consumes_the_hit() {
        use blocksuite_playground_doc::{
            schema::{DatabaseCellSpec, DatabaseColumnSpec},
            session::PageDocSession,
        };
        use serde_json::json;

        let mut state = database_state(false, 0);
        let workspace = state.active_workspace_mut();
        let mut page = PageDocSession::new("database-page", 22).unwrap();
        page.apply_remote_update_v1(workspace.doc_crdt_updates().get("database-page").unwrap())
            .unwrap();
        page.add_database_column(
            "database",
            None,
            DatabaseColumnSpec {
                id: "date".into(),
                column_type: "date".into(),
                name: "Date".into(),
                data: json!({}),
            },
            None,
            10,
        )
        .unwrap();
        page.add_database_view(
            "database",
            json!({
                "id": "calendar.view", "name": "Calendar", "mode": "calendar",
                "date": {"startColumnId": "date"},
            }),
            11,
        )
        .unwrap();
        page.set_block_prop(
            "database",
            "prop:cells",
            DatabaseCellSpec::Bool(false).into_session_value(),
            12,
        )
        .unwrap();
        workspace.set_doc_crdt_update("database-page", page.encode_update_v1().unwrap());
        let host = Host::from_state(state);
        let calendar = named(&host.tree(), "Calendar").id.clone();
        for (name, tab) in [("New Record", None), ("New row", Some(&calendar))] {
            if let Some(tab) = tab {
                host.update_window(|view, window, cx| {
                    assert_eq!(
                        view.perform_platform_a11y_action(
                            tab,
                            crate::MobileA11yAction::Activate,
                            window,
                            cx
                        ),
                        Some(true),
                    );
                });
                host.pump();
            }
            let tree = host.tree();
            let add = named(&tree, name);
            assert!(!add.state.disabled);
            host.update_window(|view, window, cx| {
                let editor = view.page_editor().unwrap().clone();
                let before = editor.read(cx).local_commits();
                let painted = super::painted_page(
                    Some(&editor),
                    "database-page",
                    &view.a11y_bounds,
                    window,
                    cx,
                )
                .unwrap();
                let (layout, origin) = painted.layout_and_origin().unwrap();
                let block = layout.block("database").unwrap();
                let bounds = &add.bounds;
                let x = bounds.x + bounds.width / 2.0 - origin.0 - block.x;
                let y = bounds.y + bounds.height / 2.0 - origin.1 - block.y;
                assert_eq!(
                    view.perform_platform_a11y_action(
                        &add.id,
                        crate::MobileA11yAction::Activate,
                        window,
                        cx
                    ),
                    Some(false),
                );
                editor.update(cx, |editor, cx| {
                    assert!(
                        editor.click_database_point("database", x, y, Some(window), cx),
                        "{name} must consume clicks within its visible bounds"
                    );
                    assert_eq!(editor.local_commits(), before);
                    assert!(editor.database_focused_cell("database").is_none());
                    assert!(editor.database_record_sheet().is_none());
                });
            });
            assert_eq!(record_count(&host), 0);
        }
    }

    #[test]
    fn live_database_page_accessibility_hides_controls_under_editor_overlays() {
        use blocksuite_playground_doc::schema::BlockSpec;
        use playground::{
            database::ActiveToolbarPanel,
            overlays::{OverlayEvent, PdfViewerEvent},
        };

        let host = Host::from_state(database_state(false, 2));
        host.update(|view, cx| {
            let editor = view.page_editor().unwrap().clone();
            editor.update(cx, |view, cx| {
                view.edit_page(cx, |page| {
                    page.add_block(
                        "pdf",
                        BlockSpec::Attachment {
                            name: "Sample.pdf".into(),
                            size: 1,
                            mime_type: "application/pdf".into(),
                            source_id: "pdf-bytes".into(),
                            caption: String::new(),
                            embed: false,
                        },
                        Some("note"),
                        None,
                        2,
                    )?;
                    page.add_block(
                        "image",
                        BlockSpec::Image {
                            source_id: "image-bytes".into(),
                            caption: String::new(),
                            width: 24.0,
                            height: 24.0,
                            xywh: None,
                        },
                        Some("note"),
                        None,
                        2,
                    )
                })
                .unwrap();
            });
        });
        host.pump();

        #[derive(Clone, Copy, Debug)]
        enum Cover {
            Record,
            Filter,
            Pdf,
            Lightbox,
        }

        for cover in [Cover::Record, Cover::Filter, Cover::Pdf, Cover::Lightbox] {
            let add = named(&host.tree(), "New Record").id.clone();
            host.update_window(|view, window, cx| {
                let editor = view.page_editor().unwrap().clone();
                editor.update(cx, |view, cx| match cover {
                    Cover::Record => view.open_database_record_sheet("database", "row-0", cx),
                    Cover::Filter => view.update_database_authoring(
                        "database",
                        |state| state.toolbar_panel = Some(ActiveToolbarPanel::Filter),
                        cx,
                    ),
                    Cover::Pdf => {
                        view.dispatch_overlay(
                            OverlayEvent::PdfViewer(PdfViewerEvent::Open {
                                block_id: "pdf".into(),
                            }),
                            window,
                            cx,
                        );
                    }
                    Cover::Lightbox => {
                        view.dispatch_overlay(
                            OverlayEvent::OpenImageLightbox("image".into()),
                            window,
                            cx,
                        );
                    }
                });
                assert_eq!(
                    view.activate_editor_a11y_control(&add, window, cx),
                    Some(false),
                    "{cover:?} must block the previously published action"
                );
            });
            host.pump();
            let tree = host.tree();
            assert!(validate_accessibility_tree(&tree).is_empty());
            assert!(!tree.nodes.contains_key(&add), "{cover:?} is open");
            assert_eq!(record_count(&host), 2);

            host.update_window(|view, window, cx| {
                let editor = view.page_editor().unwrap().clone();
                editor.update(cx, |view, cx| match cover {
                    Cover::Record => {
                        assert!(view.close_database_record_sheet(cx));
                    }
                    Cover::Filter => view.update_database_authoring(
                        "database",
                        |state| state.toolbar_panel = None,
                        cx,
                    ),
                    Cover::Pdf => {
                        view.dispatch_overlay(
                            OverlayEvent::PdfViewer(PdfViewerEvent::Close),
                            window,
                            cx,
                        );
                    }
                    Cover::Lightbox => {
                        view.dispatch_overlay(OverlayEvent::CloseImageLightbox, window, cx);
                    }
                });
            });
            host.platform.advance_clock(Duration::from_millis(200));
            host.pump();
            assert!(host.tree().nodes.contains_key(&add), "{cover:?} is closed");
        }
        let add = named(&host.tree(), "New Record").id.clone();
        host.update_window(|view, window, cx| {
            assert_eq!(
                view.activate_editor_a11y_control(&add, window, cx),
                Some(true)
            );
        });
        assert_eq!(record_count(&host), 3);
    }

    #[test]
    fn live_database_page_accessibility_commits_scalar_draft_before_adding_a_record() {
        use blocksuite_playground_doc::read::{BlockContent, DatabaseCellValue};
        use playground::database::DatabaseAuthoringHitKind;
        use ui::EntityInputHandler;

        let host = Host::from_state(database_state(false, 2));
        host.update(|view, cx| {
            let editor = view.page_editor().unwrap().clone();
            editor.update(cx, |view, cx| {
                view.edit_page(cx, |page| {
                    page.change_database_column_type("database", "notes", "number", 2)
                })
                .unwrap();
            });
        });
        host.pump();

        let notes = || {
            host.update(|view, cx| {
                let editor = view.page_editor().unwrap().read(cx);
                let block = editor.page_snapshot().unwrap().block("database").unwrap();
                let BlockContent::Database(data) = &block.content else {
                    panic!("database block");
                };
                data.cells
                    .get(&("row-0".into(), "notes".into()))
                    .and_then(DatabaseCellValue::as_f64)
            })
        };
        host.update_window(|view, window, cx| {
            let editor = view.page_editor().unwrap().clone();
            editor.update(cx, |view, cx| {
                let rect = view
                    .database_authoring_hits("database")
                    .iter()
                    .find(|hit| matches!(&hit.kind, DatabaseAuthoringHitKind::EditCell { row_id, column_id, .. } if row_id == "row-0" && column_id == "notes"))
                    .unwrap()
                    .rect;
                assert!(view.click_database_point("database", rect.x + 16.0, rect.y + 10.0, Some(window), cx));
                view.replace_text_in_range(None, "42", window, cx);
            });
        });
        host.pump();
        assert_eq!(notes(), None, "the scalar draft has not been committed yet");
        let add = named(&host.tree(), "New Record").id.clone();
        host.update_window(|view, window, cx| {
            assert_eq!(
                view.activate_editor_a11y_control(&add, window, cx),
                Some(true)
            );
        });
        assert_eq!(notes(), Some(42.0));
        assert_eq!(record_count(&host), 3);

        host.update_window(|view, window, cx| {
            let editor = view.page_editor().unwrap().clone();
            editor
                .update(cx, |view, cx| view.history(false, window, cx))
                .unwrap();
        });
        assert_eq!(record_count(&host), 2);
        assert_eq!(notes(), Some(42.0), "undo removes the new row only");
    }

    #[test]
    fn live_database_page_accessibility_windows_a_large_table_and_updates_visible_row_text() {
        let host = Host::from_state(database_state(false, 512));
        let tree = host.tree();
        let first = named(&tree, "GApple").id.clone();
        assert!(tree.nodes.len() < 100);
        assert!(tree.nodes.values().all(|node| node.name != "New Record"));
        host.update(|view, cx| {
            let editor = view.page_editor().unwrap().clone();
            editor.update(cx, |view, cx| {
                view.edit_page(cx, |page| {
                    page.set_database_row_title("database", "row-0", "Renamed", 2)
                })
                .unwrap();
            });
        });
        host.pump();
        let renamed = host.tree();
        assert_eq!(named(&renamed, "Renamed").id, first);
        assert!(renamed.nodes.values().all(|node| node.name != "GApple"));
        for filtered in [true, false] {
            let old_tree = host.tree();
            host.update(|view, cx| {
                let editor = view.page_editor().unwrap().clone();
                editor.update(cx, |view, cx| {
                    view.edit_page(cx, move |page| {
                        let rule = filtered.then(|| {
                            serde_json::json!({
                                "type": "filter",
                                "function": "contains",
                                "left": {"type": "ref", "name": "title"},
                                "args": [{"type": "constant", "value": "SQL"}]
                            })
                        });
                        page.set_database_view_filter("database", "table-view", rule, 3)
                    })
                    .unwrap();
                });
            });
            host.pump();
            let tree = host.remeasure_tree(old_tree);
            assert_eq!(tree.nodes.contains_key(&first), !filtered);
            assert_eq!(named(&tree, "SQL").name, "SQL");
            assert!(validate_accessibility_tree(&tree).is_empty());
        }

        host.update(|view, cx| {
            assert!(view.perform_a11y_action(&first, crate::MobileA11yAction::Focus, cx));
        });
        host.pump();
        let before_scroll = host.tree();
        assert!(before_scroll.nodes[&first].focused);
        host.headless
            .dispatch_input(ui::PlatformInput::Scroll(ui::ScrollEvent {
                position: point(px(195.0), px(400.0)),
                delta: ui::ScrollDelta::Pixels(point(px(0.0), px(-20_000.0))),
                modifiers: ui::Modifiers::default(),
                touch_phase: ui::TouchPhase::Moved,
                source: ui::ScrollSource::Pointer,
            }));
        host.pump();
        let bottom = host.remeasure_tree(before_scroll);
        assert!(validate_accessibility_tree(&bottom).is_empty());
        assert!(bottom.nodes.len() < 100);
        assert!(!bottom.nodes.contains_key(&first));
        assert!(
            bottom
                .nodes
                .values()
                .all(|node| !node.id.starts_with(crate::a11y::DATABASE_PREFIX) || !node.focused)
        );
        let add = named(&bottom, "New Record").id.clone();
        host.update_window(|view, window, cx| {
            assert_eq!(
                view.activate_editor_a11y_control(&add, window, cx),
                Some(true)
            );
        });
        assert_eq!(record_count(&host), 513);
    }

    fn block_index(id: &str) -> usize {
        id.strip_prefix("mobile.page.block.p")
            .and_then(|n| n.parse().ok())
            .unwrap_or(usize::MAX)
    }

    /// The block nodes are the painted blocks only, in reading order between the title and
    /// `Back`, and every painted block has a node with height.
    fn assert_painted_blocks(tree: &AccessibilityTree, around: usize) {
        assert!(validate_accessibility_tree(tree).is_empty());
        let ids = main_block_ids(tree);
        let node_ids: Vec<&String> = tree
            .nodes
            .keys()
            .filter(|id| id.starts_with(BLOCK))
            .collect();
        assert_eq!(ids.len(), node_ids.len());
        assert!((3..40).contains(&ids.len()), "{} painted blocks", ids.len());
        assert!(
            ids.windows(2)
                .all(|w| block_index(&w[0]) < block_index(&w[1]))
        );
        assert!(ids.iter().any(|id| block_index(id) == around), "{ids:?}");
        let children = &tree.nodes["app.main"].children;
        let title = children.iter().position(|id| id == "mobile.page.title");
        assert_eq!(
            children
                .get(title.map_or(usize::MAX, |at| at + 1))
                .map(String::as_str),
            Some(crate::views::page_doc_info_row::PAGE_INFO_ROW_ID)
        );
        assert_eq!(
            children.get(title.map_or(usize::MAX, |at| at + 2)),
            ids.first()
        );
        assert_eq!(
            children.last().map(String::as_str),
            Some("mobile.page.back_btn")
        );
        for id in &ids {
            assert!(tree.nodes[id].bounds.height > 0.0, "{id}");
        }
    }

    #[test]
    fn live_page_editor_publishes_painted_blocks_while_scrolling_and_keeps_focus() {
        let host = Host::open(1_000, DocMode::Page);
        // The frame leaves the blocks to the editor that paints them.
        let deferred = host.update(|view, cx| {
            let (width, height) = view.last_viewport;
            let safe = view.last_safe_area;
            view.sync_a11y_tree(width, height, safe);
            cx.notify();
            view.published_a11y_tree().clone()
        });
        assert!(main_block_ids(&deferred).is_empty());
        assert!(!deferred.nodes.keys().any(|id| id.starts_with(BLOCK)));
        host.pump();
        assert_painted_blocks(&host.tree(), 0);

        host.update(|view, cx| {
            let editor = view.page_editor().cloned().expect("live editor");
            assert!(editor.update(cx, |editor, cx| editor.scroll_to_block("p500", cx)));
            cx.notify();
        });
        host.pump();
        let scrolled = host.tree();
        assert_painted_blocks(&scrolled, 500);
        assert!(!scrolled.nodes.contains_key("mobile.page.block.p0"));

        host.update(|view, cx| {
            view.state.focused_a11y_id = Some("mobile.page.block.p3".into());
            cx.notify();
        });
        host.pump();
        let focused = host.tree();
        assert!(validate_accessibility_tree(&focused).is_empty());
        let kept = &focused.nodes["mobile.page.block.p3"];
        assert!(kept.focused);
        assert_eq!(kept.bounds, affine_client::AccessibilityBounds::default());
        assert!(!focused.nodes["app.main"].focused);
        let ids = main_block_ids(&focused);
        assert_eq!(
            ids.first().map(String::as_str),
            Some("mobile.page.block.p3")
        );
        assert!(ids.iter().any(|id| block_index(id) == 500));
    }

    #[test]
    fn edgeless_and_empty_pages_keep_the_frame_estimates() {
        let host = Host::open(1_000, DocMode::Edgeless);
        let tree = host.tree();
        let expected = host.update(|view, _| {
            let (width, height) = view.last_viewport;
            let safe = view.last_safe_area;
            build_accessibility_tree_with_layout(&mut view.state, width, height, safe)
        });
        assert!(validate_accessibility_tree(&tree).is_empty());
        assert_eq!(main_block_ids(&tree), main_block_ids(&expected));
        for id in main_block_ids(&tree) {
            assert_eq!(tree.nodes[&id].bounds, expected.nodes[&id].bounds, "{id}");
        }
        assert!(tree.nodes.contains_key("mobile.page.block.p0"));
        assert!(!tree.nodes.contains_key("mobile.page.block.p500"));

        let empty = Host::open(0, DocMode::Page).tree();
        assert!(validate_accessibility_tree(&empty).is_empty());
        assert_eq!(main_block_ids(&empty), ["mobile.page.block.body"]);
        assert!(empty.nodes["mobile.page.block.body"].bounds.height > 0.0);
    }
}
