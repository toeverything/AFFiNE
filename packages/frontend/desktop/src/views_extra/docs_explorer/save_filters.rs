//! `Save as New Collection` of the `All Docs` filters (`openPromptModal` of the `0.27.5`
//! `AllPage`). `Save` opens the prompt and writes nothing. `Confirm` creates and pins one
//! collection with the name and the conditions, and only then drops the temporary filters.
//! `Cancel`, `Escape`, the backdrop, and a failed write keep the filters as they are. A
//! collection that SQLite did not store stays pending: a retry stores the same collection, and
//! a closed prompt deletes it.

use affine_i18n::Key;
use ui::{
    AnyElement, App, ElementId, FontWeight, InteractiveElement, IntoElement, KeyDownEvent,
    ParentElement, SharedString, StatefulInteractiveElement, Styled, Window, div,
    prelude::FluentBuilder as _, px,
};
use ui_tokens::ThemeMode;

use affine_store::workspace_db::CollectionFilter;

use super::{Controls, text_field::TextField};
use crate::{
    DesktopFlexExt as _, DesktopPalette,
    views_extra::{button_with_fill, register_explorer_modal},
    workbench::DesktopShellView,
};

const DIALOG: &str = "desktop.explorer.save_filters";
const SAVE_FAILED_ERROR: &str = "Could not save the collection. Try again.";
const SAVE_READONLY_ERROR: &str = "This workspace is read-only.";

impl DesktopShellView {
    /// Create and pin the collection `name` with `filters`, or take the collection `pending` of
    /// an earlier save that the workspace did not store, and store the workspace. Returns the
    /// stored collection, or `Err` with the collection that the connected workspace did not
    /// store, or `Err(None)` when a blank name or a read-only workspace created nothing.
    pub(crate) fn save_filters_collection(
        &mut self,
        pending: Option<&str>,
        name: &str,
        filters: Vec<CollectionFilter>,
    ) -> Result<String, Option<String>> {
        let trimmed = name.trim();
        if self.is_workspace_readonly() || trimmed.is_empty() {
            return Err(None);
        }
        let store = &mut self.state.store;
        let id = match pending.filter(|id| store.collection_record(id).is_some()) {
            Some(id) => {
                if store
                    .collection_record(id)
                    .is_some_and(|record| record.name != trimmed)
                {
                    store.rename_collection(id, trimmed);
                }
                id.to_owned()
            }
            None => match store.save_filters_as_collection(trimmed, filters) {
                Some(id) => id,
                None => return Err(None),
            },
        };
        match self.save_persistence() {
            Ok(()) => Ok(id),
            Err(affine_client::ClientError::Store(msg))
                if pending.is_none() && msg.starts_with("write explorer preferences:") =>
            {
                let store = &mut self.state.store;
                store.unpin_collection_in_db(&id);
                store.delete_collection(&id);
                self.flush_persistence();
                Err(None)
            }
            Err(_) => Err(Some(id)),
        }
    }

    /// Delete the pending collection `id` of a closed prompt. Returns `false` without writing
    /// when the workspace is read-only.
    pub(crate) fn discard_filters_collection(&mut self, id: &str) -> bool {
        if self.is_workspace_readonly() {
            return false;
        }
        let store = &mut self.state.store;
        store.unpin_collection_in_db(id);
        store.delete_collection(id);
        self.flush_persistence();
        true
    }
}

impl Controls {
    /// Delete any pending collections that were canceled while the active workspace was
    /// read-only once it becomes writable again.
    pub(super) fn flush_pending_discards(&self, app: &mut App) {
        let shell = self.shell.read(app);
        if shell.is_workspace_readonly() {
            return;
        }
        let active_ws = shell.state.store.active_workspace().id.clone();
        let to_discard = self.filters.update(app, |filters, _| {
            let mut matched = Vec::new();
            filters.pending_discards.retain(|(ws, id)| {
                if ws == &active_ws {
                    matched.push(id.clone());
                    false
                } else {
                    true
                }
            });
            matched
        });
        if to_discard.is_empty() {
            return;
        }
        let mut remaining = Vec::new();
        self.shell.update(app, |shell, cx| {
            for id in to_discard {
                if !shell.discard_filters_collection(&id) {
                    remaining.push((active_ws.clone(), id));
                }
            }
            cx.notify();
        });
        if !remaining.is_empty() {
            self.filters.update(app, |filters, _| {
                filters.pending_discards.extend(remaining);
            });
        }
    }

