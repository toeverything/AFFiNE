//! Desktop settings navigation and its responsive modal.

mod about_page;
mod account_avatar;
mod account_delete;
mod account_page;
mod account_profile;
mod account_security;
#[cfg(not(target_arch = "wasm32"))]
mod backup_archive_row;
#[cfg(not(target_arch = "wasm32"))]
mod backup_format;
#[cfg(not(target_arch = "wasm32"))]
mod backup_page;
#[cfg(test)]
mod backup_tests;
mod billing_format;
mod billing_page;
mod confirm_card;
#[cfg(test)]
mod confirm_tests;
mod controls;
mod editor_page;
#[cfg(not(target_arch = "wasm32"))]
mod file_save;
mod font_size;
mod language;
mod license_page;
mod members;
mod members_rows;
mod navigation;
mod notifications_page;
mod pages;
mod properties;
mod properties_page;
mod property_row;
mod scroll;
mod section_slots;
mod shortcuts_page;
mod storage_page;
mod template_picker;
mod text_input;
mod toggle_confirm;
mod workspace_labels;
mod workspace_pages;
mod workspace_profile;
mod workspace_sharing;

#[cfg(test)]
mod billing_ui_tests;
#[cfg(test)]
mod properties_tests;
#[cfg(test)]
mod section_slot_tests;
#[cfg(test)]
mod settings_cloud_ui_tests;
#[cfg(test)]
mod settings_controls_tests;
#[cfg(test)]
mod settings_dismiss_tests;
#[cfg(test)]
mod toggle_slot_tests;

pub(crate) use about_page::open_changelog;

use affine_i18n::Key;
use affine_store::directory::DocMode;
use ui::{
    App, ClickEvent, Context, Entity, FocusHandle, InteractiveElement, IntoElement, ParentElement,
    RenderOnce, StatefulInteractiveElement, Styled, WeakEntity, Window, div, px, svg,
};
use ui_i18n::Locale;
use ui_tokens::FONT_SANS;

pub(crate) use billing_page::open_external;
use controls::button;
pub(crate) use controls::page_width_picker;
pub(crate) use controls::{FocusStops, ScrollRegion, focus_stop, scroll_area};
use pages::Page;
pub(crate) use text_input::SettingsTabInputs;
pub(crate) use text_input::keyed_input;
pub(crate) use workspace_profile::WorkspaceAvatar;

use crate::{
    DesktopFlexExt, DesktopPalette,
    motion::OverlayTransform,
    rgba_to_hsla,
    state::ThemePreference,
    workbench::{DesktopShellView, backdrop},
};

const MODAL_ID: &str = "desktop.settings.modal";
/// The right inset of the `28px` close button at `14px` from the corner, plus a `2px` gap.
const CLOSE_CLEARANCE: f32 = 44.0;

pub(crate) fn new_doc_default_mode(state: &crate::DesktopAppState) -> DocMode {
    state.default_doc_mode
}

#[derive(Clone, Copy)]
pub(crate) enum SettingsStartPage {
    Account,
    About,
}

pub(super) struct SettingsModal {
    pub(super) shell: Entity<DesktopShellView>,
    focus: FocusHandle,
    pub(super) palette: DesktopPalette,
    pub(super) pref: ThemePreference,
    start_page: Option<SettingsStartPage>,
    tab_inputs: SettingsTabInputs,
}

pub(crate) fn render_settings_modal(
    pref: ThemePreference,
    focus: &FocusHandle,
    start_page: Option<SettingsStartPage>,
    palette: DesktopPalette,
    tab_inputs: SettingsTabInputs,
    cx: &mut Context<DesktopShellView>,
) -> impl IntoElement + use<> {
    ui::ViewElement::new(SettingsModal {
        shell: cx.entity(),
        focus: focus.clone(),
        palette,
        pref,
        start_page,
        tab_inputs,
    })
}

fn dismiss(
    shell: WeakEntity<DesktopShellView>,
) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
    move |_, window, app| {
        let _ = shell.update(app, |view, cx| view.dismiss_modal(window, cx));
    }
}

