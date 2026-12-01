//! General access for a cloud document in the Share dialog.

use affine_client::remote::PublicDocViewMode;
use affine_i18n::Key;
use ui::prelude::FluentBuilder as _;
use ui::{Context, Div, FontWeight, InteractiveElement, ParentElement, Styled, div, px};
use ui_tokens::icons;

use crate::{
    DesktopFlexExt, DesktopPalette, DesktopShellView,
    motion::anchored_overlay::{AnchoredOverlay, OverlayPlacement},
    split_view::DocViewMode,
};

use super::{
    ControlId, DocTarget, OverlayKind, ShareOverlayBounds, button, glyph,
    share_copy_link::bounds_probe,
};

pub(super) fn render_publish_to_web_section(
    shell: &DesktopShellView,
    target: &DocTarget,
    bounds: &ShareOverlayBounds,
    palette: DesktopPalette,
    cx: &mut Context<DesktopShellView>,
) -> Option<Div> {
    if !shell.collab.has_publication_port {
        return None;
    }
    let (account, workspace_id, _, _) = shell.active_cloud_workspace()?;
    let binding = (account, workspace_id);
    let share = &shell.collab.share;
    let matches_doc = share.workspace.as_ref() == Some(&binding)
        && share.doc_id.as_deref() == Some(target.doc.as_str());
    let state = matches_doc.then(|| share.doc_share_state()).flatten();
    let is_public = state.is_some_and(|state| state.public);
    let enabled = matches_doc && share.can_toggle();
    let locale = shell.state.locale();
    let label = if is_public {
        Key::ShellSurfaceReadOnly.t(locale)
    } else {
        Key::ShellSurfaceNoAccess.t(locale)
    };

    let trigger_bounds = bounds.access_trigger.clone();
    let open = bounds.access_open.clone();
    let trigger = button(
        ControlId::new(
            "share-access-trigger",
            ui::snap_id!("desktop.header.share.publish_toggle"),
        ),
        !enabled,
        palette,
        cx.listener(move |shell, _, _, cx| {
            if let Some(overlay) = &mut shell.header_overlay
                && let OverlayKind::Share {
                    choices, bounds, ..
                } = &mut overlay.kind
            {
                open.set(!open.get());
                *choices = false;
                bounds.dropdown.set(None);
                bounds.access_panel.set(None);
                cx.notify();
            }
        }),
    )
    .relative()
    .h(px(30.0))
    .px(px(4.0))
    .gap(px(4.0))
    .snapshot_text(label)
    .child(bounds_probe(trigger_bounds))
    .child(label)
    .when(enabled, |trigger| {
        trigger.child(glyph(
            icons::ARROW_DOWN_SMALL.svg.as_bytes(),
            palette.text_secondary,
        ))
    });

    let mut panel = div()
        .snapshot(
            ui::snap_id!("desktop.header.share.publish_section"),
            Some("desktop.header.share"),
        )
        .flex()
        .flex_col()
        .gap(px(4.0))
        .text_size(px(13.0))
        .child(
            div()
                .px(px(4.0))
                .font_weight(FontWeight::MEDIUM)
                .child(Key::ShellSurfaceGeneralAccess.t(locale)),
        )
        .child(
            div()
                .pl(px(4.0))
                .flex()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .child(Key::ShellSurfaceAnyoneWithLink.t(locale))
                .child(trigger),
        );

    if enabled && bounds.access_open.get() {
        let theme = shell.state.theme;
        let close = bounds.access_open.clone();
        let area = bounds.access_panel.clone();
        let weak = cx.weak_entity();
        let rows = [
            (false, Key::ShellSurfaceNoAccess.t(locale), icons::LOCK),
            (true, Key::ShellSurfaceReadOnly.t(locale), icons::VIEW),
        ]
        .into_iter()
        .map(|(public, label, icon)| {
            let open = bounds.access_open.clone();
            let area = bounds.access_panel.clone();
            let target = target.clone();
            let binding = binding.clone();
            button(
                ControlId::new(
                    ("share-access-option", usize::from(public)),
                    ui::snap_id!("desktop.header.share.access.{public}"),
                ),
                false,
                palette,
                cx.listener(move |shell, _, _, cx| {
                    open.set(false);
                    area.set(None);
                    if shell.collab.share.workspace.as_ref() == Some(&binding)
                        && shell.collab.share.doc_id.as_deref() == Some(target.doc.as_str())
                        && shell
                            .collab
                            .share
                            .doc_share_state()
                            .is_some_and(|state| state.public != public)
                        && let Some(pane) = target.pane_index(shell)
                    {
                        let mode = match shell.state.split.panes[pane].active_mode() {
                            DocViewMode::Page => PublicDocViewMode::Page,
                            DocViewMode::Edgeless => PublicDocViewMode::Edgeless,
                        };
                        shell.toggle_doc_publication_in_mode(Some(mode), cx);
                    }
                    cx.notify();
                }),
            )
            .px(px(8.0))
            .gap(px(8.0))
            .snapshot_text(label)
            .child(glyph(icon.svg.as_bytes(), palette.text_secondary))
            .child(div().flex_1().child(label))
            .when(public == is_public, |row| {
                row.child(glyph(icons::DONE.svg.as_bytes(), palette.text_secondary))
            })
        });
        let menu = div()
            .id("share-access-menu")
            .flex()
            .flex_col()
            .min_w(px(148.0))
            .p(px(4.0))
            .border_1()
            .border_color(palette.border)
            .rounded(px(8.0))
            .bg(palette.bg_elevated)
            .shadow(crate::theme_shadow(theme, "--affine-menu-shadow"))
            .occlude()
            .children(rows);
        panel = panel.child(
            AnchoredOverlay::for_trigger(
                bounds.access_trigger.clone(),
                OverlayPlacement::End,
                menu,
            )
            .bounds_out(bounds.access_panel.clone())
            .priority(2)
            .on_dismiss(move |_, app| {
                close.set(false);
                area.set(None);
                let _ = weak.update(app, |_, cx| cx.notify());
            }),
        );
    } else {
        bounds.access_panel.set(None);
    }
    if matches_doc && let Some(error) = &share.error {
        panel = panel.child(
            div()
                .snapshot(
                    ui::snap_id!("desktop.header.share.publish_error"),
                    Some("desktop.header.share"),
                )
                .snapshot_text(error.clone())
                .text_color(palette.danger)
                .child(error.clone()),
        );
    }
    Some(panel)
}
