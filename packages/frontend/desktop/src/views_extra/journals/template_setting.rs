//! Bottom `<JournalTemplateSetting />` selector for the Right Sidebar `Journal` tab.

use affine_i18n::Key;
use ui::{
    App, Div, Entity, FocusHandle, FontWeight, InteractiveElement, ParentElement, SharedString,
    StatefulInteractiveElement, StrikethroughStyle, Styled, Window, div,
    prelude::FluentBuilder as _, px, svg,
};
use ui_tokens::icons;

use super::PaneLocation;
use crate::{
    DesktopFlexExt, DesktopPalette,
    motion::anchored_overlay::{OverlayPlacement, TriggerBounds},
    sidebar::{
        popover::{measure_trigger, menu_popover},
        template_menu::{
            HOW_TO_USE_TEMPLATE_URL, TemplateEmptyLinkFocus, template_doc_icon, template_empty_row,
            template_menu_surface, template_row, trap_template_empty_tab,
        },
    },
    widgets::menu_item::{MenuRowKind, menu_check, menu_divider, menu_row},
    workbench::DesktopShellView,
};

struct TemplateSettingMenu {
    open: bool,
    focus: FocusHandle,
}

pub(super) fn render_journal_template_setting(
    shell: &Entity<DesktopShellView>,
    location: &PaneLocation,
    palette: DesktopPalette,
    window: &mut Window,
    app: &mut App,
) -> Div {
    let menu_state = window.use_keyed_state(
        location.tab_key("desktop.inspector.journal.template_setting.menu"),
        app,
        |_, cx| TemplateSettingMenu {
            open: false,
            focus: cx.focus_handle(),
        },
    );
    let menu = menu_state.read(app);
    let open = menu.open;
    let focus = menu.focus.clone();
    let bounds = TriggerBounds::default();
    let view = shell.read(app);
    let store = &view.state.store;
    let writable = view.can_edit_user_workspace_prefs();
    let locale = view.state.locale();
    let settings = store.template_settings();
    let tpl_id = settings.journal_template_id.filter(|id| !id.is_empty());
    let tpl_entry = tpl_id.as_deref().and_then(|id| store.get_doc(id));
    let is_deleted = tpl_entry.is_some_and(|e| e.meta.trashed);
    let label: SharedString = match (&tpl_id, tpl_entry) {
        (_, Some(entry)) if !entry.meta.title.trim().is_empty() => entry.meta.title.clone().into(),
        (_, Some(_)) => SharedString::new_static(Key::DocPageHeaderUntitled.t(locale)),
        (Some(_), None) => SharedString::new_static(Key::ShellWorkbenchPageNotFound.t(locale)),
        (None, None) => SharedString::new_static(""),
    };

    let toggle = menu_state.clone();
    let mut trigger = div()
        .id("desktop.inspector.journal.template_setting")
        .snapshot(
            ui::snap_id!("desktop.inspector.journal.template_setting"),
            Some(ui::snap_id!("desktop.inspector")),
        )
        .snapshot_text(label.clone())
        .relative()
        .child(measure_trigger(bounds.clone()))
        .flex()
        .items_center()
        .gap(px(6.0))
        .h(px(30.0))
        .min_w_0()
        .px(px(8.0))
        .rounded(px(6.0))
        .text_size(px(13.0))
        .font_weight(FontWeight::MEDIUM)
        .text_color(if is_deleted {
            palette.text_muted
        } else {
            palette.text_secondary
        })
        .child(
            svg()
                .data(icons::TEMPLATE.svg.as_bytes())
                .size(px(16.0))
                .flex_shrink(0.0)
                .text_color(if is_deleted {
                    palette.text_muted
                } else {
                    palette.text_secondary
                }),
        )
        .when(!label.is_empty(), |el| {
            el.child(
                div()
                    .min_w_0()
                    .truncate()
                    .child(label)
                    .when(is_deleted, |mut title| {
                        title.text_style().strikethrough = Some(StrikethroughStyle {
                            thickness: px(1.0),
                            color: Some(palette.text_muted),
                        });
                        title
                    }),
            )
        });

    if is_deleted {
        trigger = trigger.child(
            div()
                .flex_shrink(0.0)
                .px(px(6.0))
                .rounded(px(4.0))
                .bg(palette.bg_pill)
                .text_size(px(11.0))
                .text_color(palette.text_muted)
                .snapshot(
                    ui::snap_id!("desktop.inspector.journal.template.deleted"),
                    None,
                )
                .snapshot_text(Key::ShellMenuDeleted.t(locale))
                .child(Key::ShellMenuDeleted.t(locale)),
        );
    }
    trigger.style().max_size.width = Some(ui::relative(1.0).into());

    if writable {
        trigger = trigger
            .tab_stop(true)
            .cursor_pointer()
            .hover(move |s| s.bg(palette.hover_color))
            .on_click(move |_, window, app| {
                toggle.update(app, |state, cx| {
                    state.open = !state.open;
                    if state.open {
                        window.focus(&state.focus, cx);
                    }
                    cx.notify();
                });
            });
    } else {
        trigger = trigger.opacity(0.55);
    }

    let mut root = div()
        .flex()
        .flex_col()
        .items_start()
        .gap(px(6.0))
        .pt(px(8.0))
        .border_t_1()
        .border_color(palette.border)
        .child(trigger);

    if open && writable {
        let templates = store.template_docs();
        let mut menu = template_menu_surface(
            "desktop.inspector.journal.template_menu",
            view.state.theme,
            palette,
        )
        .snapshot(
            ui::snap_id!("desktop.inspector.journal.template_menu"),
            Some(ui::snap_id!("desktop.inspector")),
        );
        if templates.is_empty() {
            let link_menu = menu_state.clone();
            let link_focus = TemplateEmptyLinkFocus::default();
            menu = menu.child(template_empty_row(
                "journal-template-empty".into(),
                ui::snap_id!("desktop.inspector.journal.template.empty"),
                "journal-template-empty-link".into(),
                ui::snap_id!("desktop.inspector.journal.template.empty.link"),
                Some(ui::snap_id!("desktop.inspector.journal.template_menu")),
                Key::ShellMenuNoTemplates.t(locale).into(),
                (view.state.theme, palette),
                link_focus.clone(),
                move |_, app| {
                    link_menu.update(app, |state, cx| {
                        state.open = false;
                        cx.notify();
                    });
                    app.open_url(HOW_TO_USE_TEMPLATE_URL);
                },
            ));
            menu = trap_template_empty_tab(menu, focus.clone(), link_focus);
        } else {
            for tpl in templates {
                let candidate_id = tpl.id.clone();
                let selected = tpl_id.as_deref() == Some(candidate_id.as_str());
                let title: SharedString = if tpl.title.trim().is_empty() {
                    SharedString::new_static(Key::DocPageHeaderUntitled.t(locale))
                } else {
                    tpl.title.clone().into()
                };
                let shell = shell.downgrade();
                let menu_state = menu_state.clone();
                menu = menu.child(
                    template_row(
                        ("journal-template-option", ui::hash(&candidate_id)).into(),
                        ui::snap_id!("desktop.inspector.journal.template.option.{candidate_id}"),
                        title,
                        palette,
                        Some(template_doc_icon(
                            store,
                            tpl,
                            &view.state.today_date,
                            palette,
                        )),
                    )
                    .when(selected, |row| row.child(menu_check(palette)))
                    .on_click(move |_, _, app| {
                        let id = candidate_id.clone();
                        let _ = shell.update(app, |shell, cx| {
                            if !shell.can_edit_user_workspace_prefs() {
                                return;
                            }
                            let mut next = shell.state.store.template_settings();
                            next.journal_template_id = Some(id);
                            if shell.state.store.set_template_settings(next) {
                                shell.flush_persistence();
                            }
                            cx.notify();
                        });
                        menu_state.update(app, |state, cx| {
                            state.open = false;
                            cx.notify();
                        });
                    }),
                );
            }
        }
        if tpl_id.is_some() {
            let shell = shell.downgrade();
            let menu_state = menu_state.clone();
            let delete_label = Key::ShellWorkbenchDelete.t(locale);
            menu = menu.child(menu_divider(palette)).child(
                menu_row(
                    "desktop.inspector.journal.template.delete",
                    delete_label,
                    Some(icons::DELETE.svg.as_bytes()),
                    MenuRowKind::Danger,
                    palette,
                )
                .snapshot(
                    ui::snap_id!("desktop.inspector.journal.template.delete"),
                    Some(ui::snap_id!("desktop.inspector")),
                )
                .snapshot_text(delete_label)
                .on_click(move |_, _, app| {
                    let _ = shell.update(app, |shell, cx| {
                        if !shell.can_edit_user_workspace_prefs() {
                            return;
                        }
                        let mut next = shell.state.store.template_settings();
                        next.journal_template_id = None;
                        if shell.state.store.set_template_settings(next) {
                            shell.flush_persistence();
                        }
                        cx.notify();
                    });
                    menu_state.update(app, |state, cx| {
                        state.open = false;
                        cx.notify();
                    });
                }),
            );
        }
        let placement = if window.layout_direction().is_rtl() {
            OverlayPlacement::End
        } else {
            OverlayPlacement::Start
        };
        root = root.child(menu_popover(
            bounds,
            placement,
            menu,
            focus,
            move |_, app| {
                menu_state.update(app, |state, cx| {
                    state.open = false;
                    cx.notify();
                });
            },
        ));
    }

    root
}

