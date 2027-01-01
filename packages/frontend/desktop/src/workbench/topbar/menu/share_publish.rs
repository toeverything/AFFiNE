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
    widgets::menu_item::{MenuRowKind, menu_check, menu_surface},
};

use super::{
    ControlId, DocTarget, OverlayKind, ShareOverlayBounds, button, glyph, menu_item,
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
    shell.active_cloud_workspace()?;
    let share = shell.active_share_slot(&target.doc);
    let is_public = share
        .and_then(|share| share.doc_share_state())
        .is_some_and(|state| state.public);
    let enabled =
        !shell.workspace_sharing_disabled() && share.is_some_and(|share| share.can_toggle());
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
            Some(ui::snap_id!("desktop.header.share")),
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
            let selected = public == is_public;
            menu_item(
                ControlId::new(
                    ("share-access-option", usize::from(public)),
                    ui::snap_id!("desktop.header.share.access.{public}"),
                ),
                label,
                icon,
                if selected {
                    MenuRowKind::Accent
                } else {
                    MenuRowKind::Normal
                },
                palette,
                cx.listener(move |shell, _, _, cx| {
                    open.set(false);
                    area.set(None);
                    if shell.workspace_sharing_disabled() {
                        cx.notify();
                        return;
                    }
                    if shell
                        .active_share_slot(&target.doc)
                        .and_then(|share| share.doc_share_state())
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
            .when(selected, |row| row.child(menu_check(palette)))
        });
        let menu = menu_surface("share-access-menu", theme, palette).children(rows);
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
    if let Some(error) = share.and_then(|share| share.error.as_ref()) {
        panel = panel.child(
            div()
                .snapshot(
                    ui::snap_id!("desktop.header.share.publish_error"),
                    Some(ui::snap_id!("desktop.header.share")),
                )
                .snapshot_text(error.clone())
                .text_color(palette.danger)
                .child(error.clone()),
        );
    }
    Some(panel)
}
