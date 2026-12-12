//! Workspace selector and document creation controls.

use affine_i18n::Key;
use affine_store::directory::DocMode;
use ui::{
    Context, InteractiveElement, IntoElement, ParentElement, Stateful, StatefulInteractiveElement,
    Styled, canvas, div, prelude::FluentBuilder as _, px, svg,
};
use ui_i18n::Locale;
use ui_tokens::{ThemeMode, icons};

use super::{
    SidebarState, TreeMenu, close_drawer, user_info,
    workspace_sync::{WorkspaceCardSync, WorkspaceCardTitle},
};
use crate::{
    DOC_ICON_SVG, DesktopFlexExt, DesktopPalette, EDGELESS_ICON_SVG, SEARCH_ICON_SVG,
    SIDEBAR_TOGGLE_SVG,
    doc_store::DesktopDocStore,
    motion::anchored_overlay::{AnchoredOverlay, OverlayPlacement, TriggerBounds},
    settings_modal::{WorkspaceAvatar, workspace_avatar_for_id},
    sidebar_tree::nav_row,
    workbench::DesktopShellView,
};

#[derive(Clone, Debug)]
pub(crate) enum Popup {
    NewDoc,
    NewDocTemplate,
    UserMenu,
    Tree(TreeMenu),
    LinkPicker(super::link_picker::LinkPicker),
    Icon(super::icon_picker::SidebarIconPicker),
    Template(super::template_menu::TemplatePopup),
}

/// The workspace switcher, `<UserInfo />` account avatar, and optional sidebar collapse button.
#[allow(clippy::too_many_arguments)]
pub(super) fn workspace_header(
    sidebar: &SidebarState,
    switch: bool,
    store: &DesktopDocStore,
    cloud: &crate::cloud::DesktopCloudState,
    prefs_path: Option<&std::path::Path>,
    (locale, theme): (Locale, ThemeMode),
    palette: DesktopPalette,
    cx: &mut Context<DesktopShellView>,
) -> impl IntoElement + use<> {
    let trigger_bounds = sidebar
        .workspace_menu_open
        .then(PopupTriggerBounds::default);
    let workspace = store.active_workspace();
    let avatar = workspace_avatar_for_id(&workspace.id, &workspace.name, prefs_path, cx);
    let sync = cloud
        .binding
        .as_ref()
        .filter(|binding| binding.shell_id == workspace.id)
        .and_then(|binding| {
            WorkspaceCardSync::for_replica(
                cloud,
                &binding.scope,
                &binding.remote_id,
                Some(ui::hash(&(
                    &workspace.id,
                    cloud.session_epochs.get(&binding.scope),
                ))),
                (locale, theme),
            )
        });
    let trigger = workspace_card(
        "desktop.sidebar.workspace_switcher".into(),
        &workspace.name,
        avatar,
        sync,
        palette,
    )
    .flex_1()
    .min_w_0()
    .snapshot("desktop.sidebar.workspace_switcher", None)
    .when_some(trigger_bounds.clone(), |el, bounds| {
        el.relative()
            .child(trigger_hit_area(bounds.clone()))
            .child(dropdown_for_trigger(
                "desktop.sidebar.workspace_dropdown",
                bounds,
                user_info::workspace_list(
                    store,
                    cloud,
                    prefs_path,
                    (locale, theme),
                    palette,
                    trigger_bounds,
                    cx,
                ),
            ))
    })
    .on_click(cx.listener(|this, _, _, cx| {
        this.cloud.notifications.close();
        this.state.sidebar.popup = None;
        this.state.sidebar.workspace_menu_open ^= true;
        cx.notify();
    }));
    div()
        .flex()
        .items_center()
        .gap(px(4.0))
        .h(px(38.0))
        .flex_shrink(0.0)
        .child(trigger)
        .child(user_info::user_info_button(
            sidebar, cloud, locale, palette, cx,
        ))
        .children((switch && !sidebar.hover_floating).then(|| {
            button("desktop.sidebar.switch", SIDEBAR_TOGGLE_SVG, 28.0, palette)
                .on_click(cx.listener(|this, _, _, cx| this.toggle_sidebar(cx)))
        }))
}

pub(super) fn workspace_card(
    id: ui::ElementId,
    name: &str,
    avatar: WorkspaceAvatar,
    sync: Option<WorkspaceCardSync>,
    palette: DesktopPalette,
) -> Stateful<ui::Div> {
    div()
        .id(id)
        .flex()
        .items_center()
        .gap(px(8.0))
        .px(px(6.0))
        .h(px(32.0))
        .rounded(px(4.0))
        .cursor_pointer()
        .hover(move |s| s.bg(palette.hover_color))
        .child(avatar.render(22.0, 3.0, palette))
        .child(ui::ViewElement::new(WorkspaceCardTitle {
            name: name.to_owned(),
            sync,
            palette,
        }))
}

