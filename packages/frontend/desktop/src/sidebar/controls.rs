//! Workspace selector and document creation controls.

use affine_i18n::Key;
use affine_store::directory::DocMode;
use ui::{
    Context, FocusHandle, InteractiveElement, IntoElement, ParentElement, Stateful,
    StatefulInteractiveElement, Styled, canvas, div, prelude::FluentBuilder as _, px, svg,
};
use ui_i18n::Locale;
use ui_tokens::{ThemeMode, icons};

use super::{
    ShellRenderCx, SidebarState, TreeMenu, close_drawer, user_info, workspace_menu,
    workspace_sync::{WorkspaceCardSync, WorkspaceCardTitle},
};
use crate::{
    DOC_ICON_SVG, DesktopFlexExt, DesktopPalette, EDGELESS_ICON_SVG, SEARCH_ICON_SVG,
    SIDEBAR_TOGGLE_SVG,
    doc_store::DesktopDocStore,
    motion::anchored_overlay::{AnchoredOverlay, OverlayPlacement, TriggerBounds},
    settings_modal::WorkspaceAvatar,
    sidebar_tree::nav_row,
    widgets::menu_item::{
        MENU_MIN_WIDTH, MenuRowKind, menu_row, menu_submenu_arrow, menu_surface, menu_surface_base,
    },
    workbench::DesktopShellView,
};

