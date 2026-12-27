//! Header and workbench key-down routing for `DesktopShellView`.

use ui::{Context, Window};
use ui_kit::DismissStack;

use super::DesktopShellView;

impl DesktopShellView {
    pub(super) fn capture_header_key(
        &mut self,
        event: &ui::KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = event.keystroke.key.as_str();
        if self.cloud.dialog.is_some() {
            return;
        }
        // The dismiss stack closes the top modal or menu layer. Only a composition in the Quick
        // Search input, which these keys edit, takes `Escape` before it.
        if key == "escape"
            && !self.search_input.composing()
            && DismissStack::has_active_layer(window, cx)
        {
            return;
        }
        if self.header_overlay.is_some() {
            self.capture_header_overlay_key(event, window, cx);
        } else if self.title_edit.is_some() {
            if matches!(key, "escape" | "enter") && !self.title_is_composing(cx) {
                self.finish_title_edit(key == "enter", cx);
                window.focus(&self.focus_handle, cx);
                window.prevent_default();
                cx.stop_propagation();
            }
        } else if self.state.peek_view.is_open() && self.state.peek_view.info_open {
            self.capture_peek_info_key(event, window, cx);
        } else {
            if key == "escape"
                && self.cloud.notifications.visible
                && !DismissStack::has_blocking_modal(window, cx)
                && self.page_header_overlay.is_none()
            {
                let inbox = &mut self.cloud.notifications;
                if !std::mem::take(&mut inbox.menu_open) {
                    inbox.close();
                }
                window.prevent_default();
                cx.stop_propagation();
                cx.notify();
                return;
            }
            self.capture_modal_key(event, window, cx);
        }
    }

    pub(super) fn workbench_key(
        &mut self,
        event: &ui::KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if DismissStack::has_blocking_modal(window, cx) || self.cloud.notifications.visible {
            return;
        }
        if self.header_overlay.is_some() {
            if event.keystroke.key == "escape" {
                self.close_header_overlay(window, cx);
                window.prevent_default();
                cx.stop_propagation();
            }
        } else if self.title_edit.is_none()
            && !(self.state.peek_view.is_open() && self.state.peek_view.info_open)
        {
            self.handle_key_down(event, window, cx);
        }
    }

    /// Synchronize mounted editors and create a document in `mode`, respecting active overlays.
    pub fn create_new_doc_in_mode(
        &mut self,
        mode: affine_store::directory::DocMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_workspace_readonly()
            || self.has_open_shell_overlay()
            || DismissStack::has_blocking_modal(window, cx)
            || crate::views_extra::has_active_trash_confirm(self, cx)
            || crate::views_extra::has_active_explorer_modal(self, cx)
            || self.title_edit.is_some()
            || self.page_header_overlay.is_some()
            || self.editor_host.edgeless_capture_stage().is_some()
            || self
                .editor_host
                .presentation_stage(&self.state, window, cx)
                .is_some()
        {
            return;
        }
        self.sync_editors(cx);
        if !self.state.create_new_doc(mode).is_empty() {
            cx.notify();
        }
    }

    /// Synchronize mounted editors and create a document in the workspace default mode.
    pub fn create_new_doc(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.create_new_doc_in_mode(
            crate::settings_modal::new_doc_default_mode(&self.state),
            window,
            cx,
        );
    }
}

#[cfg(test)]
mod tests {
    use ui::{point, px};

    use crate::workbench::interaction_tests::Workbench;

