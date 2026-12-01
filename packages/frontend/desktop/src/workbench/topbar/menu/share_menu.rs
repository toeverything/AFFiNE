//! Non-modal right-aligned `Share` popover (`LocalSharePage`, cloud `Publish to web`,
//! unified `Copy link | v` split button, and `Export` tab).

use affine_client::auth::AccountAccess;
use affine_i18n::Key;
use affine_store::CanonicalOrigin;
use ui::{
    AnyElement, Context, FontWeight, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, div, px, svg,
};
use ui_tokens::icons;

use crate::{
    DesktopFlexExt, DesktopPalette, DesktopShellView, WorkspaceKind,
    split_view::DocViewMode,
    workbench::motion::{effective_docked_inspector_width, effective_sidebar_width},
};

use super::{
    APP_TABS_HEIGHT, ControlId, DocTarget, HEADER_HEIGHT, OverlayKind, SPLIT_BREAKPOINT, button,
    doc_link::{ShareUrlBase, current_share_selection},
    export_menu, share_copy_link, share_publish,
};

const SHARE_MENU_WIDTH: f32 = 420.0;
const SHARE_MENU_MAX_HEIGHT: f32 = 562.0;

pub(super) fn render(
    shell: &DesktopShellView,
    target: &DocTarget,
    size: (f32, f32),
    palette: DesktopPalette,
    cx: &mut Context<DesktopShellView>,
) -> Option<AnyElement> {
    let overlay = shell.header_overlay.as_ref()?;
    let pane_idx = target.pane_index(shell)?;
    let (width, height) = size;
    let menu_width = (width - 16.0).clamp(0.0, SHARE_MENU_WIDTH);
    let (share_right, anchor_top) = share_anchor(shell, target, pane_idx, size);
    let left = (share_right - menu_width).clamp(8.0, (width - menu_width - 8.0).max(8.0));
    let is_local = shell.state.store.active_workspace().kind == WorkspaceKind::Local;
    let is_export_tab = matches!(overlay.kind, OverlayKind::ShareExport(_));
    let share_bounds = match &overlay.kind {
        OverlayKind::Share { bounds, .. } => Some(bounds.clone()),
        _ => None,
    };
    let card_h_est = share_bounds
        .as_ref()
        .and_then(|bounds| bounds.card.get())
        .map(|rect| f32::from(rect.size.height))
        .unwrap_or(if is_local { 232.0 } else { 320.0 });
    let top = if is_export_tab {
        anchor_top
    } else {
        anchor_top.min((height - card_h_est - 8.0).max(8.0))
    };
    let max_card_h = (height - top - 8.0).clamp(0.0, SHARE_MENU_MAX_HEIGHT);
    let menu_bounds = share_bounds.clone();

    let mut card = div()
        .id("desktop.header.share")
        .snapshot(
            ui::snap_id!("desktop.header.share"),
            Some(ui::snap_id!("desktop.shell.root")),
        )
        .track_focus(&shell.header_focus)
        .absolute()
        .left(px(left))
        .top(px(top))
        .w(px(menu_width))
        .flex()
        .flex_col()
        .gap(px(8.0))
        .p(px(12.0))
        .rounded(px(8.0))
        .border_1()
        .border_color(palette.border)
        .bg(palette.bg_elevated)
        .shadow(crate::theme_shadow(
            shell.state.theme,
            "--affine-menu-shadow",
        ))
        .text_color(palette.text_primary)
        .occlude()
        .on_mouse_down_out(
            cx.listener(move |shell, event: &ui::MouseDownEvent, window, cx| {
                if menu_bounds.as_ref().is_some_and(|bounds| {
                    [bounds.dropdown.get(), bounds.access_panel.get()]
                        .into_iter()
                        .flatten()
                        .any(|area| area.contains(&event.position))
                }) {
                    return;
                }
                shell.close_header_overlay(window, cx);
            }),
        )
        .child(export_menu::share_tabs(is_export_tab, palette, cx));
    if let Some(bounds) = &share_bounds {
        card = card.child(share_copy_link::bounds_probe(bounds.card.clone()));
    }
    card.style().max_size.height = Some(px(max_card_h).into());

    let mut dropdown: Option<AnyElement> = None;

    match &overlay.kind {
        OverlayKind::ShareExport(scroll) => {
            let is_page = shell.state.split.panes.get(pane_idx)?.active_mode() == DocViewMode::Page;
            card = card
                .overflow_hidden()
                .on_scroll(|_, _, cx| cx.stop_propagation())
                .child(export_menu::share_panel(
                    target, scroll, is_page, palette, cx,
                ));
        }
        OverlayKind::Share {
            choices,
            copied,
            picking_server,
            bounds,
        } => {
            let mode = shell.state.split.panes.get(pane_idx)?.active_mode();
            let selection = current_share_selection(shell, target, mode, cx);
            let origin = share_link_origin(shell, target);
            let cloud = shell.active_cloud_workspace();
            let base = match cloud.as_ref() {
                Some((account, workspace_id, shell_id, _)) if shell_id == &target.workspace => {
                    ShareUrlBase::Cloud {
                        origin: account.origin.as_str(),
                        workspace_id,
                    }
                }
                _ if shell.state.web_chrome => ShareUrlBase::Web(&origin),
                _ => ShareUrlBase::Native(&origin),
            };

            if is_local {
                card = card
                    .child(render_local_guidance_card(
                        shell,
                        *picking_server,
                        palette,
                        cx,
                    ))
                    .child(share_copy_link::render_split_button(
                        shell, target, mode, base, *choices, *copied, true, bounds, palette, cx,
                    ));
            } else {
                let publish_section = share_publish::render_publish_to_web_section(
                    shell, target, bounds, palette, cx,
                );
                card = card
                    .children(publish_section)
                    .child(
                        div()
                            .h(px(1.0))
                            .my(px(4.0))
                            .flex_shrink(0.0)
                            .bg(palette.border),
                    )
                    .child(share_copy_link::render_split_button(
                        shell, target, mode, base, *choices, *copied, false, bounds, palette, cx,
                    ));
            }

            if *choices {
                let dropdown_w = share_copy_link::SHARE_DROPDOWN_WIDTH.min(menu_width);
                let dropdown_left = (left + menu_width - dropdown_w)
                    .clamp(8.0, (width - dropdown_w - 8.0).max(8.0));
                let card_bottom = bounds
                    .card
                    .get()
                    .map(|rect| f32::from(rect.bottom()))
                    .unwrap_or(top + card_h_est);
                let trigger_top = bounds
                    .copy_group
                    .get()
                    .map(|rect| f32::from(rect.top()))
                    .unwrap_or(card_bottom - 45.0);
                let below_top = card_bottom + 4.0;
                let dropdown_top =
                    if below_top + share_copy_link::SHARE_DROPDOWN_HEIGHT <= height - 8.0 {
                        below_top
                    } else {
                        (trigger_top - 4.0 - share_copy_link::SHARE_DROPDOWN_HEIGHT).clamp(
                            8.0,
                            (height - share_copy_link::SHARE_DROPDOWN_HEIGHT - 8.0).max(8.0),
                        )
                    };
                dropdown = Some(share_copy_link::render_dropdown(
                    shell,
                    target,
                    mode,
                    base,
                    selection,
                    (dropdown_left, dropdown_top, dropdown_w),
                    bounds,
                    palette,
                    cx,
                ));
            } else {
                bounds.dropdown.set(None);
            }
        }
        _ => return None,
    }

    Some(
        div()
            .absolute()
            .inset_0()
            .child(card)
            .children(dropdown)
            .into_any_element(),
    )
}

