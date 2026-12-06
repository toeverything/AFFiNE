//! iOS 27 multi-document workspace drawer (`pane_corner = 38pt`, fixed short title,
//! `44×44pt` concentric circular liquid-glass close control, workspace identity + sync card,
//! live typed document filter, Favorites, Recent Documents, All Docs list, and New Document action).

use affine_client::WorkspaceSyncStatus;
use ui::{
    Context, Direction, ElementInputHandler, FocusHandle, Hsla, InteractiveElement, IntoElement,
    ParentElement, StatefulInteractiveElement, Styled, Window, canvas, div, px, svg,
};
use ui_kit::LogicalStyled;
use ui_tokens::icons;

use crate::{
    state::{DRAWER_FILTER_TEXT_SIZE, MobileAppState, MobileSheet},
    strings::MobileStrings,
};

use super::{
    A11yBoundsMap, MobileFlexExt, MobilePalette, MobileShellView, a11y_bounds_probe,
    field_text::{FieldText, LineText, field_text},
    row_dir,
};

/// Localized sync status badge label and its foreground and background colors.
fn sync_status_badge(
    status: WorkspaceSyncStatus,
    strings: &'static MobileStrings,
    palette: MobilePalette,
) -> (String, Hsla, Hsla) {
    let (fg, bg) = match status {
        WorkspaceSyncStatus::Synced | WorkspaceSyncStatus::Syncing { .. } => {
            (palette.accent, palette.accent_soft)
        }
        WorkspaceSyncStatus::Connecting
        | WorkspaceSyncStatus::ReconnectScheduled { .. }
        | WorkspaceSyncStatus::Offline => (palette.text_secondary, palette.bg_pill),
        WorkspaceSyncStatus::AuthRequired | WorkspaceSyncStatus::PermissionRevoked => {
            (palette.danger, palette.danger_soft)
        }
    };
    (strings.sync_status_label(status), fg, bg)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn render_workspace_drawer(
    state: &MobileAppState,
    viewport_w: f32,
    viewport_h: f32,
    progress: f32,
    accepts_input: bool,
    (text_focus, focused): (&FocusHandle, bool),
    palette: MobilePalette,
    dir: Direction,
    strings: &'static MobileStrings,
    a11y_bounds: &A11yBoundsMap,
    window: &Window,
    cx: &mut Context<MobileShellView>,
) -> impl IntoElement {
    let p = progress.clamp(0.0, 1.0);
    let compact = viewport_h < 460.0;
    let is_tablet = viewport_w >= 720.0 && !compact;
    let ws = state.active_workspace();
    let (sync_label, sync_fg, sync_bg) = sync_status_badge(ws.sync_status, strings, palette);
    let sections = state.drawer_sections();
    let (favorites, recent, all_docs) = (&sections.favorites, &sections.recent, &sections.all_docs);

    // Liquid-glass concentric circular close button (`44×44pt`, `r=22pt`, iOS 27 standard).
    let glass_bg = Hsla {
        a: 0.72,
        ..palette.bg_pill
    };
    let mut close_btn = div()
        .id("mobile.drawer.close_btn")
        .snapshot("mobile.drawer.close_btn", Some("mobile.sheet.panel"))
        .relative()
        .w(px(44.0))
        .h(px(44.0))
        .flex_shrink(0.0)
        .rounded(px(22.0))
        .bg(glass_bg)
        .border_1()
        .border_color(palette.border)
        .flex()
        .items_center()
        .justify_center()
        .child(a11y_bounds_probe(
            "mobile.drawer.close_btn",
            a11y_bounds.clone(),
        ))
        .child(
            svg()
                .data(if is_tablet {
                    icons::CLOSE.svg.as_bytes()
                } else if dir.is_rtl() {
                    icons::ARROW_RIGHT_SMALL.svg.as_bytes()
                } else {
                    icons::ARROW_LEFT_SMALL.svg.as_bytes()
                })
                .w(px(16.0))
                .h(px(16.0))
                .text_color(palette.text_primary),
        );
    if accepts_input {
        close_btn = close_btn.on_click(cx.listener(|this, _, _, cx| {
            let t = this.now_ms(cx);
            this.state.close_sheet(t);
            cx.notify();
        }));
    }

    // Header: fixed short centered Semibold title + concentric 44pt liquid-glass close & account controls.
    let account_info = state.cloud.active_account_info();
    let mut account_btn = div()
        .id("mobile.drawer.account_btn")
        .snapshot("mobile.drawer.account_btn", Some("mobile.sheet.panel"))
        .relative()
        .w(px(44.0))
        .h(px(44.0))
        .flex_shrink(0.0)
        .rounded(px(22.0))
        .bg(if account_info.is_some() {
            palette.accent_soft
        } else {
            glass_bg
        })
        .border_1()
        .border_color(palette.border)
        .flex()
        .items_center()
        .justify_center()
        .child(a11y_bounds_probe(
            "mobile.drawer.account_btn",
            a11y_bounds.clone(),
        ))
        .child(if let Some(info) = account_info {
            div()
                .text_size(px(13.0))
                .font_weight(ui::FontWeight::SEMIBOLD)
                .text_color(palette.accent)
                .child(info.initials())
                .into_any_element()
        } else {
            svg()
                .data(icons::SETTINGS.svg.as_bytes())
                .w(px(16.0))
                .h(px(16.0))
                .text_color(palette.text_primary)
                .into_any_element()
        });
    if accepts_input {
        account_btn = account_btn.on_click(cx.listener(|this, _, _, cx| {
            let t = this.now_ms(cx);
            if this.state.cloud.active_account_info().is_some() {
                this.state.open_sheet_from(
                    MobileSheet::Account,
                    Some("mobile.drawer.account_btn"),
                    t,
                );
            } else {
                this.state.open_sign_in_sheet(
                    None,
                    Some(MobileSheet::WorkspaceDrawer),
                    Some("mobile.drawer.account_btn"),
                    t,
                );
            }
            cx.notify();
        }));
    }

    let header_row = row_dir(dir)
        .w_full()
        .h(px(44.0))
        .flex_shrink(0.0)
        .justify_between()
        .child(close_btn)
        .child(
            div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(16.0))
                .text_color(palette.text_primary)
                .child(strings.drawer_title),
        )
        .child(account_btn);

    // Top concentric workspace identity & live sync status card (`r = 22pt`, `38 - 16 = 22`).
    let mut switch_ws_btn = div()
        .id("mobile.drawer.switch_ws_btn")
        .snapshot("mobile.drawer.switch_ws_btn", Some("mobile.sheet.panel"))
        .relative()
        .h(px(44.0))
        .min_w(px(44.0))
        .px(px(12.0))
        .rounded(px(14.0))
        .bg(palette.bg_pill)
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(12.0))
        .text_color(palette.text_primary)
        .child(a11y_bounds_probe(
            "mobile.drawer.switch_ws_btn",
            a11y_bounds.clone(),
        ))
        .child(strings.switch_workspace);
    if accepts_input {
        switch_ws_btn = switch_ws_btn.on_click(cx.listener(|this, _, _, cx| {
            let t = this.now_ms(cx);
            this.state.open_sheet_from(
                MobileSheet::WorkspaceSelector,
                Some("mobile.drawer.switch_ws_btn"),
                t,
            );
            cx.notify();
        }));
    }

    let members_btn = state.active_workspace_is_cloud().then(|| {
        super::collab_widgets::tappable(
            div()
                .h(px(44.0))
                .min_w(px(44.0))
                .px(px(12.0))
                .rounded(px(14.0))
                .bg(palette.bg_pill)
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(12.0))
                .text_color(palette.text_primary)
                .child(strings.collab.members_title),
            "mobile.drawer.members_btn".to_string(),
            accepts_input,
            a11y_bounds,
            cx,
        )
    });

    let ws_card = row_dir(dir)
        .w_full()
        .p(px(12.0))
        .rounded(px(22.0))
        .bg(palette.bg_canvas)
        .border_1()
        .border_color(palette.border)
        .justify_between()
        .gap(px(8.0))
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .flex()
                .flex_col()
                .gap(px(4.0))
                .child(
                    div()
                        .w_full()
                        .text_size(px(15.0))
                        .text_color(palette.text_primary)
                        .align_start_for(dir)
                        .overflow_hidden()
                        .child(ws.summary.name.clone()),
                )
                .child(
                    row_dir(dir).gap(px(6.0)).child(
                        div()
                            .id("mobile.drawer.sync_badge")
                            .snapshot("mobile.drawer.sync_badge", Some("mobile.sheet.panel"))
                            .px(px(8.0))
                            .py(px(2.0))
                            .rounded(px(10.0))
                            .bg(sync_bg)
                            .text_size(px(11.0))
                            .text_color(sync_fg)
                            .child(sync_label),
                    ),
                ),
        )
        .children(members_btn)
        .child(switch_ws_btn);

    // Live filter field + New Document action row.
    let filter_bar = render_filter_field(
        state,
        accepts_input,
        text_focus,
        focused,
        palette,
        dir,
        strings,
        a11y_bounds,
        window,
        cx,
    );

    let mut new_doc_btn = row_dir(dir)
        .id("mobile.drawer.new_doc_btn")
        .snapshot("mobile.drawer.new_doc_btn", Some("mobile.sheet.panel"))
        .relative()
        .h(px(44.0))
        .min_w(px(44.0))
        .px(px(12.0))
        .rounded(px(14.0))
        .bg(palette.accent)
        .gap(px(6.0))
        .flex_shrink(0.0)
        .child(a11y_bounds_probe(
            "mobile.drawer.new_doc_btn",
            a11y_bounds.clone(),
        ))
        .child(
            svg()
                .data(icons::PLUS.svg.as_bytes())
                .w(px(16.0))
                .h(px(16.0))
                .text_color(ui::white()),
        );
    if viewport_w >= 360.0 {
        new_doc_btn = new_doc_btn.child(
            div()
                .text_size(px(13.0))
                .text_color(ui::white())
                .child(strings.new_doc_label),
        );
    }
    if accepts_input {
        new_doc_btn = new_doc_btn.on_click(cx.listener(|this, _, _, cx| {
            let t = this.now_ms(cx);
            this.state.close_sheet(t);
            this.create_doc_action(None, t);
            cx.notify();
        }));
    }

    let action_row = row_dir(dir)
        .w_full()
        .gap(px(8.0))
        .child(filter_bar)
        .child(new_doc_btn);

    let build_doc_group = |heading: &str,
                           prefix: &str,
                           items: &[(String, String)],
                           show_star: bool,
                           max_items: usize|
     -> ui::Div {
        let mut box_el = div()
            .w_full()
            .rounded(px(20.0))
            .bg(palette.bg_canvas)
            .border_1()
            .border_color(palette.border)
            .flex()
            .flex_col()
            .overflow_hidden();

        for (idx, (doc_id, title)) in items.iter().take(max_items).enumerate() {
            let row_id = format!("mobile.drawer.{prefix}.{doc_id}");
            let click_doc_id = doc_id.clone();
            let mut row = row_dir(dir)
                .id(row_id.clone())
                .snapshot(row_id.clone(), Some("mobile.sheet.panel"))
                .relative()
                .w_full()
                .h(px(44.0))
                .flex_shrink(0.0)
                .ps(px(14.0), dir)
                .pe(px(14.0), dir)
                .gap(px(8.0))
                .overflow_hidden()
                .child(a11y_bounds_probe(row_id, a11y_bounds.clone()));
            if show_star {
                row = row.child(
                    svg()
                        .data(icons::FAVORITED.svg.as_bytes())
                        .w(px(13.0))
                        .h(px(13.0))
                        .text_color(palette.accent),
                );
            }
            row = row.child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .text_size(px(13.0))
                    .text_color(palette.text_primary)
                    .align_start_for(dir)
                    .overflow_hidden()
                    .child(title.clone()),
            );
            if accepts_input {
                row = row.on_click(cx.listener(move |this, _, _, cx| {
                    let t = this.now_ms(cx);
                    this.state.open_document(&click_doc_id, t);
                    cx.notify();
                }));
            }
            if idx > 0 {
                row = row.border_t(px(1.0)).border_color(palette.border);
            }
            box_el = box_el.child(row);
        }

        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(5.0))
            .child(
                div()
                    .w_full()
                    .ps(px(4.0), dir)
                    .text_size(px(11.0))
                    .text_color(palette.text_secondary)
                    .align_start_for(dir)
                    .child(heading.to_string()),
            )
            .child(box_el)
    };

    let mut body = div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(if compact { 8.0 } else { 10.0 }))
        .overflow_hidden()
        .child(ws_card);

    if !compact && !ws.summary.is_cloud {
        let local_ws_id = ws.summary.id.clone();
        let mut enable_cloud_btn = row_dir(dir)
            .id("mobile.drawer.enable_cloud_btn")
            .snapshot("mobile.drawer.enable_cloud_btn", Some("mobile.sheet.panel"))
            .relative()
            .w_full()
            .h(px(44.0))
            .flex_shrink(0.0)
            .px(px(12.0))
            .rounded(px(14.0))
            .bg(palette.accent_soft)
            .gap(px(8.0))
            .child(a11y_bounds_probe(
                "mobile.drawer.enable_cloud_btn",
                a11y_bounds.clone(),
            ))
            .child(
                svg()
                    .data(icons::PLUS.svg.as_bytes())
                    .w(px(14.0))
                    .h(px(14.0))
                    .text_color(palette.accent),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .truncate()
                    .text_size(px(13.0))
                    .font_weight(ui::FontWeight::MEDIUM)
                    .text_color(palette.accent)
                    .align_start_for(dir)
                    .child(strings.enable_cloud_start),
            );
        if accepts_input {
            enable_cloud_btn = enable_cloud_btn.on_click(cx.listener(move |this, _, _, cx| {
                let t = this.now_ms(cx);
                this.state.start_enable_cloud_for_workspace(
                    &local_ws_id,
                    Some("mobile.drawer.enable_cloud_btn"),
                    t,
                );
                cx.notify();
            }));
        }
        body = body.child(enable_cloud_btn);
    }

    body = body.child(action_row);

    if compact {
        if !all_docs.is_empty() {
            body = body.child(build_doc_group(
                strings.all_docs_heading,
                "doc",
                all_docs,
                false,
                2,
            ));
        }
    } else {
        if !favorites.is_empty() {
            body = body.child(build_doc_group(
                strings.favorites,
                "fav",
                favorites,
                true,
                2,
            ));
        }
        if !recent.is_empty() && viewport_h >= 720.0 {
            body = body.child(build_doc_group(
                strings.recent_docs,
                "recent",
                recent,
                false,
                2,
            ));
        }
        if !all_docs.is_empty() {
            body = body.child(build_doc_group(
                strings.all_docs_heading,
                "doc",
                all_docs,
                false,
                if is_tablet { 6 } else { 3 },
            ));
        }
    }

    let scrim_bg = Hsla {
        a: palette.scrim.a * p,
        ..palette.scrim
    };

    let mut panel = div()
        .id("mobile.sheet.panel")
        .snapshot("mobile.sheet.panel", Some("mobile.sheet.backdrop"))
        .relative()
        .p(px(16.0))
        .rounded(px(38.0))
        .bg(palette.bg_elevated)
        .border_1()
        .border_color(palette.border)
        .opacity(p)
        .flex()
        .flex_col()
        .gap(px(if compact { 8.0 } else { 12.0 }))
        .overflow_hidden()
        .child(a11y_bounds_probe("app.sheet.dialog", a11y_bounds.clone()));

    if is_tablet {
        panel = panel.w(px(360.0)).h(px((viewport_h - 32.0).max(260.0)));
    } else if compact {
        // A short landscape drawer spends no height on the grabber.
        panel = panel.w_full().max_h(px((viewport_h - 24.0).max(180.0)));
    } else {
        panel = panel
            .w_full()
            .max_h(px((viewport_h - 24.0).max(180.0)))
            .child(
                div().w_full().flex().justify_center().child(
                    div()
                        .w(px(36.0))
                        .h(px(4.0))
                        .rounded(px(2.0))
                        .bg(palette.border),
                ),
            );
    }

    panel = panel.child(header_row).child(body);
    if accepts_input {
        panel = panel.on_click(cx.listener(|_, _, _, cx| cx.stop_propagation()));
    }

    let mut backdrop = div()
        .id("mobile.sheet.backdrop")
        .snapshot("mobile.sheet.backdrop", Some("mobile.shell.root"))
        .absolute()
        .inset_0()
        .bg(scrim_bg)
        .flex();
    backdrop = if is_tablet {
        backdrop.flex_row().items_center().p(px(16.0)).child(panel)
    } else {
        backdrop.flex_col().justify_end().child(panel)
    };
    if accepts_input {
        backdrop = backdrop.occlude().on_click(cx.listener(|this, _, _, cx| {
            let t = this.now_ms(cx);
            this.state.close_sheet(t);
            cx.notify();
        }));
    }
    backdrop
}

