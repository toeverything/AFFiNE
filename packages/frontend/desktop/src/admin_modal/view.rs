//! The frame of the administration dialog: the page list, the page, and the keys.

use std::rc::Rc;

use affine_i18n::Key;
use ui::{
    AnyElement, App, Entity, FocusHandle, FontWeight, InteractiveElement, IntoElement,
    ParentElement, RenderOnce, StatefulInteractiveElement, Styled, WeakEntity, Window, div,
    prelude::FluentBuilder, px, svg,
};
use ui_i18n::Locale;
use ui_tokens::{FONT_SANS, icons};

use super::{
    AdminTab, AdminTarget, about_page, accounts_dialogs, accounts_page, settings_page, setup_page,
    signing_keys_page,
};
use crate::{
    DesktopFlexExt, DesktopPalette, DesktopShellView,
    motion::OverlayTransform,
    rgba_to_hsla,
    settings_modal::{FocusStops, ScrollRegion, scroll_area},
    workbench::backdrop,
};

pub(super) const MODAL_ID: &str = "desktop.admin.modal";

struct AdminModal {
    shell: Entity<DesktopShellView>,
    focus: FocusHandle,
}

pub(crate) fn render_admin_modal(
    focus: &FocusHandle,
    cx: &mut ui::Context<DesktopShellView>,
) -> impl IntoElement + use<> {
    ui::ViewElement::new(AdminModal {
        shell: cx.entity(),
        focus: focus.clone(),
    })
}

/// The pages of the dialog that the page list shows, with their labels and icons.
fn tabs(
    shell: &DesktopShellView,
    locale: Locale,
    app: &App,
) -> Vec<(AdminTab, &'static str, &'static [u8])> {
    let Some(session) = &shell.admin.session else {
        return Vec::new();
    };
    match &session.target {
        AdminTarget::Setup { .. } => vec![(
            AdminTab::Setup,
            Key::SettingsAdminNavSetup.t(locale),
            icons::SETTINGS.svg.as_bytes(),
        )],
        AdminTarget::Account { .. } => {
            let scope = shell.admin_scope();
            let contributed = shell.admin.pages.iter().filter(|page| {
                let visible = page.visible.as_ref();
                scope
                    .as_ref()
                    .is_some_and(|scope| visible.is_none_or(|visible| visible(scope, app)))
            });
            [
                (
                    AdminTab::Accounts,
                    Key::SettingsAdminNavAccounts.t(locale),
                    icons::ACCOUNT.svg.as_bytes(),
                ),
                (
                    AdminTab::Settings,
                    Key::SettingsAdminNavSettings.t(locale),
                    icons::SETTINGS.svg.as_bytes(),
                ),
                (
                    AdminTab::SigningKeys,
                    Key::SettingsAdminNavSigningKeys.t(locale),
                    icons::LOCK.svg.as_bytes(),
                ),
                (
                    AdminTab::About,
                    Key::SettingsAdminNavAbout.t(locale),
                    icons::SELFHOST.svg.as_bytes(),
                ),
            ]
            .into_iter()
            .chain(contributed.map(|page| {
                (
                    AdminTab::Contributed(page.id),
                    page.label(locale),
                    page.icon.svg.as_bytes(),
                )
            }))
            .collect()
        }
    }
}

