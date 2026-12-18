//! Bottom `<JournalTemplateSetting />` selector for the Right Sidebar `Journal` tab.

use affine_i18n::Key;
use ui::{
    App, Div, ElementId, Entity, FocusHandle, FontWeight, InteractiveElement, ParentElement,
    SharedString, StatefulInteractiveElement, StrikethroughStyle, Styled, Window, div,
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
            trap_template_empty_tab,
        },
    },
    widgets::menu_item::{apply_menu_row_hover, menu_divider, menu_row_icon},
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
    let writable = !view.is_workspace_readonly();
    let locale = view.state.locale();
    let settings = store.template_settings();
    let tpl_id = settings.journal_template_id.clone();
    let tpl_entry = tpl_id.as_deref().and_then(|id| store.get_doc(id));
    let is_deleted = tpl_entry.is_some_and(|e| e.meta.trashed);
    let label: SharedString = match tpl_entry {
        Some(entry) if !entry.meta.title.trim().is_empty() => entry.meta.title.clone().into(),
        Some(_) => SharedString::new_static(Key::DocPageHeaderUntitled.t(locale)),
        None => SharedString::new_static(Key::ShellMenuJournalTemplate.t(locale)),
    };

    let toggle = menu_state.clone();
    let mut trigger =
        div()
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
            .child(div().min_w_0().flex_1().truncate().child(label).when(
                is_deleted,
                |mut title| {
                    title.text_style().strikethrough = Some(StrikethroughStyle {
                        thickness: px(1.0),
                        color: Some(palette.text_muted),
                    });
                    title
                },
            ));

    if is_deleted {
        trigger = trigger.child(
            div()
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
        .gap(px(6.0))
        .pt(px(8.0))
        .border_t_1()
        .border_color(palette.border)
        .child(trigger);

    if open && writable {
        let templates = store.template_docs();
        let mut menu = div()
            .id("desktop.inspector.journal.template_menu")
            .snapshot(
                ui::snap_id!("desktop.inspector.journal.template_menu"),
                Some(ui::snap_id!("desktop.inspector")),
            )
            .w(px(280.0))
            .flex()
            .flex_col()
            .gap(px(2.0))
            .p(px(6.0))
            .rounded(px(8.0))
            .border_1()
            .border_color(palette.border)
            .bg(palette.bg_elevated)
            .shadow(crate::theme_shadow(
                view.state.theme,
                "--affine-menu-shadow",
            ));
        menu.style().max_size.height = Some(px(300.0).into());
        menu.style().overflow.y = Some(ui::Overflow::Scroll);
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
                    div()
                        .id(ElementId::NamedInteger(
                            SharedString::new_static("journal-template-option"),
                            ui::hash(&candidate_id),
                        ))
                        .snapshot(
                            ui::snap_id!(
                                "desktop.inspector.journal.template.option.{candidate_id}"
                            ),
                            Some(ui::snap_id!("desktop.inspector")),
                        )
                        .snapshot_text(title.clone())
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .h(px(28.0))
                        .flex_shrink(0.0)
                        .px(px(8.0))
                        .rounded(px(6.0))
                        .cursor_pointer()
                        .text_size(px(13.0))
                        .text_color(palette.text_primary)
                        .hover(move |s| s.bg(palette.hover_color))
                        .child(template_doc_icon(
                            store,
                            tpl,
                            &view.state.today_date,
                            palette,
                        ))
                        .child(div().min_w_0().flex_1().truncate().child(title))
                        .children(selected.then(|| {
                            svg()
                                .data(icons::DONE.svg.as_bytes())
                                .size(px(14.0))
                                .flex_shrink(0.0)
                                .text_color(palette.accent)
                        }))
                        .on_click(move |_, _, app| {
                            let id = candidate_id.clone();
                            let _ = shell.update(app, |shell, cx| {
                                if shell.is_workspace_readonly() {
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
            menu = menu.child(menu_divider(palette).w_full()).child(
                apply_menu_row_hover(
                    div()
                        .id("desktop.inspector.journal.template.delete")
                        .snapshot(
                            ui::snap_id!("desktop.inspector.journal.template.delete"),
                            Some(ui::snap_id!("desktop.inspector")),
                        )
                        .snapshot_text(delete_label)
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .h(px(28.0))
                        .flex_shrink(0.0)
                        .px(px(8.0))
                        .rounded(px(6.0))
                        .cursor_pointer()
                        .text_size(px(13.0))
                        .text_color(palette.text_primary),
                    "journal-template-delete",
                    true,
                    true,
                    palette,
                )
                .child(menu_row_icon(
                    icons::DELETE.svg.as_bytes(),
                    16.0,
                    palette.text_secondary,
                    "journal-template-delete",
                    true,
                    palette,
                ))
                .child(delete_label)
                .on_click(move |_, _, app| {
                    let _ = shell.update(app, |shell, cx| {
                        if shell.is_workspace_readonly() {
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
        root = root.child(menu_popover(
            bounds,
            OverlayPlacement::End,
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