fn share_anchor(
    shell: &DesktopShellView,
    target: &DocTarget,
    pane_idx: usize,
    (vp_w, vp_h): (f32, f32),
) -> (f32, f32) {
    let compact = vp_w < 700.0;
    let folded = vp_w < SPLIT_BREAKPOINT;
    let native_tabs_h = if shell.state.web_chrome {
        0.0
    } else {
        APP_TABS_HEIGHT
    };
    let sidebar_w = if shell.state.sidebar.open && !compact {
        effective_sidebar_width(vp_w, shell.state.sidebar.width)
    } else {
        0.0
    };
    let inspector_w =
        if shell.state.inspector_tab.is_some() && vp_w - sidebar_w >= 640.0 && !compact {
            effective_docked_inspector_width(vp_w, sidebar_w, shell.state.inspector_width)
        } else {
            0.0
        };
    let workbench_w = (vp_w - sidebar_w - inspector_w).max(0.0);
    let pane_count = shell.state.split.panes.len();
    let (pane_origin_x, pane_w) = if folded {
        (sidebar_w, workbench_w)
    } else {
        let fractions = shell.state.split.pane_fractions();
        let origin =
            sidebar_w + fractions.get(..pane_idx).into_iter().flatten().sum::<f32>() * workbench_w;
        let frac = fractions.get(pane_idx).copied().unwrap_or(1.0);
        (origin, workbench_w * frac)
    };
    let split_visible = pane_count > 1;
    let last = folded || pane_idx + 1 == pane_count;
    let journal = shell
        .state
        .store
        .get_doc(&target.doc)
        .is_some_and(|entry| entry.meta.journal_date.is_some() && !entry.meta.trashed);
    let compact_journal = journal && pane_w < if split_visible { 460.0 } else { 420.0 };
    let tight_journal = journal && pane_w < if split_visible { 400.0 } else { 340.0 };
    let tight_split_journal = tight_journal && split_visible;
    let inset = if tight_split_journal {
        4.0
    } else if compact_journal {
        5.0
    } else if pane_w < 360.0 {
        8.0
    } else {
        16.0
    };
    let gap = if compact_journal {
        2.0
    } else if pane_w < 500.0 {
        4.0
    } else {
        8.0
    };
    let icon_width = if tight_split_journal {
        20.0
    } else if tight_journal {
        24.0
    } else {
        32.0
    };
    let mut right = pane_origin_x + pane_w - inset;
    if split_visible {
        right -= icon_width + gap;
    }
    if last {
        right -= icon_width + gap;
    }
    if !journal && last && shell.state.web_chrome && shell.state.inspector_tab.is_none() {
        right -= 1.0 + gap;
    }
    let top = (native_tabs_h + HEADER_HEIGHT).min((vp_h - 8.0).max(8.0));
    (right, top)
}

