//! Grouped Mobile Settings cards (`General`, `Workspace`, `Editor`, `About`, and signed-in
//! `Sign out`).

use affine_client::AccountAccess;
use affine_i18n::Key;
use ui::{
    Context, Direction, InteractiveElement, IntoElement, ParentElement, StatefulInteractiveElement,
    Styled, div, px, svg,
};
use ui_kit::{LogicalStyled, bidi_isolate};
use ui_tokens::{IconDef, icons};

use crate::{
    Locale,
    state::{
        EDITOR_VERSION_ROW_ID, MobileAppState, SettingRowInteraction, SettingsGroupId,
        SettingsOthersLink,
    },
};

use super::{
    A11yBoundsMap, MobileFlexExt, MobilePalette, MobileShellView, a11y_bounds_probe, row_dir,
};

pub(super) struct GroupRenderCtx<'a> {
    pub locale: Locale,
    pub palette: MobilePalette,
    pub dir: Direction,
    pub a11y_bounds: &'a A11yBoundsMap,
    pub scroll_y: f32,
    pub avail_h: f32,
}

impl GroupRenderCtx<'_> {
    pub(super) fn row_in_viewport(&self, y_top: f32, height: f32) -> bool {
        y_top >= self.scroll_y - 0.5 && (y_top + height) <= self.scroll_y + self.avail_h - 16.0
    }
}

fn section_shell(title: &str, gctx: &GroupRenderCtx<'_>, card: ui::Div) -> ui::Div {
    div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(6.0))
        .child(
            div()
                .w_full()
                .ps(px(6.0), gctx.dir)
                .pe(px(6.0), gctx.dir)
                .text_size(px(12.0))
                .font_weight(ui::FontWeight::MEDIUM)
                .text_color(gctx.palette.text_secondary)
                .align_start_for(gctx.dir)
                .child(title.to_string()),
        )
        .child(card)
}

fn group_card(palette: MobilePalette) -> ui::Div {
    div()
        .w_full()
        .rounded(px(14.0))
        .bg(palette.bg_surface)
        .border_1()
        .border_color(palette.border)
        .flex()
        .flex_col()
        .overflow_hidden()
}

fn render_group_row(
    state: &MobileAppState,
    group: SettingsGroupId,
    icon: IconDef,
    top_border: bool,
    y_top: f32,
    gctx: &GroupRenderCtx<'_>,
    cx: &mut Context<MobileShellView>,
) -> ui::AnyElement {
    let palette = gctx.palette;
    let dir = gctx.dir;
    let value = state.setting_value(group);
    let display_value = if dir.is_rtl() {
        bidi_isolate(&value)
    } else {
        value
    };
    let interaction = group.interaction();
    let row_id = group.a11y_id();
    let label = crate::locale_format::SETTINGS_GROUPS[group as usize].t(gctx.locale);
    let in_viewport = gctx.row_in_viewport(y_top, 44.0);

    let trailing: ui::AnyElement = match interaction {
        SettingRowInteraction::Cycle | SettingRowInteraction::Sheet(_) => row_dir(dir)
            .min_w(px(0.0))
            .gap(px(4.0))
            .child(
                div()
                    .min_w(px(0.0))
                    .truncate()
                    .text_size(px(13.0))
                    .text_color(palette.text_secondary)
                    .child(display_value),
            )
            .child(
                svg()
                    .data(icons::ARROW_RIGHT_SMALL.svg.as_bytes())
                    .mirror_in_rtl(true)
                    .w(px(16.0))
                    .h(px(16.0))
                    .flex_shrink(0.0)
                    .text_color(palette.text_muted),
            )
            .into_any_element(),
        SettingRowInteraction::Info => div()
            .min_w(px(0.0))
            .truncate()
            .text_size(px(13.0))
            .text_color(palette.text_secondary)
            .child(display_value)
            .into_any_element(),
    };

    let mut row = row_dir(dir)
        .id(row_id.clone())
        .relative()
        .w_full()
        .h(px(44.0))
        .flex_shrink(0.0)
        .ps(px(14.0), dir)
        .pe(px(12.0), dir)
        .justify_between()
        .gap(px(10.0))
        .overflow_hidden()
        .child(a11y_bounds_probe(row_id.clone(), gctx.a11y_bounds.clone()))
        .child(
            row_dir(dir)
                .min_w(px(0.0))
                .gap(px(10.0))
                .child(
                    svg()
                        .data(icon.svg.as_bytes())
                        .w(px(18.0))
                        .h(px(18.0))
                        .flex_shrink(0.0)
                        .text_color(palette.text_secondary),
                )
                .child(
                    div()
                        .min_w(px(0.0))
                        .truncate()
                        .text_size(px(14.0))
                        .text_color(palette.text_primary)
                        .child(label),
                ),
        )
        .child(trailing);

    if in_viewport {
        row = row.snapshot(row_id, Some("mobile.shell.root"));
    }
    if interaction != SettingRowInteraction::Info {
        row = row.on_click(cx.listener(move |this, _, _, cx| {
            let t = this.now_ms(cx);
            this.state.activate_setting(group, t);
            cx.notify();
        }));
    }
    if top_border {
        row = row.border_t(px(1.0)).border_color(palette.border);
    }
    row.into_any_element()
}