pub(super) fn quick_actions(
    sidebar: &SidebarState,
    store: &DesktopDocStore,
    (readonly, ask): (bool, bool),
    (locale, language, today): (Locale, &str, &str),
    palette: DesktopPalette,
    cx: &Context<DesktopShellView>,
) -> impl IntoElement + use<> {
    let templates = matches!(sidebar.popup, Some(Popup::NewDocTemplate));
    let menu_open = ask && !readonly && (templates || matches!(sidebar.popup, Some(Popup::NewDoc)));
    let trigger_bounds = menu_open.then(PopupTriggerBounds::default);
    let id = if ask {
        "desktop.sidebar.new_doc_options"
    } else {
        "desktop.sidebar.new_page"
    };
    let add = button(
        id,
        icons::PLUS.svg.as_bytes(),
        if ask { 46.0 } else { 30.0 },
        palette,
    )
    .border_1()
    .border_color(palette.border)
    .bg(palette.bg_elevated)
    .when(readonly, |button| button.opacity(0.3))
    .children(ask.then(|| {
        svg()
            .data(icons::ARROW_DOWN_SMALL.svg.as_bytes())
            .size(px(14.0))
            .text_color(palette.text_secondary)
    }))
    .when(!readonly, |button| {
        button.on_click(cx.listener(move |shell, _, window, cx| {
            if shell.is_workspace_readonly() {
                return;
            }
            if ask {
                shell.cloud.notifications.close();
                let open = !matches!(
                    shell.state.sidebar.popup,
                    Some(Popup::NewDoc | Popup::NewDocTemplate)
                );
                shell.state.sidebar.dismiss_popups();
                shell.state.sidebar.popup = open.then_some(Popup::NewDoc);
            } else {
                shell
                    .state
                    .create_new_doc(crate::settings_modal::new_doc_default_mode(&shell.state));
                close_drawer(&mut shell.state.sidebar, window);
            }
            cx.notify();
        }))
    })
    .when_some(trigger_bounds.clone(), |button, bounds| {
        let measure = bounds.clone();
        button
            .relative()
            .child(
                canvas(
                    move |area, _, _| measure.set(Some(area.dilate(px(1.0)))),
                    |_, (), _, _| {},
                )
                .absolute()
                .inset_0(),
            )
            .child(command_dropdown(
                "desktop.sidebar.new_doc_dropdown",
                bounds,
                164.0,
                new_doc_menu(
                    store,
                    (language, today),
                    templates,
                    palette,
                    trigger_bounds,
                    cx,
                ),
            ))
    });
    div()
        .h(px(36.0))
        .flex_shrink(0.0)
        .flex()
        .items_center()
        .gap(px(4.0))
        .child(
            nav_row(
                "desktop.sidebar.quick_search",
                SEARCH_ICON_SVG,
                Key::ShellWorkbenchSearch.t(locale),
                false,
                palette,
            )
            .snapshot("desktop.sidebar.quick_search", Some("desktop.sidebar"))
            .snapshot_text(Key::ShellWorkbenchSearch.t(locale))
            .flex_1()
            .min_w_0()
            .on_mouse_down(ui::MouseButton::Left, |_, window, _| {
                window.prevent_default()
            })
            .on_click(cx.listener(|this, _, window, cx| {
                this.cloud.notifications.close();
                this.state.sidebar.dismiss_popups();
                this.open_search(window, cx);
            })),
        )
        .child(add)
}

fn new_doc_menu(
    store: &DesktopDocStore,
    (language, today): (&str, &str),
    templates: bool,
    palette: DesktopPalette,
    trigger_bounds: Option<PopupTriggerBounds>,
    cx: &Context<DesktopShellView>,
) -> Stateful<ui::Div> {
    use super::template_menu::{template_doc_icon, template_row};

    let id = "desktop.sidebar.new_doc_menu";
    let locale = Locale::parse(language);
    let menu_palette = DesktopPalette {
        hover_overlay: palette.hover_color,
        ..palette
    };
    let template_bounds = PopupTriggerBounds::default();
    let mut submenu = popup_surface("desktop.sidebar.new_doc_templates", 240.0, palette);
    submenu.style().max_size.height = Some(px(256.0).into());
    submenu.style().overflow.y = Some(ui::Overflow::Scroll);
    let docs = store.template_docs();
    if docs.is_empty() {
        submenu = submenu.child(
            div()
                .px(px(8.0))
                .py(px(6.0))
                .child(Key::ShellMenuNoTemplates.t(locale)),
        );
    }
    for doc in docs {
        let doc_id = doc.id.clone();
        let title = if doc.title.trim().is_empty() {
            Key::DocPageHeaderUntitled.t(locale).into()
        } else {
            doc.title.clone().into()
        };
        submenu = submenu.child(
            template_row(
                ("new-doc-template", ui::hash(&doc_id)).into(),
                ui::snap_id!("desktop.sidebar.new_doc_template.{doc_id}"),
                title,
                menu_palette,
                Some(template_doc_icon(store, doc, today, palette)),
            )
            .on_click(cx.listener(move |shell, _, window, cx| {
                shell.state.sidebar.dismiss_popups();
                shell.use_template_doc(&doc_id, cx);
                close_drawer(&mut shell.state.sidebar, window);
                cx.notify();
            })),
        );
    }
    let panel_bounds = PopupTriggerBounds::default();
    let panel = if templates {
        surface(id, palette)
            .relative()
            .child(trigger_hit_area(panel_bounds.clone()))
    } else {
        command_popup_panel(id, palette, trigger_bounds.clone(), cx)
    };
    panel
        .children(
            [
                (
                    "desktop.sidebar.menu_new_page",
                    DOC_ICON_SVG,
                    Key::DesktopMenuPage.t(locale),
                    DocMode::Page,
                ),
                (
                    "desktop.sidebar.new_edgeless",
                    EDGELESS_ICON_SVG,
                    Key::DesktopMenuEdgeless.t(locale),
                    DocMode::Edgeless,
                ),
            ]
            .into_iter()
            .map(|(action, icon, label, mode)| {
                nav_row(action, icon, label, false, menu_palette)
                    .snapshot(action, Some(id))
                    .snapshot_text(label)
                    .on_click(cx.listener(move |shell, _, window, cx| {
                        shell.state.sidebar.dismiss_popups();
                        if !shell.is_workspace_readonly() {
                            shell.state.create_new_doc(mode);
                        }
                        close_drawer(&mut shell.state.sidebar, window);
                        cx.notify();
                    }))
            }),
        )
        .child(
            nav_row(
                "desktop.sidebar.new_doc_template",
                icons::TEMPLATE.svg.as_bytes(),
                Key::DesktopMenuTemplate.t(locale),
                templates,
                menu_palette,
            )
            .snapshot("desktop.sidebar.new_doc_template", Some(id))
            .relative()
            .child(
                svg()
                    .data(icons::ARROW_RIGHT_SMALL.svg.as_bytes())
                    .size(px(16.0))
                    .text_color(palette.text_secondary),
            )
            .child(trigger_hit_area(template_bounds.clone()))
            .on_click(cx.listener(move |shell, _, _, cx| {
                shell.state.sidebar.popup = Some(if templates {
                    Popup::NewDoc
                } else {
                    Popup::NewDocTemplate
                });
                cx.notify();
            }))
            .children(templates.then(|| {
                AnchoredOverlay::for_trigger(template_bounds, OverlayPlacement::RightEnd, submenu)
                    .priority(1)
                    .gap(px(2.0))
                    .on_dismiss({
                        let shell = cx.entity();
                        move |window, app| {
                            let pointer = window.mouse_position();
                            let over_parent = [
                                panel_bounds.get(),
                                trigger_bounds.as_ref().and_then(|bounds| bounds.get()),
                            ]
                            .into_iter()
                            .flatten()
                            .any(|bounds| bounds.contains(&pointer));
                            if !over_parent {
                                shell.update(app, |shell, cx| {
                                    shell.state.sidebar.dismiss_popups();
                                    cx.notify();
                                });
                            }
                        }
                    })
            })),
        )
}

