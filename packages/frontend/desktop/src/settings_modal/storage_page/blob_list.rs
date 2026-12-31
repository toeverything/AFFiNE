//! The unused blob list of the workspace storage settings.

use std::rc::Rc;

use affine_i18n::Key;
use ui::{
    App, Div, ElementId, Entity, FontWeight, InteractiveElement, MouseButton, ParentElement,
    SharedString, Stateful, StatefulInteractiveElement, Styled, Window, div, px,
};
use ui_i18n::Locale;
use ui_tokens::{file_icons::file_icon_svg, icons};

use super::{
    blobs::{BlobOwner, UnusedBlob, UnusedBlobs, delete_selected, reload},
    format_bytes,
};
use crate::{
    DesktopFlexExt, DesktopPalette,
    confirm_modal::{
        ConfirmAction, ConfirmFocus, ConfirmIds, ConfirmKey, ConfirmModal, ConfirmSnapshots,
        OverlayScroll, confirm_key, float_confirm,
    },
    settings_modal::{
        MODAL_ID, SettingsModal,
        controls::{FocusStop, FocusStops, focus_stop_named, section},
        navigation::action,
    },
};

const STATE: &str = "storage-unused-blobs-state";
const SECTION: &str = "desktop.settings.storage.unused_blobs";
const RETRY: &str = "desktop.settings.storage.unused_blobs.retry";
const ERROR: &str = "desktop.settings.storage.unused_blobs.error";
const BLOCKED: &str = "desktop.settings.storage.unused_blobs.blocked";
const SELECT_ALL: &str = "desktop.settings.storage.unused_blobs.select_all";
const DELETE: &str = "desktop.settings.storage.unused_blobs.delete";
const CONFIRM: &str = "desktop.settings.storage.unused_blobs.confirm";
const CONFIRM_DELETE: &str = "desktop.settings.storage.unused_blobs.confirm_delete";
const CANCEL_DELETE: &str = "desktop.settings.storage.unused_blobs.cancel_delete";

const FILE_ICON_SIZE: f32 = 40.0;

fn file_preview(
    kind: &str,
    palette: DesktopPalette,
    window: &mut Window,
    app: &mut App,
) -> ui::AnyElement {
    use ui::IntoElement as _;

    let image = ui_kit::polychrome_svg::svg_render_image_sized(
        file_icon_svg(kind),
        FILE_ICON_SIZE,
        FILE_ICON_SIZE,
        window,
        app,
    );
    if let Some(image) = image {
        ui::img(image).size(px(FILE_ICON_SIZE)).into_any_element()
    } else {
        ui::svg()
            .data(icons::ATTACHMENT.svg.as_bytes())
            .size(px(FILE_ICON_SIZE))
            .text_color(palette.text_secondary)
            .into_any_element()
    }
}

struct BlobPrompt {
    buttons: ConfirmFocus,
    scroll: OverlayScroll,
    opener: Option<ui::FocusHandle>,
    initial: bool,
}

impl BlobPrompt {
    fn keyed(window: &mut Window, app: &mut App) -> Entity<Self> {
        window.use_keyed_state("storage-delete-prompt", app, |_, cx| Self {
            buttons: ConfirmFocus::new(cx),
            scroll: OverlayScroll::default(),
            opener: None,
            initial: false,
        })
    }
}
const PREVIOUS: &str = "desktop.settings.storage.unused_blobs.previous";
const NEXT: &str = "desktop.settings.storage.unused_blobs.next";

pub(super) fn unused_blobs_section_title(locale: Locale, blocked: bool) -> Option<&'static str> {
    blocked.then_some(Key::SettingsStorageUnusedBlobs.t(locale))
}