impl RenderOnce for SettingsModal {
    fn render(self, window: &mut Window, app: &mut App) -> impl IntoElement {
        let viewport = window.viewport_size();
        let (vw, vh) = (f32::from(viewport.width), f32::from(viewport.height));
        let compact = vw < 720.0;
        // Web `setting/index.tsx`: `calc(100vw - 100px)` up to `1280px` wide and `85vh` up to
        // `920px` tall. A compact window keeps a `16px` margin on each side.
        let (width, height) = if compact {
            ((vw - 32.0).max(0.0), (vh - 32.0).clamp(0.0, 680.0))
        } else {
            (
                (vw - 100.0).clamp(0.0, 1280.0),
                (vh * 0.85).clamp(0.0, 920.0),
            )
        };
        let opens_members = self.shell.read(app).state().settings_opens_members;
        let start = match self.start_page {
            Some(SettingsStartPage::Account) => Page::Account,
            Some(SettingsStartPage::About) => Page::About,
            None if opens_members => Page::Members,
            None => Page::Appearance,
        };
        let selection = window.use_keyed_state("desktop.settings.selection", app, |_, _| start);
        if matches!(self.start_page, Some(SettingsStartPage::About))
            && *selection.read(app) != Page::About
        {
            navigation::select(&selection, Page::About, app);
        }
        let visit = billing_page::BillingVisit::keyed(window, app);
        let billing = self.billing_pages(visit.read(app).open, app);
        #[cfg(not(target_arch = "wasm32"))]
        let backup_visible = backup_page::is_visible(&self.shell, app);
        let state = self.shell.read(app).state();
        let account_card = account_page::AccountCard::of(self.shell.read(app));
        let page = match *selection.read(app) {
            Page::Account if !account_card.opens_account() => Page::Appearance,
            #[cfg(not(target_arch = "wasm32"))]
            Page::Backup if !backup_visible => Page::Appearance,
            Page::Notifications if !account_card.shows_notifications() => Page::Appearance,
            Page::Billing if !billing.account => Page::Appearance,
            Page::WorkspaceBilling if !billing.workspace => Page::Preference,
            Page::License if !billing.license => Page::Preference,
            other => other,
        };
        let mode = state.theme;
        let workspace_id = state.store.active_workspace().id.clone();
        let font_catalog = editor_page::font_catalog(window, app, page == Page::Editor);
        billing_page::BillingVisit::show(&visit, page, app);
        #[cfg(not(target_arch = "wasm32"))]
        if page != Page::Preference {
            self.shell
                .read(app)
                .state()
                .store
                .clear_last_archive_error();
        }
        let prop_page = properties_page::PropertiesPageState::keyed(window, app);
        let props_in_scope = (page == Page::Properties).then_some(workspace_id.as_str());
        let stale_props = prop_page.update(app, |state, _| state.discard_stale(props_in_scope));
        if stale_props && props_in_scope.is_some() {
            window.focus(&self.focus, app);
        }
        let tab_prop_page = prop_page.clone();
        let palette = self.palette;
        let shell = self.shell.downgrade();
        let theme = crate::theme_tokens_for(mode);
        let mut stops = FocusStops::with_tab_inputs(&self.tab_inputs);
        let nav_scroll =
            (!compact).then(|| ScrollRegion::use_state("settings-nav-scroll-state", window, app));
        let nav_width = (width * 0.25).min(242.0);
        let nav = self.navigation(
            page,
            &selection,
            account_card,
            billing,
            nav_width,
            nav_scroll.as_ref(),
            &mut stops,
            window,
            app,
        );
        let page_scroll = ScrollRegion::use_state(page.runtime_key(), window, app);
        stops.set_scroll(Some(page_scroll.clone()));
        // Web `.wrapper`: a `560px` column with `40px 15px 20px` padding. A narrow pane keeps
        // `44px` on the right so that the close button never covers a control.
        let pane_width = if compact { width } else { width - nav_width };
        let (side, right) = if compact {
            (16.0, 16.0)
        } else if pane_width - 560.0 >= 2.0 * CLOSE_CLEARANCE {
            (15.0, 15.0)
        } else {
            (15.0, CLOSE_CLEARANCE)
        };
        let content_min_h = if compact {
            0.0
        } else {
            (height - 124.0).max(0.0)
        };
        let locale = self.shell.read(app).state().locale();
        let body = div()
            .flex()
            .flex_col()
            .items_center()
            .w_full()
            .flex_shrink(0.0)
            .pt(px(if compact { 20.0 } else { 40.0 }))
            .pb(px(if compact { 20.0 } else { 40.0 }))
            .pl(px(side))
            .pr(px(right))
            .child(
                self.render_page(
                    page,
                    &selection,
                    width < 800.0,
                    content_min_h,
                    &mut stops,
                    &font_catalog,
                    window,
                    app,
                )
                .mb(px(24.0)),
            )
            .child(self.render_footer(locale, mode, &mut stops, window, app));
        let pane = scroll_area("desktop.settings.scroll", &page_scroll, body)
            .relative()
            .flex_1()
            .min_w_0()
            .child(page_scroll.scrollbar(
                "settings-page-scrollbar",
                ui::snap_id!("desktop.settings.scroll.thumb"),
                theme,
                app,
            ));
        stops.set_scroll(None);
        let close_focus = focus_stop("desktop.settings.close", &mut stops, window, app).handle;
        let close_down = close_focus.clone();
        let close_key_shell = shell.clone();
        let delete_prompt = workspace_pages::DeleteWorkspacePrompt::keyed(window, app);
        #[cfg(not(target_arch = "wasm32"))]
        let backup_state = backup_page::BackupPanelState::keyed(window, app);
        #[cfg(not(target_arch = "wasm32"))]
        let backup_prompt = backup_page::BackupDeletePrompt::keyed(window, app);
        let revoke_prompt = account_security::RevokeSessionPrompt::keyed(window, app);
        let account_prompt = account_delete::DeleteAccountPrompt::keyed(window, app);
        let toggle_prompt = toggle_confirm::SettingsToggleConfirmPrompt::keyed(window, app);
        #[cfg(not(target_arch = "wasm32"))]
        let tab_backup_prompt = backup_prompt.clone();
        let tab_account_prompt = account_prompt.clone();
        let tab_delete_prompt = delete_prompt.clone();
        let tab_revoke_prompt = revoke_prompt.clone();
        let tab_toggle_prompt = toggle_prompt.clone();
        let delete_overlay = confirm_card::render_delete_confirm_overlay(
            &delete_prompt,
            &selection,
            &self.shell,
            palette,
            mode,
            window,
            app,
        );
        let revoke_overlay = account_security::render_revoke_session_overlay(
            &revoke_prompt,
            &self.shell,
            palette,
            mode,
            window,
            app,
        );
        let account_overlay = account_delete::render_delete_account_overlay(
            &account_prompt,
            &self.shell,
            palette,
            mode,
            &self.tab_inputs,
            window,
            app,
        );
        #[cfg(not(target_arch = "wasm32"))]
        let backup_overlay = confirm_card::render_backup_delete_confirm_overlay(
            &backup_prompt,
            &backup_state,
            &self.shell,
            palette,
            mode,
            window,
            app,
        );
        #[cfg(target_arch = "wasm32")]
        let backup_overlay: Option<ui::AnyElement> = None;
        #[cfg(not(target_arch = "wasm32"))]
        let tab_backup_open = tab_backup_prompt.read(app).open;
        #[cfg(target_arch = "wasm32")]
        let tab_backup_open = false;
        let storage_overlay = (page == Page::Storage)
            .then(|| self.blob_confirm_overlay(window, app))
            .flatten();
        let storage_open = storage_overlay.is_some();
        let toggle_overlay = toggle_confirm::render_toggle_confirm_overlay(
            &toggle_prompt,
            page == Page::Editor,
            &self.shell,
            palette,
            mode,
            window,
            app,
        );
        // The root holds the focus, the keys, the font, and the text color of the dialog and of
        // the confirmations over it, which sit beside the dialog and cover the whole window.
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
            .capture_key_down(move |event, window, app| {
                let m = &event.keystroke.modifiers;
                if event.keystroke.key == "tab"
                    && !m.control
                    && !m.alt
                    && !m.platform
                    && tab_prop_page.read(app).delete.is_none()
                    && !tab_delete_prompt.read(app).open
                    && !tab_backup_open
                    && !storage_open
                    && tab_revoke_prompt.read(app).target.is_none()
                    && tab_toggle_prompt.read(app).target.is_none()
                    && !account_delete::DeleteAccountPrompt::is_open(&tab_account_prompt, app)
                    && stops.step(m.shift, window, app)
                {
                    window.prevent_default();
                    app.stop_propagation();
                }
            });
        let modal = div()
            .id(MODAL_ID)
            .snapshot(
                ui::snap_id!("{MODAL_ID}"),
                Some(ui::snap_id!("desktop.shell.root")),
            )
            .relative()
            .w(px(width))
            .h(px(height))
            .occlude()
            .overflow_hidden()
            .rounded(px(12.0))
            .bg(rgba_to_hsla(theme.background_overlay_panel))
            .border_1()
            .border_color(palette.border)
            .shadow(crate::theme_shadow(mode, "--affine-popover-shadow"))
            .flex();
        let esc_shell = shell.clone();
        let mask = backdrop(
            (
                "desktop.settings.backdrop",
                ui::snap_id!("desktop.settings.backdrop"),
            ),
            DesktopPalette {
                scrim: rgba_to_hsla(theme.background_modal),
                ..palette
            },
        );
        let (mask_style, card_style) = crate::motion::modal_enter_styles(
            MODAL_ID,
            ui_kit::motion::MODAL_FADE_SCALE,
            window,
            app,
        );
        let card = (if compact {
            modal.flex_col()
        } else {
            modal.flex_row()
        })
        .child(nav)
        .child(pane)
        .child(
            button("desktop.settings.close")
                .track_focus(&close_focus)
                .snapshot_focused(close_focus.is_focused(window))
                .border_1()
                .border_color(ui::transparent_black())
                .focus_visible(move |style| style.border_color(palette.accent))
                .hover(move |style| style.bg(palette.hover_overlay))
                .absolute()
                .top(px(14.0))
                .right(px(14.0))
                .size(px(28.0))
                .justify_center()
                .on_mouse_down(ui::MouseButton::Left, move |_, window, app| {
                    window.focus(&close_down, app);
                })
                .on_click(dismiss(shell))
                .on_key_down(move |event, window, app| {
                    if matches!(event.keystroke.key.as_str(), "enter" | "space")
                        && !event.keystroke.modifiers.modified()
                    {
                        let _ =
                            close_key_shell.update(app, |view, cx| view.dismiss_modal(window, cx));
                        window.prevent_default();
                        app.stop_propagation();
                    }
                })
                .child(
                    svg()
                        .data(ui_tokens::icons::CLOSE.svg.as_bytes())
                        .size(px(20.0))
                        .text_color(palette.text_primary),
                ),
        );
        let root = root
            .child(mask_style.wrap(mask.into_any_element(), OverlayTransform::MASK_FADE))
            .child(card_style.wrap(card.into_any_element(), OverlayTransform::MODAL_FADE_SCALE))
            // Each confirmation covers the whole window, so the edge and the shadow of the dialog
            // darken under its backdrop.
            .children(delete_overlay)
            .children(backup_overlay)
            .children(storage_overlay)
            .children(revoke_overlay)
            .children(account_overlay)
            .children(toggle_overlay);
        ui_kit::dismiss_layer("desktop.settings.layer", root, move |window, app| {
            let _ = esc_shell.update(app, |view, cx| view.dismiss_modal(window, cx));
        })
        .blocking(true)
        .restore_focus(false)
    }
}

/// What saves the changes of the active workspace.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WorkspaceStorage {
    /// A read-only SQLite backup file. It saves nothing.
    Backup,
    /// A connected session that syncs with its server.
    Server,
    /// A session writer of a store on this device, such as the IndexedDB store of Web Desktop.
    Device,
    /// No session writer. Changes stay in memory.
    Memory,
}

impl WorkspaceStorage {
    pub(crate) fn of(shell: &DesktopShellView) -> Self {
        let store = &shell.state().store;
        if store.is_readonly_sqlite() {
            Self::Backup
        } else if shell
            .cloud
            .active_access(&store.active_workspace().id)
            .is_some()
            || syncs_active_workspace(shell)
        {
            Self::Server
        } else if store.saves_active_workspace() {
            Self::Device
        } else {
            Self::Memory
        }
    }
}

#[cfg(not(target_family = "wasm"))]
fn syncs_active_workspace(shell: &DesktopShellView) -> bool {
    shell.syncs_active_workspace()
}

#[cfg(target_family = "wasm")]
fn syncs_active_workspace(_shell: &DesktopShellView) -> bool {
    false
}

pub(crate) struct WorkspaceSummary {
    /// The storage row of the web `Storage` page: what holds the workspace, and what that means.
    pub(crate) storage: (String, &'static str),
}

impl WorkspaceSummary {
    pub(crate) fn of(shell: &DesktopShellView) -> Self {
        let state = shell.state();
        let workspace = state.store.active_workspace();
        let locale = state.locale();
        Self::new_with_locale(&workspace.name, WorkspaceStorage::of(shell), locale)
    }

    #[cfg(test)]
    fn new(name: &str, storage: WorkspaceStorage) -> Self {
        Self::new_with_locale(name, storage, Locale::En)
    }

    fn new_with_locale(name: &str, storage: WorkspaceStorage, locale: Locale) -> Self {
        let storage = match storage {
            WorkspaceStorage::Backup => (
                Key::SettingsStorageBackupTitle.t(locale).to_owned(),
                Key::SettingsStorageBackupDetail.t(locale),
            ),
            // The session has a server, but the shell does not know if a sync completed.
            WorkspaceStorage::Server => (
                affine_i18n::settings_storage_server_title(locale, &name),
                Key::SettingsStorageServerDetail.t(locale),
            ),
            WorkspaceStorage::Device => (
                affine_i18n::settings_storage_device_title(locale, &name),
                Key::SettingsStorageDeviceDetail.t(locale),
            ),
            WorkspaceStorage::Memory => (
                affine_i18n::settings_storage_memory_title(locale, &name),
                Key::SettingsStorageMemoryDetail.t(locale),
            ),
        };
        Self { storage }
    }
}

#[cfg(test)]
mod tests {
    use std::{path::Path, rc::Rc};

    use ui::{
        AppContext, Application, ApplicationHandle, Bounds, Context, HeadlessPlatform,
        HeadlessWindow, Pixels, Point, Window, WindowBounds, WindowHandle, WindowOptions, point,
        px, size,
    };
    use ui_tokens::ThemeMode;

    use crate::{DesktopAppState, DesktopModal, DesktopRoute, register_desktop_fonts};

    use super::*;

    pub(super) struct Session {
        pub(super) platform: Rc<HeadlessPlatform>,
        pub(super) app: ApplicationHandle,
        pub(super) window: HeadlessWindow,
        pub(super) handle: WindowHandle<DesktopShellView>,
    }

