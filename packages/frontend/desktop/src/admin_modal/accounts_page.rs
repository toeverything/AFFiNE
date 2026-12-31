//! The `Accounts` page: the seats of the license, the search and the pages of the account
//! list, and the actions of the selected account.

use std::rc::Rc;

use affine_client::admin::{AdminUser, UserPage};
use affine_i18n::Key;
use ui::{
    AnyElement, App, Div, Entity, FontWeight, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, WeakEntity, Window, div, prelude::FluentBuilder, px,
};
use ui_i18n::Locale;

use super::{
    AdminDialog, AdminEdition, Danger,
    ops::{Request, USER_PAGE_SIZE},
    view::MODAL_ID,
    widgets::{AdminStyleExt, Tone, action_button, error_line, notice_line, page_header},
};
use crate::{
    DesktopFlexExt, DesktopPalette, DesktopShellView,
    settings_modal::{FocusStops, keyed_input},
};

/// What the page shows, copied out of the shell before the inputs render.
struct Snapshot {
    page: Option<UserPage>,
    offset: u32,
    keyword: String,
    selected: Option<String>,
    own_id: String,
    busy: bool,
    full: bool,
    seats: Option<(u32, u32)>,
    notice: Option<super::AdminNotice>,
    error: Option<affine_client::admin::AdminError>,
}

fn snapshot(shell: &DesktopShellView) -> Option<Snapshot> {
    let session = shell.admin.session.as_ref()?;
    Some(Snapshot {
        page: session.users.clone(),
        offset: session.offset,
        keyword: session.keyword.clone(),
        selected: session.selected.clone(),
        own_id: session.scope()?.user_id.clone(),
        busy: session.busy,
        full: session.seats_full(),
        seats: session.used_seats.zip(session.seat_limit),
        notice: session.notice.clone(),
        error: session.users_error.clone(),
    })
}

/// The seats of the license over all accounts, whatever the search.
fn seats((used, limit): (u32, u32), locale: Locale, palette: DesktopPalette) -> Div {
    let full = used >= limit;
    let ratio = if limit == 0 {
        1.0
    } else {
        (used as f32 / limit as f32).min(1.0)
    };
    let text = affine_i18n::settings_admin_seats(locale, u64::from(limit), &used);
    div()
        .snapshot(
            ui::snap_id!("desktop.admin.accounts.seats"),
            Some(ui::snap_id!("{MODAL_ID}")),
        )
        .snapshot_text(text.clone())
        .flex()
        .flex_col()
        .gap(px(6.0))
        .p(px(12.0))
        .rounded(px(8.0))
        .border_1()
        .border_color(if full { palette.danger } else { palette.border })
        .child(
            div()
                .text_size(px(13.0))
                .font_weight(FontWeight::MEDIUM)
                .child(text),
        )
        .child(
            div()
                .h(px(6.0))
                .w_full()
                .rounded(px(3.0))
                .bg(palette.bg_pill)
                .child(
                    div()
                        .h_full()
                        .w(ui::relative(ratio))
                        .rounded(px(3.0))
                        .bg(if full { palette.danger } else { palette.accent }),
                ),
        )
        .when(full, |card| {
            card.child(
                div()
                    .text_size(px(12.0))
                    .text_color(palette.danger)
                    .child(Key::SettingsAdminSeatsFull.t(locale)),
            )
        })
}

fn badge(text: &'static str, color: ui::Hsla, palette: DesktopPalette) -> Div {
    div()
        .px(px(6.0))
        .h(px(18.0))
        .flex()
        .items_center()
        .rounded(px(4.0))
        .bg(palette.bg_pill)
        .text_size(px(11.0))
        .text_color(color)
        .child(text)
}