/// The drawer filter: a text field that filters the document groups as the user types, with a
/// clear button while it holds text.
#[allow(clippy::too_many_arguments)]
fn render_filter_field(
    state: &MobileAppState,
    accepts_input: bool,
    text_focus: &FocusHandle,
    focused: bool,
    palette: MobilePalette,
    dir: Direction,
    strings: &'static MobileStrings,
    a11y_bounds: &A11yBoundsMap,
    window: &Window,
    cx: &mut Context<MobileShellView>,
) -> ui::Stateful<ui::Div> {
    let filter = &state.drawer_filter;
    let text = field_text(
        FieldText {
            id: "mobile.drawer.filter_bar",
            line: LineText {
                text: filter,
                selection: state.drawer_filter_selection.clone(),
                reversed: state.drawer_filter_reversed,
                preedit: state.drawer_filter_preedit.clone(),
                focused,
                text_size: DRAWER_FILTER_TEXT_SIZE,
                masked: false,
            },
            placeholder: strings.drawer_filter_placeholder,
            scroll: state.drawer_filter_scroll,
            scroll_slot: |state| &mut state.drawer_filter_scroll,
        },
        palette,
        dir,
        window,
        cx,
    );

    let mut field = row_dir(dir)
        .id("mobile.drawer.filter_bar")
        .snapshot("mobile.drawer.filter_bar", Some("mobile.sheet.panel"))
        .relative()
        .flex_1()
        .min_w(px(0.0))
        .h(px(44.0))
        .ps(px(12.0), dir)
        .pe(px(if filter.is_empty() { 12.0 } else { 0.0 }), dir)
        .rounded(px(14.0))
        .bg(if focused {
            palette.accent_soft
        } else {
            palette.bg_pill
        })
        .gap(px(8.0))
        .overflow_hidden()
        .child(a11y_bounds_probe(
            "mobile.drawer.filter_bar",
            a11y_bounds.clone(),
        ))
        .child(
            svg()
                .data(icons::SEARCH.svg.as_bytes())
                .mirror_in_rtl(true)
                .w(px(15.0))
                .h(px(15.0))
                .flex_shrink(0.0)
                .text_color(palette.text_muted),
        )
        .child(text);
    if accepts_input {
        let entity = cx.entity();
        let handle = text_focus.clone();
        field = field
            .on_click(cx.listener(|this, event, window, cx| {
                this.click_field(event, window, cx);
            }))
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, (), window, cx| {
                        window.handle_input(
                            &handle,
                            ElementInputHandler::new(bounds, entity.clone()),
                            cx,
                        );
                    },
                )
                .absolute()
                .inset_0(),
            );
    }
    if !filter.is_empty() {
        let mut clear = div()
            .id("mobile.drawer.filter_clear_btn")
            .snapshot("mobile.drawer.filter_clear_btn", Some("mobile.sheet.panel"))
            .relative()
            .w(px(44.0))
            .h(px(44.0))
            .flex_shrink(0.0)
            .flex()
            .items_center()
            .justify_center()
            .child(a11y_bounds_probe(
                "mobile.drawer.filter_clear_btn",
                a11y_bounds.clone(),
            ))
            .child(
                svg()
                    .data(icons::CLOSE.svg.as_bytes())
                    .w(px(14.0))
                    .h(px(14.0))
                    .text_color(palette.text_secondary),
            );
        if accepts_input {
            clear = clear.on_click(cx.listener(|this, _, _, cx| {
                this.state.set_drawer_filter("");
                cx.stop_propagation();
                cx.notify();
            }));
        }
        field = field.child(clear);
    }
    field
}