    /// `Save` of the filter bar: open the prompt with an empty name.
    pub(super) fn open_save_filters(&self, app: &mut App) {
        self.flush_pending_discards(app);
        if self.shell.read(app).is_workspace_readonly() {
            return;
        }
        let opened = self.filters.update(app, |filters, cx| {
            if filters.filters.is_some() {
                filters.saving = Some(String::new());
                filters.saves += 1;
                filters.focus_name = true;
                filters.save_error = None;
                cx.notify();
            }
            filters.saving.is_some()
        });
        if opened {
            let (filters, location) = (self.filters.downgrade(), self.location.clone());
            register_explorer_modal(
                &self.shell,
                self.filters.entity_id(),
                move |shell, app| {
                    filters.upgrade()?.read(app).saving.as_ref()?;
                    Some(location.pane_index(shell).is_some())
                },
                app,
            );
        }
    }

    fn close_save_filters(&self, window: &mut Window, app: &mut App) {
        let pending = self.filters.update(app, |filters, cx| {
            filters.saving = None;
            filters.save_error = None;
            cx.notify();
            filters.pending.take()
        });
        if let Some(id) = pending {
            let (readonly, active_ws) = {
                let shell = self.shell.read(app);
                (
                    shell.is_workspace_readonly(),
                    shell.state.store.active_workspace().id.clone(),
                )
            };
            if readonly {
                self.filters.update(app, |filters, _| {
                    filters.pending_discards.push((active_ws, id));
                });
            } else {
                let discarded = self.shell.update(app, |shell, cx| {
                    let ok = shell.discard_filters_collection(&id);
                    cx.notify();
                    ok
                });
                if !discarded {
                    self.filters.update(app, |filters, _| {
                        filters.pending_discards.push((active_ws, id));
                    });
                }
            }
        }
        window.focus(&self.focus, app);
    }

    /// Create and pin the collection, select it, and drop the temporary filters. A blank name or
    /// a failed write keeps the prompt and the filters.
    fn confirm_save_filters(&self, window: &mut Window, app: &mut App) {
        self.flush_pending_discards(app);
        if self.shell.read(app).is_workspace_readonly() {
            self.filters.update(app, |filters, cx| {
                filters.save_error = Some(SAVE_READONLY_ERROR);
                cx.notify();
            });
            return;
        }
        let state = self.filters.read(app);
        let (Some(name), Some(conditions)) = (state.saving.clone(), state.filters.clone()) else {
            return;
        };
        if name.trim().is_empty() {
            return;
        }
        let pending = state.pending.clone();
        let saved = self.shell.update(app, |shell, cx| {
            cx.notify();
            shell.save_filters_collection(pending.as_deref(), &name, conditions)
        });
        let id = match saved {
            Ok(id) => id,
            Err(unsaved) => {
                self.filters.update(app, |filters, cx| {
                    if let Some(id) = unsaved {
                        filters.pending = Some(id);
                    }
                    filters.save_error = Some(SAVE_FAILED_ERROR);
                    cx.notify();
                });
                return;
            }
        };
        self.filters.update(app, |filters, _| {
            filters.pending = None;
            filters.save_error = None;
        });
        self.clear_filters(app);
        self.close_save_filters(window, app);
        self.mutate_ws_prefs(app, |prefs, ws| {
            let prefs = prefs.workspace_prefs(ws);
            prefs.pin_collection(&id);
            prefs.active_pinned_collection = Some(id);
            true
        });
    }

