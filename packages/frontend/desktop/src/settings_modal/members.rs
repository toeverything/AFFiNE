//! Workspace members settings page (`WorkspaceMembersPort`).
//!
//! The member list builds only the rows inside the visible part of the page and a quarter viewport
//! above and below it. Spacers in place of the other rows keep the page height, so the scroll
//! offset and the rows on screen do not move when rows mount or unmount.

use std::{cell::Cell, rc::Rc};

use affine_client::remote::{InviteEntryStatus, InviteLinkTtl, WorkspaceCapabilities};
use ui::{
    App, ClipboardItem, Div, FontWeight, InteractiveElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, Window, canvas, div, px,
};
use ui_kit::VirtualList;

use super::{
    MODAL_ID, Page, SettingsModal,
    controls::{FocusStops, ScrollRegion, section},
    i18n::WorkspaceStrings,
    members_rows::member_row_height,
};
use crate::{
    DesktopFlexExt, DesktopPalette, DesktopShellView,
    cloud::{input::CloudTextInput, view::action_button},
    doc_store::WorkspaceKind,
};

impl SettingsModal {
    pub(super) fn workspace_members_sections(
        &self,
        w: &'static WorkspaceStrings,
        _stops: &mut FocusStops,
        window: &mut Window,
        app: &mut App,
    ) -> Vec<Div> {
        let palette = self.palette;
        let is_cloud =
            self.shell.read(app).state().store.active_workspace().kind == WorkspaceKind::Cloud;
        if !is_cloud {
            let notice = div()
                .snapshot(
                    ui::snap_id!("desktop.settings.members.local_notice"),
                    Some(MODAL_ID),
                )
                .w_full()
                .p(px(16.0))
                .rounded(px(8.0))
                .border_1()
                .border_color(palette.border)
                .text_size(px(13.0))
                .text_color(palette.text_secondary)
                .child(w.local_notice);
            return vec![section(None, [notice], palette)];
        }

        let active_cloud = self.shell.read(app).active_cloud_workspace();
        let needs_load = {
            let view = self.shell.read(app);
            let m = &view.collab.members;
            view.collab.has_members_port
                && !m.is_busy()
                && m.confirm.is_none()
                && active_cloud.as_ref().is_some_and(|(scope, ws_id, _, _)| {
                    m.workspace.as_ref() != Some(&(scope.clone(), ws_id.clone()))
                })
        };
        if needs_load {
            self.shell.update(app, |shell, cx| {
                shell.load_workspace_members(true, cx);
            });
        }

        let view = self.shell.read(app);
        let state = &view.collab.members;
        let actor_user_id = active_cloud
            .as_ref()
            .map(|(scope, _, _, _)| scope.user_id.as_str());
        let caps = state.capabilities.clone();
        let has_more = state.has_more;
        let busy = state.is_busy();
        let loading = state.loading;
        let invite_link = state.invite_link.clone();
        let invite_ttl = state.invite_ttl();
        let copied_link = state.copied_link;
        let invite_outcomes = state.invite_outcomes.clone();
        let confirm = state.confirm.clone();
        let error = state.error.clone();
        let notice = state.notice.clone();
        let query = state.query.clone();

        let mut sections = Vec::new();

        let summary_text = caps.as_ref().map_or_else(
            || {
                if loading {
                    w.loading_summary
                } else {
                    w.connect_summary
                }
                .to_owned()
            },
            |caps| {
                let count = caps.member_count.to_string();
                match caps.seat_limit {
                    Some(limit) => w
                        .seats
                        .replace("{count}", &count)
                        .replace("{limit}", &limit.to_string()),
                    None => w.member_count.replace("{count}", &count),
                }
            },
        );
        let refresh_shell = self.shell.downgrade();
        let summary_row = div()
            .snapshot(
                ui::snap_id!("desktop.settings.members.summary"),
                Some(MODAL_ID),
            )
            .snapshot_text(summary_text.clone())
            .flex()
            .items_center()
            .justify_between()
            .gap(px(12.0))
            .child(
                div()
                    .text_size(px(13.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(palette.text_primary)
                    .child(summary_text),
            )
            .child(
                action_button(
                    "desktop.settings.members.refresh",
                    w.refresh,
                    palette,
                    false,
                    busy,
                )
                .on_click(move |_, _, app| {
                    let _ = refresh_shell
                        .update(app, |shell, cx| shell.load_workspace_members(true, cx));
                }),
            );
        let mut overview_items = vec![summary_row];
        if let Some(msg) = notice {
            overview_items.push(
                div()
                    .snapshot(
                        ui::snap_id!("desktop.settings.members.notice"),
                        Some(MODAL_ID),
                    )
                    .snapshot_text(msg.clone())
                    .text_size(px(12.0))
                    .text_color(palette.accent)
                    .child(msg),
            );
        }
        if let Some(err) = error {
            overview_items.push(
                div()
                    .snapshot(
                        ui::snap_id!("desktop.settings.members.error"),
                        Some(MODAL_ID),
                    )
                    .snapshot_text(err.clone())
                    .text_size(px(12.0))
                    .text_color(palette.danger)
                    .child(err),
            );
        }
        sections.push(section(Some(w.overview), overview_items, palette));

        if let Some(confirm) = confirm {
            sections.push(self.render_member_confirm(w, confirm, busy, palette));
        }

        if caps.as_ref().is_some_and(|c| c.users_manage) {
            sections.push(self.render_invite_section(
                w,
                busy,
                invite_link.as_ref().map(|info| info.link.as_str()),
                invite_ttl,
                copied_link,
                &invite_outcomes,
                palette,
                window,
                app,
            ));
        }

        sections.push(self.render_member_list_section(
            w,
            caps.as_ref(),
            actor_user_id,
            &query,
            has_more,
            busy,
            loading,
            palette,
            window,
            app,
        ));

        if caps.as_ref().is_some_and(|c| !c.is_owner) {
            let leave_shell = self.shell.downgrade();
            let leave_row = div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(12.0))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .min_w_0()
                        .child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_size(px(14.0))
                                .child(w.leave_workspace),
                        )
                        .child(
                            div()
                                .text_size(px(12.0))
                                .text_color(palette.text_secondary)
                                .child(w.leave_workspace_desc),
                        ),
                )
                .child(
                    action_button(
                        "desktop.settings.members.leave",
                        w.leave_workspace,
                        palette,
                        false,
                        busy,
                    )
                    .text_color(palette.danger)
                    .on_click(move |_, _, app| {
                        let _ =
                            leave_shell.update(app, |shell, cx| shell.request_leave_workspace(cx));
                    }),
                );
            sections.push(section(Some(w.danger_zone), [leave_row], palette));
        }