fn share_link_origin(shell: &DesktopShellView, target: &DocTarget) -> String {
    if shell.state.web_chrome {
        playground::default_block_link_origin()
    } else {
        shell
            .editor_host
            .workspace_origins
            .get(&target.workspace)
            .cloned()
            .unwrap_or_else(playground::default_block_link_origin)
    }
}

fn has_active_cloud_account(shell: &DesktopShellView) -> bool {
    shell
        .cloud
        .active_scope
        .as_ref()
        .is_some_and(|scope| shell.cloud.access(scope) == AccountAccess::Active)
        || shell
            .cloud
            .accounts
            .keys()
            .any(|scope| shell.cloud.access(scope) == AccountAccess::Active)
}

fn render_local_guidance_card(
    shell: &DesktopShellView,
    picking_server: bool,
    palette: DesktopPalette,
    cx: &Context<DesktopShellView>,
) -> impl IntoElement {
    let tokens = crate::theme_tokens_for(shell.state.theme);
    let card_bg = crate::theme_color(
        tokens,
        "--affine-v2-layer-background-secondary",
        tokens.background_secondary,
    );
    let primary_bg = crate::theme_color(tokens, "--affine-v2-button-primary", tokens.text_primary);

    if picking_server {
        return render_server_picker(shell, card_bg, palette, cx);
    }

    let locale = shell.state.locale();
    let disabled = shell.cloud.busy || shell.state.store.is_readonly_sqlite();
    let mut enable_btn = div()
        .id("desktop.header.share.enable_cloud")
        .snapshot(
            ui::snap_id!("desktop.header.share.enable_cloud"),
            Some(ui::snap_id!("desktop.header.share.local_card")),
        )
        .snapshot_text(Key::CollabLocalShareEnableCloud.t(locale))
        .h(px(30.0))
        .px(px(12.0))
        .rounded(px(4.0))
        .bg(primary_bg)
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(12.0))
        .font_weight(FontWeight::MEDIUM)
        .text_color(ui::white())
        .child(Key::CollabLocalShareEnableCloud.t(locale));
    if disabled {
        enable_btn = enable_btn.opacity(0.45).cursor(ui::CursorStyle::Arrow);
    } else {
        enable_btn = enable_btn
            .tab_index(0)
            .cursor_pointer()
            .hover(move |style| style.bg(primary_bg.opacity(0.88)))
            .focus_visible(move |style| style.bg(primary_bg.opacity(0.88)))
            .on_click(cx.listener(|shell, _, window, cx| {
                if has_active_cloud_account(shell)
                    && shell.cloud.servers.len() > 1
                    && shell.cloud.move_request.is_none()
                {
                    if let Some(overlay) = &mut shell.header_overlay
                        && let OverlayKind::Share {
                            choices,
                            picking_server,
                            ..
                        } = &mut overlay.kind
                    {
                        *choices = false;
                        *picking_server = true;
                        cx.notify();
                    }
                } else {
                    shell.close_header_overlay(window, cx);
                    shell.open_enable_cloud(cx);
                }
            }));
    }

    let icon_tint = palette.accent.opacity(0.32);
    div()
        .id("desktop.header.share.local_card")
        .snapshot(
            ui::snap_id!("desktop.header.share.local_card"),
            Some(ui::snap_id!("desktop.header.share")),
        )
        .w_full()
        .min_h(px(84.0))
        .px(px(8.0))
        .py(px(12.0))
        .rounded(px(4.0))
        .bg(card_bg)
        .overflow_hidden()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(12.0))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(12.0))
                .child(
                    div()
                        .id("desktop.header.share.enable_cloud_desc")
                        .snapshot(
                            ui::snap_id!("desktop.header.share.enable_cloud_desc"),
                            Some(ui::snap_id!("desktop.header.share.local_card")),
                        )
                        .snapshot_text(Key::CollabLocalShareLocalCloudDescription.t(locale))
                        .px(px(6.0))
                        .text_size(px(12.0))
                        .line_height(px(20.0))
                        .text_color(palette.text_secondary)
                        .child(Key::CollabLocalShareLocalCloudDescription.t(locale)),
                )
                .child(div().flex().items_center().child(enable_btn)),
        )
        .child(
            div()
                .id("desktop.header.share.local_graphic")
                .snapshot(
                    ui::snap_id!("desktop.header.share.local_graphic"),
                    Some(ui::snap_id!("desktop.header.share.local_card")),
                )
                .w(px(104.0))
                .h(px(72.0))
                .flex_shrink(0.0)
                .flex()
                .items_center()
                .justify_center()
                .child(
                    svg()
                        .data(icons::PUBLISH.svg.as_bytes())
                        .size(px(64.0))
                        .text_color(icon_tint),
                ),
        )
}

