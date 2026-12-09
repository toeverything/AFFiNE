//! Unified `Copy link | v` split button and mode/selection dropdown inside the `Share` popover.

use std::{cell::Cell, rc::Rc};

use affine_i18n::Key;
#[cfg(not(target_arch = "wasm32"))]
use ui::ClipboardItem;
use ui::{
    AnyElement, Bounds, Context, FontWeight, InteractiveElement, IntoElement, ParentElement,
    Pixels, StatefulInteractiveElement, Styled, canvas, div, prelude::FluentBuilder as _, px, svg,
};
use ui_tokens::icons;

use crate::{
    DesktopFlexExt, DesktopPalette, DesktopShellView, peek_view::PeekSelection,
    split_view::DocViewMode,
};

use super::{
    DocTarget, OverlayKind, ShareOverlayBounds, button,
    doc_link::{ShareUrlBase, build_share_doc_url},
    glyph,
};

pub(super) const SHARE_DROPDOWN_WIDTH: f32 = 336.0;
pub(super) const SHARE_DROPDOWN_HEIGHT: f32 = 104.0;

pub(super) fn bounds_probe(bounds: Rc<Cell<Option<Bounds<Pixels>>>>) -> impl IntoElement {
    canvas(move |area, _, _| bounds.set(Some(area)), |_, (), _, _| {})
        .absolute()
        .inset_0()
}