fn nav(
    shell: &WeakEntity<DesktopShellView>,
    tabs: Vec<(AdminTab, &'static str, &'static [u8])>,
    current: AdminTab,
    title: &'static str,
    direction: ui::Direction,
    palette: DesktopPalette,
) -> ui::Div {
    let items = tabs
        .into_iter()
        .enumerate()
        .map(|(index, (tab, label, icon))| {
            let shell = shell.clone();
            let selected = tab == current;
            div()
                .id(("desktop.admin.nav", index))
                .snapshot(
                    ui::snap_id!("desktop.admin.nav.{index}"),
                    Some(ui::snap_id!("{MODAL_ID}")),
                )
                .snapshot_text(label)
                .h(px(30.0))
                .px(px(8.0))
                .flex()
                .items_center()
                .gap(px(8.0))
                .rounded(px(6.0))
                .cursor_pointer()
                .text_size(px(14.0))
                .when(selected, |row| {
                    row.bg(palette.hover_overlay)
                        .font_weight(FontWeight::MEDIUM)
                })
                .hover(move |style| style.bg(palette.hover_overlay))
                .child(
                    svg()
                        .data(icon)
                        .size(px(18.0))
                        .text_color(palette.icon_secondary),
                )
                .child(div().truncate().child(label))
                .on_click(move |_, _, app| {
                    let _ = shell.update(app, |view, cx| view.select_admin_tab(tab, cx));
                })
        });
    div()
        .flex()
        .flex_col()
        .flex_shrink(0.0)
        .w(px(200.0))
        .h_full()
        .gap(px(2.0))
        .p(px(12.0))
        .bg(palette.bg_sidebar)
        .border_end_1(direction)
        .border_color(palette.border)
        .child(
            div()
                .snapshot(
                    ui::snap_id!("desktop.admin.title"),
                    Some(ui::snap_id!("{MODAL_ID}")),
                )
                .snapshot_text(title)
                .px(px(8.0))
                .pb(px(12.0))
                .pt(px(4.0))
                .text_size(px(16.0))
                .font_weight(FontWeight::SEMIBOLD)
                .child(title),
        )
        .children(items)
}