pub(super) fn render_general_group(
    state: &MobileAppState,
    gctx: &GroupRenderCtx<'_>,
    y_top: f32,
    cx: &mut Context<MobileShellView>,
) -> ui::Div {
    let row0_y = y_top + 26.0;
    let card = group_card(gctx.palette)
        .child(render_group_row(
            state,
            SettingsGroupId::Appearance,
            icons::APPEARANCE,
            false,
            row0_y,
            gctx,
            cx,
        ))
        .child(render_group_row(
            state,
            SettingsGroupId::FontStyle,
            icons::TEXT,
            true,
            row0_y + 44.0,
            gctx,
            cx,
        ))
        .child(render_group_row(
            state,
            SettingsGroupId::Language,
            icons::PUBLISH,
            true,
            row0_y + 88.0,
            gctx,
            cx,
        ));
    section_shell(Key::MobileAuthSectionGeneral.t(gctx.locale), gctx, card)
}

pub(super) fn render_workspace_group(
    state: &MobileAppState,
    gctx: &GroupRenderCtx<'_>,
    y_top: f32,
    cx: &mut Context<MobileShellView>,
) -> ui::Div {
    let palette = gctx.palette;
    let dir = gctx.dir;
    let ws = state.active_workspace();
    let ws_name = ws.summary.name.clone();
    let ws_badge = if ws.summary.is_cloud {
        Key::MobileAuthWorkspaceCloudBadge.t(gctx.locale)
    } else {
        Key::MobileAuthWorkspaceLocalBadge.t(gctx.locale)
    };
    let docs_sub =
        affine_i18n::mobile_auth_workspace_docs(gctx.locale, ws.active_doc_count() as u64);
    let ws_row_id = SettingsGroupId::Workspace.a11y_id();
    let header_y = y_top + 26.0;

    let mut ws_header = row_dir(dir)
        .id(ws_row_id.clone())
        .relative()
        .w_full()
        .h(px(54.0))
        .flex_shrink(0.0)
        .ps(px(14.0), dir)
        .pe(px(12.0), dir)
        .justify_between()
        .gap(px(10.0))
        .overflow_hidden()
        .on_click(cx.listener(|this, _, _, cx| {
            let t = this.now_ms(cx);
            this.state.activate_setting(SettingsGroupId::Workspace, t);
            cx.notify();
        }))
        .child(a11y_bounds_probe(
            ws_row_id.clone(),
            gctx.a11y_bounds.clone(),
        ))
        .child(
            row_dir(dir)
                .flex_1()
                .min_w(px(0.0))
                .gap(px(10.0))
                .child(
                    div()
                        .w(px(32.0))
                        .h(px(32.0))
                        .flex_shrink(0.0)
                        .rounded(px(8.0))
                        .bg(palette.accent_soft)
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            svg()
                                .data(if ws.summary.is_cloud {
                                    icons::PUBLISH.svg.as_bytes()
                                } else {
                                    icons::LOCAL_WORKSPACE.svg.as_bytes()
                                })
                                .w(px(16.0))
                                .h(px(16.0))
                                .text_color(palette.accent),
                        ),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .flex()
                        .flex_col()
                        .gap(px(1.0))
                        .child(
                            row_dir(dir)
                                .w_full()
                                .gap(px(6.0))
                                .child(
                                    div()
                                        .min_w(px(0.0))
                                        .truncate()
                                        .text_size(px(14.0))
                                        .font_weight(ui::FontWeight::MEDIUM)
                                        .text_color(palette.text_primary)
                                        .child(ws_name),
                                )
                                .child(
                                    div()
                                        .flex_shrink(0.0)
                                        .px(px(6.0))
                                        .py(px(1.0))
                                        .rounded(px(6.0))
                                        .bg(palette.bg_pill)
                                        .text_size(px(10.0))
                                        .text_color(palette.text_secondary)
                                        .child(ws_badge),
                                ),
                        )
                        .child(
                            div()
                                .w_full()
                                .truncate()
                                .text_size(px(11.0))
                                .text_color(palette.text_secondary)
                                .align_start_for(dir)
                                .child(docs_sub),
                        ),
                ),
        )
        .child(
            svg()
                .data(icons::ARROW_RIGHT_SMALL.svg.as_bytes())
                .mirror_in_rtl(true)
                .w(px(16.0))
                .h(px(16.0))
                .flex_shrink(0.0)
                .text_color(palette.text_muted),
        );
    if gctx.row_in_viewport(header_y, 54.0) {
        ws_header = ws_header.snapshot(ws_row_id, Some("mobile.shell.root"));
    }

    let sync_y = header_y + 54.0;
    let storage_y = sync_y + 44.0;
    let mut card = group_card(palette)
        .child(ws_header)
        .child(render_group_row(
            state,
            SettingsGroupId::SyncOffline,
            icons::SAVE,
            true,
            sync_y,
            gctx,
            cx,
        ))
        .child(render_group_row(
            state,
            SettingsGroupId::Storage,
            icons::FOLDER,
            true,
            storage_y,
            gctx,
            cx,
        ));

    if ws.summary.is_cloud {
        let members_y = storage_y + 44.0;
        let members_id = "mobile.settings.row.members";
        let mut members_row = row_dir(dir)
            .id(members_id)
            .relative()
            .w_full()
            .h(px(44.0))
            .flex_shrink(0.0)
            .ps(px(14.0), dir)
            .pe(px(12.0), dir)
            .border_t(px(1.0))
            .border_color(palette.border)
            .justify_between()
            .gap(px(10.0))
            .overflow_hidden()
            .on_click(cx.listener(|this, _, _, cx| {
                this.open_members_action(Some(members_id), cx);
                cx.notify();
            }))
            .child(a11y_bounds_probe(members_id, gctx.a11y_bounds.clone()))
            .child(
                row_dir(dir)
                    .min_w(px(0.0))
                    .gap(px(10.0))
                    .child(
                        svg()
                            .data(icons::COLLABORATION.svg.as_bytes())
                            .w(px(18.0))
                            .h(px(18.0))
                            .flex_shrink(0.0)
                            .text_color(palette.text_secondary),
                    )
                    .child(
                        div()
                            .min_w(px(0.0))
                            .truncate()
                            .text_size(px(14.0))
                            .text_color(palette.text_primary)
                            .child(Key::MobileAuthWorkspaceMembersLabel.t(gctx.locale)),
                    ),
            )
            .child(
                row_dir(dir)
                    .gap(px(4.0))
                    .child(
                        div()
                            .text_size(px(13.0))
                            .text_color(palette.text_secondary)
                            .child(Key::MobileAuthWorkspaceMembersAction.t(gctx.locale)),
                    )
                    .child(
                        svg()
                            .data(icons::ARROW_RIGHT_SMALL.svg.as_bytes())
                            .mirror_in_rtl(true)
                            .w(px(16.0))
                            .h(px(16.0))
                            .flex_shrink(0.0)
                            .text_color(palette.text_muted),
                    ),
            );
        if gctx.row_in_viewport(members_y, 44.0) {
            members_row = members_row.snapshot(members_id, Some("mobile.shell.root"));
        }
        card = card.child(members_row);
    }

    section_shell(Key::MobileAuthSectionWorkspace.t(gctx.locale), gctx, card)
}