        sections
    }

    #[allow(clippy::too_many_arguments)]
    fn render_invite_section(
        &self,
        w: &'static WorkspaceStrings,
        busy: bool,
        invite_link: Option<&str>,
        ttl: InviteLinkTtl,
        copied_link: bool,
        outcomes: &[affine_client::remote::InviteOutcome],
        palette: DesktopPalette,
        window: &mut Window,
        app: &mut App,
    ) -> Div {
        let email_key = ui::ElementId::Name(SharedString::new_static(
            "desktop.settings.members.invite_email",
        ));
        let email_input = window.use_keyed_state(email_key.clone(), app, |_, cx| {
            CloudTextInput::new(
                email_key,
                ui::snap_id!("desktop.settings.members.invite_email"),
                "",
                "name@example.com, teammate@example.com",
                false,
                palette,
                cx,
            )
        });
        let submit_shell = self.shell.downgrade();
        let clear_input = email_input.clone();
        email_input.update(app, |input, _| {
            input.sync(
                busy,
                palette,
                Rc::new(move |value, _, app| {
                    clear_input.update(app, |field, cx| {
                        field.clear();
                        cx.notify();
                    });
                    let _ = submit_shell
                        .update(app, |shell, cx| shell.invite_members_by_emails(value, cx));
                }),
            );
        });
        let click_input = email_input.clone();
        let invite_shell = self.shell.downgrade();
        let invite_row = div()
            .flex()
            .items_center()
            .gap(px(8.0))
            .child(div().flex_1().min_w_0().child(email_input))
            .child(
                action_button(
                    "desktop.settings.members.invite_send",
                    w.invite,
                    palette,
                    true,
                    busy,
                )
                .on_click(move |_, _, app| {
                    if busy {
                        return;
                    }
                    let value = click_input.update(app, |field, cx| {
                        let text = field.text().to_owned();
                        field.clear();
                        cx.notify();
                        text
                    });
                    let _ = invite_shell
                        .update(app, |shell, cx| shell.invite_members_by_emails(value, cx));
                }),
            );

        let mut ttl_bar = div().flex().items_center().gap(px(6.0));
        for ((id, option), label) in [
            ("desktop.settings.members.ttl.1d", InviteLinkTtl::OneDay),
            ("desktop.settings.members.ttl.3d", InviteLinkTtl::ThreeDays),
            ("desktop.settings.members.ttl.1w", InviteLinkTtl::OneWeek),
            ("desktop.settings.members.ttl.1m", InviteLinkTtl::OneMonth),
        ]
        .into_iter()
        .zip(w.link_ttl)
        {
            let ttl_shell = self.shell.downgrade();
            let active = ttl == option;
            ttl_bar = ttl_bar.child(action_button(id, label, palette, active, busy).on_click(
                move |_, _, app| {
                    let _ =
                        ttl_shell.update(app, |shell, cx| shell.set_invite_link_ttl(option, cx));
                },
            ));
        }

        let create_shell = self.shell.downgrade();
        let revoke_shell = self.shell.downgrade();
        let copy_shell = self.shell.downgrade();
        let link_controls = if let Some(url) = invite_link {
            let url_copy = url.to_owned();
            div()
                .flex()
                .flex_col()
                .gap(px(8.0))
                .child(
                    div()
                        .id("desktop.settings.members.invite_link_value")
                        .snapshot(
                            ui::snap_id!("desktop.settings.members.invite_link_value"),
                            Some(MODAL_ID),
                        )
                        .snapshot_text(ui::snap_id!("{url}"))
                        .px(px(10.0))
                        .py(px(8.0))
                        .rounded(px(6.0))
                        .bg(palette.bg_surface)
                        .border_1()
                        .border_color(palette.border)
                        .text_size(px(12.0))
                        .text_color(palette.text_secondary)
                        .truncate()
                        .child(url.to_owned()),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .child(
                            action_button(
                                "desktop.settings.members.link_copy",
                                if copied_link { w.copied } else { w.copy_link },
                                palette,
                                false,
                                busy,
                            )
                            .on_click(move |_, _, app| {
                                app.write_to_clipboard(ClipboardItem::new_string(url_copy.clone()));
                                let _ = copy_shell.update(app, |shell, cx| {
                                    shell.collab.members.copied_link = true;
                                    DesktopShellView::show_copied_link_toast(cx);
                                    cx.notify();
                                });
                            }),
                        )
                        .child(
                            action_button(
                                "desktop.settings.members.link_revoke",
                                w.revoke_link,
                                palette,
                                false,
                                busy,
                            )
                            .text_color(palette.danger)
                            .on_click(move |_, _, app| {
                                let _ = revoke_shell.update(app, |shell, cx| {
                                    shell.revoke_workspace_invite_link(cx)
                                });
                            }),
                        ),
                )
        } else {
            div().flex().items_center().gap(px(8.0)).child(
                action_button(
                    "desktop.settings.members.link_create",
                    w.create_invite_link,
                    palette,
                    false,
                    busy,
                )
                .on_click(move |_, _, app| {
                    let _ = create_shell
                        .update(app, |shell, cx| shell.create_workspace_invite_link(cx));
                }),
            )
        };

        let mut items = vec![invite_row];
        if !outcomes.is_empty() {
            let mut list = div().flex().flex_col().gap(px(4.0));
            for item in outcomes {
                let (status_label, color) = match &item.status {
                    InviteEntryStatus::Invited => (w.invited.to_owned(), palette.accent),
                    InviteEntryStatus::Failed(err) => (err.to_string(), palette.danger),
                };
                list = list.child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .text_size(px(12.0))
                        .child(
                            div()
                                .text_color(palette.text_primary)
                                .child(item.email.clone()),
                        )
                        .child(div().text_color(color).child(status_label)),
                );
            }
            items.push(list);
        }
        items.push(ttl_bar);
        items.push(link_controls);
        section(Some(w.invite_members), items, palette)
    }

    #[allow(clippy::too_many_arguments)]
    fn render_member_list_section(
        &self,
        w: &'static WorkspaceStrings,
        caps: Option<&WorkspaceCapabilities>,
        actor_user_id: Option<&str>,
        query: &str,
        has_more: bool,
        busy: bool,
        loading: bool,
        palette: DesktopPalette,
        window: &mut Window,
        app: &mut App,
    ) -> Div {
        let search_key =
            ui::ElementId::Name(SharedString::new_static("desktop.settings.members.search"));
        let search_input = window.use_keyed_state(search_key.clone(), app, |_, cx| {
            CloudTextInput::new(
                search_key,
                ui::snap_id!("desktop.settings.members.search"),
                query,
                w.filter_members,
                false,
                palette,
                cx,
            )
        });
        let search_shell = self.shell.downgrade();
        search_input.update(app, |input, _| {
            input.sync(
                busy,
                palette,
                Rc::new(move |value, _, app| {
                    let _ = search_shell
                        .update(app, |shell, cx| shell.set_members_search_query(value, cx));
                }),
            );
        });

        let page = ScrollRegion::use_state(Page::Members.id(), window, app);
        let placement = window
            .use_keyed_state("desktop.settings.members.rows", app, |_, _| {
                Rc::new(Cell::new(RowsPlacement::default()))
            })
            .read(app)
            .clone();
        let fallback_viewport = f32::from(window.viewport_size().height);
        let members = self.shell.read(app).collab.members.members.as_slice();

        let mut list = div().flex().flex_col().gap(px(ROW_GAP)).child(search_input);
        if members.is_empty() {
            list = list.child(
                div()
                    .py(px(8.0))
                    .text_size(px(13.0))
                    .text_color(palette.text_secondary)
                    .child(if loading {
                        w.loading_members
                    } else {
                        w.no_members
                    }),
            );
        } else {
            let rows = VirtualList::variable(
                members
                    .iter()
                    .map(|member| member_row_height(member, caps, actor_user_id) + ROW_GAP)
                    .collect(),
            );
            let used = placement.get();
            let viewport = if used.viewport > 0.0 {
                used.viewport
            } else {
                fallback_viewport
            };
            let span = rows.window(viewport, page.offset() - used.top, viewport / 4.0);
            let probe = canvas(
                move |bounds, window, _| {
                    let mask = window.content_mask().bounds;
                    let next = RowsPlacement {
                        top: f32::from(bounds.origin.y - mask.origin.y) + page.offset(),
                        viewport: f32::from(mask.size.height),
                    };
                    placement.set(next);
                    if (next.top - used.top).abs() > 0.5
                        || (next.viewport - used.viewport).abs() > 0.5
                    {
                        window.request_animation_frame();
                    }
                },
                |_, (), _, _| {},
            )
            .absolute()
            .top_0()
            .left_0()
            .size(px(0.0));
            let mut block = div()
                .relative()
                .flex()
                .flex_col()
                .gap(px(ROW_GAP))
                .pt(px(span.leading_spacer))
                .pb(px(span.trailing_spacer))
                .child(probe);
            for idx in span.visible_range {
                block = block.child(self.render_member_row(
                    w,
                    idx,
                    &members[idx],
                    caps,
                    actor_user_id,
                    busy,
                    palette,
                ));
            }
            list = list.child(block);
        }
        if has_more {
            let more_shell = self.shell.downgrade();
            list = list.child(
                action_button(
                    "desktop.settings.members.load_more",
                    w.load_more,
                    palette,
                    false,
                    busy,
                )
                .on_click(move |_, _, app| {
                    let _ =
                        more_shell.update(app, |shell, cx| shell.load_workspace_members(false, cx));
                }),
            );
        }
        section(Some(w.members_title), [list], palette)
    }
}

/// Gap between member rows.
const ROW_GAP: f32 = 8.0;

/// The member rows in the settings page at the last prepaint.
#[derive(Clone, Copy, Default)]
struct RowsPlacement {
    /// Top of the rows in page content coordinates.
    top: f32,
    /// Height of the visible part of the page.
    viewport: f32,
}