fn render_server_picker(
    shell: &DesktopShellView,
    card_bg: ui::Hsla,
    palette: DesktopPalette,
    cx: &Context<DesktopShellView>,
) -> ui::Stateful<ui::Div> {
    let locale = shell.state.locale();
    let mut list = div()
        .id("desktop.header.share.local_card")
        .snapshot(
            ui::snap_id!("desktop.header.share.local_card"),
            Some(ui::snap_id!("desktop.header.share")),
        )
        .w_full()
        .p(px(12.0))
        .rounded(px(4.0))
        .bg(card_bg)
        .flex()
        .flex_col()
        .gap(px(8.0))
        .child(
            div()
                .id("desktop.header.share.server_picker_title")
                .snapshot(
                    ui::snap_id!("desktop.header.share.server_picker_title"),
                    Some(ui::snap_id!("desktop.header.share.local_card")),
                )
                .snapshot_text(Key::CollabLocalShareChooseServer.t(locale))
                .text_size(px(12.0))
                .line_height(px(18.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(palette.text_secondary)
                .child(Key::CollabLocalShareChooseServer.t(locale)),
        );
    for (index, entry) in shell.cloud.servers.iter().enumerate() {
        let label = if entry.is_self_hosted {
            entry.base_url.clone()
        } else {
            "AFFiNE Cloud".to_owned()
        };
        let base_url = entry.base_url.clone();
        let id = ControlId::new(
            ("share_server", index),
            ui::snap_id!("desktop.header.share.server.{index}"),
        );
        list = list.child(
            button(
                id,
                false,
                palette,
                cx.listener(move |shell, _, window, cx| {
                    let Ok(origin) = CanonicalOrigin::parse(&base_url) else {
                        return;
                    };
                    let active_scope = shell
                        .cloud
                        .accounts
                        .keys()
                        .find(|scope| {
                            scope.origin == origin
                                && shell.cloud.access(scope) == AccountAccess::Active
                        })
                        .cloned();
                    shell.close_header_overlay(window, cx);
                    if let Some(scope) = active_scope {
                        shell.cloud.active_scope = Some(scope);
                        shell.open_enable_cloud(cx);
                    } else {
                        shell.cloud.wake_sign_in_for_cloud = true;
                        shell.open_cloud_sign_in(Some(origin), None, String::new(), cx);
                    }
                }),
            )
            .snapshot_text(label.clone())
            .w_full()
            .h(px(30.0))
            .px(px(10.0))
            .rounded(px(4.0))
            .border_1()
            .border_color(palette.border)
            .bg(palette.bg_elevated)
            .text_size(px(13.0))
            .text_color(palette.text_primary)
            .child(div().w_full().flex().items_center().child(label)),
        );
    }
    list.child(
        div().w_full().flex().child(div().flex_1()).child(
            button(
                "desktop.header.share.server_cancel",
                false,
                palette,
                cx.listener(|shell, _, _, cx| {
                    if let Some(overlay) = &mut shell.header_overlay
                        && let OverlayKind::Share { picking_server, .. } = &mut overlay.kind
                    {
                        *picking_server = false;
                        cx.notify();
                    }
                }),
            )
            .snapshot_text(Key::CollabLocalShareCancel.t(locale))
            .h(px(28.0))
            .px(px(10.0))
            .text_size(px(12.0))
            .text_color(palette.text_secondary)
            .child(Key::CollabLocalShareCancel.t(locale)),
        ),
    )
}
