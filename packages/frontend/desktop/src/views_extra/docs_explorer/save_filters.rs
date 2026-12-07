//! `Save as New Collection` of the `All Docs` filters (`openPromptModal` of the `0.27.5`
//! `AllPage`). `Save` opens the prompt and writes nothing. `Confirm` creates and pins one
//! collection with the name and the conditions, and only then drops the temporary filters.
//! `Cancel`, `Escape`, the backdrop, and a failed write keep the filters as they are. A
//! collection that SQLite did not store stays pending: a retry stores the same collection, and
//! a closed prompt deletes it.

use ui::{
    AnyElement, App, ElementId, FontWeight, InteractiveElement, IntoElement, KeyDownEvent,
    ParentElement, SharedString, StatefulInteractiveElement, Styled, Window, div,
    prelude::FluentBuilder as _, px,
};
use ui_tokens::ThemeMode;

use affine_store::workspace_db::CollectionFilter;

use super::{Controls, text_field::TextField};
use crate::{
    DesktopFlexExt as _, DesktopPalette, views_extra::button_with_fill, workbench::DesktopShellView,
};

const DIALOG: &str = "desktop.explorer.save_filters";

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
        let store = &mut self.state.store;
        let id = match pending.filter(|id| store.collection_record(id).is_some()) {
            Some(id) => {
                if store
                    .collection_record(id)
                    .is_some_and(|record| record.name != name.trim())
                {
                    store.rename_collection(id, name.trim());
                }
                id.to_owned()
            }
            None => match store.save_filters_as_collection(name, filters) {
                Some(id) => id,
                None => return Err(None),
            },
        };
        match self.save_persistence() {
            Ok(()) => Ok(id),
            Err(_) => Err(Some(id)),
        }
    }

    /// Delete the pending collection `id` of a closed prompt.
    pub(crate) fn discard_filters_collection(&mut self, id: &str) {
        let store = &mut self.state.store;
        store.unpin_collection_in_db(id);
        store.delete_collection(id);
        self.flush_persistence();
    }
}

impl Controls {
    /// `Save` of the filter bar: open the prompt with an empty name.
    pub(super) fn open_save_filters(&self, app: &mut App) {
        if self.shell.read(app).state.store.is_readonly_sqlite() {
            return;
        }
        self.filters.update(app, |filters, cx| {
            if filters.filters.is_some() {
                filters.saving = Some(String::new());
                filters.saves += 1;
                filters.focus_name = true;
                cx.notify();
            }
        });
    }

    fn close_save_filters(&self, window: &mut Window, app: &mut App) {
        let pending = self.filters.update(app, |filters, cx| {
            filters.saving = None;
            cx.notify();
            filters.pending.take()
        });
        if let Some(id) = pending {
            self.shell.update(app, |shell, cx| {
                shell.discard_filters_collection(&id);
                cx.notify();
            });
        }
        window.focus(&self.focus, app);
    }

    /// Create and pin the collection, select it, and drop the temporary filters. A blank name or
    /// a failed write keeps the prompt and the filters.
    fn confirm_save_filters(&self, window: &mut Window, app: &mut App) {
        let state = self.filters.read(app);
        let (Some(name), Some(conditions)) = (state.saving.clone(), state.filters.clone()) else {
            return;
        };
        let pending = state.pending.clone();
        let saved = self.shell.update(app, |shell, cx| {
            cx.notify();
            shell.save_filters_collection(pending.as_deref(), &name, conditions)
        });
        let id = match saved {
            Ok(id) => id,
            Err(unsaved) => {
                if let Some(id) = unsaved {
                    self.filters.update(app, |filters, cx| {
                        filters.pending = Some(id);
                        cx.notify();
                    });
                }
                return;
            }
        };
        self.filters
            .update(app, |filters, _| filters.pending = None);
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
        let state = self.filters.read(app);
        let name = state.saving.clone()?;
        let (saves, focus_name) = (state.saves, state.focus_name);
        let t = crate::i18n::workbench(&self.shell.read(app).state.display_language);
        let field = {
            let filters = self.filters.clone();
            window.use_keyed_state(
                ElementId::NamedInteger(
                    SharedString::new_static("desktop.explorer.save_filters.name"),
                    saves,
                ),
                app,
                move |_, cx| {
                    TextField::new(
                        cx.focus_handle(),
                        palette,
                        (format!("{DIALOG}.name").into(), DIALOG),
                        "Collection Name",
                        String::new(),
                        move |text, app| {
                            filters.update(app, |filters, cx| {
                                if let Some(saving) = filters.saving.as_mut() {
                                    text.clone_into(saving);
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
                    "escape" => controls.close_save_filters(window, app),
                    "enter" if can_save => controls.confirm_save_filters(window, app),
                    "enter" => {}
                    _ => return,
                }
                window.prevent_default();
                app.stop_propagation();
            }
        };
        let (cancel, confirm, backdrop) = (self.clone(), self.clone(), self.clone());
        let mut footer = div()
            .flex()
            .gap(px(20.0))
            .pt(px(24.0))
            .child(
                button_with_fill(
                    ElementId::Name(SharedString::new_static(
                        "desktop.explorer.save_filters.cancel",
                    )),
                    t.cancel,
                    palette,
                    true,
                    None,
                )
                .snapshot("desktop.explorer.save_filters.cancel", Some(DIALOG))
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
                    t.save,
                    palette,
                    can_save,
                    Some(palette.accent),
                )
                .snapshot("desktop.explorer.save_filters.confirm", Some(DIALOG))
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
            .snapshot(DIALOG, Some("desktop.shell.root"))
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
                    .child("Save as New Collection"),
            )
            .child(
                div()
                    .mb(px(4.0))
                    .text_size(px(14.0))
                    .font_weight(FontWeight::MEDIUM)
                    .child("Name"),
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
            .child(
                div()
                    .mt(px(12.0))
                    .text_size(px(14.0))
                    .line_height(px(22.0))
                    .text_color(palette.text_secondary)
                    .child(
                        "Collection is a smart folder where you can manually add docs or \
                         automatically add docs through rules.",
                    ),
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
            .child(
                div()
                    .id("desktop.explorer.save_filters.backdrop")
                    .absolute()
                    .inset_0()
                    .occlude()
                    .bg(palette.scrim)
                    .on_click(move |_, window, app| backdrop.close_save_filters(window, app)),
            )
            .child(card);
        Some(
            ui::deferred(
                ui::anchored()
                    .position(ui::point(px(0.0), px(0.0)))
                    .child(layer),
            )
            .priority(1)
            .into_any_element(),
        )
    }
}