pub(super) fn dropdown(panel: impl IntoElement) -> impl IntoElement {
    let bounds = PopupTriggerBounds::default();
    div()
        .absolute()
        .inset_0()
        .child(trigger_hit_area(bounds.clone()))
        .child(dropdown_for_trigger(
            "desktop.sidebar.user_dropdown",
            bounds,
            panel,
        ))
}

fn dropdown_for_trigger(
    key: &'static str,
    bounds: PopupTriggerBounds,
    panel: impl IntoElement,
) -> impl IntoElement {
    AnchoredOverlay::for_trigger(bounds, OverlayPlacement::Start, div().id(key).child(panel))
        .gap(px(4.0))
        .margin(px(8.0))
        .enter_key(key)
}

/// A dropdown of a command menu at least `width` wide.
fn command_dropdown(
    key: &'static str,
    bounds: PopupTriggerBounds,
    width: f32,
    panel: Stateful<ui::Div>,
) -> impl IntoElement {
    AnchoredOverlay::for_trigger(
        bounds,
        OverlayPlacement::Start,
        command_root(key, width, panel),
    )
    .gap(px(4.0))
    .margin(px(8.0))
    .enter_key(key)
}

fn button(
    id: &'static str,
    icon: &'static [u8],
    width: f32,
    palette: DesktopPalette,
) -> Stateful<ui::Div> {
    div()
        .id(id)
        .snapshot(id, Some("desktop.sidebar"))
        .w(px(width))
        .h(px(28.0))
        .flex_shrink(0.0)
        .rounded(px(4.0))
        .cursor_pointer()
        .hover(move |s| s.bg(palette.hover_color))
        .flex()
        .items_center()
        .justify_center()
        .child(
            svg()
                .data(icon)
                .size(px(16.0))
                .text_color(palette.text_secondary),
        )
}

pub(super) type PopupTriggerBounds = TriggerBounds;

pub(super) fn trigger_hit_area(bounds: PopupTriggerBounds) -> impl IntoElement {
    canvas(move |area, _, _| bounds.set(Some(area)), |_, (), _, _| {})
        .absolute()
        .inset_0()
}

pub(super) fn popup_panel(
    id: &'static str,
    width: f32,
    palette: DesktopPalette,
    trigger: Option<PopupTriggerBounds>,
    cx: &Context<DesktopShellView>,
) -> Stateful<ui::Div> {
    dismiss_outside(popup_surface(id, width, palette), trigger, cx)
}

/// A popup panel of commands for [`command_root`] that closes the popups of the sidebar on a
/// press outside it and outside `trigger`.
pub(super) fn command_popup_panel(
    id: &'static str,
    palette: DesktopPalette,
    trigger: Option<PopupTriggerBounds>,
    cx: &Context<DesktopShellView>,
) -> Stateful<ui::Div> {
    dismiss_outside(surface(id, palette), trigger, cx)
}

fn dismiss_outside(
    panel: Stateful<ui::Div>,
    trigger: Option<PopupTriggerBounds>,
    cx: &Context<DesktopShellView>,
) -> Stateful<ui::Div> {
    panel.on_mouse_down_out(cx.listener(move |this, event: &ui::MouseDownEvent, _, cx| {
        if !trigger
            .as_ref()
            .and_then(|bounds| bounds.get())
            .is_some_and(|bounds| bounds.contains(&event.position))
        {
            this.state.sidebar.dismiss_popups();
            cx.notify();
        }
    }))
}