    #[test]
    fn cloud_readonly_and_write_fenced_workspaces_create_no_doc_from_any_entry() {
        use std::sync::{Arc, Mutex};

        use affine_client::{AccountAccess, remote::RemoteWorkspace};
        use affine_store::{AccountScope, directory::DocMode};
        use ui_tokens::ThemeMode;

        use crate::{
            DesktopAppState, WorkspaceKind,
            cloud::CloudBinding,
            doc_store::{PendingUpdates, SessionWriter},
            quick_search::QuickCommandId,
            workbench::StoredWorkspaces,
        };

        const TIME: i64 = 1_796_385_600_000;
        const REMOTE: &str = "remote-ws";
        // (read-only server role, write fence)
        for (read_only, fenced) in [(true, false), (false, true)] {
            let label = format!("read_only={read_only} fenced={fenced}");
            let (mut state, mut sessions) = DesktopAppState::open_local(
                &StoredWorkspaces::new(),
                ThemeMode::Light,
                "2026-12-08",
                TIME,
            )
            .expect("open workspace");
            // The new workspace has a journal of its first day: move today one day on.
            state.today_date = "2026-12-09".into();
            let workspace = state.store.active_workspace().id.clone();
            let index = sessions
                .iter()
                .position(|(id, _)| id == &workspace)
                .expect("active session");
            let session = Arc::new(Mutex::new(sessions.swap_remove(index).1));
            let editor_updates = PendingUpdates::default();
            state.store.bind_writer(SessionWriter::new(
                &workspace,
                session.clone(),
                editor_updates.clone(),
                TIME,
            ));
            state.store.workspaces[state.store.active_workspace_idx].kind = WorkspaceKind::Cloud;
            let scope = AccountScope {
                origin: "https://example.com".parse().expect("origin"),
                user_id: "reader".into(),
            };
            let app = Workbench::with_state(state, 1280, 800);
            let set_readonly = |readonly: bool| {
                app.shell(|view, _, _| {
                    if let Some(account) = view.cloud.accounts.get_mut(&scope) {
                        account.workspaces[0].read_only = readonly && read_only;
                    }
                    view.cloud.set_workspace_write_fenced(
                        scope.clone(),
                        REMOTE.into(),
                        readonly && fenced,
                    );
                    assert_eq!(view.is_workspace_readonly(), readonly);
                    assert!(!view.state.store.is_readonly_sqlite());
                })
            };
            let primary = app.shell(|view, _, cx| {
                view.cloud.active_scope = Some(scope.clone());
                view.cloud
                    .access
                    .insert(scope.clone(), AccountAccess::Active);
                view.cloud
                    .accounts
                    .entry(scope.clone())
                    .or_default()
                    .workspaces
                    .push(RemoteWorkspace {
                        id: REMOTE.into(),
                        name: "Team Cloud".into(),
                        read_only,
                    });
                view.cloud.binding = Some(CloudBinding {
                    scope: scope.clone(),
                    remote_id: REMOTE.into(),
                    shell_id: workspace.clone(),
                    session: session.clone(),
                    editor_updates: editor_updates.clone(),
                    doc_id: None,
                    collaborators: Vec::new(),
                    #[cfg(target_arch = "wasm32")]
                    web_root_revision: None,
                    #[cfg(target_arch = "wasm32")]
                    web_doc_revisions: Default::default(),
                });
                cx.notify();
                if cx.platform_info().is_mac() {
                    "cmd-n"
                } else {
                    "ctrl-n"
                }
            });
            set_readonly(true);
            let _ = session.lock().expect("lock").drain_persist_updates();
            let snapshot = || {
                app.shell(|view, _, _| {
                    (
                        view.state.store.visible_docs().len(),
                        view.state.split.active().active_route().clone(),
                        view.state
                            .journal_doc_id(&view.state.today_date)
                            .map(str::to_owned),
                    )
                })
            };
            let before = snapshot();
            assert_eq!(before.2, None, "{label}: no journal of today yet");
            app.key(primary);
            app.shell(|view, window, cx| {
                for mode in [DocMode::Page, DocMode::Edgeless] {
                    view.create_new_doc_in_mode(mode, window, cx);
                }
                for command in [
                    QuickCommandId::NewPage,
                    QuickCommandId::NewEdgeless,
                    QuickCommandId::OpenTodayJournal,
                ] {
                    view.run_search_command(command, window, cx);
                }
            });
            assert_eq!(snapshot(), before, "{label}");
            assert!(
                session
                    .lock()
                    .expect("lock")
                    .drain_persist_updates()
                    .is_empty(),
                "{label}: zero writes"
            );

            // The journal of today that a writable workspace made still opens read-only.
            set_readonly(false);
            let journal = app.shell(|view, window, cx| {
                view.run_search_command(QuickCommandId::OpenTodayJournal, window, cx);
                view.state.navigate_active_pane(before.1.clone());
                view.state
                    .journal_doc_id(&view.state.today_date)
                    .expect("journal of today")
                    .to_owned()
            });
            set_readonly(true);
            let docs = snapshot().0;
            app.shell(|view, window, cx| {
                view.run_search_command(QuickCommandId::OpenTodayJournal, window, cx);
                assert_eq!(
                    view.state.split.active().active_route().doc_id(),
                    Some(journal.as_str()),
                    "{label}"
                );
                assert_eq!(view.state.store.visible_docs().len(), docs, "{label}");
            });
        }
    }

