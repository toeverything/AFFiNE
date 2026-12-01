//! Cloud `Publish to web` section rendered inside the desktop `Share` dialog.

use affine_client::remote::PublicDocViewMode;
use ui::prelude::FluentBuilder as _;
use ui::{
    ClipboardItem, Context, Div, FontWeight, InteractiveElement, ParentElement,
    StatefulInteractiveElement, Styled, div, px,
};

use crate::{
    DesktopFlexExt, DesktopPalette, DesktopShellView, cloud::view::action_button,
    doc_store::WorkspaceKind,
};

pub(super) fn render_publish_to_web_section(
    shell: &DesktopShellView,
    doc_id: &str,
    palette: DesktopPalette,
    cx: &mut Context<DesktopShellView>,
) -> Option<Div> {
    if shell.state.store.active_workspace().kind != WorkspaceKind::Cloud
        || !shell.collab.has_publication_port
    {
        return None;
    }
    let binding = shell.active_cloud_workspace()?;
    let share = &shell.collab.share;
    let matches_doc = share.workspace.as_ref() == Some(&(binding.0.clone(), binding.1.clone()))
        && share.doc_id.as_deref() == Some(doc_id);
    if !matches_doc {
        return Some(
            div()
                .snapshot(
                    ui::snap_id!("desktop.header.share.publish_loading"),
                    Some("desktop.header.share"),
                )
                .p(px(12.0))
                .rounded(px(8.0))
                .border_1()
                .border_color(palette.border)
                .text_size(px(12.0))
                .text_color(palette.text_secondary)
                .child("Loading web publication settings..."),
        );
    }

    let state = share.doc_share_state();
    let is_public = state.is_some_and(|s| s.public);
    let can_toggle = share.can_toggle();
    let can_change_mode = share.can_change_mode();
    let current_mode = state.map_or(PublicDocViewMode::Page, |s| s.mode);
    let copied_public = share.copied_public;
    let public_address = shell.current_public_doc_address();
    let public_url = public_address
        .as_ref()
        .and_then(affine_client::remote::PublicDocAddress::to_share_url);

    let toggle_label = if share.is_busy() {
        "Updating..."
    } else if is_public {
        "Unpublish"
    } else {
        "Publish to web"
    };

    let toggle_btn = action_button(
        "desktop.header.share.publish_toggle",
        toggle_label,
        palette,
        !is_public,
        !can_toggle,
    )
    .when(can_toggle, |el| {
        el.on_click(cx.listener(|shell, _, _, cx| {
            shell.toggle_doc_publication(cx);
        }))
        .on_key_down(cx.listener(|shell, event: &ui::KeyDownEvent, window, cx| {
            if matches!(event.keystroke.key.as_str(), "enter" | "space")
                && !event.keystroke.modifiers.modified()
            {
                shell.toggle_doc_publication(cx);
                window.prevent_default();
                cx.stop_propagation();
            }
        }))
    });

    let mut panel = div()
        .snapshot(
            ui::snap_id!("desktop.header.share.publish_section"),
            Some("desktop.header.share"),
        )
        .w_full()
        .p(px(12.0))
        .rounded(px(8.0))
        .border_1()
        .border_color(palette.border)
        .bg(palette.bg_surface)
        .flex()
        .flex_col()
        .gap(px(10.0))
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(10.0))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .min_w_0()
                        .child(
                            div()
                                .text_size(px(13.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(palette.text_primary)
                                .child("Publish to web"),
                        )
                        .child(
                            div()
                                .text_size(px(12.0))
                                .text_color(palette.text_secondary)
                                .child(if is_public {
                                    "Anyone with the link can view this page read-only."
                                } else {
                                    "Share a read-only public link on the web."
                                }),
                        ),
                )
                .child(toggle_btn),
        );

    if is_public {
        let mut mode_picker = div().flex().items_center().gap(px(6.0));
        for (id, label, mode) in [
            (
                "desktop.header.share.public_mode.page",
                "Page",
                PublicDocViewMode::Page,
            ),
            (
                "desktop.header.share.public_mode.edgeless",
                "Edgeless",
                PublicDocViewMode::Edgeless,
            ),
        ] {
            let selected = current_mode == mode;
            mode_picker = mode_picker.child(
                action_button(id, label, palette, selected, !can_change_mode)
                    .flex_1()
                    .when(can_change_mode, |el| {
                        el.on_click(cx.listener(move |shell, _, _, cx| {
                            shell.set_doc_publication_mode(mode, cx);
                        }))
                        .on_key_down(cx.listener(
                            move |shell, event: &ui::KeyDownEvent, window, cx| {
                                if matches!(event.keystroke.key.as_str(), "enter" | "space")
                                    && !event.keystroke.modifiers.modified()
                                {
                                    shell.set_doc_publication_mode(mode, cx);
                                    window.prevent_default();
                                    cx.stop_propagation();
                                }
                            },
                        ))
                    }),
            );
        }
        panel = panel.child(mode_picker);

        if let Some(url) = public_url {
            let copy_url = url.clone();
            let mut actions = div().flex().items_center().gap(px(8.0)).child(
                action_button(
                    "desktop.header.share.copy_public",
                    if copied_public {
                        "Public link copied"
                    } else {
                        "Copy public link"
                    },
                    palette,
                    false,
                    false,
                )
                .flex_1()
                .on_click(cx.listener(move |shell, _, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(copy_url.clone()));
                    shell.collab.share.copied_public = true;
                    DesktopShellView::show_copied_link_toast(cx);
                    cx.notify();
                })),
            );
            if let Some(address) = public_address {
                actions = actions.child(
                    action_button(
                        "desktop.header.share.open_public",
                        "Preview",
                        palette,
                        false,
                        false,
                    )
                    .on_click(cx.listener(move |shell, _, window, cx| {
                        shell.close_header_overlay(window, cx);
                        shell.open_public_doc(address.clone(), cx);
                    })),
                );
            }
            panel = panel
                .child(
                    div()
                        .id("desktop.header.share.public_url")
                        .snapshot(
                            ui::snap_id!("desktop.header.share.public_url"),
                            Some("desktop.header.share"),
                        )
                        .snapshot_text(url.clone())
                        .px(px(8.0))
                        .py(px(6.0))
                        .rounded(px(6.0))
                        .bg(palette.bg_canvas)
                        .border_1()
                        .border_color(palette.border)
                        .text_size(px(11.0))
                        .text_color(palette.text_secondary)
                        .truncate()
                        .child(url),
                )
                .child(actions);
        }
    }

    if let Some(err) = &share.error {
        panel = panel.child(
            div()
                .id("desktop.header.share.publish_error")
                .snapshot(
                    ui::snap_id!("desktop.header.share.publish_error"),
                    Some("desktop.header.share"),
                )
                .snapshot_text(err.clone())
                .text_size(px(12.0))
                .text_color(palette.danger)
                .child(err.clone()),
        );
    }

    Some(panel)
}