#[derive(Clone, Debug)]
pub(crate) enum Popup {
    NewDoc,
    NewDocTemplate(FocusHandle),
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
    (switch, hover_floating): (bool, bool),
    store: &DesktopDocStore,
    cloud: &crate::cloud::DesktopCloudState,
    (locale, theme): (Locale, ThemeMode),
    direction: ui::Direction,
    viewport_height: f32,
    palette: DesktopPalette,
    cx: &ShellRenderCx<'_>,
) -> impl IntoElement + use<> {
    let trigger_bounds = sidebar
        .workspace_menu_open
        .then(PopupTriggerBounds::default);
    let workspace = store.active_workspace();
    let binding = cloud.active_cloud_binding(&workspace.id);
    let image = match workspace.kind {
        crate::WorkspaceKind::Local => cloud.workspace_avatar_image(store, None, &workspace.id),
        crate::WorkspaceKind::Cloud => binding.and_then(|binding| {
            cloud.workspace_avatar_image(store, Some(&binding.scope), &binding.remote_id)
        }),
    };
    let avatar = WorkspaceAvatar::new(&workspace.name, image);
    let sync = binding.and_then(|binding| {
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
    .snapshot(ui::snap_id!("desktop.sidebar.workspace_switcher"), None)
    .when_some(trigger_bounds.clone(), |el, bounds| {
        el.relative()
            .child(trigger_hit_area(bounds.clone()))
            .child(dropdown_for_trigger(
                "desktop.sidebar.workspace_dropdown",
                bounds,
                workspace_menu::workspace_list(
                    store,
                    cloud,
                    (locale, theme),
                    direction,
                    viewport_height,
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
        .children((switch && !hover_floating).then(|| {
            button(
                (
                    "desktop.sidebar.switch",
                    ui::snap_id!("desktop.sidebar.switch"),
                ),
                SIDEBAR_TOGGLE_SVG,
                28.0,
                palette,
            )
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
    (locale, language, today, theme): (Locale, &str, &str, ui_tokens::ThemeMode),
    palette: DesktopPalette,
    cx: &ShellRenderCx<'_>,
) -> impl IntoElement + use<> {
    let template_focus = match &sidebar.popup {
        Some(Popup::NewDocTemplate(focus)) => Some(focus.clone()),
        _ => None,
    };
    let menu_open = ask
        && !readonly
        && (template_focus.is_some() || matches!(sidebar.popup, Some(Popup::NewDoc)));
    let trigger_bounds = menu_open.then(PopupTriggerBounds::default);
    let id = if ask {
        (
            "desktop.sidebar.new_doc_options",
            ui::snap_id!("desktop.sidebar.new_doc_options"),
        )
    } else {
        (
            "desktop.sidebar.new_page",
            ui::snap_id!("desktop.sidebar.new_page"),
        )
    };
    let mut add = button(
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
                    Some(Popup::NewDoc | Popup::NewDocTemplate(_))
                );
                shell.state.sidebar.dismiss_popups();
                shell.state.sidebar.popup = open.then_some(Popup::NewDoc);
            } else {
                shell.sync_editors(cx);
                if !shell
                    .state
                    .create_new_doc(crate::settings_modal::new_doc_default_mode(&shell.state))
                    .is_empty()
                {
                    shell.flush_persistence();
                }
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
                new_doc_menu(
                    store,
                    (language, today, theme),
                    template_focus,
                    palette,
                    trigger_bounds,
                    cx,
                ),
            ))
    });
    if !menu_open {
        add = crate::peek_view::anchored_tooltip(
            add,
            Key::ShellWorkbenchCollectionNewPage.t(locale),
            theme,
            ui::snap_id!("desktop.sidebar.new_page.tooltip"),
            Some(ui::snap_id!("desktop.shell.root")),
        );
    }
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
            .snapshot(
                ui::snap_id!("desktop.sidebar.quick_search"),
                Some(ui::snap_id!("desktop.sidebar")),
            )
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
    (language, today, theme): (&str, &str, ui_tokens::ThemeMode),
    template_focus: Option<FocusHandle>,
    palette: DesktopPalette,
    trigger_bounds: Option<PopupTriggerBounds>,
    cx: &ShellRenderCx<'_>,
) -> Stateful<ui::Div> {
    use super::{
        popover::menu_panel,
        template_menu::{
            HOW_TO_USE_TEMPLATE_URL, TemplateEmptyLinkFocus, template_doc_icon, template_empty_row,
            template_menu_surface, template_row, trap_template_empty_tab,
        },
    };

    let templates = template_focus.is_some();
    let id = "desktop.sidebar.new_doc_menu";
    let locale = Locale::parse(language);
    let template_palette = DesktopPalette {
        hover_overlay: palette.hover_color,
        ..palette
    };
    let template_bounds = PopupTriggerBounds::default();
    let mut submenu = sidebar_panel(
        template_menu_surface("desktop.sidebar.new_doc_templates", theme, palette),
        ui::snap_id!("desktop.sidebar.new_doc_templates"),
    );
    let docs = store.template_docs();
    let empty_link_focus = docs.is_empty().then(TemplateEmptyLinkFocus::default);
    if let Some(link_focus) = empty_link_focus.clone() {
        let shell = cx.entity();
        submenu = submenu.child(template_empty_row(
            "new-doc-template-empty".into(),
            ui::snap_id!("desktop.sidebar.new_doc_templates.empty"),
            "new-doc-template-empty-link".into(),
            ui::snap_id!("desktop.sidebar.new_doc_templates.empty.link"),
            Some(ui::snap_id!("desktop.sidebar.new_doc_templates")),
            Key::ShellMenuNoTemplates.t(locale).into(),
            (theme, template_palette),
            link_focus,
            move |_, app| {
                let _ = shell.update(app, |view, cx| {
                    view.state.sidebar.dismiss_popups();
                    cx.notify();
                });
                app.open_url(HOW_TO_USE_TEMPLATE_URL);
            },
        ));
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
                template_palette,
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
        surface((id, ui::snap_id!("desktop.sidebar.new_doc_menu")), palette)
            .relative()
            .child(trigger_hit_area(panel_bounds.clone()))
    } else {
        command_popup_panel(
            (id, ui::snap_id!("desktop.sidebar.new_doc_menu")),
            palette,
            trigger_bounds.clone(),
            None,
            cx,
        )
    };
    panel
        .children(
            [
                (
                    "desktop.sidebar.menu_new_page",
                    ui::snap_id!("desktop.sidebar.menu_new_page"),
                    DOC_ICON_SVG,
                    Key::DesktopMenuPage.t(locale),
                    DocMode::Page,
                ),
                (
                    "desktop.sidebar.new_edgeless",
                    ui::snap_id!("desktop.sidebar.new_edgeless"),
                    EDGELESS_ICON_SVG,
                    Key::DesktopMenuEdgeless.t(locale),
                    DocMode::Edgeless,
                ),
            ]
            .into_iter()
            .map(|(action, snapshot, icon, label, mode)| {
                menu_row(action, label, Some(icon), MenuRowKind::Normal, palette)
                    .snapshot(snapshot, Some(ui::snap_id!("{id}")))
                    .snapshot_text(label)
                    .on_click(cx.listener(move |shell, _, window, cx| {
                        shell.state.sidebar.dismiss_popups();
                        if !shell.is_workspace_readonly() {
                            shell.sync_editors(cx);
                            if !shell.state.create_new_doc(mode).is_empty() {
                                shell.flush_persistence();
                            }
                        }
                        close_drawer(&mut shell.state.sidebar, window);
                        cx.notify();
                    }))
            }),
        )
        .child(
            menu_row(
                "desktop.sidebar.new_doc_template",
                Key::DesktopMenuTemplate.t(locale),
                Some(icons::TEMPLATE.svg.as_bytes()),
                MenuRowKind::Normal,
                palette,
            )
            .when(templates, |row| row.bg(palette.hover_color))
            .snapshot(
                ui::snap_id!("desktop.sidebar.new_doc_template"),
                Some(ui::snap_id!("{id}")),
            )
            .relative()
            .child(menu_submenu_arrow(palette))
            .child(trigger_hit_area(template_bounds.clone()))
            .on_click(cx.listener(move |shell, _, window, cx| {
                shell.state.sidebar.popup = Some(if templates {
                    Popup::NewDoc
                } else {
                    let focus = cx.focus_handle();
                    window.focus(&focus, cx);
                    Popup::NewDocTemplate(focus)
                });
                cx.notify();
            }))
            .children(template_focus.map(|focus| {
                let submenu = match empty_link_focus {
                    Some(link_focus) => trap_template_empty_tab(submenu, focus.clone(), link_focus),
                    None => submenu,
                };
                let escape_shell = cx.entity();
                AnchoredOverlay::for_trigger(
                    template_bounds,
                    OverlayPlacement::Submenu,
                    menu_panel(submenu, focus, move |_, app| {
                        escape_shell.update(app, |shell, cx| {
                            shell.state.sidebar.dismiss_popups();
                            cx.notify();
                        });
                    }),
                )
                .priority(1)
                .gap(px(16.0))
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

/// A dropdown of a command menu.
fn command_dropdown(
    key: &'static str,
    bounds: PopupTriggerBounds,
    panel: Stateful<ui::Div>,
) -> impl IntoElement {
    AnchoredOverlay::for_trigger(bounds, OverlayPlacement::Start, command_root(key, panel))
        .gap(px(4.0))
        .margin(px(8.0))
        .enter_key(key)
}

fn button(
    (id, snapshot): (&'static str, ui::SnapshotId),
    icon: &'static [u8],
    width: f32,
    palette: DesktopPalette,
) -> Stateful<ui::Div> {
    div()
        .id(id)
        .snapshot(snapshot, Some(ui::snap_id!("desktop.sidebar")))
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
    id: (&'static str, ui::SnapshotId),
    width: f32,
    palette: DesktopPalette,
    trigger: Option<PopupTriggerBounds>,
    cx: &ShellRenderCx<'_>,
) -> Stateful<ui::Div> {
    dismiss_outside(popup_surface(id, width, palette), trigger, None, cx)
}

/// A popup panel of commands for [`command_root`] that closes the popups of the sidebar on a
/// press outside it and outside `trigger`.
pub(super) fn command_popup_panel(
    id: (&'static str, ui::SnapshotId),
    palette: DesktopPalette,
    trigger: Option<PopupTriggerBounds>,
    before_dismiss: Option<fn(&mut DesktopShellView, &mut Context<DesktopShellView>)>,
    cx: &ShellRenderCx<'_>,
) -> Stateful<ui::Div> {
    dismiss_outside(surface(id, palette), trigger, before_dismiss, cx)
}

fn dismiss_outside(
    panel: Stateful<ui::Div>,
    trigger: Option<PopupTriggerBounds>,
    before_dismiss: Option<fn(&mut DesktopShellView, &mut Context<DesktopShellView>)>,
    cx: &ShellRenderCx<'_>,
) -> Stateful<ui::Div> {
    panel.on_mouse_down_out(cx.listener(move |this, event: &ui::MouseDownEvent, _, cx| {
        if !trigger
            .as_ref()
            .and_then(|bounds| bounds.get())
            .is_some_and(|bounds| bounds.contains(&event.position))
        {
            if let Some(before_dismiss) = before_dismiss {
                before_dismiss(this, cx);
            }
            this.state.sidebar.dismiss_popups();
            cx.notify();
        }
    }))
}

/// A popup panel `width` wide for user data such as workspace names and document titles: a long
/// name ends with an ellipsis. The panel shrinks to the room that its overlay gives it.
fn popup_surface(
    id: (&'static str, ui::SnapshotId),
    width: f32,
    palette: DesktopPalette,
) -> Stateful<ui::Div> {
    sidebar_panel(menu_surface_base(id.0, theme_of(palette)).p(px(4.0)), id.1).w(px(width))
}

/// The root of an overlay with a command `panel`: a long label of a
/// language widens it up to the room in the window, and the overlay limits the minimum width in a
/// narrow window. The root is a block, so the panel takes its definite width and rows with a
/// relative width fill the panel; as the root of the overlay, the panel would leave them at the
/// width of their content.
pub(super) fn command_root(key: &'static str, panel: impl IntoElement) -> Stateful<ui::Div> {
    div().id(key).min_w(px(MENU_MIN_WIDTH)).child(panel)
}

fn surface(
    (id, snapshot): (&'static str, ui::SnapshotId),
    palette: DesktopPalette,
) -> Stateful<ui::Div> {
    // The root holds the minimum width, which a narrow window can make smaller.
    let panel = menu_surface(id, theme_of(palette), palette).min_w(px(0.0));
    sidebar_panel(panel, snapshot)
}

fn sidebar_panel(panel: Stateful<ui::Div>, snapshot: ui::SnapshotId) -> Stateful<ui::Div> {
    let mut panel = panel
        .snapshot(snapshot, Some(ui::snap_id!("desktop.sidebar")))
        .on_click(|_, _, app| app.stop_propagation());
    panel.style().max_size.width = Some(ui::relative(1.0).into());
    panel
}

fn theme_of(palette: DesktopPalette) -> ThemeMode {
    if palette.bg_canvas.l < 0.5 {
        ThemeMode::Dark
    } else {
        ThemeMode::Light
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DesktopAppState, register_desktop_fonts, workbench::DesktopShellView};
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
    fn sidebar_workspace_avatar_replaces_the_gradient_and_keeps_legacy_preferences() {
        let nonce = blocksuite_playground_doc::try_random_client_id().expect("nonce");
        let dir = std::env::temp_dir().join(format!("affine-sidebar-avatar-{nonce:x}"));
        std::fs::create_dir_all(&dir).unwrap();
        let prefs = dir.join("prefs.json");
        let legacy = prefs.with_extension("workspace-avatars.json");
        let original = br#"{"ws-affine-desktop":1}"#;
        std::fs::write(&legacy, original).unwrap();

        let platform = HeadlessPlatform::new(1280, 800, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|cx| {
            register_desktop_fonts(cx).unwrap();
        });
        let window = app.update(|cx| {
            cx.open_window(WindowOptions::default(), |_, cx| {
                let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-07");
                state.prefs_path = Some(prefs);
                cx.new(|cx| DesktopShellView::new(state, cx))
            })
            .unwrap()
        });
        let headless = platform.windows().into_iter().next().unwrap();
        let observe = || {
            headless.request_frame();
            app.update(|cx| {
                window
                    .update(cx, |_, window, _| {
                        let bounds =
                            window.frame_snapshot().elements["desktop.sidebar.workspace_switcher"]
                                .bounds;
                        let image = window.render_to_image().unwrap();
                        sample_quadrants(&image, bounds.x + 6.0, bounds.y + 5.0, 22.0)
                    })
                    .unwrap()
            })
        };
        let before = observe();
        assert_non_solid_gradient(before, "workspace without a root avatar");
        app.update(|cx| {
            window
                .update(cx, |shell, _, cx| {
                    shell.state.modal = Some(crate::DesktopModal::Settings);
                    let target = shell.avatar_edit_target().unwrap();
                    let rgba =
                        image::RgbaImage::from_pixel(16, 16, image::Rgba([17, 112, 217, 255]));
                    let bgra =
                        image::RgbaImage::from_pixel(16, 16, image::Rgba([217, 112, 17, 255]));
                    let mut png = std::io::Cursor::new(Vec::new());
                    image::DynamicImage::ImageRgba8(rgba)
                        .write_to(&mut png, image::ImageFormat::Png)
                        .unwrap();
                    let bytes = png.into_inner();
                    let key = affine_store::blob::compute_blob_key(&bytes);
                    shell
                        .store_local_workspace_avatar(&target.workspace, &key, bytes)
                        .unwrap();
                    let thumbnail =
                        std::sync::Arc::new(ui::RenderImage::new([image::Frame::new(bgra)]));
                    shell
                        .apply_workspace_avatar(&target, &key, Some(thumbnail), cx)
                        .unwrap();
                    shell.state.modal = None;
                    cx.notify();
                })
                .unwrap();
        });
        assert_eq!(observe(), [[17, 112, 217]; 4]);
        app.update(|cx| {
            window
                .update(cx, |shell, w, cx| shell.open_settings(w, cx))
                .unwrap()
        });
        let click = |id: &str| {
            headless.request_frame();
            let center = app.update(|cx| {
                window
                    .update(cx, |_, window, _| {
                        let bounds = window.frame_snapshot().elements[id].bounds;
                        point(
                            px(bounds.x + bounds.width / 2.0),
                            px(bounds.y + bounds.height / 2.0),
                        )
                    })
                    .unwrap()
            });
            headless.simulate_click(center);
        };
        click("desktop.settings.preference");
        click("desktop.settings.preference.avatar.remove");
        app.update(|cx| {
            window
                .update(cx, |shell, window, cx| {
                    assert!(
                        shell
                            .state
                            .store
                            .derived
                            .active_workspace_avatar_key
                            .is_none()
                    );
                    shell.dismiss_modal(window, cx);
                })
                .unwrap();
        });
        assert_eq!(observe(), before);
        assert_eq!(std::fs::read(&legacy).unwrap(), original);
        std::fs::remove_dir_all(dir).unwrap();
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
                    .snapshot(ui::snap_id!("test.row"), Some(ui::snap_id!("test.popup")))
                    .w_full()
                    .flex()
                    .child(crate::widgets::menu_item::menu_label(self.label));
                let root = div().size_full();
                if self.command {
                    let panel =
                        surface(("test.popup", ui::snap_id!("test.popup")), palette).child(row);
                    root.child(command_dropdown("test.dropdown", trigger, panel))
                } else {
                    let panel =
                        popup_surface(("test.popup", ui::snap_id!("test.popup")), 240.0, palette)
                            .child(row);
                    root.child(dropdown_for_trigger("test.dropdown", trigger, panel))
                }
            }
        }

        let long = "A label much longer than the popup is wide in any language";
        // (command menu, window width, label, expected width; `None` for a wider panel)
        for (command, width, label, expected) in [
            (false, 1280, long, Some(240.0)),
            (false, 150, "Workspace", Some(134.0)),
            (true, 1280, "Page", Some(180.0)),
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
                    panel.width > 180.0 && panel.width <= width as f32 - 16.0,
                    "{context}"
                ),
            }
            assert!(
                panel.x >= 8.0 && panel.x + panel.width <= width as f32 - 8.0,
                "{context}"
            );
            // A command row fills the panel within its 8 px padding.
            if command {
                assert_eq!(row.width, panel.width - 16.0, "{context}: {row:?}");
            }
        }
    }
}
