//! The unused blob list of the workspace storage settings.

use ui::{
    App, Div, ElementId, Entity, FontWeight, InteractiveElement, MouseButton, ParentElement,
    SharedString, Stateful, StatefulInteractiveElement, Styled, Window, div, px,
};
use ui_tokens::icons;

use super::{
    blobs::{BlobOwner, UnusedBlob, UnusedBlobs, delete_selected, reload},
    format_bytes,
};
use crate::{
    DesktopFlexExt, DesktopPalette,
    settings_modal::{
        MODAL_ID, SettingsModal,
        controls::{FocusStop, FocusStops, focus_stop_named, section},
        i18n::{StorageStrings, strings_for},
        navigation::action,
    },
};

const STATE: &str = "desktop.settings.storage.unused_blobs.state";
const SECTION: &str = "desktop.settings.storage.unused_blobs";
const RETRY: &str = "desktop.settings.storage.unused_blobs.retry";
const ERROR: &str = "desktop.settings.storage.unused_blobs.error";
const BLOCKED: &str = "desktop.settings.storage.unused_blobs.blocked";
const SELECT_ALL: &str = "desktop.settings.storage.unused_blobs.select_all";
const DELETE: &str = "desktop.settings.storage.unused_blobs.delete";
const CONFIRM: &str = "desktop.settings.storage.unused_blobs.confirm";
const CONFIRM_DELETE: &str = "desktop.settings.storage.unused_blobs.confirm_delete";
const CANCEL_DELETE: &str = "desktop.settings.storage.unused_blobs.cancel_delete";
const PREVIOUS: &str = "desktop.settings.storage.unused_blobs.previous";
const NEXT: &str = "desktop.settings.storage.unused_blobs.next";

pub(super) fn unused_blobs_section_title(
    t: &StorageStrings,
    blocked: bool,
) -> Option<&'static str> {
    blocked.then_some(t.unused_blobs)
}

/// A focusable button whose ID the caller makes, for the rows of the list.
fn row_button(
    id: ElementId,
    snapshot: ui::SnapshotId,
    stop: FocusStop,
    palette: DesktopPalette,
    window: &Window,
    activate: impl Fn(&mut Window, &mut App) + Clone + 'static,
) -> Stateful<Div> {
    let handle = stop.handle.clone();
    let click = activate.clone();
    div()
        .id(id)
        .snapshot(snapshot, Some(MODAL_ID))
        .relative()
        .flex()
        .items_center()
        .cursor_pointer()
        .rounded(px(8.0))
        .track_focus(&stop.handle)
        .snapshot_focused(stop.handle.is_focused(window))
        .border_1()
        .border_color(ui::transparent_black())
        .focus_visible(move |style| style.border_color(palette.accent))
        .hover(move |style| style.bg(palette.hover_color))
        .on_mouse_down(MouseButton::Left, move |_, window, app| {
            window.focus(&handle, app);
        })
        .on_click(move |_, window, app| click(window, app))
        .child(stop.probe())
        .on_key_down(move |event, window, app| {
            if matches!(event.keystroke.key.as_str(), "enter" | "space")
                && !event.keystroke.modifiers.modified()
            {
                stop.reveal(window);
                activate(window, app);
                window.prevent_default();
                app.stop_propagation();
            }
        })
}