    impl Session {
        pub(super) fn new(width: u32, height: u32, theme: ThemeMode) -> Self {
            let platform = HeadlessPlatform::new(width, height, 1.0);
            let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
            let handle = app.update(|cx| {
                register_desktop_fonts(cx).expect("desktop fonts");
                cx.open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            point(px(0.0), px(0.0)),
                            size(px(width as f32), px(height as f32)),
                        ))),
                        ..WindowOptions::default()
                    },
                    |_, cx| {
                        cx.new(|cx| {
                            let mut state = DesktopAppState::seed_showcase(theme, "2026-12-02");
                            state.navigate_active_pane(DesktopRoute::Trash);
                            state.open_settings();
                            DesktopShellView::new(state, cx)
                        })
                    },
                )
                .expect("desktop window")
            });
            let window = platform
                .windows()
                .into_iter()
                .next()
                .expect("headless window");
            window.request_frame();
            Self {
                platform,
                app,
                window,
                handle,
            }
        }

        pub(super) fn run_until_parked(&self) {
            self.platform.run_until_parked();
            self.window.request_frame();
        }

        pub(super) fn shell<T>(
            &self,
            f: impl FnOnce(&mut DesktopShellView, &mut Window, &mut Context<DesktopShellView>) -> T,
        ) -> T {
            self.app
                .update(|cx| self.handle.update(cx, f).expect("desktop view"))
        }

        pub(super) fn bounds(&self, id: &str) -> Bounds<Pixels> {
            self.shell(|_, window, _| {
                let bounds = window.frame_snapshot().elements[id].bounds;
                Bounds::new(
                    point(px(bounds.x), px(bounds.y)),
                    size(px(bounds.width), px(bounds.height)),
                )
            })
        }

        pub(super) fn click(&self, id: &str) {
            self.click_point(self.bounds(id).center());
        }

        pub(super) fn click_point(&self, at: Point<Pixels>) {
            self.window.simulate_click(at);
            self.window.request_frame();
        }

        pub(super) fn hover(&self, at: Point<Pixels>) {
            self.window
                .dispatch_input(ui::PlatformInput::MouseMove(ui::MouseMoveEvent {
                    position: at,
                    ..Default::default()
                }));
            self.window.request_frame();
        }

        pub(super) fn shows(&self, id: &str) -> bool {
            self.shell(|_, window, _| window.frame_snapshot().elements.contains_key(id))
        }

        /// Presses the primary button at `from`, moves to `to`, and releases it there.
        pub(super) fn drag(&self, from: Point<Pixels>, to: Point<Pixels>) {
            for input in [
                ui::PlatformInput::MouseDown(ui::MouseDownEvent {
                    position: from,
                    click_count: 1,
                    ..Default::default()
                }),
                ui::PlatformInput::MouseMove(ui::MouseMoveEvent {
                    position: to,
                    pressed_button: Some(ui::MouseButton::Left),
                    ..Default::default()
                }),
                ui::PlatformInput::MouseUp(ui::MouseUpEvent {
                    position: to,
                    click_count: 1,
                    ..Default::default()
                }),
            ] {
                self.window.dispatch_input(input);
            }
            self.run_until_parked();
        }

        pub(super) fn scroll_page(&self, delta: f32) {
            self.wheel(self.bounds("desktop.settings.scroll").center(), delta);
        }

        /// Turns the wheel by `delta` with the pointer at `position`.
        pub(super) fn wheel(&self, position: Point<Pixels>, delta: f32) {
            self.window
                .dispatch_input(ui::PlatformInput::Scroll(ui::ScrollEvent {
                    position,
                    delta: ui::ScrollDelta::Pixels(point(px(0.0), px(delta))),
                    modifiers: ui::Modifiers::default(),
                    touch_phase: ui::TouchPhase::Moved,
                    source: ui::ScrollSource::Pointer,
                }));
            self.window.request_frame();
        }

        pub(super) fn press_key(&self, name: &'static str) -> bool {
            let consumed = self.app.update(|cx| {
                ui::AnyWindowHandle::from(self.handle)
                    .update(cx, |_, window, cx| {
                        window.dispatch_keystroke(ui::Keystroke::parse(name).unwrap(), cx)
                    })
                    .unwrap()
            });
            self.window.request_frame();
            consumed
        }

        pub(super) fn capture(&self, path: &Path) {
            self.shell(|_, window, _| {
                window
                    .render_to_image()
                    .expect("offscreen render")
                    .save(path)
                    .expect("saving frame");
            });
        }
    }

    #[test]
    fn account_card_keeps_restoration_hidden_and_opens_the_right_surface() {
        use affine_client::{AccountAccess, remote::AccountProfile};
        use affine_store::{AccountScope, CanonicalOrigin};

        let app = Session::new(1280, 800, ThemeMode::Light);
        let account = Page::Account.id();
        app.shell(|shell, _, cx| {
            shell.cloud.busy = true;
            cx.notify();
        });
        app.window.request_frame();
        app.shell(|_, window, _| assert!(!window.frame_snapshot().elements.contains_key(account)));
        let scope = AccountScope {
            origin: CanonicalOrigin::parse("https://example.com").unwrap(),
            user_id: "lin".to_owned(),
        };
        app.shell(|shell, _, cx| {
            shell.cloud.busy = false;
            shell.cloud.active_scope = Some(scope.clone());
            shell
                .cloud
                .access
                .insert(scope.clone(), AccountAccess::Active);
            shell
                .cloud
                .accounts
                .entry(scope.clone())
                .or_default()
                .profile = Some(AccountProfile {
                id: "lin".to_owned(),
                email: Some("lin@example.com".to_owned()),
                name: Some("Lin".to_owned()),
                avatar_url: None,
            });
            cx.notify();
        });
        app.window.request_frame();
        app.shell(|_, window, _| {
            let card = &window.frame_snapshot().elements[account];
            assert_eq!(card.text.as_deref(), Some("Lin\nlin@example.com"));
        });
        app.click(account);
        app.shell(|shell, window, _| {
            assert!(shell.cloud.dialog.is_none());
            assert!(
                window
                    .frame_snapshot()
                    .elements
                    .contains_key(&Page::Account.title_id())
            );
        });

        app.shell(|shell, window, cx| {
            shell.cloud.active_scope = None;
            window.focus(&shell.focus_handle, cx);
            cx.notify();
        });
        app.window.request_frame();
        app.shell(|shell, window, cx| shell.open_settings(window, cx));
        app.window.request_frame();
        assert!(app.press_key("tab"));
        assert!(app.press_key("enter"));
        app.shell(|shell, window, _| {
            assert!(matches!(
                shell.cloud.dialog,
                Some(crate::cloud::CloudDialog::SignIn { .. })
            ));
            assert!(
                !window
                    .frame_snapshot()
                    .elements
                    .contains_key(&Page::Account.title_id())
            );
        });
    }

    #[test]
    fn settings_navigation_uses_the_official_icons() {
        use ui_tokens::icons;
        for (page, icon) in [
            (Page::Appearance, &icons::APPEARANCE),
            (Page::Editor, &icons::PEN),
            (Page::Shortcuts, &icons::KEYBOARD),
            (Page::About, &icons::INFORMATION),
            (Page::Preference, &icons::SETTINGS),
            (Page::Properties, &icons::PROPERTY),
            (Page::Members, &icons::COLLABORATION),
            (Page::Storage, &icons::SAVE),
            (Page::Billing, &icons::PAYMENT),
            (Page::WorkspaceBilling, &icons::PAYMENT),
            (Page::License, &icons::PAYMENT),
        ] {
            assert_eq!(
                (page.icon().name, page.icon().svg),
                (icon.name, icon.svg),
                "{page:?}"
            );
        }
    }

    #[test]
    fn settings_layout_navigation_theme_and_dismissal() {
        let evidence = std::env::var_os("AFFINE_SETTINGS_EVIDENCE").map(std::path::PathBuf::from);
        if let Some(dir) = &evidence {
            std::fs::create_dir_all(dir).expect("settings evidence folder");
        }
        for (width, height, panel_width, panel_height) in [
            (1280, 800, 1180.0, 680.0),
            (1600, 1200, 1280.0, 920.0),
            (720, 640, 620.0, 544.0),
            (390, 844, 358.0, 680.0),
            (320, 640, 288.0, 608.0),
        ] {
            let app = Session::new(width, height, ThemeMode::Light);
            for (name, theme, preference) in [
                ("light", ThemeMode::Light, ThemePreference::Light),
                ("dark", ThemeMode::Dark, ThemePreference::Dark),
            ] {
                app.shell(|view, window, cx| {
                    view.state.default_doc_mode = DocMode::Page;
                    view.state.set_system_theme(theme);
                    view.state.set_theme_preference(preference);
                    view.open_settings(window, cx);
                });
                app.window.request_frame();
                app.shell(|view, _, _| {
                    assert_eq!(view.state.theme, theme);
                    assert_eq!(view.state.theme_preference, preference);
                });
                let panel = app.bounds(MODAL_ID);
                assert_eq!(panel.size, size(px(panel_width), px(panel_height)));
                assert_eq!(
                    panel.center(),
                    point(px(width as f32 / 2.0), px(height as f32 / 2.0))
                );
                if width >= 720 {
                    assert_eq!(
                        app.bounds("desktop.settings.navigation").size.width,
                        px((panel_width * 0.25).min(242.0))
                    );
                }
                for page in Page::ALL {
                    let tab = app.bounds(page.id());
                    assert!(tab.left() >= panel.left() && tab.right() <= panel.right());
                    assert!(tab.top() >= panel.top() && tab.bottom() <= panel.bottom());
                    app.click(page.id());
                    if let Some(dir) = &evidence
                        && width != 720
                    {
                        app.capture(&dir.join(format!(
                            "after-{width}x{height}-{name}-{}.png",
                            page.labels().0.to_lowercase()
                        )));
                    }
                }
                app.click(Page::Editor.id());
                if width == 320 {
                    app.scroll_page(-120.0);
                }
                app.shell(|view, _, _| {
                    assert_eq!(new_doc_default_mode(view.state()), DocMode::Page)
                });
                for (id, mode) in [
                    ("desktop.settings.mode.edgeless", DocMode::Edgeless),
                    ("desktop.settings.mode.page", DocMode::Page),
                    ("desktop.settings.mode.edgeless", DocMode::Edgeless),
                ] {
                    app.click("desktop.settings.mode.trigger");
                    app.click(id);
                    app.shell(|view, _, _| assert_eq!(new_doc_default_mode(view.state()), mode));
                }
                if let Some(dir) = &evidence
                    && width != 720
                {
                    app.capture(
                        &dir.join(format!("after-{width}x{height}-{name}-editor-edgeless.png")),
                    );
                }
                app.click(Page::Appearance.id());
                let picks = [
                    (
                        "desktop.settings.theme.dark",
                        ThemePreference::Dark,
                        ThemeMode::Dark,
                    ),
                    (
                        "desktop.settings.theme.light",
                        ThemePreference::Light,
                        ThemeMode::Light,
                    ),
                ];
                for (id, pref, mode) in picks {
                    app.click(id);
                    app.shell(|view, _, _| {
                        assert_eq!(view.state.theme_preference, pref);
                        assert_eq!(view.state.theme, mode);
                        assert_eq!(view.state.modal, Some(DesktopModal::Settings));
                    });
                }
                app.click("desktop.settings.theme.system");
                app.shell(|view, _, _| {
                    assert_eq!(view.state.theme_preference, ThemePreference::System);
                });
                app.click_point(point(panel.right() - px(4.0), panel.center().y));
                app.shell(|view, _, _| assert_eq!(view.state.modal, Some(DesktopModal::Settings)));
                app.click("desktop.settings.close");
                app.shell(|view, window, cx| {
                    assert_eq!(view.state.modal, None);
                    assert_eq!(new_doc_default_mode(view.state()), DocMode::Edgeless);
                    view.open_settings(window, cx);
                });
                app.window.request_frame();
                app.click_point(point(px(4.0), px(4.0)));
                app.shell(|view, _, _| assert_eq!(view.state.modal, None));
            }
        }
    }

    #[test]
    fn settings_controls_close_button_and_previews_match_web_geometry() {
        let app = Session::new(1280, 800, ThemeMode::Light);
        app.click(Page::Editor.id());
        let panel = app.bounds(MODAL_ID);
        let close = app.bounds("desktop.settings.close");
        // `14px` from the padding box, inside the `1px` border of the panel.
        assert_eq!(
            (panel.right() - close.right(), close.top() - panel.top()),
            (px(15.0), px(15.0))
        );
        for (id, width, height) in [
            ("desktop.settings.editor.display_add_icon", 46.0, 26.0),
            ("desktop.settings.editor.edgeless_scroll_zoom", 46.0, 26.0),
            (
                "desktop.settings.editor.edgeless_note.border_size",
                250.0,
                28.0,
            ),
            (
                "desktop.settings.editor.edgeless_note.preview",
                560.0,
                180.0,
            ),
            (
                "desktop.settings.editor.edgeless_text.preview",
                560.0,
                180.0,
            ),
            (
                "desktop.settings.editor.edgeless_mindmap.preview",
                560.0,
                180.0,
            ),
        ] {
            assert_eq!(app.bounds(id).size, size(px(width), px(height)), "{id}");
        }
        // A group at its defaults shows no `Reset`.
        app.shell(|_, window, _| {
            let elements = &window.frame_snapshot().elements;
            assert!(!elements.contains_key("desktop.settings.editor.edgeless_note.reset"));
            assert!(!elements.contains_key("desktop.settings.editor.edgeless_defaults.reset_all"));
        });
    }

    #[test]
    fn editor_page_width_prefers_document_overrides_in_single_and_split_views() {
        use crate::doc_store::PageWidth;

        let app = Session::new(1280, 800, ThemeMode::Light);
        const DOC: &str = "doc-arch";
        app.shell(|shell, _, cx| {
            shell
                .state
                .navigate_active_pane(DesktopRoute::Doc(DOC.into()));
            cx.notify();
        });
        app.window.request_frame();
        app.click(Page::Editor.id());
        app.scroll_page(-400.0);
        let widths = |wide| {
            app.shell(|shell, _, cx| {
                shell
                    .state
                    .split
                    .panes
                    .iter()
                    .map(|pane| {
                        let editor = shell
                            .editor_host()
                            .pane_entity(pane.id)
                            .expect("pane editor");
                        let editor = editor.read(cx);
                        assert_eq!(editor.is_current_page_full_width(), wide);
                        editor.flow_layout().expect("page layout").width
                    })
                    .collect::<Vec<_>>()
            })
        };
        let standard = widths(false)[0];
        app.click("desktop.settings.page_width.full");
        assert!(widths(true)[0] > standard);
        app.click("desktop.settings.close");

        app.shell(|shell, window, cx| {
            shell.run_search_command(
                crate::QuickCommandId::SetPageWidth(PageWidth::Standard),
                window,
                cx,
            );
        });
        app.window.request_frame();
        assert_eq!(widths(false), [standard]);
        app.click("desktop.topbar.more");
        app.click("desktop.header.menu.split");
        assert_eq!(widths(false).len(), 2);

        app.shell(|shell, _, cx| {
            assert!(shell.state.store.edit_workspace_custom_property(
                "pageWidth",
                None,
                Some("always-show"),
                false,
            ));
            cx.notify();
        });
        app.window.request_frame();
        app.click("desktop.pane.1.topbar.more");
        app.click("desktop.header.menu.doc_info");
        app.click("desktop.header.info.page_width.full");
        assert_eq!(widths(true).len(), 2);
        app.press_key("escape");

        app.shell(|shell, _, cx| {
            shell.state.inspector_tab = Some(crate::DocInspectorTab::Info);
            cx.notify();
        });
        app.window.request_frame();
        app.click("desktop.inspector.page_width.standard");
        assert_eq!(widths(false).len(), 2);

        app.shell(|shell, _, cx| {
            shell.state.open_settings();
            cx.notify();
        });
        app.window.request_frame();
        app.click(Page::Editor.id());
        app.scroll_page(-400.0);
        for (button, default) in [("standard", false), ("full", true)] {
            app.click(&format!("desktop.settings.page_width.{button}"));
            app.shell(|shell, _, _| {
                assert_eq!(shell.state.full_width_layout(), default);
                assert_eq!(
                    shell.state.store.get_doc(DOC).unwrap().meta.page_width,
                    Some(PageWidth::Standard)
                );
            });
            assert_eq!(widths(false).len(), 2);
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn changing_theme_in_another_tab_preserves_saved_default_page_width() {
        use crate::{ThemePreference, quick_search::QuickCommandId, wasm_entry::TEST_PAGE_WIDTH};

        let tab_a = Session::new(1280, 800, ThemeMode::Light);
        let tab_b = Session::new(1280, 800, ThemeMode::Light);
        for tab in [&tab_a, &tab_b] {
            tab.shell(|shell, _, _| assert!(!shell.state.full_width_layout()));
        }
        tab_a.click(Page::Editor.id());
        tab_a.scroll_page(-400.0);
        tab_a.click("desktop.settings.page_width.full");
        let stored_width = || TEST_PAGE_WIDTH.with_borrow(Clone::clone);
        assert_eq!(stored_width().as_deref(), Some("true"));

        tab_b.shell(|shell, window, cx| {
            shell.run_search_command(QuickCommandId::ColorMode(ThemePreference::Dark), window, cx);
            assert_eq!(shell.state.theme, ThemeMode::Dark);
            assert!(!shell.state.full_width_layout());
        });
        assert_eq!(stored_width().as_deref(), Some("true"));
    }

    #[test]
    fn header_menu_actions_and_visibility_follow_document_and_view_mode() {
        use crate::{DocInspectorTab, split_view::DocViewMode};

        use ui::PlatformWindow as _;

        let app = Session::new(1280, 800, ThemeMode::Dark);
        let show = |route| {
            app.shell(|shell, _, cx| {
                shell.state.close_modal();
                shell.state.navigate_active_pane(route);
                cx.notify();
            });
            app.window.request_frame();
            app.click("desktop.topbar.more");
        };
        let has = |id: &str| {
            app.shell(|_, window, _| {
                window
                    .frame_snapshot()
                    .elements
                    .contains_key(&format!("desktop.header.menu.{id}"))
            })
        };
        let label = |id: &str| {
            app.shell(|_, window, _| {
                window.frame_snapshot().elements[&format!("desktop.header.menu.{id}")]
                    .text
                    .clone()
            })
        };
        const DOC: &str = "doc-arch";
        show(DesktopRoute::Doc(DOC.into()));
        for id in ["rename", "duplicate", "new_tab", "toc"] {
            assert!(has(id), "{id}");
        }
        for id in ["full_width", "peek", "frames"] {
            assert!(!has(id), "{id}");
        }
        app.click("desktop.header.menu.rename");
        let mut window = app.window.clone();
        let mut input = window.take_input_handler().expect("focused title editor");
        input.replace_text_in_range(None, "New title");
        window.set_input_handler(input);
        app.app.update(|cx| {
            ui::AnyWindowHandle::from(app.handle)
                .update(cx, |_, window, cx| {
                    window.dispatch_keystroke(ui::Keystroke::parse("enter").unwrap(), cx);
                })
                .expect("desktop window");
        });
        app.window.request_frame();
        app.shell(|shell, _, _| {
            assert_eq!(
                shell.state.store.get_doc(DOC).unwrap().meta.title,
                "New title"
            );
        });

        app.click("desktop.topbar.more");
        assert_eq!(
            label("switch_mode").as_deref(),
            Some("Default to Edgeless mode")
        );
        app.click("desktop.header.menu.switch_mode");
        app.shell(|shell, _, _| {
            assert_eq!(
                shell.state.store.get_doc(DOC).unwrap().meta.default_mode,
                DocMode::Edgeless
            );
            assert_eq!(
                shell.state.split.active().active_mode(),
                DocViewMode::Edgeless
            );
        });
        app.click("desktop.topbar.more");
        app.click("desktop.header.menu.frames");
        app.shell(|shell, _, _| {
            assert_eq!(shell.state.inspector_tab, Some(DocInspectorTab::Frame));
        });
        app.click("desktop.topbar.more");
        assert!(!has("full_width"));
        assert!(!has("toc"));
        assert_eq!(
            label("switch_mode").as_deref(),
            Some("Default to Page mode")
        );
        app.click("desktop.header.menu.switch_mode");
        app.click("desktop.topbar.more");
        app.click("desktop.header.menu.toc");
        app.shell(|shell, _, _| {
            assert_eq!(shell.state.inspector_tab, Some(DocInspectorTab::Outline));
            assert_eq!(shell.state.split.active().active_mode(), DocViewMode::Page);
        });

        let original_tab = app.shell(|shell, _, _| shell.state.split.active().active_tab().id);
        app.click("desktop.topbar.more");
        app.click("desktop.header.menu.new_tab");
        app.shell(|shell, _, _| {
            assert_ne!(shell.state.split.active().active_tab().id, original_tab);
            assert_eq!(
                shell.state.split.active().active_route().doc_id(),
                Some(DOC)
            );
        });

        let journal = app.shell(|shell, _, _| shell.state.store.journal_docs()[0].id.clone());
        show(DesktopRoute::Doc(journal));
        for id in ["rename", "duplicate"] {
            assert!(!has(id), "{id}");
        }
        for id in ["switch_mode", "toc"] {
            assert!(has(id), "{id}");
        }
    }

    #[test]
    fn settings_scrolls_content_without_moving_navigation() {
        let app = Session::new(390, 460, ThemeMode::Light);
        app.click(Page::Shortcuts.id());
        let tab = app.bounds(Page::Shortcuts.id());
        let title_id = Page::Shortcuts.title_id();
        let before = app.bounds(&title_id).top();
        let position = app.bounds("desktop.settings.scroll").center();
        app.window
            .dispatch_input(ui::PlatformInput::MouseMove(ui::MouseMoveEvent {
                position,
                pressed_button: None,
                modifiers: ui::Modifiers::default(),
            }));
        app.window
            .dispatch_input(ui::PlatformInput::Scroll(ui::ScrollEvent {
                position,
                delta: ui::ScrollDelta::Pixels(point(px(0.0), px(-90.0))),
                modifiers: ui::Modifiers::default(),
                touch_phase: ui::TouchPhase::Moved,
                source: ui::ScrollSource::Pointer,
            }));
        app.window.request_frame();
        app.shell(|_, window, _| {
            assert!(
                window
                    .frame_snapshot()
                    .elements
                    .get(&title_id)
                    .is_none_or(|heading| px(heading.bounds.y) < before)
            );
        });
        assert_eq!(app.bounds(Page::Shortcuts.id()), tab);
        app.click(Page::Appearance.id());
        app.click(Page::Shortcuts.id());
        assert_eq!(app.bounds(&title_id).top(), before);
    }

    #[test]
    fn settings_alignment_pages_and_appearance_controls() {
        assert_eq!(Page::ALL.len(), 8);
        assert!(Page::ALL.contains(&Page::Members));
        assert!(
            Page::ALL
                .iter()
                .all(|page| page.labels().0 != "Language"
                    && page.id() != "desktop.settings.language")
        );
        assert_eq!(
            Page::GENERAL,
            [Page::Appearance, Page::Editor, Page::Shortcuts]
        );

        let app = Session::new(1440, 900, ThemeMode::Light);
        let panel = app.bounds(MODAL_ID);
        app.shell(|_, window, _| {
            let snap = window.frame_snapshot();
            let settings_violations: Vec<_> = ui::audit_frame_snapshot(snap)
                .into_iter()
                .filter(|v| v.element_id.starts_with("desktop.settings."))
                .collect();
            assert_eq!(settings_violations, Vec::new());
            for absent in [
                "desktop.settings.language",
                "desktop.settings.sidebar.show",
                "desktop.settings.sidebar.hide",
            ] {
                assert!(
                    !snap.elements.contains_key(absent),
                    "unexpected settings element: {absent}"
                );
            }
        });
        let light = app.bounds("desktop.settings.theme.light");
        let system = app.bounds("desktop.settings.theme.system");
        let dark = app.bounds("desktop.settings.theme.dark");
        assert!(system.right() < light.left() && light.right() < dark.left());
        let language = app.bounds("desktop.settings.appearance.language");
        assert!(language.left() >= panel.left() && language.right() <= panel.right());
        assert!(language.top() > light.bottom());
        assert_eq!(language.size.width, px(250.0));
        assert!((language.right() - (dark.right() + px(2.0))).abs() <= px(0.5));

        app.click(Page::Storage.id());
        // `ScrollBody::prepaint` requests a follow-up frame when the page's scroll range changes.
        app.shell(|_, _, cx| cx.notify());
        app.window.request_frame();
        app.shell(|_, window, _| {
            let snap = window.frame_snapshot();
            let settings_violations: Vec<_> = ui::audit_frame_snapshot(snap)
                .into_iter()
                .filter(|v| v.element_id.starts_with("desktop.settings."))
                .collect();
            assert_eq!(settings_violations, Vec::new());
            assert!(snap.elements.contains_key(&Page::Storage.title_id()));
        });
    }

    #[test]
    fn about_shows_the_app_and_editor_versions() {
        for theme in [ThemeMode::Light, ThemeMode::Dark] {
            let app = Session::new(1280, 800, theme);
            app.click(Page::About.id());
            app.shell(|_, window, _| {
                let mut rows: Vec<_> = window
                    .frame_snapshot()
                    .elements
                    .iter()
                    .filter(|(id, _)| id.starts_with("desktop.settings.about.version."))
                    .map(|(_, row)| (row.bounds.y, row.text.as_deref()))
                    .collect();
                rows.sort_by(|a, b| a.0.total_cmp(&b.0));
                let texts: Vec<_> = rows.into_iter().map(|(_, text)| text).collect();
                assert_eq!(
                    texts,
                    [Some("AFFiNE\n0.27.5"), Some("Editor version\n0.27.5")]
                );
            });
        }
    }

    #[test]
    fn property_menu_updates_live_definitions_and_omits_deleted_rows() {
        let app = Session::new(1280, 800, ThemeMode::Light);
        app.click(Page::Properties.id());
        let row = "desktop.settings.properties.item.tags";
        app.click(&format!("{row}.more"));
        for (mode, label) in [
            ("hide-when-empty", "Hide when empty"),
            ("always-hide", "Always hide"),
            ("always-show", "Always show"),
        ] {
            // A visibility item keeps the menu open, as the `0.27.5` item does.
            app.click(&format!(
                "desktop.settings.properties.menu.visibility.{mode}"
            ));
            app.shell(|view, window, _| {
                let row_def = view
                    .state
                    .store
                    .workspace_custom_properties()
                    .into_iter()
                    .find(|row| row.id == "tags")
                    .expect("tags definition");
                assert_eq!(row_def.property_type, "tags");
                assert_eq!(row_def.index.as_deref(), Some("a0000001"));
                assert_eq!(row_def.show.as_deref(), Some(mode));
                let elements = &window.frame_snapshot().elements;
                assert_eq!(
                    elements[&format!("{row}.visibility")].text.as_deref(),
                    Some(label)
                );
                assert!(elements.contains_key("desktop.settings.properties.menu.edit"));
            });
        }
        app.shell(|view, _, cx| {
            assert!(
                view.state
                    .store
                    .edit_workspace_custom_property("tags", None, None, true)
            );
            cx.notify();
        });
        app.window.request_frame();
        app.shell(|_, window, _| {
            let elements = &window.frame_snapshot().elements;
            assert!(!elements.contains_key(&format!("{row}.more")));
            assert!(!elements.contains_key("desktop.settings.properties.menu.edit"));
        });
    }

    #[test]
    fn editor_settings_load_serif_for_the_font_picker_while_sans_is_selected() {
        use playground::EditorFontStyle::{Mono, Sans, Serif};
        use ui::{FontWeight, font};

        let app = Session::new(1280, 800, ThemeMode::Dark);
        app.click(Page::Editor.id());
        app.shell(|view, _, cx| {
            assert_eq!(view.state.editor_font.style, Sans);
            let text = cx.text_system();
            assert!(
                text.all_font_names()
                    .iter()
                    .any(|name| name == Serif.family())
            );
            let resolve = |family| {
                let mut face = font(family);
                face.weight = FontWeight::SEMIBOLD;
                text.resolve_font(&face)
            };
            let serif = resolve(Serif.family());
            let mono = resolve(Mono.family());
            assert_ne!(serif, resolve(Sans.family()));
            assert_ne!(serif, mono);
            let advance = |face, ch| {
                text.advance(face, px(12.0), ch)
                    .expect("glyph advance")
                    .width
            };
            assert!(advance(serif, 'W') > advance(serif, 'i'));
            assert_eq!(advance(mono, 'W'), advance(mono, 'i'));
        });
    }

    #[test]
    fn localizes_system_and_custom_property_visibility_in_simplified_chinese() {
        let app = Session::new(1280, 800, ThemeMode::Light);
        let custom = app.shell(|view, _, cx| {
            view.state.display_language = "zh-Hans".to_owned();
            cx.notify();
            view.state
                .store
                .create_workspace_custom_property("状态", "text")
                .expect("create property")
        });
        app.window.request_frame();
        app.click(Page::Properties.id());
        let system = "desktop.settings.properties.item.tags";
        app.click(&format!("{system}.more"));
        let choice = "desktop.settings.properties.menu.visibility.hide-when-empty";
        app.shell(|_, window, _| {
            let rows = &window.frame_snapshot().elements;
            assert_eq!(rows[choice].text.as_deref(), Some("当属性为空时隐藏"));
        });
        app.click(choice);
        app.shell(|_, window, _| {
            let rows = &window.frame_snapshot().elements;
            assert_eq!(
                rows[&format!("{system}.visibility")].text.as_deref(),
                Some("当属性为空时隐藏")
            );
            assert_eq!(
                rows[&format!("desktop.settings.properties.item.{custom}.visibility")]
                    .text
                    .as_deref(),
                Some("始终显示")
            );
        });
        if let Some(dir) =
            std::env::var_os("AFFINE_SETTINGS_EVIDENCE").map(std::path::PathBuf::from)
        {
            std::fs::create_dir_all(&dir).expect("evidence folder");
            app.capture(&dir.join("properties-light-zh-hans.png"));
        }
    }

    #[test]
    fn workspace_summary_reports_what_saves_the_workspace() {
        use WorkspaceStorage::{Backup, Device, Memory, Server};
        for (storage, row, detail) in [
            (
                Backup,
                "Read-only SQLite backup",
                "This workspace opens from a backup file. Changes are not saved to it.",
            ),
            (
                Server,
                "Docs is configured for server sync",
                "Local changes are saved on this device and sync with the configured server when connected.",
            ),
            (
                Device,
                "Docs is saved on this device",
                "Changes are saved on this device only. They do not sync to AFFiNE Cloud.",
            ),
            (
                Memory,
                "Docs is an in-memory session",
                "This session is not connected to storage. When it ends, your changes are lost.",
            ),
        ] {
            let summary = WorkspaceSummary::new("Docs", storage);
            assert_eq!(summary.storage, (row.to_owned(), detail));
        }
    }

    #[test]
    fn template_picker_end_reveals_and_selects_the_last_registered_template() {
        let session = Session::new(1280, 800, ThemeMode::Light);
        let last = session.shell(|view, _, cx| {
            let store = &mut view.state.store;
            let mut last = String::new();
            for index in 0..1_000 {
                last = store.create_doc(
                    format!("Template {:04}", 999 - index),
                    affine_store::directory::DocMode::Page,
                    None,
                    1_900_000_000_000 + index,
                );
                assert!(store.set_doc_is_template(&last, true));
            }
            cx.notify();
            last
        });
        session.window.request_frame();
        session.click(Page::Preference.id());
        session.click("desktop.settings.preference.journal_template");
        let assert_last_selected = || {
            session.shell(|view, _, _| {
                assert_eq!(
                    view.state
                        .store
                        .template_settings()
                        .journal_template_id
                        .as_deref(),
                    Some(last.as_str())
                );
            });
        };
        session.press_key("end");
        session.press_key("enter");
        assert_last_selected();

        session.click("desktop.settings.preference.journal_template");
        session.press_key("up");
        session.press_key("enter");
        session.shell(|view, _, _| {
            assert!(
                view.state
                    .store
                    .template_settings()
                    .journal_template_id
                    .is_none()
            );
        });

        session.click("desktop.settings.preference.journal_template");
        session.press_key("end");
        let menu = session.bounds("settings-tpl-journal-scroll");
        session.click_point(point(
            menu.center().x,
            menu.origin.y + menu.size.height - px(14.0),
        ));
        assert_last_selected();
    }

    #[test]
    fn empty_template_picker_shows_and_selects_none_after_arrow_navigation() {
        let session = Session::new(1280, 800, ThemeMode::Light);
        session.click(Page::Preference.id());
        for arrow in ["up", "down"] {
            session.shell(|view, _, cx| {
                let store = &mut view.state.store;
                let mut settings = store.template_settings();
                settings.journal_template_id = Some("doc-sync".to_owned());
                assert!(store.set_template_settings(settings));
                cx.notify();
            });
            session.window.request_frame();
            session.click("desktop.settings.preference.journal_template");

            let assert_rows_fit = || {
                let viewport = session.bounds("settings-tpl-journal-scroll");
                let menu_id = "desktop.settings.preference.journal_template.menu";
                let menu = session.bounds(menu_id);
                let hint = session.bounds(&format!("{menu_id}.empty"));
                let none = session.bounds(&format!("{menu_id}.remove"));
                assert_eq!(menu.size.width, px(210.0));
                assert!(hint.size.height > px(28.0));
                assert!(hint.origin.y >= viewport.origin.y);
                assert!(
                    none.origin.y + none.size.height <= viewport.origin.y + viewport.size.height
                );
            };
            assert_rows_fit();
            assert!(session.press_key(arrow));
            assert_rows_fit();
            assert!(session.press_key("enter"));
            session.shell(|view, _, _| {
                assert!(
                    view.state
                        .store
                        .template_settings()
                        .journal_template_id
                        .is_none()
                );
            });
        }
    }

    #[test]
    fn workspace_preference_properties_backup_and_language_ui_roundtrip() {
        let evidence = std::env::var_os("AFFINE_SETTINGS_EVIDENCE").map(std::path::PathBuf::from);
        if let Some(dir) = &evidence {
            std::fs::create_dir_all(dir).expect("evidence folder");
        }

        for (theme_name, theme) in [("light", ThemeMode::Light), ("dark", ThemeMode::Dark)] {
            let app = Session::new(1280, 800, theme);

            app.click(Page::Preference.id());
            app.shell(|view, window, cx| {
                let active_ws = view.state.store.active_workspace().id.clone();
                if let Some(first_doc) = view
                    .state
                    .store
                    .workspace_doc_ids_for(&active_ws)
                    .into_iter()
                    .next()
                {
                    view.state.store.set_doc_is_template(&first_doc, true);
                    view.state
                        .navigate_active_pane(DesktopRoute::Doc(first_doc));
                    cx.notify();
                }
                let snap = window.frame_snapshot();
                assert!(
                    snap.elements
                        .contains_key("desktop.settings.preference.workspace_name")
                );
                assert!(
                    snap.elements
                        .contains_key("desktop.settings.preference.journal_template")
                );
                assert!(
                    snap.elements
                        .contains_key("desktop.settings.preference.page_template_toggle")
                );
                assert!(
                    snap.elements
                        .contains_key("desktop.settings.preference.delete_workspace")
                );
            });
            app.click("desktop.settings.preference.page_template_toggle");
            if let Some(dir) = &evidence {
                app.capture(&dir.join(format!("preference-{theme_name}.png")));
            }

            app.click(Page::Properties.id());
            app.shell(|view, _, cx| {
                view.state
                    .store
                    .create_workspace_custom_property("Priority", "text");
                view.state
                    .store
                    .create_workspace_custom_property("Estimate", "number");
                cx.notify();
            });
            app.window.request_frame();
            app.shell(|_, window, _| {
                let snap = window.frame_snapshot();
                assert!(
                    snap.elements
                        .contains_key("desktop.settings.properties.add")
                );
                let violations: Vec<_> = ui::audit_frame_snapshot(snap)
                    .into_iter()
                    .filter(|v| v.element_id.starts_with("desktop.settings."))
                    .collect();
                assert_eq!(violations, Vec::new());
            });
            if let Some(dir) = &evidence {
                app.capture(&dir.join(format!("properties-{theme_name}.png")));
            }

            app.click(Page::Storage.id());
            app.shell(|_, window, _| {
                let elements = &window.frame_snapshot().elements;
                for (id, label) in [
                    ("desktop.settings.storage.export", "Full Backup"),
                    ("desktop.settings.storage.export_quick", "Quick Export"),
                ] {
                    assert_eq!(elements[id].text.as_deref(), Some(label), "{id}");
                }
            });
            app.scroll_page(-400.0);
            app.click("desktop.settings.storage.export");
            app.shell(|_, window, _| {
                assert!(
                    !window
                        .frame_snapshot()
                        .elements
                        .contains_key("desktop.settings.storage.export_status"),
                    "a canceled save dialog must not report a successful export"
                );
            });

            app.click(Page::Appearance.id());
            app.click("desktop.settings.appearance.language");
            app.shell(|_, window, _| {
                assert!(
                    window
                        .frame_snapshot()
                        .elements
                        .contains_key("desktop.settings.appearance.language.menu")
                );
            });
            if let Some(dir) = &evidence {
                app.capture(&dir.join(format!("appearance-language-{theme_name}.png")));
            }
            app.click("desktop.settings.appearance.language.menu.zh-Hans");
            app.shell(|view, _, _| assert_eq!(view.state.display_language, "zh-Hans"));
            app.click("desktop.settings.appearance.language");
            app.click("desktop.settings.appearance.language.menu.en");
            app.shell(|view, _, _| assert_eq!(view.state.display_language, "en"));

            // Wheel-scroll language menu to the bottom and click the final entry.
            app.click("desktop.settings.appearance.language");
            let menu_center = app
                .bounds("desktop.settings.appearance.language.menu")
                .center();
            app.window
                .dispatch_input(ui::PlatformInput::MouseMove(ui::MouseMoveEvent {
                    position: menu_center,
                    pressed_button: None,
                    modifiers: ui::Modifiers::default(),
                }));
            app.window
                .dispatch_input(ui::PlatformInput::Scroll(ui::ScrollEvent {
                    position: menu_center,
                    delta: ui::ScrollDelta::Pixels(ui::point(px(0.0), px(-800.0))),
                    modifiers: ui::Modifiers::default(),
                    touch_phase: ui::TouchPhase::Moved,
                    source: ui::ScrollSource::Pointer,
                }));
            app.window.request_frame();
            let last_lang = language::supported_languages()
                .last()
                .expect("last language")
                .code();
            app.click(&format!(
                "desktop.settings.appearance.language.menu.{last_lang}"
            ));
            app.shell(|view, _, _| assert_eq!(view.state.display_language, last_lang));
            app.click("desktop.settings.appearance.language");
            let menu = app.bounds("desktop.settings.appearance.language.menu");
            let selected = app.bounds(&format!(
                "desktop.settings.appearance.language.menu.{last_lang}"
            ));
            assert!(selected.top() >= menu.top() && selected.bottom() <= menu.bottom());
            assert!(app.press_key("home"));
            app.click("desktop.settings.appearance.language.menu.en");
            app.shell(|view, _, _| assert_eq!(view.state.display_language, "en"));
        }
    }

    #[test]
    fn language_switch_refreshes_ui_live_and_web_chrome_hides_backup() {
        let evidence = std::env::var_os("AFFINE_SETTINGS_EVIDENCE").map(std::path::PathBuf::from);
        let nonce = blocksuite_playground_doc::try_random_client_id().expect("nonce");
        let prefs_path = std::env::temp_dir().join(format!("affine-prefs-{nonce:x}.json"));
        let app = Session::new(1280, 800, ThemeMode::Light);
        app.shell(|view, _, _| view.state.bind_prefs_path(prefs_path.clone()));
        app.window.request_frame();

        app.click("desktop.settings.appearance.language");
        app.click("desktop.settings.appearance.language.menu.zh-Hans");
        app.shell(|view, window, _| {
            assert_eq!(view.state.display_language, "zh-Hans");
            let snap = window.frame_snapshot();
            assert!(
                snap.elements[Page::Appearance.id()]
                    .text
                    .as_deref()
                    .unwrap_or("")
                    .contains("外观")
            );
            assert!(
                snap.elements[Page::Preference.id()]
                    .text
                    .as_deref()
                    .unwrap_or("")
                    .contains("偏好设置")
            );
            assert!(
                snap.elements[Page::Storage.id()]
                    .text
                    .as_deref()
                    .unwrap_or("")
                    .contains("存储")
            );
            assert!(
                snap.elements[&Page::Appearance.title_id()]
                    .text
                    .as_deref()
                    .unwrap_or("")
                    .contains("外观设置")
            );
        });
        if let Some(dir) = &evidence {
            std::fs::create_dir_all(dir).expect("evidence dir");
            app.capture(&dir.join("appearance-zh-hans-light.png"));
        }
        app.click(Page::Preference.id());
        app.scroll_page(-400.0);
        app.click("desktop.settings.preference.delete_workspace");
        app.shell(|_, window, _| {
            let desc = window.frame_snapshot().elements["desktop.settings.delete_workspace_confirm.description"]
                .text
                .as_deref()
                .unwrap_or("");
            assert!(
                desc.contains("无法撤销"),
                "delete workspace confirm must localize under zh-Hans, got: {desc}"
            );
        });
        app.click("desktop.settings.delete_workspace_confirm.cancel");
        if let Some(dir) = &evidence {
            app.capture(&dir.join("preference-zh-hans-light.png"));
        }

        // Reloading into a fresh state from the saved JSON retains zh-Hans.
        let mut reloaded = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
        reloaded.bind_prefs_path(prefs_path.clone());
        assert_eq!(reloaded.display_language, "zh-Hans");
        let _ = std::fs::remove_file(&prefs_path);

        // Web chrome hides Full Backup on Storage page.
        app.shell(|view, _, cx| {
            view.state.web_chrome = true;
            cx.notify();
        });
        app.window.request_frame();
        app.click(Page::Storage.id());
        // `ScrollBody::prepaint` requests a follow-up frame when the page's scroll range changes.
        app.shell(|_, _, cx| cx.notify());
        app.window.request_frame();
        app.shell(|_, window, _| {
            assert!(
                !window
                    .frame_snapshot()
                    .elements
                    .contains_key("desktop.settings.storage.export"),
                "web chrome must hide Full Backup export button"
            );
            assert!(
                window
                    .frame_snapshot()
                    .elements
                    .contains_key("desktop.settings.storage.enable_cloud")
            );
            for id in [
                "desktop.settings.storage.description",
                "desktop.settings.storage.panel",
            ] {
                assert!(
                    !window.frame_snapshot().elements[id]
                        .text
                        .as_deref()
                        .unwrap_or_default()
                        .contains("export a local backup")
                );
            }
        });
    }

    #[test]
    fn app_tab_commands_keep_a_blurred_workspace_name_until_it_saves() {
        use ui::PlatformWindow as _;

        const NAME: &str = "desktop.settings.preference.workspace_name";
        const SAVE: &str = "desktop.settings.preference.save_name";
        let mut app = Session::new(1280, 800, ThemeMode::Light);
        let is_mac = app.shell(|view, _, cx| {
            for _ in 0..3 {
                view.state.open_app_tab(crate::DocViewMode::Page);
            }
            let split = &mut view.state.split;
            assert!(split.close_app_tab(split.panes[0].active_tab().id));
            cx.notify();
            cx.platform_info().is_mac()
        });
        app.window.request_frame();
        app.click(Page::Preference.id());
        app.click(NAME);
        let name_focus = app.shell(|_, window, cx| window.focused(cx).unwrap());
        let mut input = app.window.take_input_handler().expect("name input");
        input.replace_text_in_range(Some(0..usize::MAX), "Workspace draft");
        app.window.set_input_handler(input);
        app.window.request_frame();
        assert!(app.press_key("tab"));
        let (focused, tabs, active) = app.shell(|view, window, cx| {
            let pane = &view.state.split.panes[0];
            let focus = window.focused(cx).unwrap();
            assert!(focus != name_focus);
            assert_ne!(pane.active_tab().id, pane.tabs[0].id);
            (focus, pane.tabs.len(), pane.active_tab().id)
        });
        app.shell(|view, window, cx| {
            assert!(!view.open_app_tab_from_menu(window, cx));
            assert!(!view.reopen_app_tab_from_menu(window, cx));
            for forward in [true, false] {
                assert!(!view.cycle_app_tab_from_menu(forward, window, cx));
            }
            assert!(view.close_view(window, cx));
        });
        let primary = |mac, other| if is_mac { mac } else { other };
        let new_tab = primary("cmd-t", "ctrl-t");
        for key in [
            new_tab,
            primary("cmd-shift-t", "ctrl-shift-t"),
            "ctrl-tab",
            "ctrl-shift-tab",
            primary("cmd-1", "ctrl-1"),
            primary("cmd-w", "ctrl-w"),
        ] {
            assert!(app.press_key(key), "{key}");
        }
        app.shell(|view, window, _| {
            let pane = &view.state.split.panes[0];
            assert_eq!(pane.tabs.len(), tabs);
            assert_eq!(pane.active_tab().id, active);
            assert_eq!(view.state.modal, Some(DesktopModal::Settings));
            assert!(focused.is_focused(window));
            assert_ne!(view.state.store.active_workspace().name, "Workspace draft");
            assert!(window.frame_snapshot().elements.contains_key(SAVE));
        });
        app.click(SAVE);
        app.shell(|view, _, _| {
            assert_eq!(view.state.store.active_workspace().name, "Workspace draft");
        });
        assert!(app.press_key(new_tab));
        app.shell(|view, _, _| {
            assert_eq!(view.state.modal, None);
            assert_eq!(view.state.split.panes[0].tabs.len(), tabs + 1);
        });
    }

    #[test]
    fn app_tab_commands_wait_for_settings_composition_and_drop_unmounted_inputs() {
        use ui::PlatformWindow as _;

        const NAME: &str = "desktop.settings.preference.workspace_name";
        let mut app = Session::new(1280, 800, ThemeMode::Light);
        app.click(Page::Preference.id());
        app.click(NAME);
        let mut input = app.window.take_input_handler().expect("name input");
        input.replace_and_mark_text_in_range(None, "候補", Some(2..2));
        app.window.set_input_handler(input);
        let focus = app.shell(|view, window, cx| {
            assert!(!view.open_app_tab_from_menu(window, cx));
            assert!(view.close_view(window, cx));
            window.focused(cx).unwrap()
        });
        let new_tab = app.shell(|_, _, cx| {
            if cx.platform_info().is_mac() {
                "cmd-t"
            } else {
                "ctrl-t"
            }
        });
        assert!(app.press_key(new_tab));
        app.shell(|view, window, _| {
            assert_eq!(view.state.modal, Some(DesktopModal::Settings));
            assert_eq!(view.state.split.panes[0].tabs.len(), 1);
            assert!(focus.is_focused(window));
        });
        assert!(app.press_key("escape"));
        assert!(app.press_key(new_tab));
        app.shell(|view, _, _| {
            assert_eq!(view.state.modal, None);
            assert_eq!(view.state.split.panes[0].tabs.len(), 2);
        });
        app.shell(DesktopShellView::open_settings);
        app.window.request_frame();
        app.click(Page::Preference.id());
        app.click(NAME);
        let mut input = app.window.take_input_handler().expect("name input");
        input.replace_text_in_range(Some(0..usize::MAX), "Transient draft");
        app.window.set_input_handler(input);
        app.window.request_frame();
        app.click(Page::Appearance.id());
        assert!(app.shell(DesktopShellView::open_app_tab_from_menu));
        app.window.request_frame();
        app.shell(DesktopShellView::open_settings);
        app.window.request_frame();
        app.click(Page::Preference.id());
        assert!(app.shell(DesktopShellView::open_app_tab_from_menu));
        app.shell(|view, _, _| assert_eq!(view.state.split.panes[0].tabs.len(), 4));
    }

    #[test]
    fn settings_modal_physical_keyboard_typing_layered_escape_and_workspace_delete() {
        let storage = std::rc::Rc::new(crate::doc_store::LocalUpdates::default());
        let now = 1_700_000_000_000i64;
        let (state, sessions) =
            DesktopAppState::open_local(&storage.0.borrow(), ThemeMode::Light, "2026-12-02", now)
                .expect("workspace");
        let (platform, app_handle, handle, window) =
            crate::editor_host::tests::open_test_shell(state, 1280, 800);
        let session = Session {
            platform: platform.clone(),
            app: app_handle,
            window,
            handle,
        };
        session.shell(|view, _, cx| {
            view.bind_local_workspaces(sessions, storage.clone(), now, cx);
        });
        let doc_before = session.shell(|view, _, _| {
            view.state
                .store
                .get_doc("doc-sync")
                .expect("doc-sync")
                .try_session()
                .unwrap()
                .encode_update_v1()
                .expect("update")
        });

        session.click("desktop.sidebar.settings");
        session.click(Page::Preference.id());
        session.click("desktop.settings.preference.workspace_name");
        session.app.update(|cx| {
            ui::AnyWindowHandle::from(session.handle)
                .update(cx, |_, window, cx| {
                    window.dispatch_keystroke(
                        ui::Keystroke {
                            key: "a".into(),
                            key_char: None,
                            modifiers: ui::Modifiers {
                                platform: true,
                                ..ui::Modifiers::default()
                            },
                        },
                        cx,
                    );
                    window.dispatch_keystroke(
                        ui::Keystroke::parse("backspace").expect("backspace"),
                        cx,
                    );
                    for ch in ["S", "t", "u", "d", "i", "o"] {
                        window.dispatch_keystroke(
                            ui::Keystroke {
                                key: ch.to_lowercase(),
                                key_char: Some(ch.into()),
                                modifiers: ui::Modifiers::default(),
                            },
                            cx,
                        );
                    }
                })
                .expect("dispatch typing");
        });
        session.window.request_frame();
        session.shell(|view, window, _| {
            let snap = window.frame_snapshot();
            assert!(
                snap.elements
                    .contains_key("desktop.settings.preference.save_name"),
                "dirty workspace name should reveal Save button"
            );
            assert_eq!(view.state.modal, Some(DesktopModal::Settings));
        });
        session.app.update(|cx| {
            ui::AnyWindowHandle::from(session.handle)
                .update(cx, |_, window, cx| {
                    window.dispatch_keystroke(ui::Keystroke::parse("enter").expect("enter"), cx);
                })
                .expect("dispatch enter");
        });
        session.window.request_frame();
        platform.run_until_parked();
        session.shell(|view, _, _| {
            assert_eq!(view.state.store.active_workspace().name, "Studio");
            assert_eq!(
                view.state
                    .store
                    .get_doc("doc-sync")
                    .expect("doc-sync")
                    .try_session()
                    .unwrap()
                    .encode_update_v1()
                    .expect("update"),
                doc_before
            );
        });

        // Pressing Escape right after Enter rename closes modal and preserves "Studio".
        session.app.update(|cx| {
            ui::AnyWindowHandle::from(session.handle)
                .update(cx, |_, window, cx| {
                    window.dispatch_keystroke(ui::Keystroke::parse("escape").expect("escape"), cx);
                })
                .expect("dispatch esc after enter rename");
        });
        session.window.request_frame();
        session.shell(|view, _, _| {
            assert!(view.state.modal.is_none());
            assert_eq!(view.state.store.active_workspace().name, "Studio");
        });

        // Reopen Settings, rename via Save button, then press Escape immediately.
        session.click("desktop.sidebar.settings");
        session.click(Page::Preference.id());
        session.click("desktop.settings.preference.workspace_name");
        session.app.update(|cx| {
            ui::AnyWindowHandle::from(session.handle)
                .update(cx, |_, window, cx| {
                    window.dispatch_keystroke(
                        ui::Keystroke {
                            key: "a".into(),
                            key_char: None,
                            modifiers: ui::Modifiers {
                                platform: true,
                                ..ui::Modifiers::default()
                            },
                        },
                        cx,
                    );
                    window.dispatch_keystroke(
                        ui::Keystroke::parse("backspace").expect("backspace"),
                        cx,
                    );
                    for ch in ["A", "t", "e", "l", "i", "e", "r"] {
                        window.dispatch_keystroke(
                            ui::Keystroke {
                                key: ch.to_lowercase(),
                                key_char: Some(ch.into()),
                                modifiers: ui::Modifiers::default(),
                            },
                            cx,
                        );
                    }
                })
                .expect("dispatch typing save btn");
        });
        session.window.request_frame();
        session.click("desktop.settings.preference.save_name");
        session.app.update(|cx| {
            ui::AnyWindowHandle::from(session.handle)
                .update(cx, |_, window, cx| {
                    window.dispatch_keystroke(ui::Keystroke::parse("escape").expect("escape"), cx);
                })
                .expect("dispatch esc after save click");
        });
        session.window.request_frame();
        session.shell(|view, _, _| {
            assert!(view.state.modal.is_none());
            assert_eq!(view.state.store.active_workspace().name, "Atelier");
        });
        session.click("desktop.sidebar.settings");
        session.click(Page::Preference.id());
        session.scroll_page(-400.0);

        session.click("desktop.settings.preference.delete_workspace");
        session.shell(|_, window, _| {
            assert!(
                window
                    .frame_snapshot()
                    .elements
                    .contains_key("desktop.settings.delete_workspace_confirm")
            );
        });
        session.app.update(|cx| {
            ui::AnyWindowHandle::from(session.handle)
                .update(cx, |_, window, cx| {
                    window.dispatch_keystroke(ui::Keystroke::parse("escape").expect("escape"), cx);
                })
                .expect("dispatch esc 1");
        });
        session.window.request_frame();
        session.shell(|view, window, _| {
            assert!(
                !window
                    .frame_snapshot()
                    .elements
                    .contains_key("desktop.settings.delete_workspace_confirm")
            );
            assert_eq!(view.state.modal, Some(DesktopModal::Settings));
        });
        session.app.update(|cx| {
            ui::AnyWindowHandle::from(session.handle)
                .update(cx, |_, window, cx| {
                    window.dispatch_keystroke(ui::Keystroke::parse("escape").expect("escape"), cx);
                })
                .expect("dispatch esc 2");
        });
        session.window.request_frame();
        session.shell(|view, _, _| {
            assert!(view.state.modal.is_none());
        });

        let kept_id = session.shell(|view, _, _| view.state.store.active_workspace().id.clone());
        let extra_bucket = crate::doc_store::WorkspaceBucket::empty_for_workspace("ws-custom-del")
            .expect("bucket");
        session.shell(|view, _, cx| {
            view.state
                .store
                .workspaces
                .push(crate::doc_store::DesktopWorkspace {
                    id: "ws-custom-del".into(),
                    name: "Disposable".into(),
                    kind: crate::doc_store::WorkspaceKind::Local,
                });
            let next_idx = view.state.store.workspaces.len() - 1;
            view.state
                .store
                .workspace_buckets
                .insert(next_idx, extra_bucket);
            view.state.switch_workspace(next_idx);
            view.state.open_settings();
            cx.notify();
        });
        session.window.request_frame();
        session.click(Page::Preference.id());
        session.scroll_page(-400.0);
        session.click("desktop.settings.preference.delete_workspace");
        session.click("desktop.settings.delete_workspace_confirm.input");
        let mut window = session.window.clone();
        let mut input = ui::PlatformWindow::take_input_handler(&mut window)
            .expect("focused delete workspace confirm input");
        input.replace_text_in_range(None, "Disposable");
        ui::PlatformWindow::set_input_handler(&mut window, input);
        session.window.request_frame();
        session.click("desktop.settings.delete_workspace_confirm.confirm");
        platform.run_until_parked();
        session.shell(|view, _, _| {
            assert_eq!(view.state.store.active_workspace().id, kept_id);
            assert!(
                view.state
                    .store
                    .workspaces
                    .iter()
                    .all(|ws| ws.id != "ws-custom-del")
            );
        });
        assert!(!storage.0.borrow().contains_key("ws-custom-del"));
    }

    #[test]
    fn page_template_select_row_omits_non_js_description() {
        let session = Session::new(1280, 800, ThemeMode::Light);
        session.click(Page::Preference.id());
        session.scroll_page(-400.0);
        let y_without_page_template = session.shell(|_, window, _| {
            let elements = &window.frame_snapshot().elements;
            assert!(!elements.contains_key("desktop.settings.preference.page_template"));
            elements["desktop.settings.preference.delete_workspace"]
                .bounds
                .y
        });

        session.shell(|view, _, cx| {
            let mut settings = view.state.store.template_settings();
            settings.enable_page_template = true;
            assert!(view.state.store.set_template_settings(settings));
            cx.notify();
        });
        session.window.request_frame();
        let y_with_page_template = session.shell(|_, window, _| {
            let elements = &window.frame_snapshot().elements;
            assert!(
                elements.contains_key("desktop.settings.preference.page_template"),
                "expected Template for new doc select trigger"
            );
            elements["desktop.settings.preference.delete_workspace"]
                .bounds
                .y
        });
        let row_delta = y_with_page_template - y_without_page_template;
        assert!(
            row_delta > 24.0 && row_delta <= 58.0,
            "single-line Template for new doc row without description must add compact height, got {row_delta}px"
        );
    }
}