impl RenderOnce for AdminModal {
    fn render(self, window: &mut Window, app: &mut App) -> impl IntoElement {
        let viewport = window.viewport_size();
        let (vw, vh) = (f32::from(viewport.width), f32::from(viewport.height));
        let width = (vw - 48.0).clamp(0.0, 960.0);
        let height = (vh - 64.0).clamp(0.0, 680.0);
        let shell_ref = self.shell.read(app);
        let mode = shell_ref.state.theme;
        let palette = crate::palette_for(mode);
        let locale = shell_ref.state.locale();
        let theme = crate::theme_tokens_for(mode);
        let Some(current) = shell_ref.admin.session.as_ref().map(|session| session.tab) else {
            return div().into_any_element();
        };
        let tabs = tabs(shell_ref, locale, app);
        let probe_scope = shell_ref.admin_capability_probe_scope();
        let view = match current {
            AdminTab::Contributed(id) => (shell_ref.admin.views.iter())
                .find(|(known, _)| *known == id)
                .map(|(_, view)| view.clone()),
            _ => None,
        };
        if let Some(scope) = probe_scope {
            self.shell.update(app, |shell, cx| {
                shell.request_server_capabilities_for(scope, cx);
            });
        }
        let shell = self.shell.downgrade();
        let page_scroll = ScrollRegion::use_state("desktop.admin.page.scroll", window, app);
        let mut stops = FocusStops::default();
        let page: AnyElement = match current {
            AdminTab::Setup => {
                setup_page::render(&self.shell, palette, locale, &mut stops, window, app)
            }
            AdminTab::Accounts => {
                accounts_page::render(&self.shell, palette, locale, &mut stops, window, app)
            }
            AdminTab::Settings => {
                settings_page::render(&self.shell, palette, locale, &mut stops, window, app)
            }
            AdminTab::SigningKeys => signing_keys_page::render(&self.shell, palette, locale, app),
            AdminTab::About => {
                about_page::render(&self.shell, palette, locale, &mut stops, window, app)
            }
            AdminTab::Contributed(_) => view.map_or_else(
                || div().into_any_element(),
                |view| div().size_full().child(view).into_any_element(),
            ),
        };
        let overlay = accounts_dialogs::render(&self.shell, palette, mode, locale, window, app);
        let dialog_open = overlay.is_some();
        let stops = Rc::new(stops);
        let close_shell = shell.clone();
        let modal = div()
            .id(MODAL_ID)
            .snapshot(
                ui::snap_id!("{MODAL_ID}"),
                Some(ui::snap_id!("desktop.shell.root")),
            )
            .relative()
            .w(px(width))
            .h(px(height))
            .capture_key_down(move |event, window, app| {
                let m = &event.keystroke.modifiers;
                if event.keystroke.key == "tab"
                    && !m.control
                    && !m.alt
                    && !m.platform
                    && !dialog_open
                    && stops.step(m.shift, window, app)
                {
                    window.prevent_default();
                    app.stop_propagation();
                }
            })
            .occlude()
            .overflow_hidden()
            .rounded(px(12.0))
            .bg(rgba_to_hsla(theme.background_overlay_panel))
            .border_1()
            .border_color(palette.border)
            .shadow(crate::theme_shadow(mode, "--affine-popover-shadow"))
            .flex()
            .flex_row()
            .child(nav(
                &shell,
                tabs,
                current,
                Key::SettingsAdminTitle.t(locale),
                window.layout_direction(),
                palette,
            ))
            .child(
                scroll_area(
                    "desktop.admin.page",
                    &page_scroll,
                    div()
                        .flex_shrink(0.0)
                        .px(px(32.0))
                        .pt(px(32.0))
                        .pb(px(24.0))
                        .child(page),
                )
                .flex_1()
                .min_w_0()
                .h_full(),
            )
            .child(
                div()
                    .id("desktop.admin.close")
                    .snapshot(
                        ui::snap_id!("desktop.admin.close"),
                        Some(ui::snap_id!("{MODAL_ID}")),
                    )
                    .snapshot_text(Key::SettingsAdminClose.t(locale))
                    .absolute()
                    .top(px(12.0))
                    .right(px(12.0))
                    .size(px(24.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(4.0))
                    .cursor_pointer()
                    .hover(move |style| style.bg(palette.hover_overlay))
                    .child(
                        svg()
                            .data(icons::CLOSE.svg.as_bytes())
                            .size(px(20.0))
                            .text_color(palette.icon_secondary),
                    )
                    .on_click(move |_, window, app| {
                        let _ = close_shell
                            .update(app, |view, cx| view.dismiss_admin_modal(window, cx));
                    }),
            );
        let dismiss_shell = shell.clone();
        let mask = backdrop(
            (
                "desktop.admin.backdrop",
                ui::snap_id!("desktop.admin.backdrop"),
            ),
            DesktopPalette {
                scrim: rgba_to_hsla(theme.background_modal),
                ..palette
            },
        )
        .into_any_element();
        let (mask_style, card_style) = crate::motion::modal_enter_styles(
            MODAL_ID,
            ui_kit::motion::MODAL_FADE_SCALE,
            window,
            app,
        );
        // The root holds the focus, the keys, the font, and the text color of the panel and of
        // the dialog over a page, which sits beside the panel.
        let root = div()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .track_focus(&self.focus)
            .font_family(FONT_SANS)
            .text_color(palette.text_primary)
            .child(mask_style.wrap(mask, OverlayTransform::MASK_FADE))
            .child(card_style.wrap(modal.into_any_element(), OverlayTransform::MODAL_FADE_SCALE))
            // The dialog over a page covers the whole window, as the portal of the `0.27` dialog
            // does, so the frame of the panel draws no edge around it.
            .children(overlay);
        ui_kit::dismiss_layer("desktop.admin.layer", root, move |window, app| {
            let _ = dismiss_shell.update(app, |view, cx| view.dismiss_admin_modal(window, cx));
        })
        .blocking(true)
        .restore_focus(false)
        .into_any_element()
    }
}

impl DesktopShellView {
    /// Close the dialog, unless a change of an open form runs, so that its answer still shows.
    fn dismiss_admin_modal(&mut self, window: &mut Window, cx: &mut ui::Context<Self>) {
        let session = self.admin.session.as_ref();
        let form_runs = session.is_some_and(|session| {
            session.busy && (session.dialog.is_some() || session.tab == AdminTab::Settings)
        });
        if !form_runs {
            self.dismiss_modal(window, cx);
        }
    }
}