impl SettingsModal {
    pub(super) fn unused_blobs_section(
        &self,
        stops: &mut FocusStops,
        window: &mut Window,
        app: &mut App,
    ) -> Option<Div> {
        let palette = self.palette;
        let shell = self.shell.read(app);
        let t = strings_for(&shell.state().display_language).storage;
        let owner = shell.blob_owner()?;
        // A server that cannot manage the files of its workspaces gets no section.
        if owner == BlobOwner::Cloud && shell.collab_runtime.blob_management.is_none() {
            return None;
        }
        let list_blocker = shell.blob_list_blocker(t, &owner);
        let delete_blocker = shell.blob_delete_blocker(t, &owner);
        let state = window.use_keyed_state(STATE, app, |_, _| UnusedBlobs::default());
        if list_blocker.is_some() {
            state.update(app, |blobs, _| {
                if blobs.owner.is_some() || blobs.loading {
                    blobs.reset();
                }
            });
        }
        let stale = {
            let blobs = state.read(app);
            blobs.owner.as_ref() != Some(&owner) && !blobs.loading
        };
        if stale && list_blocker.is_none() {
            reload(t, &state, &self.shell, owner.clone(), window, app);
        }
        let blobs = state.read(app);
        let count = blobs.blobs.len();
        let selected = blobs.selected.len();
        let (loading, deleting) = (blobs.loading, blobs.deleting);
        let busy = loading || deleting;
        let error = blobs.error.clone();

        let mut rows: Vec<Div> = Vec::new();
        let header = if selected == 0 {
            div()
                .text_size(px(14.0))
                .line_height(px(22.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(palette.text_secondary)
                .child(format!("{} ({count})", t.unused_blobs))
        } else {
            let mut header = div().flex().flex_wrap().items_center().gap(px(8.0)).child(
                div()
                    .flex_1()
                    .font_weight(FontWeight::MEDIUM)
                    .child(t.selected.replace("{n}", &selected.to_string())),
            );
            if selected < count {
                let select_state = state.clone();
                header = header.child(
                    action(SELECT_ALL, palette, stops, window, app, move |_, app| {
                        select_state.update(app, |blobs, cx| {
                            if !blobs.deleting {
                                blobs.selected =
                                    blobs.blobs.iter().map(|blob| blob.key.clone()).collect();
                                cx.notify();
                            }
                        });
                    })
                    .h(px(28.0))
                    .px(px(10.0))
                    .bg(palette.accent_soft)
                    .child(t.select_all.replace("{n}", &count.to_string())),
                );
            }
            let delete_state = state.clone();
            let allowed = delete_blocker.is_none() && !busy;
            header.child(
                action(DELETE, palette, stops, window, app, move |_, app| {
                    if allowed {
                        delete_state.update(app, |blobs, cx| {
                            blobs.confirming = true;
                            cx.notify();
                        });
                    }
                })
                .h(px(28.0))
                .px(px(10.0))
                .text_color(palette.danger)
                .border_color(palette.border)
                .opacity(if allowed { 1.0 } else { 0.5 })
                .child(if deleting { t.deleting } else { t.delete }),
            )
        };
        // A blocked list has no count to show, so keep the plain section title there only.
        let section_title = unused_blobs_section_title(t, list_blocker.is_some());
        if list_blocker.is_none() {
            rows.push(header.min_h(px(28.0)));
        }

        if let Some(reason) = list_blocker {
            rows.push(
                self.blob_note(reason, false)
                    .snapshot(ui::snap_id!("{BLOCKED}"), Some(MODAL_ID))
                    .snapshot_text(reason),
            );
        } else if loading && count == 0 {
            rows.push(self.blob_note(t.checking, false));
        } else if let Some(error) = error {
            let retry_state = state.clone();
            let retry_shell = self.shell.clone();
            let retry_owner = owner.clone();
            rows.push(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        self.blob_note(error.clone(), true)
                            .flex_1()
                            .snapshot(ui::snap_id!("{ERROR}"), Some(MODAL_ID))
                            .snapshot_text(error),
                    )
                    .child(
                        action(RETRY, palette, stops, window, app, move |window, app| {
                            reload(
                                t,
                                &retry_state,
                                &retry_shell,
                                retry_owner.clone(),
                                window,
                                app,
                            );
                        })
                        .h(px(28.0))
                        .px(px(10.0))
                        .bg(palette.accent_soft)
                        .child(t.retry),
                    ),
            );
        } else if count == 0 {
            rows.push(self.blob_note(t.empty, false));
        } else {
            rows.push(self.blob_rows(t, &state, stops, window, app));
        }

        if selected > 0
            && let Some(reason) = delete_blocker
        {
            rows.push(self.blob_note(reason, false));
        }
        let confirming = state.read(app).confirming;
        if confirming && !deleting {
            rows.push(self.blob_confirm(t, &state, selected, stops, window, app));
        }
        if let Some(notice) = state.read(app).notice.clone() {
            let (text, failed) = match notice {
                Ok(text) => (text, false),
                Err(text) => (text, true),
            };
            rows.push(
                div()
                    .snapshot(ui::snap_id!("{SECTION}.notice"), Some(MODAL_ID))
                    .snapshot_text(text.clone())
                    .child(self.blob_note(text, failed)),
            );
        }
        Some(section(section_title, rows, palette))
    }

    fn blob_note(&self, text: impl Into<SharedString>, failed: bool) -> Div {
        let text = text.into();
        div()
            .text_size(px(12.0))
            .line_height(px(20.0))
            .text_color(if failed {
                self.palette.danger
            } else {
                self.palette.text_secondary
            })
            .child(text)
    }

    fn blob_rows(
        &self,
        t: &'static StorageStrings,
        state: &Entity<UnusedBlobs>,
        stops: &mut FocusStops,
        window: &mut Window,
        app: &mut App,
    ) -> Div {
        let palette = self.palette;
        let blobs = state.read(app);
        let page = blobs.page;
        let pages = blobs.page_count();
        let entries: Vec<(UnusedBlob, bool)> = blobs
            .page_blobs()
            .iter()
            .map(|blob| (blob.clone(), blobs.selected.contains(&blob.key)))
            .collect();
        let mut list = div().flex().flex_col().gap(px(4.0));
        for (index, (blob, checked)) in entries.into_iter().enumerate() {
            let id = ElementId::from(("storage-unused-blob-row", index));
            let stop = focus_stop_named(id.clone(), stops, window, app);
            let toggle_state = state.clone();
            let key = blob.key.clone();
            let kind = blob.kind();
            let info = if kind.is_empty() {
                format_bytes(blob.size as usize)
            } else {
                format!("{kind} · {}", format_bytes(blob.size as usize))
            };
            list = list.child(
                row_button(
                    id,
                    ui::snap_id!("{SECTION}.row.{index}"),
                    stop,
                    palette,
                    window,
                    move |_, app| {
                        toggle_state.update(app, |blobs, cx| {
                            if blobs.deleting {
                                return;
                            }
                            if !blobs.selected.remove(&key) {
                                blobs.selected.insert(key.clone());
                            }
                            blobs.confirming = false;
                            cx.notify();
                        });
                    },
                )
                .snapshot_text(ui::snap_id!("{}\n{info}", blob.key))
                .w_full()
                .min_h(px(40.0))
                .px(px(10.0))
                .gap(px(10.0))
                .bg(if checked {
                    palette.accent_soft
                } else {
                    palette.bg_surface
                })
                .border_color(palette.border)
                .child(
                    ui::svg()
                        .data(
                            if checked {
                                icons::CHECKBOX_CHECKED_SOLID
                            } else {
                                icons::CHECKBOX_UNCHECKED
                            }
                            .svg
                            .as_bytes(),
                        )
                        .size(px(20.0))
                        .flex_shrink(0.0)
                        .text_color(if checked {
                            palette.accent
                        } else {
                            palette.text_secondary
                        }),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(13.0))
                        .truncate()
                        .child(blob.key.clone()),
                )
                .child(
                    div()
                        .flex_shrink(0.0)
                        .text_size(px(12.0))
                        .text_color(palette.text_secondary)
                        .child(info),
                ),
            );
        }
        if pages > 1 {
            let previous = state.clone();
            let next = state.clone();
            list = list.child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(div().flex_1())
                    .gap(px(8.0))
                    .child(
                        action(PREVIOUS, palette, stops, window, app, move |_, app| {
                            previous.update(app, |blobs, cx| {
                                blobs.page = blobs.page.saturating_sub(1);
                                cx.notify();
                            });
                        })
                        .h(px(28.0))
                        .px(px(10.0))
                        .opacity(if page == 0 { 0.5 } else { 1.0 })
                        .child(t.previous),
                    )
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(palette.text_secondary)
                            .child(format!("{} / {pages}", page + 1)),
                    )
                    .child(
                        action(NEXT, palette, stops, window, app, move |_, app| {
                            next.update(app, |blobs, cx| {
                                blobs.page = (blobs.page + 1).min(blobs.page_count() - 1);
                                cx.notify();
                            });
                        })
                        .h(px(28.0))
                        .px(px(10.0))
                        .opacity(if page + 1 == pages { 0.5 } else { 1.0 })
                        .child(t.next),
                    ),
            );
        }
        list
    }

    fn blob_confirm(
        &self,
        t: &'static StorageStrings,
        state: &Entity<UnusedBlobs>,
        selected: usize,
        stops: &mut FocusStops,
        window: &mut Window,
        app: &mut App,
    ) -> Div {
        let palette = self.palette;
        let cancel_state = state.clone();
        let delete_state = state.clone();
        let shell = self.shell.clone();
        div()
            .snapshot(ui::snap_id!("{CONFIRM}"), Some(MODAL_ID))
            .w_full()
            .p(px(14.0))
            .rounded(px(8.0))
            .border_1()
            .border_color(palette.border_strong)
            .bg(palette.bg_surface)
            .flex()
            .flex_col()
            .gap(px(10.0))
            .child(
                div()
                    .text_size(px(13.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(t.delete_title.replace("{n}", &selected.to_string())),
            )
            .child(self.blob_note(t.delete_warning, false))
            .child(
                div()
                    .flex()
                    .justify_between()
                    .child(div().flex_1())
                    .gap(px(8.0))
                    .child(
                        action(CANCEL_DELETE, palette, stops, window, app, move |_, app| {
                            cancel_state.update(app, |blobs, cx| {
                                blobs.confirming = false;
                                cx.notify();
                            });
                        })
                        .h(px(28.0))
                        .px(px(12.0))
                        .border_color(palette.border)
                        .child(t.cancel),
                    )
                    .child(
                        action(
                            CONFIRM_DELETE,
                            palette,
                            stops,
                            window,
                            app,
                            move |window, app| {
                                delete_selected(t, &delete_state, &shell, window, app);
                            },
                        )
                        .h(px(28.0))
                        .px(px(12.0))
                        .bg(palette.danger)
                        .text_color(ui::white())
                        .child(t.delete),
                    ),
            )
    }
}