    #[test]
    fn shell_modal_focus_and_dismiss_stack_change_on_the_first_frame() {
        use ui_kit::DismissStack;

        let app = Workbench::new(1280, 800);

        for search in [true, false] {
            app.focus_paragraph(false);
            let (editor_focus, modal_focus) = app.shell(|view, window, cx| {
                let editor_focus = window.focused(cx).expect("editor focus");
                let modal_focus = if search {
                    view.state.open_quick_search();
                    view.quick_search_focus.clone()
                } else {
                    view.state.open_settings();
                    view.settings_focus.clone()
                };
                cx.notify();
                assert!(view.has_open_shell_overlay());
                assert!(!DismissStack::has_blocking_modal(window, cx));
                (editor_focus, modal_focus)
            });

            app.window.request_frame();
            app.shell(|view, window, cx| {
                assert!(view.workbench_input_blocked(window, cx));
                assert!(DismissStack::has_blocking_modal(window, cx));
                assert!(modal_focus.contains_focused(window, cx));
                assert!(!editor_focus.is_focused(window));

                view.state.quick_search.close();
                view.state.close_modal();
                cx.notify();
                assert!(!view.has_open_shell_overlay());
                assert!(DismissStack::has_blocking_modal(window, cx));
                assert!(view.workbench_input_blocked(window, cx));
            });

            app.window.request_frame();
            app.shell(|view, window, cx| {
                assert!(!view.workbench_input_blocked(window, cx));
                assert!(DismissStack::top_blocking_focus_scope(window, cx).is_none());
                assert!(editor_focus.is_focused(window));
            });
        }
    }

    #[test]
    fn escape_closes_settings_before_the_notifications_menu_and_inbox() {
        let app = Workbench::new(1100, 780);
        app.shell(|view, window, cx| {
            view.cloud.notifications.visible = true;
            view.cloud.notifications.menu_open = true;
            view.open_settings(window, cx);
            assert!(view.state.modal.is_some());
        });
        app.window.request_frame();

        for (settings, visible, menu) in [
            (false, true, true),
            (false, true, false),
            (false, false, false),
        ] {
            app.key("escape");
            app.shell(|view, _, _| {
                assert_eq!(view.state.modal.is_some(), settings);
                assert_eq!(view.cloud.notifications.visible, visible);
                assert_eq!(view.cloud.notifications.menu_open, menu);
            });
        }
    }

    #[test]
    fn escape_closes_sidebar_menus_after_higher_dialogs_and_keeps_the_editor_selection() {
        use crate::sidebar::{Popup, TreeMenu, TreeTarget};

        let app = Workbench::new(1100, 780);
        let selection = |app: &Workbench| {
            app.shell(|view, _, cx| {
                let pane = view.state.split.active().id;
                let editor = view.editor_host.pane_entity(pane).expect("page editor");
                editor.read(cx).document_selection().cloned()
            })
        };
        for (menu, dialog) in [
            ("tree", None),
            ("workspace", None),
            ("tree", Some("settings")),
            ("tree", Some("search")),
        ] {
            app.focus_paragraph(true);
            let selected = selection(&app).filter(|s| !s.empty());
            assert!(selected.is_some(), "{menu} {dialog:?}");
            app.shell(|view, window, cx| {
                if menu == "tree" {
                    let id = view.state.store.visible_docs()[0].id.clone();
                    let target = TreeTarget::Doc {
                        id,
                        folder_id: None,
                        path: None,
                    };
                    let menu = TreeMenu::new(target, point(px(120.0), px(200.0)), &view.state);
                    view.state.sidebar.popup = Some(Popup::Tree(menu));
                } else {
                    view.state.sidebar.workspace_menu_open = true;
                }
                match dialog {
                    Some("settings") => view.open_settings(window, cx),
                    Some(_) => view.open_search(window, cx),
                    None => {}
                }
                cx.notify();
            });
            app.window.request_frame();
            let menu_open = |app: &Workbench| {
                app.shell(|view, _, _| {
                    view.state.sidebar.popup.is_some() || view.state.sidebar.workspace_menu_open
                })
            };
            if dialog.is_some() {
                app.key("escape");
                app.shell(|view, _, _| {
                    assert!(!view.state.quick_search.open && view.state.modal.is_none());
                });
                assert!(
                    menu_open(&app),
                    "{menu} {dialog:?}: the dialog closes first"
                );
            }
            app.key("escape");
            assert!(!menu_open(&app), "{menu} {dialog:?}");
            assert_eq!(selection(&app), selected, "{menu} {dialog:?}");
            app.shell(|view, _, _| assert!(view.state.sidebar.open));
        }
    }