pub(super) fn render_editor_group(
    state: &MobileAppState,
    gctx: &GroupRenderCtx<'_>,
    y_top: f32,
    cx: &mut Context<MobileShellView>,
) -> ui::Div {
    let row0_y = y_top + 26.0;
    let card = group_card(gctx.palette)
        .child(render_group_row(
            state,
            SettingsGroupId::Editor,
            icons::PROPERTY,
            false,
            row0_y,
            gctx,
            cx,
        ))
        .child(render_group_row(
            state,
            SettingsGroupId::Experimental,
            icons::EDIT,
            true,
            row0_y + 44.0,
            gctx,
            cx,
        ));
    section_shell(Key::MobileAuthSectionEditor.t(gctx.locale), gctx, card)
}

fn static_info_row(
    id: &str,
    icon: IconDef,
    title: &str,
    trailing: ui::AnyElement,
    top_border: bool,
    y_top: f32,
    gctx: &GroupRenderCtx<'_>,
) -> ui::Stateful<ui::Div> {
    let palette = gctx.palette;
    let dir = gctx.dir;
    let mut row = row_dir(dir)
        .id(id.to_string())
        .relative()
        .w_full()
        .h(px(44.0))
        .flex_shrink(0.0)
        .ps(px(14.0), dir)
        .pe(px(14.0), dir)
        .justify_between()
        .gap(px(10.0))
        .overflow_hidden()
        .child(a11y_bounds_probe(id.to_string(), gctx.a11y_bounds.clone()))
        .child(
            row_dir(dir)
                .min_w(px(0.0))
                .gap(px(10.0))
                .child(
                    svg()
                        .data(icon.svg.as_bytes())
                        .w(px(18.0))
                        .h(px(18.0))
                        .flex_shrink(0.0)
                        .text_color(palette.text_secondary),
                )
                .child(
                    div()
                        .min_w(px(0.0))
                        .truncate()
                        .text_size(px(14.0))
                        .text_color(palette.text_primary)
                        .child(title.to_string()),
                ),
        )
        .child(trailing);
    if top_border {
        row = row.border_t(px(1.0)).border_color(palette.border);
    }
    if gctx.row_in_viewport(y_top, 44.0) {
        row = row.snapshot(ui::snap_id!("{id}"), Some("mobile.shell.root"));
    }
    row
}