fn user_row(
    index: usize,
    user: &AdminUser,
    selected: bool,
    shell: &WeakEntity<DesktopShellView>,
    locale: Locale,
    palette: DesktopPalette,
) -> impl IntoElement {
    let initial = (user.name.chars().next())
        .or_else(|| user.email.chars().next())
        .map_or_else(|| "?".to_owned(), |c| c.to_uppercase().to_string());
    let name = if user.name.is_empty() {
        user.email.clone()
    } else {
        user.name.clone()
    };
    let id = user.id.clone();
    let shell = shell.clone();
    div()
        .id(("desktop.admin.accounts.row", index))
        .snapshot(
            ui::snap_id!("desktop.admin.accounts.row.{index}"),
            Some(ui::snap_id!("{MODAL_ID}")),
        )
        .snapshot_text(user.email.clone())
        .flex()
        .items_center()
        .gap(px(12.0))
        .px(px(12.0))
        .py(px(6.0))
        .rounded(px(8.0))
        .cursor_pointer()
        .when(selected, |row| row.bg(palette.hover_overlay))
        .hover(move |style| style.bg(palette.hover_overlay))
        .child(
            div()
                .size(px(32.0))
                .flex_shrink(0.0)
                .rounded(px(16.0))
                .bg(palette.accent_soft)
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(14.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(palette.accent)
                .child(initial),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .child(div().truncate().text_size(px(14.0)).child(name))
                .child(
                    div()
                        .truncate()
                        .text_size(px(12.0))
                        .text_color(palette.text_secondary)
                        .child(user.email.clone()),
                ),
        )
        .child(
            div()
                .flex()
                .gap(px(6.0))
                .when(user.is_admin, |badges| {
                    badges.child(badge(
                        Key::SettingsAdminBadgeAdmin.t(locale),
                        palette.accent,
                        palette,
                    ))
                })
                .when(user.disabled, |badges| {
                    badges.child(badge(
                        Key::SettingsAdminBadgeDisabled.t(locale),
                        palette.danger,
                        palette,
                    ))
                })
                .when(!user.email_verified, |badges| {
                    badges.child(badge(
                        Key::SettingsAdminBadgeUnverified.t(locale),
                        palette.text_secondary,
                        palette,
                    ))
                }),
        )
        .on_click(move |_, _, app| {
            let id = id.clone();
            let _ = shell.update(app, |view, cx| {
                if let Some(session) = &mut view.admin.session {
                    session.selected = (session.selected.as_ref() != Some(&id)).then_some(id);
                    session.notice = None;
                    cx.notify();
                }
            });
        })
}

/// The actions of the selected account. The account of the dialog cannot demote, disable,
/// ban, or delete itself, so those actions do not show for it.
fn user_actions(
    user: &AdminUser,
    own: bool,
    busy: bool,
    shell: &WeakEntity<DesktopShellView>,
    locale: Locale,
    palette: DesktopPalette,
) -> Div {
    let edit = user.clone();
    let id = user.id.clone();
    let write = |request: fn(String) -> Request| -> super::widgets::Action {
        let id = id.clone();
        Rc::new(move |view, _, cx| view.admin_write(request(id.clone()), cx))
    };
    let mut plain = vec![action_button(
        "accounts.edit",
        Key::SettingsAdminActionEdit.t(locale),
        Tone::Plain,
        !busy,
        shell,
        palette,
        Rc::new(move |view, window, cx| {
            view.open_account_dialog(AdminDialog::Edit(edit.clone()), window, cx)
        }),
    )];
    if !own {
        let (label, request): (_, fn(String) -> Request) = if user.is_admin {
            (Key::SettingsAdminActionRemoveAdmin.t(locale), |id| {
                Request::SetAdmin(id, false)
            })
        } else {
            (Key::SettingsAdminActionMakeAdmin.t(locale), |id| {
                Request::SetAdmin(id, true)
            })
        };
        plain.push(action_button(
            "accounts.admin",
            label,
            Tone::Plain,
            !busy,
            shell,
            palette,
            write(request),
        ));
        // `0.27` servers can only enable a disabled account, so no action disables one.
        if user.disabled {
            plain.push(action_button(
                "accounts.restore",
                Key::SettingsAdminActionRestore.t(locale),
                Tone::Plain,
                !busy,
                shell,
                palette,
                write(Request::Restore),
            ));
        }
    }
    plain.push(action_button(
        "accounts.reset_link",
        Key::SettingsAdminActionResetLink.t(locale),
        Tone::Plain,
        !busy,
        shell,
        palette,
        write(Request::ResetLink),
    ));
    let danger = (!own).then(|| {
        let confirm = |danger: Danger| -> super::widgets::Action {
            let user = user.clone();
            Rc::new(move |view, window, cx| {
                view.open_account_dialog(AdminDialog::Confirm(danger, user.clone()), window, cx);
            })
        };
        div()
            .flex()
            .items_center()
            .gap(px(8.0))
            .pt(px(12.0))
            .border_t_1()
            .border_color(palette.border)
            .child(
                div()
                    .text_size(px(12.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(palette.danger)
                    .child(Key::SettingsAdminDangerZone.t(locale)),
            )
            .child(div().flex_1())
            .child(
                div()
                    .flex()
                    .gap(px(8.0))
                    .child(action_button(
                        "accounts.ban",
                        Key::SettingsAdminActionBan.t(locale),
                        Tone::Danger,
                        !busy,
                        shell,
                        palette,
                        confirm(Danger::Ban),
                    ))
                    .child(action_button(
                        "accounts.delete",
                        Key::SettingsAdminActionDelete.t(locale),
                        Tone::Danger,
                        !busy,
                        shell,
                        palette,
                        confirm(Danger::Delete),
                    )),
            )
    });
    div()
        .snapshot(
            ui::snap_id!("desktop.admin.accounts.actions"),
            Some(ui::snap_id!("{MODAL_ID}")),
        )
        .flex()
        .flex_col()
        .gap(px(12.0))
        .mx(px(12.0))
        .mb(px(8.0))
        .p(px(12.0))
        .rounded(px(8.0))
        .border_1()
        .border_color(palette.border)
        .child(div().flex().flex_wrap().gap(px(8.0)).children(plain))
        .children(danger)
}

fn pager(
    page: &UserPage,
    offset: u32,
    shell: &WeakEntity<DesktopShellView>,
    locale: Locale,
    palette: DesktopPalette,
) -> Div {
    let total = page.total_count;
    let start = if page.users.is_empty() { 0 } else { offset + 1 };
    let end = (offset + page.users.len() as u32).min(total);
    let previous = offset.saturating_sub(USER_PAGE_SIZE);
    let next = offset + USER_PAGE_SIZE;
    div()
        .flex()
        .items_center()
        .justify_end()
        .gap(px(12.0))
        .text_size(px(13.0))
        .text_color(palette.text_secondary)
        .child(affine_i18n::settings_admin_page_range(
            locale, &start, &end, &total,
        ))
        .child(action_button(
            "accounts.previous",
            Key::SettingsAdminPrevious.t(locale),
            Tone::Plain,
            offset > 0,
            shell,
            palette,
            Rc::new(move |view, _, cx| view.page_admin_users(previous, cx)),
        ))
        .child(action_button(
            "accounts.next",
            Key::SettingsAdminNext.t(locale),
            Tone::Plain,
            next < total,
            shell,
            palette,
            Rc::new(move |view, _, cx| view.page_admin_users(next, cx)),
        ))
}

pub(super) fn render(
    shell: &Entity<DesktopShellView>,
    palette: DesktopPalette,
    locale: Locale,
    stops: &mut FocusStops,
    window: &mut Window,
    app: &mut App,
) -> AnyElement {
    let Some(snap) = snapshot(shell.read(app)) else {
        return div().into_any_element();
    };
    let weak = shell.downgrade();
    let search_shell = weak.clone();
    let search = keyed_input(
        ("desktop.admin.accounts.search", 0u64),
        ui::snap_id!("desktop.admin.accounts.search"),
        &snap.keyword,
        Key::SettingsAdminSearchPlaceholder.t(locale),
        false,
        palette,
        None,
        Some(Rc::new(
            move |keyword: String, _: &mut Window, app: &mut App| {
                let _ = search_shell.update(app, |view, cx| view.search_admin_users(keyword, cx));
            },
        )),
        None,
        stops,
        window,
        app,
    );
    let allow_import = shell.read(app).admin_edition() == AdminEdition::Allowed;
    let toolbar = div()
        .flex()
        .items_center()
        .gap(px(8.0))
        .child(div().flex_1().min_w_0().child(search))
        .child(action_button(
            "accounts.add",
            Key::SettingsAdminAddUser.t(locale),
            Tone::Primary,
            !snap.busy && !snap.full && snap.page.is_some(),
            &weak,
            palette,
            Rc::new(|view, window, cx| view.open_account_dialog(AdminDialog::Add, window, cx)),
        ))
        .when(allow_import, |bar| {
            bar.child(action_button(
                "accounts.import",
                Key::SettingsAdminImportCsv.t(locale),
                Tone::Plain,
                !snap.busy && !snap.full && snap.page.is_some(),
                &weak,
                palette,
                Rc::new(|view, window, cx| {
                    let dialog = AdminDialog::Import {
                        rows: Vec::new(),
                        unreadable: false,
                        outcomes: None,
                    };
                    view.open_account_dialog(dialog, window, cx);
                }),
            ))
        });
    let list: AnyElement = match &snap.page {
        None if snap.error.is_some() => action_button(
            "accounts.retry",
            Key::SettingsAdminRetry.t(locale),
            Tone::Plain,
            true,
            &weak,
            palette,
            Rc::new(|view, _, cx| view.reload_admin_users(cx)),
        )
        .into_any_element(),
        None => div()
            .text_size(px(14.0))
            .text_color(palette.text_secondary)
            .child(Key::SettingsAdminLoading.t(locale))
            .into_any_element(),
        Some(page) if page.users.is_empty() => div()
            .text_size(px(14.0))
            .text_color(palette.text_secondary)
            .child(Key::SettingsAdminEmpty.t(locale))
            .into_any_element(),
        Some(page) => div()
            .flex()
            .flex_col()
            .children(page.users.iter().enumerate().flat_map(|(index, user)| {
                let selected = snap.selected.as_ref() == Some(&user.id);
                let row =
                    user_row(index, user, selected, &weak, locale, palette).into_any_element();
                let actions = selected.then(|| {
                    user_actions(
                        user,
                        user.id == snap.own_id,
                        snap.busy,
                        &weak,
                        locale,
                        palette,
                    )
                    .into_any_element()
                });
                std::iter::once(row).chain(actions)
            }))
            .into_any_element(),
    };
    div()
        .flex()
        .flex_col()
        .gap(px(12.0))
        .child(page_header(
            Key::SettingsAdminNavAccounts.t(locale),
            Some(Key::SettingsAdminAccountsDesc.t(locale)),
            palette,
        ))
        .children(
            snap.seats
                .map(|seats_used| seats(seats_used, locale, palette)),
        )
        .child(toolbar)
        .children(notice_line(snap.notice.as_ref(), locale, palette))
        .children(error_line(snap.error.as_ref(), locale, palette))
        .child(list)
        .children(
            snap.page
                .as_ref()
                .map(|page| pager(page, snap.offset, &weak, locale, palette)),
        )
        .into_any_element()
}