    /// The prompt over the whole window while it is open.
    pub(super) fn render_save_filters(
        &self,
        (palette, theme, writable): (DesktopPalette, ThemeMode, bool),
        window: &mut Window,
        app: &mut App,
    ) -> Option<AnyElement> {
        let writable = writable && !self.shell.read(app).is_workspace_readonly();
        let state = self.filters.read(app);
        let name = state.saving.clone()?;
        let locale = self.shell.read(app).state.locale();
        let (saves, focus_name, save_error) = (
            state.saves,
            state.focus_name,
            state
                .save_error
                .or((!writable).then_some(SAVE_READONLY_ERROR))
                .map(|error| match error {
                    SAVE_FAILED_ERROR => Key::ShellFilterSaveCollectionFailed.t(locale),
                    SAVE_READONLY_ERROR => Key::ShellFilterWorkspaceReadonly.t(locale),
                    other => other,
                }),
        );
        let field = {
            let filters = self.filters.clone();
            let shell = self.shell.clone();
            window.use_keyed_state(
                ElementId::NamedInteger(
                    SharedString::new_static("desktop.explorer.save_filters.name"),
                    saves,
                ),
                app,
                move |_, cx| {
                    TextField::new(
                        cx.focus_handle(),
                        shell,
                        (format!("{DIALOG}.name").into(), ui::snap_id!("{DIALOG}")),
                        Key::ShellFilterCollectionNamePlaceholder.t(locale),
                        String::new(),
                        move |text, app| {
                            filters.update(app, |filters, cx| {
                                if let Some(saving) = filters.saving.as_mut() {
                                    text.clone_into(saving);
                                    filters.save_error = None;
                                    cx.notify();
                                }
                            });
                        },
                    )
                    .plain(14.0)
                },
            )
        };
        if focus_name {
            let focus = field.read(app).focus.clone();
            window.focus(&focus, app);
            self.filters
                .update(app, |filters, _| filters.focus_name = false);
        }
        let can_save = writable && !name.trim().is_empty();
        let keys = {
            let controls = self.clone();
            move |event: &KeyDownEvent, window: &mut Window, app: &mut App| {
                match event.keystroke.key.as_str() {
                    "enter" if can_save => controls.confirm_save_filters(window, app),
                    "enter" => {}
                    _ => return,
                }
                window.prevent_default();
                app.stop_propagation();
            }
        };
        let (cancel, confirm, escape) = (self.clone(), self.clone(), self.clone());
        let mut footer = div()
            .flex()
            .gap(px(20.0))
            .pt(px(24.0))
            .child(
                button_with_fill(
                    ElementId::Name(SharedString::new_static(
                        "desktop.explorer.save_filters.cancel",
                    )),
                    Key::ShellWorkbenchCancel.t(locale),
                    palette,
                    true,
                    None,
                )
                .snapshot(
                    ui::snap_id!("desktop.explorer.save_filters.cancel"),
                    Some(ui::snap_id!("{DIALOG}")),
                )
                .border_1()
                .border_color(palette.border)
                .on_click(move |_, window, app| {
                    app.stop_propagation();
                    cancel.close_save_filters(window, app);
                }),
            )
            .child(
                button_with_fill(
                    ElementId::Name(SharedString::new_static(
                        "desktop.explorer.save_filters.confirm",
                    )),
                    Key::ShellWorkbenchSave.t(locale),
                    palette,
                    can_save,
                    Some(palette.accent),
                )
                .snapshot(
                    ui::snap_id!("desktop.explorer.save_filters.confirm"),
                    Some(ui::snap_id!("{DIALOG}")),
                )
                .when(can_save, |button| {
                    button.on_click(move |_, window, app| {
                        app.stop_propagation();
                        confirm.confirm_save_filters(window, app);
                    })
                }),
            );
        footer.style().justify_content = Some(ui::JustifyContent::FlexEnd);
        let viewport = window.viewport_size();
        let card = div()
            .id(DIALOG)
            .snapshot(
                ui::snap_id!("{DIALOG}"),
                Some(ui::snap_id!("desktop.shell.root")),
            )
            .snapshot_text(Key::ShellFilterSaveAsNewCollection.t(locale))
            .occlude()
            .flex()
            .flex_col()
            .w(px((f32::from(viewport.width) - 20.0).clamp(0.0, 480.0)))
            .px(px(24.0))
            .py(px(20.0))
            .rounded(px(12.0))
            .bg(palette.bg_elevated)
            .text_color(palette.text_primary)
            .shadow(crate::theme_shadow(theme, "--affine-popover-shadow"))
            .child(
                div()
                    .mb(px(12.0))
                    .text_size(px(18.0))
                    .line_height(px(26.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(Key::ShellFilterSaveAsNewCollection.t(locale)),
            )
            .child(
                div()
                    .mb(px(4.0))
                    .text_size(px(14.0))
                    .font_weight(FontWeight::MEDIUM)
                    .child(Key::ShellWorkbenchNameLabel.t(locale)),
            )
            .child(
                div()
                    .h(px(32.0))
                    .px(px(8.0))
                    .flex()
                    .items_center()
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(palette.border)
                    .child(div().flex_1().min_w_0().child(field)),
            )
            .when_some(save_error, |card, error| {
                card.child(
                    div()
                        .id("desktop.explorer.save_filters.error")
                        .snapshot(
                            ui::snap_id!("desktop.explorer.save_filters.error"),
                            Some(ui::snap_id!("{DIALOG}")),
                        )
                        .snapshot_text(error)
                        .mt(px(8.0))
                        .text_size(px(13.0))
                        .line_height(px(18.0))
                        .text_color(palette.danger)
                        .child(error),
                )
            })
            .child(
                div()
                    .mt(px(12.0))
                    .text_size(px(14.0))
                    .line_height(px(22.0))
                    .text_color(palette.text_secondary)
                    .child(Key::ShellFilterCollectionCreateTips.t(locale)),
            )
            .child(footer);
        let layer = div()
            .id("desktop.explorer.save_filters.layer")
            .on_key_down(keys)
            .w(viewport.width)
            .h(viewport.height)
            .relative()
            .flex()
            .items_center()
            .justify_center()
            .child(crate::confirm_modal::backdrop_press(
                div()
                    .id("desktop.explorer.save_filters.backdrop")
                    .absolute()
                    .inset_0()
                    .occlude()
                    .bg(palette.scrim),
            ))
            .child(card);
        Some(
            ui::deferred(
                ui::anchored().position(ui::point(px(0.0), px(0.0))).child(
                    ui_kit::dismiss_layer(
                        "desktop.explorer.save_filters.dismiss",
                        layer,
                        move |window, app| escape.close_save_filters(window, app),
                    )
                    .blocking(true),
                ),
            )
            .priority(1)
            .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use ui::{AppContext as _, Application, HeadlessPlatform};
    use ui_tokens::ThemeMode;

    use super::*;
    use crate::{DesktopAppState, sqlite_loader::SqliteLazyBacking};

    fn sample_filters() -> Vec<CollectionFilter> {
        vec![CollectionFilter {
            kind: "system".into(),
            key: "docPrimaryMode".into(),
            method: "is".into(),
            value: Some("edgeless".into()),
        }]
    }

    #[test]
    fn save_filters_collection_rejects_blank_pending_retry_and_readonly_workspace() {
        let app =
            Application::with_platform(HeadlessPlatform::new(900, 600, 1.0)).run_embedded(|_| {});
        let state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
        let shell = app.update(|cx| cx.new(|cx| DesktopShellView::new(state, cx)));

        // Create a collection first so we have a valid pending ID.
        let pending = app.update(|cx| {
            shell.update(cx, |view, _| {
                view.save_filters_collection(None, "Boards", sample_filters())
                    .expect("initial save")
            })
        });

        // Retrying a pending save with a blank or whitespace-only name must fail without
        // overwriting the existing collection name.
        for blank in ["", "   "] {
            let result = app.update(|cx| {
                shell.update(cx, |view, _| {
                    view.save_filters_collection(Some(&pending), blank, sample_filters())
                })
            });
            assert_eq!(result, Err(None), "blank={blank:?}");
            let name = app.update(|cx| {
                shell
                    .read(cx)
                    .state
                    .store
                    .collection_record(&pending)
                    .expect("collection still exists")
                    .name
            });
            assert_eq!(name, "Boards");
        }

        // Switching the workspace to read-only must block both pending retry and discard cleanup.
        app.update(|cx| {
            shell.update(cx, |view, _| {
                view.state.store.sqlite_backing =
                    Some(SqliteLazyBacking::new("readonly.affine", "preview", 0));
                assert!(view.is_workspace_readonly());
                assert_eq!(
                    view.save_filters_collection(Some(&pending), "Renamed", sample_filters()),
                    Err(None)
                );
                assert!(!view.discard_filters_collection(&pending));
            })
        });
        let record = app.update(|cx| shell.read(cx).state.store.collection_record(&pending));
        assert_eq!(record.map(|r| r.name), Some("Boards".to_owned()));
    }

    #[test]
    fn explorer_modals_stop_workbench_keys_and_new_docs_in_any_visible_pane() {
        use affine_store::directory::DocMode;

        use crate::{
            DesktopRoute,
            views_extra::{docs_explorer::tests::ExplorerShell, has_active_explorer_modal},
        };

        type Open = fn(&ExplorerShell);
        let open_save: Open = |shell| {
            shell.click("desktop.explorer.pinned.add");
            shell.click("desktop.explorer.pinned.filter");
            shell.key("escape");
            shell.click("desktop.explorer.filters.save");
        };
        let open_create: Open = |shell| shell.click("desktop.explorer.new_doc");
        let open_trash: Open = |shell| {
            let row = shell.update(|_, window, _| {
                let snapshot = window.frame_snapshot();
                let mut rows: Vec<&String> = snapshot
                    .elements
                    .keys()
                    .filter(|key| ui::harness::local_id_of(key).starts_with("desktop.list.doc."))
                    .collect();
                rows.sort();
                rows.first()
                    .map(|row| row.to_string())
                    .expect("a document row")
            });
            shell.shift_click(&row);
            shell.click("desktop.explorer.trash");
        };
        // (modal, opener, collection route, the key that closes it, documents that it adds)
        let cases: [(&str, Open, bool, &'static str, usize); 3] = [
            (DIALOG, open_save, false, "escape", 0),
            (
                "desktop.explorer.collection_create",
                open_create,
                true,
                "enter",
                1,
            ),
            ("desktop.trash_prompt", open_trash, false, "escape", 0),
        ];
        for (dialog, open, collection, close, added) in cases {
            let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
            let doc = state.store.visible_docs()[0].id.clone();
            let route = if collection {
                let id = state
                    .store
                    .save_filters_as_collection("Boards", sample_filters())
                    .expect("collection");
                DesktopRoute::Collection(id)
            } else {
                DesktopRoute::AllDocs
            };
            let shell = ExplorerShell::open(1400, 800, state);
            let primary = shell.update(|view, _, cx| {
                view.state.navigate_active_pane(route.clone());
                view.state.open_doc_in_split(&doc);
                view.state.split.focus_pane(0);
                cx.notify();
                if cx.platform_info().is_mac() {
                    ["cmd-n", "cmd-k", "cmd-t"]
                } else {
                    ["ctrl-n", "ctrl-k", "ctrl-t"]
                }
            });
            shell.window.request_frame();
            open(&shell);
            assert!(shell.contains(dialog), "{dialog}");
            let snapshot = |shell: &ExplorerShell| {
                shell.update(|view, _, _| {
                    (
                        view.state.store.visible_docs().len(),
                        view.state.split.panes[0].tabs.len(),
                        view.state.split.panes[0].active_route().clone(),
                        view.state.split.panes[1].active_route().clone(),
                    )
                })
            };
            let before = snapshot(&shell);
            for key in primary {
                shell.key(key);
                assert_eq!(snapshot(&shell), before, "{dialog} {key}");
                shell.update(|view, _, _| assert!(!view.state.quick_search.open, "{dialog}"));
            }
            for active in [0, 1] {
                shell.update(|view, window, cx| {
                    view.state.split.focus_pane(active);
                    assert!(has_active_explorer_modal(view, cx), "{dialog} {active}");
                    view.create_new_doc_in_mode(DocMode::Page, window, cx);
                });
                assert_eq!(snapshot(&shell), before, "{dialog} {active}");
            }
            shell.update(|view, _, cx| {
                view.state.split.focus_pane(0);
                cx.notify();
            });
            shell.window.request_frame();
            shell.key(close);
            assert!(!shell.contains(dialog), "{dialog} {close}");
            shell.update(|view, _, cx| {
                assert!(!has_active_explorer_modal(view, cx), "{dialog}");
                assert_eq!(view.state.store.visible_docs().len(), before.0 + added);
            });
        }

        // A modal of a route that its pane left no longer stops the keys.
        let shell = ExplorerShell::open(
            1400,
            800,
            DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02"),
        );
        open_save(&shell);
        assert!(shell.contains(DIALOG));
        shell.update(|view, _, cx| {
            assert!(has_active_explorer_modal(view, cx));
            view.state.navigate_active_pane(DesktopRoute::Journals);
            assert!(!has_active_explorer_modal(view, cx));
        });
    }
}