/// A popup panel `width` wide for user data such as workspace names and document titles: a long
/// name ends with an ellipsis. The panel shrinks to the room that its overlay gives it.
fn popup_surface(id: &'static str, width: f32, palette: DesktopPalette) -> Stateful<ui::Div> {
    surface(id, palette).w(px(width))
}

/// The root of an overlay with a command `panel` at least `width` wide: a long label of a
/// language widens it up to the room in the window, and the overlay limits the minimum width in a
/// narrow window. The root is a block, so the panel takes its definite width and rows with a
/// relative width fill the panel; as the root of the overlay, the panel would leave them at the
/// width of their content.
pub(super) fn command_root(
    key: &'static str,
    width: f32,
    panel: impl IntoElement,
) -> Stateful<ui::Div> {
    div().id(key).min_w(px(width)).child(panel)
}

fn surface(id: &'static str, palette: DesktopPalette) -> Stateful<ui::Div> {
    let mode = if palette.bg_canvas.l < 0.5 {
        ThemeMode::Dark
    } else {
        ThemeMode::Light
    };
    let mut panel = div()
        .id(id)
        .snapshot(id, Some("desktop.sidebar"))
        .occlude()
        .on_click(|_, _, app| app.stop_propagation())
        .flex()
        .flex_col()
        .p(px(4.0))
        .rounded(px(8.0))
        .bg(palette.bg_elevated)
        .border_1()
        .border_color(palette.border)
        .shadow(crate::theme_shadow(mode, "--affine-menu-shadow"));
    panel.style().max_size.width = Some(ui::relative(1.0).into());
    panel
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        DesktopAppState, WorkspaceKind, register_desktop_fonts, workbench::DesktopShellView,
    };
    use ui::{
        AppContext as _, Application, Bounds, HeadlessPlatform, WindowBounds, WindowOptions, point,
        size,
    };

    fn pixel_rgb(img: &image::RgbaImage, x: f32, y: f32) -> [u8; 3] {
        let px = img.get_pixel(x.round() as u32, y.round() as u32);
        [px[0], px[1], px[2]]
    }

    fn sample_quadrants(img: &image::RgbaImage, x: f32, y: f32, size: f32) -> [[u8; 3]; 4] {
        [
            pixel_rgb(img, x + size * 0.22, y + size * 0.22),
            pixel_rgb(img, x + size * 0.78, y + size * 0.22),
            pixel_rgb(img, x + size * 0.22, y + size * 0.78),
            pixel_rgb(img, x + size * 0.78, y + size * 0.78),
        ]
    }

    fn assert_non_solid_gradient(samples: [[u8; 3]; 4], context: &str) {
        let max_delta = samples
            .iter()
            .flat_map(|a| samples.iter().map(move |b| (*a, *b)))
            .map(|(a, b)| {
                a[0].abs_diff(b[0])
                    .max(a[1].abs_diff(b[1]))
                    .max(a[2].abs_diff(b[2]))
            })
            .max()
            .unwrap_or(0);
        assert!(
            max_delta >= 12,
            "{context}: expected multi-tone gradient, got flat samples={samples:?} (max_delta={max_delta})"
        );
    }

    #[test]
    fn sidebar_workspace_card_renders_colorful_avatar_and_syncs_preset_overrides() {
        let nonce = blocksuite_playground_doc::try_random_client_id().expect("nonce");
        let prefs_dir = std::env::temp_dir().join(format!("affine-sidebar-avatar-{nonce:x}"));
        std::fs::create_dir_all(&prefs_dir).expect("temp dir");
        let prefs_path = prefs_dir.join("prefs.json");
        let avatar_file = prefs_path.with_extension("workspace-avatars.json");

        let platform = HeadlessPlatform::new(1280, 800, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|cx| {
            register_desktop_fonts(cx).expect("fonts");
        });
        let window = app.update(|cx| {
            let prefs_for_state = prefs_path.clone();
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        point(px(0.0), px(0.0)),
                        size(px(1280.0), px(800.0)),
                    ))),
                    ..Default::default()
                },
                |_, cx| {
                    cx.new(|cx| {
                        let mut state =
                            DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-07");
                        state.prefs_path = Some(prefs_for_state);
                        DesktopShellView::new(state, cx)
                    })
                },
            )
            .expect("window")
        });
        let headless = platform.windows().into_iter().next().expect("headless");
        headless.request_frame();

        let (ws_id, ws_name, initial_preset) = app.update(|cx| {
            let ws = window
                .read(cx)
                .expect("desktop view")
                .state()
                .store
                .active_workspace()
                .clone();
            let avatar = workspace_avatar_for_id(&ws.id, &ws.name, Some(&prefs_path), cx);
            (ws.id, ws.name, avatar.preset_color())
        });
        assert!(
            initial_preset.is_none(),
            "default workspace avatar must use colorful gradient rather than solid preset"
        );

        let sidebar_snap = app.update(|cx| {
            window
                .update(cx, |_, w, _| w.frame_snapshot().clone())
                .unwrap()
        });
        let switcher = sidebar_snap.elements["desktop.sidebar.workspace_switcher"].bounds;
        let sidebar_img = app
            .update(|cx| window.update(cx, |_, w, _| w.render_to_image()).unwrap())
            .expect("render sidebar");
        // Sidebar avatar is 22x22 at px(6) horizontally and centered inside h(32).
        let sidebar_quads =
            sample_quadrants(&sidebar_img, switcher.x + 6.0, switcher.y + 5.0, 22.0);
        assert_non_solid_gradient(sidebar_quads, "sidebar switcher default avatar");

        // Open Settings -> Preference and sample the 56x56 Settings modal avatar.
        app.update(|cx| {
            window
                .update(cx, |view, window, cx| {
                    view.open_settings(window, cx);
                })
                .unwrap();
        });
        headless.request_frame();
        let pref_pos = app.update(|cx| {
            let snap = window
                .update(cx, |_, w, _| w.frame_snapshot().clone())
                .unwrap();
            let b = snap.elements["desktop.settings.preference"].bounds;
            point(px(b.x + b.width * 0.5), px(b.y + b.height * 0.5))
        });
        headless.simulate_click(pref_pos);
        headless.request_frame();

        let (avatar_btn_pos, settings_avatar_bounds) = app.update(|cx| {
            let snap = window
                .update(cx, |_, w, _| w.frame_snapshot().clone())
                .unwrap();
            let b = snap.elements["desktop.settings.preference.avatar"].bounds;
            (point(px(b.x + b.width * 0.5), px(b.y + b.height * 0.5)), b)
        });
        let settings_img = app
            .update(|cx| window.update(cx, |_, w, _| w.render_to_image()).unwrap())
            .expect("render settings");
        let settings_quads = sample_quadrants(
            &settings_img,
            settings_avatar_bounds.x + 1.0,
            settings_avatar_bounds.y + 1.0,
            56.0,
        );
        assert_non_solid_gradient(settings_quads, "settings preference 56x56 default avatar");
        for (idx, (sb, st)) in sidebar_quads.iter().zip(settings_quads.iter()).enumerate() {
            for ch in 0..3 {
                assert!(
                    sb[ch].abs_diff(st[ch]) <= 20,
                    "quadrant {idx} channel {ch} diverged between 22px sidebar ({sb:?}) and 56px settings ({st:?})"
                );
            }
        }
        let sidebar_under_backdrop_before =
            pixel_rgb(&settings_img, switcher.x + 8.0, switcher.y + 7.0);

        // Selecting a custom preset in Settings overrides the default gradient and updates
        // both Settings and the sidebar live while the Settings modal is still open.
        let target_btn = "desktop.settings.preference.avatar.green";
        headless.simulate_click(avatar_btn_pos);
        headless.request_frame();
        let target_pos = app.update(|cx| {
            let snap = window
                .update(cx, |_, w, _| w.frame_snapshot().clone())
                .unwrap();
            let b = snap.elements[target_btn].bounds;
            point(px(b.x + b.width * 0.5), px(b.y + b.height * 0.5))
        });
        headless.simulate_click(target_pos);
        headless.request_frame();

        let expected_after = app.update(|cx| {
            workspace_avatar_for_id(&ws_id, &ws_name, Some(&prefs_path), cx)
                .preset_color()
                .expect("preset override must be active after selection")
        });
        let saved_json: std::collections::BTreeMap<String, usize> =
            serde_json::from_slice(&std::fs::read(&avatar_file).expect("saved avatar prefs"))
                .expect("parse avatar prefs");
        assert!(
            saved_json.contains_key(&ws_id),
            "selecting a color preset must persist the workspace override on disk"
        );
        let settings_after_img = app
            .update(|cx| window.update(cx, |_, w, _| w.render_to_image()).unwrap())
            .expect("render settings after change");
        let settings_after_rgb = pixel_rgb(
            &settings_after_img,
            settings_avatar_bounds.x + 12.0,
            settings_avatar_bounds.y + 6.0,
        );
        let sidebar_under_backdrop_after =
            pixel_rgb(&settings_after_img, switcher.x + 8.0, switcher.y + 7.0);
        assert_ne!(
            sidebar_under_backdrop_after, sidebar_under_backdrop_before,
            "sidebar avatar behind the open Settings modal must repaint immediately on preset override"
        );
        let scrim = crate::rgba_to_hsla(crate::theme_tokens_for(ThemeMode::Light).background_modal);
        let scrim_rgba = ui::Rgba::from(scrim);
        let target_rgba = ui::Rgba::from(expected_after);
        let blend = |bg: f32, fg: f32| {
            ((bg * (1.0 - scrim_rgba.a) + fg * scrim_rgba.a) * 255.0).round() as u8
        };
        let expected_under_backdrop = [
            blend(target_rgba.r, scrim_rgba.r),
            blend(target_rgba.g, scrim_rgba.g),
            blend(target_rgba.b, scrim_rgba.b),
        ];
        for (idx, (&got, &want)) in sidebar_under_backdrop_after
            .iter()
            .zip(expected_under_backdrop.iter())
            .enumerate()
        {
            assert!(
                got.abs_diff(want) <= 3,
                "channel {idx} behind modal backdrop: got {got}, expected ~{want} (before={sidebar_under_backdrop_before:?}, after={sidebar_under_backdrop_after:?})"
            );
        }
        assert_eq!(
            settings_after_rgb,
            [
                (target_rgba.r * 255.0).round() as u8,
                (target_rgba.g * 255.0).round() as u8,
                (target_rgba.b * 255.0).round() as u8,
            ]
        );

        app.update(|cx| {
            window
                .update(cx, |view, window, cx| {
                    view.dismiss_modal(window, cx);
                })
                .unwrap();
        });
        headless.request_frame();
        let sidebar_after_img = app
            .update(|cx| window.update(cx, |_, w, _| w.render_to_image()).unwrap())
            .expect("render sidebar after change");
        let sidebar_after_rgb = pixel_rgb(&sidebar_after_img, switcher.x + 8.0, switcher.y + 7.0);
        assert_eq!(sidebar_after_rgb, settings_after_rgb);

        // Select "Default" in Settings -> Preference to restore the colorful gradient live,
        // clear the persisted override key, and keep the gradient on a fresh session.
        app.update(|cx| {
            window
                .update(cx, |view, window, cx| {
                    view.open_settings(window, cx);
                })
                .unwrap();
        });
        headless.request_frame();
        headless.simulate_click(pref_pos);
        headless.request_frame();
        headless.simulate_click(avatar_btn_pos);
        headless.request_frame();
        let default_btn_pos = app.update(|cx| {
            let snap = window
                .update(cx, |_, w, _| w.frame_snapshot().clone())
                .unwrap();
            let b = snap.elements["desktop.settings.preference.avatar.default"].bounds;
            point(px(b.x + b.width * 0.5), px(b.y + b.height * 0.5))
        });
        headless.simulate_click(default_btn_pos);
        headless.request_frame();
        assert!(
            app.update(|cx| {
                workspace_avatar_for_id(&ws_id, &ws_name, Some(&prefs_path), cx)
                    .preset_color()
                    .is_none()
            }),
            "choosing Default must clear in-memory preset override"
        );
        assert!(
            !avatar_file.exists(),
            "choosing Default must remove the persisted workspace override from disk"
        );
        let settings_restored_img = app
            .update(|cx| window.update(cx, |_, w, _| w.render_to_image()).unwrap())
            .expect("render settings after Default");
        let settings_restored_quads = sample_quadrants(
            &settings_restored_img,
            settings_avatar_bounds.x + 1.0,
            settings_avatar_bounds.y + 1.0,
            56.0,
        );
        assert_non_solid_gradient(
            settings_restored_quads,
            "settings avatar restored to colorful gradient via Default",
        );
        app.update(|cx| {
            window
                .update(cx, |view, window, cx| {
                    view.dismiss_modal(window, cx);
                })
                .unwrap();
        });
        headless.request_frame();
        let sidebar_restored_img = app
            .update(|cx| window.update(cx, |_, w, _| w.render_to_image()).unwrap())
            .expect("render sidebar after Default");
        let sidebar_restored_quads = sample_quadrants(
            &sidebar_restored_img,
            switcher.x + 6.0,
            switcher.y + 5.0,
            22.0,
        );
        assert_non_solid_gradient(
            sidebar_restored_quads,
            "sidebar avatar restored to colorful gradient via Default",
        );
        let restarted_app =
            Application::with_platform(HeadlessPlatform::new(320, 200, 1.0)).run_embedded(|_| {});
        restarted_app.update(|cx| {
            assert!(
                workspace_avatar_for_id(&ws_id, &ws_name, Some(&prefs_path), cx)
                    .preset_color()
                    .is_none(),
                "fresh session after Default must stay on colorful gradient"
            );
        });

        // Verify cloud workspace dropdown row uses `cloud_shell_workspace_id(&scope, &remote_id)`
        // so it renders the matching colorful gradient before edit and updates live on override.
        let scope = affine_store::AccountScope {
            origin: "https://example.com".parse().expect("origin"),
            user_id: "lin".to_owned(),
        };
        let remote_id = "remote-ws";
        let cloud_shell_id = crate::cloud::cloud_shell_workspace_id(&scope, remote_id);
        let cloud_snap_id = format!(
            "desktop.sidebar.cloud_workspace.{}",
            ui::hash(&(&scope, &remote_id.to_owned()))
        );
        let (_, mut sessions) = DesktopAppState::open_local(
            &crate::workbench::StoredWorkspaces::new(),
            ThemeMode::Light,
            "2026-12-07",
            1_796_648_000_000,
        )
        .expect("open workspace");
        let (_, session) = sessions.swap_remove(0);
        let cloud_session = std::sync::Arc::new(std::sync::Mutex::new(session));
        app.update(|cx| {
            window
                .update(cx, |view, _, cx| {
                    view.state.store.workspaces[0].id = cloud_shell_id.clone();
                    view.state.store.workspaces[0].name = "Team Cloud".to_owned();
                    view.state.store.workspaces[0].kind = WorkspaceKind::Cloud;
                    view.cloud.active_scope = Some(scope.clone());
                    view.cloud
                        .access
                        .insert(scope.clone(), affine_client::auth::AccountAccess::Active);
                    view.cloud
                        .accounts
                        .entry(scope.clone())
                        .or_default()
                        .workspaces
                        .push(affine_client::remote::RemoteWorkspace {
                            id: remote_id.to_owned(),
                            name: "Team Cloud".to_owned(),
                            read_only: false,
                        });
                    view.cloud.binding = Some(crate::cloud::CloudBinding {
                        scope: scope.clone(),
                        remote_id: remote_id.to_owned(),
                        shell_id: cloud_shell_id.clone(),
                        session: cloud_session,
                        editor_updates: Default::default(),
                        doc_id: None,
                        collaborators: Vec::new(),
                    });
                    view.collab.members.workspace = Some((scope.clone(), remote_id.to_owned()));
                    view.collab.members.capabilities =
                        Some(affine_client::remote::WorkspaceCapabilities {
                            users_read: true,
                            users_manage: true,
                            administrators_manage: true,
                            transfer_owner: true,
                            is_owner: true,
                            is_admin: true,
                            seat_limit: None,
                            member_count: 1,
                            is_team: false,
                            is_selfhosted: false,
                        });
                    view.state.sidebar.workspace_menu_open = true;
                    cx.notify();
                })
                .unwrap();
        });
        headless.request_frame();
        let cloud_row_bounds = app.update(|cx| {
            let snap = window
                .update(cx, |_, w, _| w.frame_snapshot().clone())
                .unwrap();
            snap.elements[&cloud_snap_id].bounds
        });
        let cloud_img = app
            .update(|cx| window.update(cx, |_, w, _| w.render_to_image()).unwrap())
            .expect("render cloud dropdown");
        let cloud_top_quads =
            sample_quadrants(&cloud_img, switcher.x + 6.0, switcher.y + 5.0, 22.0);
        let cloud_row_quads = sample_quadrants(
            &cloud_img,
            cloud_row_bounds.x + 6.0,
            cloud_row_bounds.y + 5.0,
            22.0,
        );
        assert_non_solid_gradient(cloud_top_quads, "cloud top switcher default avatar");
        for (idx, (row_px, top_px)) in cloud_row_quads
            .iter()
            .zip(cloud_top_quads.iter())
            .enumerate()
        {
            for ch in 0..3 {
                assert!(
                    row_px[ch].abs_diff(top_px[ch]) <= 8,
                    "cloud dropdown avatar quadrant {idx} channel {ch} diverged from top switcher ({row_px:?} vs {top_px:?})"
                );
            }
        }
        let cloud_top_rgb = pixel_rgb(&cloud_img, switcher.x + 8.0, switcher.y + 7.0);

        // Change the cloud workspace avatar preset in Settings -> Preference, then verify
        // Settings, top switcher, and the cloud dropdown row all reflect the new color.
        let cloud_target_btn = "desktop.settings.preference.avatar.pink";
        app.update(|cx| {
            window
                .update(cx, |view, window, cx| {
                    view.state.sidebar.workspace_menu_open = false;
                    view.open_settings(window, cx);
                })
                .unwrap();
        });
        headless.request_frame();
        let cloud_pref_pos = app.update(|cx| {
            let snap = window
                .update(cx, |_, w, _| w.frame_snapshot().clone())
                .unwrap();
            let b = snap.elements["desktop.settings.preference"].bounds;
            point(px(b.x + b.width * 0.5), px(b.y + b.height * 0.5))
        });
        headless.simulate_click(cloud_pref_pos);
        headless.request_frame();
        let cloud_avatar_btn_pos = app.update(|cx| {
            let snap = window
                .update(cx, |_, w, _| w.frame_snapshot().clone())
                .unwrap();
            let b = snap.elements["desktop.settings.preference.avatar"].bounds;
            point(px(b.x + b.width * 0.5), px(b.y + b.height * 0.5))
        });
        headless.simulate_click(cloud_avatar_btn_pos);
        headless.request_frame();
        let cloud_target_pos = app.update(|cx| {
            let snap = window
                .update(cx, |_, w, _| w.frame_snapshot().clone())
                .unwrap();
            let b = snap.elements[cloud_target_btn].bounds;
            point(px(b.x + b.width * 0.5), px(b.y + b.height * 0.5))
        });
        headless.simulate_click(cloud_target_pos);
        headless.request_frame();
        let cloud_settings_rgb = pixel_rgb(
            &app.update(|cx| window.update(cx, |_, w, _| w.render_to_image()).unwrap())
                .expect("render cloud settings after change"),
            settings_avatar_bounds.x + 12.0,
            settings_avatar_bounds.y + 6.0,
        );
        assert_ne!(cloud_settings_rgb, cloud_top_rgb);
        app.update(|cx| {
            window
                .update(cx, |view, window, cx| {
                    view.dismiss_modal(window, cx);
                    view.state.sidebar.workspace_menu_open = true;
                    cx.notify();
                })
                .unwrap();
        });
        headless.request_frame();
        let cloud_after_img = app
            .update(|cx| window.update(cx, |_, w, _| w.render_to_image()).unwrap())
            .expect("render cloud dropdown after change");
        let cloud_after_top_rgb = pixel_rgb(&cloud_after_img, switcher.x + 8.0, switcher.y + 7.0);
        let cloud_after_row_rgb = pixel_rgb(
            &cloud_after_img,
            cloud_row_bounds.x + 8.0,
            cloud_row_bounds.y + 7.0,
        );
        assert_eq!(cloud_after_top_rgb, cloud_settings_rgb);
        assert_eq!(cloud_after_row_rgb, cloud_settings_rgb);
        let _ = std::fs::remove_dir_all(&prefs_dir);
    }

    #[test]
    fn desktop_colorful_avatar_adapts_to_light_and_dark_themes() {
        let mut light_empty_head = [0u8; 3];
        let mut dark_empty_head = [0u8; 3];
        for (theme, is_dark) in [(ThemeMode::Light, false), (ThemeMode::Dark, true)] {
            let platform = HeadlessPlatform::new(1280, 800, 1.0);
            let app = Application::with_platform(platform.clone()).run_embedded(|cx| {
                register_desktop_fonts(cx).expect("fonts");
            });
            let window = app.update(|cx| {
                cx.open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            point(px(0.0), px(0.0)),
                            size(px(1280.0), px(800.0)),
                        ))),
                        ..Default::default()
                    },
                    |_, cx| {
                        cx.new(|cx| {
                            let mut state = DesktopAppState::seed_showcase(theme, "2026-12-07");
                            state.store.workspaces[state.store.active_workspace_idx]
                                .name
                                .clear();
                            DesktopShellView::new(state, cx)
                        })
                    },
                )
                .expect("window")
            });
            let headless = platform.windows().into_iter().next().expect("headless");
            headless.request_frame();
            let snap = app.update(|cx| {
                window
                    .update(cx, |_, w, _| w.frame_snapshot().clone())
                    .unwrap()
            });
            let img = app
                .update(|cx| window.update(cx, |_, w, _| w.render_to_image()).unwrap())
                .expect("render theme empty avatar");
            let switcher = snap.elements["desktop.sidebar.workspace_switcher"].bounds;
            let av_x = switcher.x + 6.0;
            let av_y = switcher.y + 5.0;
            let luma = |rgb: [u8; 3]| u16::from(rgb[0]) + u16::from(rgb[1]) + u16::from(rgb[2]);
            let bg = pixel_rgb(&img, av_x + 22.0 * 0.10, av_y + 22.0 * 0.10);
            let head = pixel_rgb(&img, av_x + 22.0 * 0.50, av_y + 22.0 * (7.92 / 22.0));
            if is_dark {
                assert!(
                    luma(head) > luma(bg) + 40,
                    "dark empty workspace avatar portrait must be brighter than backdrop (bg={bg:?}, head={head:?})"
                );
                dark_empty_head = head;
            } else {
                assert!(
                    luma(bg) > luma(head) + 40,
                    "light empty workspace avatar portrait must be darker than backdrop (bg={bg:?}, head={head:?})"
                );
                light_empty_head = head;
            }
        }
        assert_ne!(
            light_empty_head, dark_empty_head,
            "light and dark workspace avatars must render distinct theme palettes"
        );
    }

    #[test]
    fn user_data_popups_keep_their_width_and_command_popups_widen_and_both_fit_a_narrow_window() {
        struct Dropdown {
            command: bool,
            label: &'static str,
        }
        impl ui::Render for Dropdown {
            fn render(&mut self, _: &mut ui::Window, _: &mut Context<Self>) -> impl IntoElement {
                let trigger: PopupTriggerBounds = Default::default();
                trigger.set(Some(Bounds::new(
                    point(px(8.0), px(8.0)),
                    size(px(28.0), px(28.0)),
                )));
                let palette = crate::palette_for(ThemeMode::Light);
                // Rows of the sidebar menus fill the panel with a relative width.
                let row = div()
                    .id("test.row")
                    .snapshot("test.row", Some("test.popup"))
                    .w_full()
                    .flex()
                    .child(crate::widgets::menu_item::menu_label(self.label));
                let root = div().size_full();
                if self.command {
                    let panel = surface("test.popup", palette).child(row);
                    root.child(command_dropdown("test.dropdown", trigger, 164.0, panel))
                } else {
                    let panel = popup_surface("test.popup", 240.0, palette).child(row);
                    root.child(dropdown_for_trigger("test.dropdown", trigger, panel))
                }
            }
        }

        let long = "A label much longer than the popup is wide in any language";
        // (command menu, window width, label, expected width; `None` for a wider panel)
        for (command, width, label, expected) in [
            (false, 1280, long, Some(240.0)),
            (false, 150, "Workspace", Some(134.0)),
            (true, 1280, "Page", Some(164.0)),
            (true, 1280, long, None),
            (true, 150, "Page", Some(134.0)),
        ] {
            let platform = HeadlessPlatform::new(width, 400, 1.0);
            let app = Application::with_platform(platform.clone()).run_embedded(|cx| {
                register_desktop_fonts(cx).expect("fonts");
            });
            let window = app.update(|cx| {
                cx.open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            point(px(0.0), px(0.0)),
                            size(px(width as f32), px(400.0)),
                        ))),
                        ..Default::default()
                    },
                    |_, cx| cx.new(|_| Dropdown { command, label }),
                )
                .expect("window")
            });
            platform.windows().remove(0).request_frame();
            let (panel, row) = app.update(|cx| {
                window
                    .update(cx, |_, window, _| {
                        let snapshot = window.frame_snapshot();
                        (
                            snapshot.elements["test.popup"].bounds,
                            snapshot.elements["test.row"].bounds,
                        )
                    })
                    .expect("frame")
            });
            let context = format!("command {command} at {width}: {panel:?}");
            match expected {
                Some(expected) => assert_eq!(panel.width, expected, "{context}"),
                None => assert!(
                    panel.width > 164.0 && panel.width <= width as f32 - 16.0,
                    "{context}"
                ),
            }
            assert!(
                panel.x >= 8.0 && panel.x + panel.width <= width as f32 - 8.0,
                "{context}"
            );
            // A command row fills the panel within its 4 px padding and 1 px border.
            if command {
                assert_eq!(row.width, panel.width - 10.0, "{context}: {row:?}");
            }
        }
    }
}