/// A focusable button whose ID the caller makes, for the rows of the list.
fn row_button(
    id: ElementId,
    snapshot: ui::SnapshotId,
    stop: FocusStop,
    palette: DesktopPalette,
    window: &Window,
    activate: impl Fn(ui::Modifiers, &mut Window, &mut App) + Clone + 'static,
) -> Stateful<Div> {
    let handle = stop.handle.clone();
    let click = activate.clone();
    div()
        .id(id)
        .snapshot(snapshot, Some(ui::snap_id!("{MODAL_ID}")))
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
        .on_click(move |event, window, app| click(event.modifiers(), window, app))
        .child(stop.probe())
        .on_key_down(move |event, window, app| {
            if matches!(event.keystroke.key.as_str(), "enter" | "space")
                && !event.keystroke.modifiers.modified()
            {
                stop.reveal(window);
                activate(ui::Modifiers::default(), window, app);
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
        let locale = shell.state().locale();
        let owner = shell.blob_owner()?;
        // A server that cannot manage the files of its workspaces gets no section.
        if owner == BlobOwner::Cloud && shell.collab_runtime.blob_management.is_none() {
            return None;
        }
        let list_blocker = shell.blob_list_blocker(locale, &owner);
        let delete_blocker = shell.blob_delete_blocker(locale, &owner);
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
            reload(locale, &state, &self.shell, owner.clone(), window, app);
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
                .child(format!(
                    "{} ({count})",
                    Key::SettingsStorageUnusedBlobs.t(locale)
                ))
        } else {
            let mut header = div().flex().flex_wrap().items_center().gap(px(8.0)).child(
                div()
                    .flex_1()
                    .font_weight(FontWeight::MEDIUM)
                    .child(affine_i18n::settings_storage_selected(locale, &selected)),
            );
            if selected < count {
                let select_state = state.clone();
                header = header.child(
                    action(SELECT_ALL, palette, stops, window, app, move |_, app| {
                        select_state.update(app, |blobs, cx| {
                            if !blobs.deleting {
                                blobs.selected =
                                    blobs.blobs.iter().map(|blob| blob.key.clone()).collect();
                                blobs.anchor = None;
                                cx.notify();
                            }
                        });
                    })
                    .h(px(28.0))
                    .px(px(10.0))
                    .bg(palette.accent_soft)
                    .child(affine_i18n::settings_storage_select_all(locale, &count)),
                );
            }
            let delete_state = state.clone();
            let prompt = BlobPrompt::keyed(window, app);
            let shell = self.shell.clone();
            let expected = owner.clone();
            let allowed = delete_blocker.is_none() && !busy;
            header.child(
                action(DELETE, palette, stops, window, app, move |window, app| {
                    if allowed
                        && shell
                            .read(app)
                            .blob_delete_blocker(locale, &expected)
                            .is_none()
                        && !shell.read(app).is_workspace_readonly()
                    {
                        let opener = window.focused(app);
                        prompt.update(app, |prompt, _| {
                            prompt.opener = opener;
                            prompt.scroll = OverlayScroll::default();
                            prompt.initial = true;
                        });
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
                .child(if deleting {
                    Key::SettingsStorageDeleting.t(locale)
                } else {
                    Key::SettingsStorageDelete.t(locale)
                }),
            )
        };
        // A blocked list has no count to show, so keep the plain section title there only.
        let section_title = unused_blobs_section_title(locale, list_blocker.is_some());
        if list_blocker.is_none() {
            rows.push(header.min_h(px(28.0)));
        }

        if let Some(reason) = list_blocker {
            rows.push(
                self.blob_note(reason, false)
                    .snapshot(ui::snap_id!("{BLOCKED}"), Some(ui::snap_id!("{MODAL_ID}")))
                    .snapshot_text(reason),
            );
        } else if loading && count == 0 {
            rows.push(self.blob_note(Key::SettingsStorageChecking.t(locale), false));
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
                            .snapshot(ui::snap_id!("{ERROR}"), Some(ui::snap_id!("{MODAL_ID}")))
                            .snapshot_text(error),
                    )
                    .child(
                        action(RETRY, palette, stops, window, app, move |window, app| {
                            reload(
                                locale,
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
                        .child(Key::SettingsStorageRetry.t(locale)),
                    ),
            );
        } else if count == 0 {
            rows.push(self.blob_note(Key::SettingsStorageEmpty.t(locale), false));
        } else {
            rows.push(self.blob_rows(locale, &state, stops, window, app));
        }

        if selected > 0
            && let Some(reason) = delete_blocker
        {
            rows.push(self.blob_note(reason, false));
        }
        if let Some(notice) = state.read(app).notice.clone() {
            let (text, failed) = match notice {
                Ok(text) => (text, false),
                Err(text) => (text, true),
            };
            rows.push(
                div()
                    .snapshot(
                        ui::snap_id!("{SECTION}.notice"),
                        Some(ui::snap_id!("{MODAL_ID}")),
                    )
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
        locale: Locale,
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
        const COLUMNS: usize = 3;
        let count = entries.len();
        let mut list = div().flex().flex_col().gap(px(8.0));
        let mut row = div().flex().gap(px(8.0));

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
            row = row.child(
                row_button(
                    id,
                    ui::snap_id!("{SECTION}.row.{index}"),
                    stop,
                    palette,
                    window,
                    move |modifiers, _, app| {
                        toggle_state.update(app, |blobs, cx| {
                            let additive = modifiers.platform || modifiers.control;
                            if blobs.select_row(&key, modifiers.shift, additive) {
                                cx.notify();
                            }
                        });
                    },
                )
                .snapshot_text(ui::snap_id!("{}\n{info}", blob.key))
                .flex_1()
                .min_w_0()
                .flex_col()
                .items_start()
                .p(px(8.0))
                .gap(px(4.0))
                .bg(if checked {
                    palette.accent_soft
                } else {
                    palette.bg_surface
                })
                .border_color(palette.border)
                .child(
                    div()
                        .w_full()
                        .h(px(56.0))
                        .relative()
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(6.0))
                        .bg(palette.bg_canvas)
                        .child(file_preview(kind, palette, window, app))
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
                                .absolute()
                                .top(px(5.0))
                                .right(px(5.0))
                                .size(px(16.0))
                                .text_color(if checked {
                                    palette.accent
                                } else {
                                    palette.text_secondary
                                }),
                        ),
                )
                .child(
                    div()
                        .w_full()
                        .truncate()
                        .min_w_0()
                        .text_size(px(13.0))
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
            if (index + 1).is_multiple_of(COLUMNS) {
                list = list.child(row);
                row = div().flex().gap(px(8.0));
            }
        }
        if !count.is_multiple_of(COLUMNS) {
            list = list.child(row.children((count % COLUMNS..COLUMNS).map(|_| {
                div()
                    .flex_1()
                    .min_w_0()
                    .p(px(8.0))
                    .border_1()
                    .border_color(ui::transparent_black())
            })));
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
                                blobs.anchor = None;
                                cx.notify();
                            });
                        })
                        .h(px(28.0))
                        .px(px(10.0))
                        .opacity(if page == 0 { 0.5 } else { 1.0 })
                        .child(Key::SettingsStoragePrevious.t(locale)),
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
                                blobs.anchor = None;
                                cx.notify();
                            });
                        })
                        .h(px(28.0))
                        .px(px(10.0))
                        .opacity(if page + 1 == pages { 0.5 } else { 1.0 })
                        .child(Key::SettingsStorageNext.t(locale)),
                    ),
            );
        }
        list
    }

    pub(in crate::settings_modal) fn blob_confirm_overlay(
        &self,
        window: &mut Window,
        app: &mut App,
    ) -> Option<ui::AnyElement> {
        let state = window.use_keyed_state(STATE, app, |_, _| UnusedBlobs::default());
        let blobs = state.read(app);
        if !blobs.confirming || blobs.deleting {
            return None;
        }
        let owner = blobs.owner.clone()?;
        let selected = blobs.selected.len();
        let view = self.shell.read(app);
        if selected == 0 || view.blob_owner().as_ref() != Some(&owner) {
            state.update(app, |blobs, _| blobs.confirming = false);
            return None;
        }
        let language = view.state().display_language.clone();
        let theme = view.state().theme;
        let locale = Locale::parse(&language);
        let writable =
            !view.is_workspace_readonly() && view.blob_delete_blocker(locale, &owner).is_none();
        let prompt = BlobPrompt::keyed(window, app);
        if let Some(focus) = prompt.update(app, |prompt, _| {
            std::mem::take(&mut prompt.initial).then(|| prompt.buttons.initial(writable).clone())
        }) {
            window.focus(&focus, app);
        }

        let cancel_state = state.clone();
        let cancel_prompt = prompt.clone();
        let dismiss: ConfirmAction = Rc::new(move |window, app| {
            cancel_state.update(app, |blobs, cx| {
                blobs.confirming = false;
                cx.notify();
            });
            if let Some(opener) = cancel_prompt.update(app, |prompt, _| prompt.opener.take()) {
                window.focus(&opener, app);
            }
        });
        let shell = self.shell.clone();
        let accept_dismiss = dismiss.clone();
        let accept: ConfirmAction = Rc::new(move |window, app| {
            let view = shell.read(app);
            let blobs = state.read(app);
            let permitted = blobs.confirming
                && blobs.owner.as_ref() == Some(&owner)
                && !view.is_workspace_readonly()
                && view.blob_delete_blocker(locale, &owner).is_none();
            accept_dismiss(window, app);
            if permitted {
                delete_selected(locale, &state, &shell, window, app);
            }
        });
        let buttons = prompt.read(app).buttons.clone();
        buttons.settle(writable, window, app);
        let data = prompt.read(app);
        let viewport = window.viewport_size();
        let card = ConfirmModal {
            ids: ConfirmIds {
                dialog: "storage-delete-dialog",
                close: "storage-delete-close",
                cancel: "storage-delete-cancel",
                confirm: "storage-delete-confirm",
                close_icon: ui::snap_id!("{CONFIRM}.close.icon"),
                title: ui::snap_id!("{CONFIRM}.title"),
                body: ui::snap_id!("{CONFIRM}.body"),
                description: ui::snap_id!("{CONFIRM}.description"),
            },
            title: Key::SettingsStorageDeleteTitle.t(locale).into(),
            description: Key::SettingsStorageDeleteWarning.t(locale).into(),
            confirm_label: Key::SettingsStorageDelete.t(locale).into(),
            language: &language,
            writable,
            focus: &data.buttons,
            scroll: &data.scroll,
            entity: self.shell.entity_id(),
            viewport: (viewport.width.into(), viewport.height.into()),
            theme,
            palette: self.palette,
            dismiss: dismiss.clone(),
            confirm: accept.clone(),
        }
        .render_with_snapshots(
            ConfirmSnapshots {
                dialog: ui::snap_id!("{CONFIRM}"),
                close: ui::snap_id!("{CONFIRM}.close"),
                cancel: ui::snap_id!("{CANCEL_DELETE}"),
                confirm: ui::snap_id!("{CONFIRM_DELETE}"),
            },
            Some(window),
        );
        let keyboard_dismiss = dismiss.clone();
        let layer = div()
            .id("storage-delete-layer")
            .capture_key_down(move |event, window, app| {
                match confirm_key(&buttons, writable, event, window, app) {
                    Some(ConfirmKey::Dismiss) => keyboard_dismiss(window, app),
                    Some(ConfirmKey::Confirm) => accept(window, app),
                    None => {}
                }
            });
        Some(float_confirm(
            layer,
            "storage-delete-backdrop",
            card,
            (self.palette, viewport),
            (&dismiss, false),
        ))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use ui::{AppContext as _, Application, DevicePixels, HeadlessPlatform, WindowOptions};
    use ui_kit::polychrome_svg::svg_render_image_at_size;
    use ui_tokens::{
        ThemeMode,
        file_icons::{FILE_ICON_JPEG, FILE_ICON_NONE, FILE_ICON_PDF, FILE_ICON_TXT},
    };

    use super::{FILE_ICON_SIZE, UnusedBlob, file_icon_svg, file_preview};

    const KINDS: [&str; 5] = ["jpeg", "pdf", "txt", "x-unknown", ""];

    fn file_preview_image(kind: &str, scale_factor: f32) -> Arc<ui::RenderImage> {
        let svg = file_icon_svg(kind);
        svg_render_image_at_size(svg, FILE_ICON_SIZE, FILE_ICON_SIZE, scale_factor).expect(kind)
    }

    struct Blank;

    impl ui::Render for Blank {
        fn render(
            &mut self,
            _: &mut ui::Window,
            _: &mut ui::Context<Self>,
        ) -> impl ui::IntoElement {
            ui::div()
        }
    }

    #[test]
    fn blob_mime_types_map_to_the_file_icons_used_by_blob_management() {
        for (mime, expected) in [
            ("image/jpeg", FILE_ICON_JPEG),
            ("application/pdf", FILE_ICON_PDF),
            ("text/markdown", FILE_ICON_TXT),
            ("application/octet-stream", FILE_ICON_NONE),
            ("application/x-unknown", FILE_ICON_NONE),
            ("", FILE_ICON_NONE),
        ] {
            let blob = UnusedBlob {
                key: "blob".into(),
                mime: mime.into(),
                size: 1,
            };
            assert_eq!(file_icon_svg(blob.kind()), expected, "{mime}");
        }
    }

    #[test]
    fn file_previews_fill_the_icon_box_at_each_device_scale_and_fall_back_to_the_none_icon() {
        for (scale_factor, side) in [(1.0, 40u32), (2.0, 80), (3.0, 120)] {
            let size = ui::size(DevicePixels::from(side), DevicePixels::from(side));
            for kind in KINDS {
                let image = file_preview_image(kind, scale_factor);
                let again = file_preview_image(kind, scale_factor);
                assert!(Arc::ptr_eq(&image, &again), "{kind} {scale_factor}x");
                assert!(image.size(0) == size, "{kind} {scale_factor}x");
            }
        }
        let unknown = file_preview_image("x-unknown", 2.0);
        let none = svg_render_image_at_size(FILE_ICON_NONE, FILE_ICON_SIZE, FILE_ICON_SIZE, 2.0)
            .expect("none icon");
        let pixels = unknown.as_bytes(0).expect("pixels");
        assert!(!pixels.is_empty());
        assert_eq!(pixels, none.as_bytes(0).expect("none pixels"));
    }

    #[test]
    fn file_previews_render_in_a_retina_window_from_the_shared_cache() {
        let platform = HeadlessPlatform::new(320, 240, 2.0);
        let app = Application::with_platform(platform).run_embedded(|_| {});
        let palette = crate::palette_for(ThemeMode::Light);
        app.update(|cx| {
            let handle = cx
                .open_window(WindowOptions::default(), |_, cx| cx.new(|_| Blank))
                .expect("window");
            handle
                .update(cx, |_, window, cx| {
                    assert_eq!(window.scale_factor(), 2.0);
                    for kind in KINDS {
                        let before = file_preview_image(kind, 2.0);
                        drop(file_preview(kind, palette, window, cx));
                        let after = file_preview_image(kind, 2.0);
                        assert!(Arc::ptr_eq(&before, &after), "{kind}");
                    }
                })
                .expect("window update");
        });
    }
}