    #[test]
    fn empty_template_menus_trap_tab_and_activate_link_without_editing_paragraph() {
        use affine_store::directory::DocMode;
        use blocksuite_playground_doc::read::BlockContent;

        use crate::{DocInspectorTab, sidebar::SidebarSection};

        let app = Workbench::new(1400, 860);
        app.shell(|view, _, cx| {
            let template_ids: Vec<String> = view
                .state
                .store
                .template_docs()
                .into_iter()
                .map(|doc| doc.id.clone())
                .collect();
            for id in template_ids {
                view.state.store.set_doc_is_template(&id, false);
            }
            view.state.sidebar.expanded_sections.clear();
            view.state
                .sidebar
                .expanded_sections
                .insert(SidebarSection::Others);
            view.state.editor_settings.ask_new_doc_mode = true;
            view.state.inspector_tab = Some(DocInspectorTab::Journal);
            cx.notify();
        });
        app.window.request_frame();

        let paragraph_text = |app: &Workbench| {
            app.shell(|view, _, cx| {
                let pane = view.state.split.active();
                let editor = view.editor_host.pane_entity(pane.id).expect("page editor");
                let snap = editor.read(cx).page_snapshot().expect("page snapshot");
                snap.root
                    .as_ref()
                    .expect("page root")
                    .walk()
                    .find_map(|block| match &block.content {
                        BlockContent::Paragraph { text, .. } if text.plain.len() >= 5 => {
                            Some(text.plain.clone())
                        }
                        _ => None,
                    })
                    .unwrap_or_default()
            })
        };
        let has_snapshot = |app: &Workbench, id: &str| {
            app.shell(|_, window, _| window.frame_snapshot().elements.contains_key(id))
        };

        type OpenMenu = fn(&Workbench);
        let entries: [(&str, OpenMenu, &str, &'static str, bool); 4] = [
            (
                "sidebar_tree_template",
                |app| app.click("desktop.sidebar.templates"),
                "desktop.sidebar.template.empty.link",
                "enter",
                true,
            ),
            (
                "sidebar_new_doc_template",
                |app| {
                    app.click("desktop.sidebar.new_doc_options");
                    app.click("desktop.sidebar.new_doc_template");
                },
                "desktop.sidebar.new_doc_templates.empty.link",
                "space",
                true,
            ),
            (
                "journal_template_setting",
                |app| app.click("desktop.inspector.journal.template_setting"),
                "desktop.inspector.journal.template.empty.link",
                "space",
                true,
            ),
            (
                "starter_bar_template",
                |app| app.click("desktop.page_footer.starter_bar.template"),
                "desktop.page_footer.starter_bar.template_empty.link",
                "enter",
                false,
            ),
        ];

        for (name, open, link_snap, activate_key, with_paragraph) in entries {
            let before_text = if with_paragraph {
                app.focus_paragraph(false);
                paragraph_text(&app)
            } else {
                app.shell(|view, _, cx| {
                    let id = view.state.create_new_doc(DocMode::Page);
                    assert!(!id.is_empty());
                    cx.notify();
                });
                app.window.request_frame();
                String::new()
            };
            let editor_focus = app.shell(|_, window, cx| window.focused(cx));

            open(&app);
            assert!(has_snapshot(&app, link_snap), "{name}: menu opens");
            let panel_focus = app.shell(|_, window, cx| window.focused(cx));
            assert!(panel_focus.is_some(), "{name}: panel takes focus");
            assert_ne!(panel_focus, editor_focus, "{name}: moves off editor");

            app.key("tab");
            let link_focus = app.shell(|_, window, cx| window.focused(cx));
            assert!(link_focus.is_some(), "{name}: Tab focuses link");
            assert_ne!(link_focus, panel_focus, "{name}: leaves panel for link");
            assert_ne!(link_focus, editor_focus, "{name}: stays off editor");

            // Repeated Tab and Shift+Tab stay trapped inside the menu.
            app.key("tab");
            assert_eq!(
                app.shell(|_, window, cx| window.focused(cx)),
                panel_focus,
                "{name}: second Tab returns to panel"
            );
            app.key("shift-tab");
            assert_eq!(
                app.shell(|_, window, cx| window.focused(cx)),
                link_focus,
                "{name}: Shift+Tab returns to link"
            );

            for modified in ["cmd-enter", "ctrl-space"] {
                app.key(modified);
                assert!(
                    has_snapshot(&app, link_snap),
                    "{name}: {modified} keeps menu open"
                );
            }

            app.key("escape");
            assert!(!has_snapshot(&app, link_snap), "{name}: Escape closes menu");
            if with_paragraph {
                assert_eq!(
                    paragraph_text(&app),
                    before_text,
                    "{name}: Tab did not indent paragraph"
                );
            }

            // Re-open, focus the link with Tab, and activate with Enter or Space.
            open(&app);
            assert!(has_snapshot(&app, link_snap), "{name}: menu re-opens");
            app.key("tab");
            app.key(activate_key);
            assert!(
                !has_snapshot(&app, link_snap),
                "{name}: {activate_key} activates link and closes menu"
            );
            if with_paragraph {
                assert_eq!(
                    paragraph_text(&app),
                    before_text,
                    "{name}: paragraph stays unchanged after activation"
                );
            }
        }
    }
}