#[cfg(test)]
mod tests {
    use ui::{
        AppContext, Application, Bounds, HeadlessPlatform, WindowBounds, WindowOptions, point, px,
        size,
    };
    use ui_tokens::ThemeMode;

    use crate::{
        DesktopAppState, DocInspectorTab, DocViewMode, register_desktop_fonts,
        workbench::DesktopShellView,
    };

    #[test]
    fn unset_journal_template_renders_icon_only_without_placeholder_label() {
        for (locale, direction) in [
            (ui_i18n::Locale::En, ui::Direction::Ltr),
            (ui_i18n::Locale::Ar, ui::Direction::Rtl),
        ] {
            let platform = HeadlessPlatform::new(1280, 800, 1.0);
            let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
            let handle = app.update(|cx| {
                register_desktop_fonts(cx).expect("desktop fonts");
                cx.open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            point(px(0.0), px(0.0)),
                            size(px(1280.0), px(800.0)),
                        ))),
                        ..WindowOptions::default()
                    },
                    |window, cx| {
                        window.set_root_layout_direction(direction);
                        cx.new(|cx| {
                            let mut state =
                                DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-08");
                            state.display_language = locale.code().to_owned();
                            state.open_doc_in_active_pane("doc-sync");
                            state.split.active_mut().set_mode(DocViewMode::Page);
                            state.inspector_tab = Some(DocInspectorTab::Journal);
                            DesktopShellView::new(state, cx)
                        })
                    },
                )
                .expect("desktop window")
            });
            let window = platform.windows().into_iter().next().expect("window");
            window.request_frame();
            let trigger_bounds = app
                .update(|cx| {
                    handle.update(cx, |_, window, _| {
                        let trigger = &window.frame_snapshot().elements
                            ["desktop.inspector.journal.template_setting"];
                        assert_eq!(
                            trigger.text.as_deref(),
                            Some(""),
                            "{locale:?}: unset journal template button must not show non-JS placeholder text"
                        );
                        assert!(
                            trigger.bounds.width <= 40.0,
                            "{locale:?}: icon-only journal template button must stay compact, got {}px",
                            trigger.bounds.width
                        );
                        trigger.bounds
                    })
                })
                .expect("trigger bounds");

            // Opening the menu from the compact icon-only trigger must stay anchored inside
            // the right sidebar in both LTR and RTL layouts.
            window.simulate_click(point(
                px(trigger_bounds.x + trigger_bounds.width / 2.0),
                px(trigger_bounds.y + trigger_bounds.height / 2.0),
            ));
            window.request_frame();
            app.update(|cx| {
                let _ = handle.update(cx, |_, window, _| {
                    let elements = &window.frame_snapshot().elements;
                    let inspector = &elements["desktop.inspector"];
                    let menu = &elements["desktop.inspector.journal.template_menu"];
                    let menu_right = menu.bounds.x + menu.bounds.width;
                    let inspector_right = inspector.bounds.x + inspector.bounds.width;
                    assert!(
                        menu.bounds.x >= inspector.bounds.x - 4.0,
                        "{locale:?} ({direction:?}): template menu left edge overflows inspector: menu.x={}, inspector.x={}",
                        menu.bounds.x,
                        inspector.bounds.x
                    );
                    assert!(
                        menu_right <= inspector_right + 4.0,
                        "{locale:?} ({direction:?}): template menu right edge overflows inspector: menu_right={menu_right}, inspector_right={inspector_right}",
                    );
                });
            });

            if locale == ui_i18n::Locale::En {
                // A dangling (deleted/missing) journal template ID must fall back to "Page not found".
                let _ = app.update(|cx| {
                    handle.update(cx, |view, _, cx| {
                        let mut settings = view.state.store.template_settings();
                        settings.journal_template_id = Some("missing-journal-template-id".into());
                        assert!(view.state.store.set_template_settings(settings));
                        cx.notify();
                    })
                });
                window.request_frame();
                app.update(|cx| {
                    let _ = handle.update(cx, |_, window, _| {
                        let trigger = &window.frame_snapshot().elements
                            ["desktop.inspector.journal.template_setting"];
                        assert_eq!(
                            trigger.text.as_deref(),
                            Some("Page not found"),
                            "dangling journal template ID must fall back to Page not found"
                        );
                    });
                });
            }
        }
    }
}