#[allow(clippy::too_many_arguments)]
pub(super) fn render_split_button(
    shell: &DesktopShellView,
    target: &DocTarget,
    mode: DocViewMode,
    base: ShareUrlBase<'_>,
    choices: bool,
    copied: bool,
    secondary: bool,
    bounds: &ShareOverlayBounds,
    palette: DesktopPalette,
    cx: &Context<DesktopShellView>,
) -> impl IntoElement {
    let tokens = crate::theme_tokens_for(shell.state.theme);
    let primary_bg = crate::theme_color(tokens, "--affine-v2-button-primary", tokens.text_primary);
    let secondary_bg = crate::theme_color(
        tokens,
        "--affine-v2-button-secondary",
        tokens.background_primary,
    );
    let (group_bg, group_border, divider_bg, label_color, chevron_color, hover_bg) = if secondary {
        (
            secondary_bg,
            palette.border,
            palette.border,
            palette.text_primary,
            palette.text_secondary,
            palette.hover_color,
        )
    } else {
        (
            primary_bg,
            primary_bg,
            ui::white().opacity(0.24),
            ui::white(),
            ui::white(),
            ui::black().opacity(0.08),
        )
    };

    let default_mode = (mode == DocViewMode::Edgeless).then_some(mode);
    let default_link = build_share_doc_url(base, target, default_mode, None);
    let copy_target = target.clone();
    let locale = shell.state.locale();
    let copy_label = if copied {
        Key::CollabLocalShareCopiedLink.t(locale)
    } else {
        Key::CollabLocalShareCopyLink.t(locale)
    };

    let main_btn = div()
        .id("desktop.header.share.copy")
        .snapshot(
            ui::snap_id!("desktop.header.share.copy"),
            Some("desktop.header.share.copy_group"),
        )
        .snapshot_text(copy_label)
        .flex_1()
        .min_w_0()
        .h_full()
        .px(px(12.0))
        .flex()
        .items_center()
        .justify_center()
        .gap(px(6.0))
        .text_size(px(13.0))
        .font_weight(FontWeight::MEDIUM)
        .text_color(label_color)
        .tab_index(0)
        .cursor_pointer()
        .hover(move |style| style.bg(hover_bg))
        .focus_visible(move |style| style.bg(hover_bg))
        .on_click(cx.listener(move |shell, _, _, cx| {
            copy_share_link(&default_link, &copy_target, shell, cx);
        }))
        .when(copied, |el| {
            el.child(
                svg()
                    .data(icons::DONE.svg.as_bytes())
                    .size(px(14.0))
                    .text_color(label_color),
            )
        })
        .child(copy_label);

    let chevron_btn = div()
        .id("desktop.header.share.modes")
        .snapshot(
            ui::snap_id!("desktop.header.share.modes"),
            Some("desktop.header.share.copy_group"),
        )
        .relative()
        .w(px(32.0))
        .h_full()
        .flex_shrink(0.0)
        .flex()
        .items_center()
        .justify_center()
        .tab_index(0)
        .cursor_pointer()
        .when(choices, |el| el.bg(hover_bg))
        .hover(move |style| style.bg(hover_bg))
        .focus_visible(move |style| style.bg(hover_bg))
        .on_click(cx.listener(move |shell, _, _, cx| {
            if let Some(overlay) = &mut shell.header_overlay
                && let OverlayKind::Share {
                    choices: open,
                    copied,
                    bounds,
                    ..
                } = &mut overlay.kind
            {
                *open = !choices;
                *copied = false;
                if !*open {
                    bounds.dropdown.set(None);
                }
                cx.notify();
            }
        }))
        .child(bounds_probe(bounds.modes.clone()))
        .child(
            svg()
                .data(icons::ARROW_DOWN_SMALL.svg.as_bytes())
                .size(px(16.0))
                .text_color(chevron_color),
        );

    div()
        .id("desktop.header.share.copy_group")
        .snapshot(
            ui::snap_id!("desktop.header.share.copy_group"),
            Some("desktop.header.share"),
        )
        .relative()
        .w_full()
        .h(px(32.0))
        .mt(px(if secondary { 4.0 } else { 0.0 }))
        .rounded(px(4.0))
        .border_1()
        .border_color(group_border)
        .bg(group_bg)
        .overflow_hidden()
        .flex()
        .items_center()
        .child(bounds_probe(bounds.copy_group.clone()))
        .child(main_btn)
        .child(div().w(px(1.0)).h_full().flex_shrink(0.0).bg(divider_bg))
        .child(chevron_btn)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn render_dropdown(
    shell: &DesktopShellView,
    target: &DocTarget,
    mode: DocViewMode,
    base: ShareUrlBase<'_>,
    selection: Option<PeekSelection>,
    position: (f32, f32, f32),
    bounds: &ShareOverlayBounds,
    palette: DesktopPalette,
    cx: &Context<DesktopShellView>,
) -> AnyElement {
    let (left, top, width) = position;
    let page_link = build_share_doc_url(base, target, Some(DocViewMode::Page), None);
    let edgeless_link = build_share_doc_url(base, target, Some(DocViewMode::Edgeless), None);
    let selection_link = selection
        .as_ref()
        .map(|sel| build_share_doc_url(base, target, Some(mode), Some(sel)));
    let has_selection = selection_link.is_some();
    let locale = shell.state.locale();

    let row = |id: &'static str,
               label: &'static str,
               icon: icons::IconDef,
               link: Option<String>,
               disabled: bool| {
        let row_target = target.clone();
        let icon_color = if disabled {
            palette.text_muted
        } else {
            palette.text_secondary
        };
        let text_color = if disabled {
            palette.text_muted
        } else {
            palette.text_primary
        };
        button(
            id,
            disabled,
            palette,
            cx.listener(move |shell, _, _, cx| {
                if let Some(url) = &link {
                    copy_share_link(url, &row_target, shell, cx);
                }
            }),
        )
        .snapshot_text(label)
        .w_full()
        .h(px(30.0))
        .px(px(8.0))
        .rounded(px(4.0))
        .text_size(px(13.0))
        .text_color(text_color)
        .child(
            div()
                .flex()
                .w_full()
                .items_center()
                .gap(px(8.0))
                .child(glyph(icon.svg.as_bytes(), icon_color))
                .child(label),
        )
    };

    let modes_bounds = bounds.modes.clone();
    let card_bounds = bounds.card.clone();
    let dropdown_bounds = bounds.dropdown.clone();

    div()
        .id("desktop.header.share.menu")
        .snapshot(
            ui::snap_id!("desktop.header.share.menu"),
            Some("desktop.shell.root"),
        )
        .absolute()
        .left(px(left))
        .top(px(top))
        .w(px(width))
        .p(px(4.0))
        .rounded(px(8.0))
        .border_1()
        .border_color(palette.border)
        .bg(palette.bg_elevated)
        .shadow(crate::theme_shadow(
            shell.state.theme,
            "--affine-menu-shadow",
        ))
        .flex()
        .flex_col()
        .gap(px(2.0))
        .occlude()
        .on_mouse_down_out(
            cx.listener(move |shell, event: &ui::MouseDownEvent, _, cx| {
                let inside_modes = modes_bounds
                    .get()
                    .is_some_and(|rect| rect.contains(&event.position));
                let inside_card = card_bounds
                    .get()
                    .is_some_and(|rect| rect.contains(&event.position));
                if inside_card && !inside_modes {
                    if let Some(overlay) = &mut shell.header_overlay
                        && let OverlayKind::Share { choices, .. } = &mut overlay.kind
                        && *choices
                    {
                        *choices = false;
                        dropdown_bounds.set(None);
                        cx.notify();
                    }
                }
            }),
        )
        .child(bounds_probe(bounds.dropdown.clone()))
        .child(row(
            "desktop.header.share.page",
            Key::CollabLocalShareCopyPageLink.t(locale),
            icons::PAGE,
            Some(page_link),
            false,
        ))
        .child(row(
            "desktop.header.share.edgeless",
            Key::CollabLocalShareCopyEdgelessLink.t(locale),
            icons::EDGELESS,
            Some(edgeless_link),
            false,
        ))
        .child(row(
            "desktop.header.share.selection",
            Key::CollabLocalShareCopyBlockLink.t(locale),
            icons::BLOCK_LINK,
            selection_link,
            !has_selection,
        ))
        .into_any_element()
}

fn copy_share_link(
    link: &str,
    target: &DocTarget,
    shell: &mut DesktopShellView,
    cx: &mut Context<DesktopShellView>,
) {
    if link.is_empty() {
        return;
    }
    #[cfg(target_arch = "wasm32")]
    {
        dismiss_copy_choices(shell, target);
        cx.notify();
        let Some(promise) = start_browser_clipboard_write(link) else {
            apply_copy_outcome(shell, target, false, cx);
            return;
        };
        let target = target.clone();
        cx.spawn(async move |shell, cx| {
            let succeeded = promise.await.is_ok();
            let _ = shell.update(cx, |shell, cx| {
                apply_copy_outcome(shell, &target, succeeded, cx);
            });
        })
        .detach();
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        cx.write_to_clipboard(ClipboardItem::new_string(link.to_owned()));
        let succeeded = cx
            .read_from_clipboard()
            .and_then(|item| item.text())
            .as_deref()
            == Some(link);
        apply_copy_outcome(shell, target, succeeded, cx);
    }
}

#[cfg(target_arch = "wasm32")]
fn dismiss_copy_choices(shell: &mut DesktopShellView, target: &DocTarget) {
    if let Some(overlay) = &mut shell.header_overlay
        && overlay.target == *target
        && let OverlayKind::Share {
            choices, bounds, ..
        } = &mut overlay.kind
    {
        *choices = false;
        bounds.dropdown.set(None);
    }
}

#[cfg(target_arch = "wasm32")]
fn start_browser_clipboard_write(text: &str) -> Option<js_sys::Promise> {
    use wasm_bindgen::{JsCast as _, JsValue};

    let global = js_sys::global();
    let navigator = js_sys::Reflect::get(&global, &JsValue::from_str("navigator")).ok()?;
    if navigator.is_null_or_undefined() {
        return None;
    }
    let clipboard = js_sys::Reflect::get(&navigator, &JsValue::from_str("clipboard")).ok()?;
    if clipboard.is_null_or_undefined() {
        return None;
    }
    let write_text = js_sys::Reflect::get(&clipboard, &JsValue::from_str("writeText"))
        .ok()?
        .dyn_into::<js_sys::Function>()
        .ok()?;
    write_text
        .call1(&clipboard, &JsValue::from_str(text))
        .ok()?
        .dyn_into::<js_sys::Promise>()
        .ok()
}

fn apply_copy_outcome(
    shell: &mut DesktopShellView,
    target: &DocTarget,
    succeeded: bool,
    cx: &mut Context<DesktopShellView>,
) {
    if succeeded {
        let locale = shell.state.locale();
        shell.show_toast(Key::CollabLocalShareCopiedToast.t(locale), cx);
    }
    if let Some(overlay) = &mut shell.header_overlay
        && overlay.target == *target
        && let OverlayKind::Share {
            choices,
            copied,
            picking_server,
            bounds,
        } = &mut overlay.kind
    {
        *choices = false;
        bounds.dropdown.set(None);
        if succeeded {
            *copied = true;
            *picking_server = false;
        } else {
            *copied = false;
        }
    }
    cx.notify();
}

#[cfg(test)]
mod tests {
    use ui_tokens::ThemeMode;

    use super::*;
    use crate::{
        DesktopAppState, editor_host::tests::open_test_shell, workbench::topbar::HeaderOverlay,
    };

    fn active_target(shell: &DesktopShellView) -> DocTarget {
        let pane = shell.state.split.active();
        DocTarget {
            doc: pane.active_route().doc_id().unwrap().to_owned(),
            workspace: shell.state.store.active_workspace().id.clone(),
            pane: pane.id,
            tab: pane.active_tab().id,
        }
    }

    #[test]
    fn clipboard_rejection_keeps_uncopied_state_and_emits_no_toast() {
        let state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-06");
        let (_, app, handle, window) = open_test_shell(state, 1280, 800);
        let target = app.update(|app| {
            handle
                .update(app, |shell, window, cx| {
                    let target = active_target(shell);
                    shell.show_header_overlay(HeaderOverlay::share(target.clone()), window, cx);
                    if let Some(overlay) = &mut shell.header_overlay
                        && let OverlayKind::Share { choices, .. } = &mut overlay.kind
                    {
                        *choices = true;
                    }
                    apply_copy_outcome(shell, &target, false, cx);
                    target
                })
                .unwrap()
        });
        window.request_frame();
        app.update(|app| {
            handle
                .update(app, |shell, window, cx| {
                    assert!(matches!(
                        shell.header_overlay.as_ref().unwrap().kind,
                        OverlayKind::Share {
                            choices: false,
                            copied: false,
                            picking_server: false,
                            ..
                        }
                    ));
                    let snapshot = window.frame_snapshot();
                    assert_eq!(
                        snapshot.elements["desktop.header.share.copy"]
                            .text
                            .as_deref(),
                        Some("Copy Link")
                    );
                    assert!(
                        !snapshot.elements.contains_key("desktop.workbench.toast"),
                        "rejected clipboard write must not show copied toast"
                    );

                    // Success settlement flips state to copied and emits toast.
                    apply_copy_outcome(shell, &target, true, cx);
                })
                .unwrap();
        });
        window.request_frame();
        app.update(|app| {
            handle
                .update(app, |shell, window, _| {
                    assert!(matches!(
                        shell.header_overlay.as_ref().unwrap().kind,
                        OverlayKind::Share {
                            choices: false,
                            copied: true,
                            picking_server: false,
                            ..
                        }
                    ));
                    let snapshot = window.frame_snapshot();
                    assert_eq!(
                        snapshot.elements["desktop.header.share.copy"]
                            .text
                            .as_deref(),
                        Some("Copied to clipboard")
                    );
                    assert_eq!(
                        snapshot.elements["desktop.workbench.toast"].text.as_deref(),
                        Some("Copied link to clipboard")
                    );
                })
                .unwrap();
        });
    }

    #[test]
    fn empty_link_and_closed_overlay_settlement_are_safe_noops() {
        let state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-06");
        let (_, app, handle, window) = open_test_shell(state, 1280, 800);
        app.update(|app| {
            handle
                .update(app, |shell, window, cx| {
                    let target = active_target(shell);
                    shell.show_header_overlay(HeaderOverlay::share(target.clone()), window, cx);
                    copy_share_link("", &target, shell, cx);
                    assert!(matches!(
                        shell.header_overlay.as_ref().unwrap().kind,
                        OverlayKind::Share { copied: false, .. }
                    ));
                    shell.close_header_overlay(window, cx);
                    apply_copy_outcome(shell, &target, false, cx);
                    assert!(shell.header_overlay.is_none());
                })
                .unwrap();
        });
        window.request_frame();
        app.update(|app| {
            handle
                .update(app, |_, window, _| {
                    assert!(
                        !window
                            .frame_snapshot()
                            .elements
                            .contains_key("desktop.workbench.toast")
                    );
                })
                .unwrap();
        });
    }
}
