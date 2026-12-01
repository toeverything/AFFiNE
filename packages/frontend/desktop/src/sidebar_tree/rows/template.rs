use std::rc::Rc;

use affine_i18n::Key;
use ui::{
    App, Context, Div, InteractiveElement, ParentElement, SharedString, Stateful,
    StatefulInteractiveElement, Styled, canvas, div, px,
};
use ui_i18n::Locale;
use ui_tokens::{ThemeMode, icons};

use super::{OpenMode, nav_row, open_sidebar_route};
use crate::{
    DesktopPalette,
    doc_store::DesktopDocStore,
    motion::anchored_overlay::{AnchoredOverlay, OverlayPlacement, TriggerBounds},
    sidebar::{
        Popup, ShellRenderCx, SidebarState, close_drawer,
        popover::menu_panel,
        template_menu::{
            HOW_TO_USE_TEMPLATE_URL, TemplateEmptyLinkFocus, TemplatePopup, create_template,
            template_doc_icon, template_empty_row, template_row, trap_template_empty_tab,
        },
    },
    split_view::DesktopRoute,
    workbench::DesktopShellView,
};

pub(super) fn entrance(
    sidebar: &SidebarState,
    locale: Locale,
    palette: DesktopPalette,
    cx: &ShellRenderCx<'_>,
) -> Stateful<Div> {
    let (open, bounds) = match &sidebar.popup {
        Some(Popup::Template(menu)) => (true, menu.bounds.clone()),
        _ => (false, TriggerBounds::default()),
    };
    let measured = bounds.clone();
    nav_row(
        "desktop.sidebar.templates",
        icons::TEMPLATE.svg.as_bytes(),
        Key::ShellWorkbenchTemplate.t(locale),
        open,
        palette,
    )
    .snapshot(
        ui::snap_id!("desktop.sidebar.templates"),
        Some(ui::snap_id!("desktop.sidebar.scroll")),
    )
    .snapshot_text(Key::ShellWorkbenchTemplate.t(locale))
    .relative()
    .child(
        canvas(
            move |rect, window, _| {
                measured.set(
                    window
                        .content_mask()
                        .bounds
                        .intersects(&rect)
                        .then_some(rect),
                )
            },
            |_, (), _, _| {},
        )
        .absolute()
        .inset_0(),
    )
    .on_click(cx.listener(move |shell, _, window, cx| {
        let was_open = matches!(shell.state.sidebar.popup, Some(Popup::Template(_)));
        shell.state.sidebar.dismiss_popups();
        if !was_open {
            let focus = cx.focus_handle();
            window.focus(&focus, cx);
            shell.state.sidebar.popup = Some(Popup::Template(TemplatePopup {
                focus,
                bounds: bounds.clone(),
            }));
        }
        cx.notify();
    }))
}

pub(crate) fn render_template_menu(
    popup: &TemplatePopup,
    store: &DesktopDocStore,
    (theme, palette): (ThemeMode, DesktopPalette),
    (language, today): (&str, &str),
    readonly: bool,
    cx: &ShellRenderCx<'_>,
) -> AnchoredOverlay {
    let workspace = store.active_workspace().id.clone();
    let locale = Locale::parse(language);
    let mut panel = div()
        .id("desktop.sidebar.template_menu")
        .snapshot(
            ui::snap_id!("desktop.sidebar.template_menu"),
            Some(ui::snap_id!("desktop.sidebar")),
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
        .shadow(crate::theme_shadow(theme, "--affine-menu-shadow"));
    panel.style().max_size.height = Some(px(300.0).into());
    panel.style().overflow.y = Some(ui::Overflow::Scroll);
    let templates = store.template_docs();
    if templates.is_empty() {
        let source = popup.bounds.clone();
        let shell = cx.entity();
        let link_focus = TemplateEmptyLinkFocus::default();
        panel = panel.child(template_empty_row(
            "sidebar-template-empty".into(),
            ui::snap_id!("desktop.sidebar.template.empty"),
            "sidebar-template-empty-link".into(),
            ui::snap_id!("desktop.sidebar.template.empty.link"),
            Some(ui::snap_id!("desktop.sidebar.template_menu")),
            Key::ShellMenuNoTemplates.t(locale).into(),
            (theme, palette),
            link_focus.clone(),
            move |_, app| {
                let _ = shell.update(app, |view, cx| {
                    close(view, &source, cx);
                });
                app.open_url(HOW_TO_USE_TEMPLATE_URL);
            },
        ));
        panel = trap_template_empty_tab(panel, popup.focus.clone(), link_focus);
    }
    for template in templates {
        let id = template.id.clone();
        let title: SharedString = if template.title.trim().is_empty() {
            Key::DocPageHeaderUntitled.t(locale).into()
        } else {
            template.title.clone().into()
        };
        let workspace = workspace.clone();
        let source = popup.bounds.clone();
        panel = panel.child(
            template_row(
                ("sidebar-template", ui::hash(&id)).into(),
                ui::snap_id!("desktop.sidebar.template.{id}"),
                title,
                palette,
                Some(template_doc_icon(store, template, today, palette)),
            )
            .on_click(cx.listener(move |view, _, window, cx| {
                if close(view, &source, cx)
                    && view.state.store.active_workspace().id == workspace
                    && view.state.store.doc_is_template(&id)
                    && view.state.is_openable_doc(&id)
                {
                    open_sidebar_route(
                        view,
                        &DesktopRoute::Doc(id.clone()),
                        OpenMode::ActiveView,
                        window,
                        cx,
                    );
                }
            })),
        );
    }
    if !readonly {
        let source = popup.bounds.clone();
        panel = panel
            .child(
                div()
                    .h(px(1.0))
                    .flex_shrink(0.0)
                    .my(px(4.0))
                    .bg(palette.border),
            )
            .child(
                template_row(
                    "sidebar-new-template".into(),
                    ui::snap_id!("desktop.sidebar.template.new"),
                    Key::ShellMenuNewTemplate.t(locale).into(),
                    palette,
                    None,
                )
                .on_click(cx.listener(move |view, _, window, cx| {
                    if close(view, &source, cx)
                        && view.state.store.active_workspace().id == workspace
                        && !view.is_workspace_readonly()
                    {
                        create_template(view, cx);
                        close_drawer(&mut view.state.sidebar, window);
                    }
                })),
            );
    }
    let weak = cx.weak_entity();
    let source = popup.bounds.clone();
    let dismiss = Rc::new(move |_: &mut ui::Window, app: &mut App| {
        let _ = weak.update(app, |shell, cx| close(shell, &source, cx));
    });
    let escape = dismiss.clone();
    let absent = dismiss.clone();
    AnchoredOverlay::for_trigger(
        popup.bounds.clone(),
        OverlayPlacement::RightEnd,
        menu_panel(panel, popup.focus.clone(), move |window, app| {
            escape(window, app)
        }),
    )
    .gap(px(16.0))
    .on_dismiss(move |window, app| dismiss(window, app))
    .on_missing_trigger(move |window, app| {
        let absent = absent.clone();
        window.defer(app, move |window, app| absent(window, app));
    })
}

fn close(
    view: &mut DesktopShellView,
    source: &TriggerBounds,
    cx: &mut Context<DesktopShellView>,
) -> bool {
    if matches!(&view.state.sidebar.popup, Some(Popup::Template(menu)) if Rc::ptr_eq(&menu.bounds, source))
    {
        view.state.sidebar.dismiss_popups();
        cx.notify();
        true
    } else {
        false
    }
}