pub(super) fn render_about_group(
    state: &MobileAppState,
    gctx: &GroupRenderCtx<'_>,
    y_top: f32,
) -> ui::Div {
    let palette = gctx.palette;
    let row0_y = y_top + 26.0;
    let about_id = SettingsGroupId::About.a11y_id();
    let version = state.setting_value(SettingsGroupId::About);
    let version_row = static_info_row(
        &about_id,
        icons::LOGO_1,
        Key::MobileAuthAboutVersionTitle.t(gctx.locale),
        div()
            .text_size(px(13.0))
            .text_color(palette.text_secondary)
            .child(version)
            .into_any_element(),
        false,
        row0_y,
        gctx,
    );
    let editor_row = static_info_row(
        EDITOR_VERSION_ROW_ID,
        icons::EDIT,
        Key::MobileAuthAboutEditorVersionTitle.t(gctx.locale),
        div()
            .text_size(px(13.0))
            .text_color(palette.text_secondary)
            .child(state.settings.editor_version)
            .into_any_element(),
        true,
        row0_y + 44.0,
        gctx,
    );
    let card = group_card(palette).child(version_row).child(editor_row);
    section_shell(Key::MobileAuthSectionAbout.t(gctx.locale), gctx, card)
}

pub(super) fn render_others_group(
    gctx: &GroupRenderCtx<'_>,
    y_top: f32,
    cx: &mut Context<MobileShellView>,
) -> ui::Div {
    let palette = gctx.palette;
    let row0_y = y_top + 26.0;
    let mut card = group_card(palette);
    for (idx, link) in SettingsOthersLink::ALL.into_iter().enumerate() {
        let icon = match link {
            SettingsOthersLink::Discord => icons::COLLABORATION,
            SettingsOthersLink::GitHub => icons::GITHUB,
            SettingsOthersLink::Website => icons::OPEN_IN_NEW,
            SettingsOthersLink::Privacy => icons::LOCK,
            SettingsOthersLink::Terms => icons::FILE,
        };
        let trailing = svg()
            .data(icons::ARROW_RIGHT_SMALL.svg.as_bytes())
            .mirror_in_rtl(true)
            .w(px(15.0))
            .h(px(15.0))
            .text_color(palette.text_subtle)
            .into_any_element();
        let row = static_info_row(
            link.a11y_id(),
            icon,
            link.label(gctx.locale),
            trailing,
            idx > 0,
            row0_y + (idx as f32) * 44.0,
            gctx,
        )
        .on_click(cx.listener(move |_, _, _, cx| {
            cx.open_url(link.url());
        }));
        card = card.child(row);
    }
    section_shell(Key::MobileAuthSectionOthers.t(gctx.locale), gctx, card)
}

pub(super) fn render_sign_out_card(
    state: &MobileAppState,
    gctx: &GroupRenderCtx<'_>,
    y_top: f32,
    cx: &mut Context<MobileShellView>,
) -> ui::Stateful<ui::Div> {
    let palette = gctx.palette;
    let id = "mobile.settings.sign_out_btn";
    let scope_opt = state
        .cloud
        .active_account_info()
        .filter(|info| state.cloud.effective_access(&info.scope) != AccountAccess::Sealed)
        .map(|info| {
            let pending = state.pending_updates_for_scope(&info.scope);
            (info.scope.clone(), pending)
        });

    let mut btn = div()
        .id(id)
        .relative()
        .w_full()
        .h(px(44.0))
        .flex_shrink(0.0)
        .rounded(px(14.0))
        .bg(palette.bg_surface)
        .border_1()
        .border_color(palette.border)
        .flex()
        .items_center()
        .justify_center()
        .overflow_hidden()
        .child(a11y_bounds_probe(id, gctx.a11y_bounds.clone()))
        .child(
            div()
                .text_size(px(14.0))
                .font_weight(ui::FontWeight::MEDIUM)
                .text_color(palette.danger)
                .child(Key::MobileShellSignOutLabel.t(gctx.locale)),
        );

    if gctx.row_in_viewport(y_top, 44.0) {
        btn = btn.snapshot(id, Some("mobile.shell.root"));
    }
    if let Some((scope, pending_count)) = scope_opt {
        btn = btn.on_click(cx.listener(move |this, _, _, cx| {
            this.request_sign_out_action(&scope, pending_count, cx);
            cx.notify();
        }));
    }
    btn
}
