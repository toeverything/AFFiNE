//! `ExplorerDisplayMenuButton` popover: Grouping, Ordering, Display Properties, List/Card view
//! options (`Icon` / `Body`), and Quick actions flyout submenus, with viewport clamping
//! and wheel + keyboard (`Tab`/`↑`/`↓`/`→`/`←`/`Enter`/`Space`/`Esc`) navigation.

mod panel;

use affine_i18n::Key;
use affine_store::workspace_db::DocCustomPropertyInfoRow;
use panel::{MenuScrollState, build_menu_panel, prepare_menu_stops, render_submenu_panel};
use ui::{
    App, Div, Entity, FocusHandle, ParentElement, SharedString, Stateful, Styled, Window, div, px,
};
use ui_i18n::Locale;
use ui_tokens::ThemeMode;

use super::{
    Controls,
    display_sections::{
        SUBMENU_ROOT, StopSlot, order_direction_icon, property_pill, render_grouping_list,
        render_ordering_list, render_quick_actions_list, section_label, submenu_trigger,
        supported_custom_property_defs, view_toggle,
    },
    popup_anchor::TriggerBounds,
};
use crate::{
    DesktopPalette,
    doc_store::{ExplorerGroupBy, ExplorerOrder, ExplorerRouteScope, ExplorerViewMode},
    widgets::menu_item::{MENU_PADDING, menu_divider},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum DisplaySubmenu {
    Grouping,
    Ordering,
    QuickActions,
}

#[derive(Default)]
pub(super) struct DisplayMenuState {
    pub(super) active_submenu: Option<DisplaySubmenu>,
    pub(super) submenu_trigger_bounds: TriggerBounds,
    pub(super) submenu_bounds: TriggerBounds,
    main: MenuScrollState,
    submenu: MenuScrollState,
    submenu_scroll_for: Option<DisplaySubmenu>,
}

impl DisplayMenuState {
    pub(super) fn reset_on_open(&mut self) {
        self.active_submenu = None;
        self.submenu_trigger_bounds.set(None);
        self.submenu_bounds.set(None);
        self.submenu_scroll_for = None;
        self.main.reset(true);
        self.submenu.reset(false);
    }

    pub(super) fn set_focus_submenu_first(&mut self, focus: bool) {
        self.submenu.focus_first = focus;
    }
}

pub(super) fn render_display_menu(
    controls: &Controls,
    (scope, view_picker): (ExplorerRouteScope, bool),
    (palette, theme, writable, can_split): (DesktopPalette, ThemeMode, bool, bool),
    custom_defs: &[DocCustomPropertyInfoRow],
    menu_entity: &Entity<DisplayMenuState>,
    window: &mut Window,
    app: &mut App,
) -> (Stateful<Div>, Option<Stateful<Div>>) {
    let vp_w: f32 = window.viewport_size().width.into();
    let menu_w = (vp_w - 16.0).clamp(220.0, 296.0);
    let (view, prefs) = controls.read_prefs(scope, app);
    let (active_submenu, trigger_out) = {
        let m = menu_entity.read(app);
        m.submenu_trigger_bounds.set(None);
        (m.active_submenu, m.submenu_trigger_bounds.clone())
    };
    let language = &controls.shell.read(app).state.display_language;
    let locale = Locale::parse(language);

    // Matches JS 0.27.5 `SystemPropertyTypes` order (entries with `showInDocList`).
    let system_properties = [
        (
            "system:tags",
            Key::ShellWorkbenchTags.t(locale),
            ui::snap_id!("desktop.explorer.display.prop.system:tags"),
        ),
        (
            "system:createdBy",
            Key::SettingsWorkspacePropertyKindsCreatedBy.t(locale),
            ui::snap_id!("desktop.explorer.display.prop.system:createdBy"),
        ),
        (
            "system:updatedBy",
            Key::SettingsWorkspacePropertyKindsLastEditedBy.t(locale),
            ui::snap_id!("desktop.explorer.display.prop.system:updatedBy"),
        ),
        (
            "system:updatedAt",
            Key::ShellWorkbenchUpdated.t(locale),
            ui::snap_id!("desktop.explorer.display.prop.system:updatedAt"),
        ),
        (
            "system:createdAt",
            Key::ShellWorkbenchCreated.t(locale),
            ui::snap_id!("desktop.explorer.display.prop.system:createdAt"),
        ),
        (
            "system:edgelessTheme",
            Key::SettingsWorkspacePropertyKindsEdgelessTheme.t(locale),
            ui::snap_id!("desktop.explorer.display.prop.system:edgelessTheme"),
        ),
        (
            "system:pageWidth",
            Key::ShellWorkbenchPageWidth.t(locale),
            ui::snap_id!("desktop.explorer.display.prop.system:pageWidth"),
        ),
        (
            "system:template",
            Key::SettingsWorkspacePropertyKindsTemplate.t(locale),
            ui::snap_id!("desktop.explorer.display.prop.system:template"),
        ),
    ];
    // Matches JS 0.27.5 `DisplayProperties` second group (`!p.systemProperty`): built-in workspace
    // properties outside `SystemPropertyTypes` (`docPrimaryMode`, `journal`) followed by custom defs.
    let workspace_builtin_properties = [
        (
            "system:docPrimaryMode",
            Key::ShellWorkbenchDocMode.t(locale),
            ui::snap_id!("desktop.explorer.display.prop.system:docPrimaryMode"),
        ),
        (
            "system:journal",
            Key::ShellLabelsJournal.t(locale),
            ui::snap_id!("desktop.explorer.display.prop.system:journal"),
        ),
    ];
    // Reserve three handles for the view buttons when the toolbar takes them.
    // The rest of the menu keeps the same keyboard targets across the resize.
    const VIEW_STOP_COUNT: usize = 3;
    let first_stop = if view_picker { 0 } else { VIEW_STOP_COUNT };
    let stop_count = VIEW_STOP_COUNT
        + 3
        + system_properties.len()
        + workspace_builtin_properties.len()
        + custom_defs.len()
        + if view == ExplorerViewMode::List { 2 } else { 1 };
    let (stops, scroll_offset, scroll_max_cell, viewport_cell) = prepare_menu_stops(
        menu_entity,
        |m| &mut m.main,
        |m| &m.main,
        first_stop..stop_count,
        window,
        app,
    );

    let mut stop_cursor = 0usize;
    let mut next_stop = || -> StopSlot {
        let pair = stops[stop_cursor].clone();
        stop_cursor += 1;
        pair
    };

    let mut content = div().flex().flex_col().p(px(MENU_PADDING)).w_full();
    if view_picker {
        content = content
            .child(section_label(
                Key::ShellWorkbenchDisplayView.t(locale),
                palette,
            ))
            .child(div().px(px(4.0)).pb(px(4.0)).child(view_toggle(
                controls,
                4.0,
                palette,
                app,
                Some([next_stop(), next_stop(), next_stop()]),
            )))
            .child(menu_divider(palette));
    }
    let group_label = prefs
        .group_by
        .as_ref()
        .map_or_else(String::new, |g| match g {
            ExplorerGroupBy::CreatedAt => Key::ShellWorkbenchCreated.t(locale).to_owned(),
            ExplorerGroupBy::UpdatedAt => Key::ShellWorkbenchUpdated.t(locale).to_owned(),
            ExplorerGroupBy::CreatedBy => Key::SettingsWorkspacePropertyKindsCreatedBy
                .t(locale)
                .to_owned(),
            ExplorerGroupBy::UpdatedBy => Key::SettingsWorkspacePropertyKindsLastEditedBy
                .t(locale)
                .to_owned(),
            ExplorerGroupBy::Tags => Key::ShellWorkbenchTags.t(locale).to_owned(),
            ExplorerGroupBy::Favourites => {
                Key::ShellWorkbenchGroupByFavourites.t(locale).to_owned()
            }
            ExplorerGroupBy::DocPrimaryMode => Key::ShellWorkbenchDocMode.t(locale).to_owned(),
            ExplorerGroupBy::EdgelessTheme => Key::SettingsWorkspacePropertyKindsEdgelessTheme
                .t(locale)
                .to_owned(),
            ExplorerGroupBy::PageWidth => Key::ShellWorkbenchPageWidth.t(locale).to_owned(),
            ExplorerGroupBy::Template => Key::SettingsWorkspacePropertyKindsTemplate
                .t(locale)
                .to_owned(),
            ExplorerGroupBy::Journal => Key::ShellLabelsJournal.t(locale).to_owned(),
            ExplorerGroupBy::Property(_) => g.label(custom_defs),
        });
    let grouping_stop = next_stop();
    let grouping_focus = grouping_stop.0.clone();
    let grouping_open = active_submenu == Some(DisplaySubmenu::Grouping);
    content = content.child(submenu_trigger(
        (
            "desktop.explorer.display.grouping",
            ui::snap_id!("desktop.explorer.display.grouping"),
        ),
        Key::ShellWorkbenchGrouping.t(locale),
        (&group_label, None),
        DisplaySubmenu::Grouping,
        grouping_open,
        palette,
        grouping_stop,
        grouping_open.then(|| trigger_out.clone()),
        menu_entity,
    ));

    let order_label = match &prefs.order {
        ExplorerOrder::Updated => Key::ShellWorkbenchUpdated.t(locale).to_owned(),
        ExplorerOrder::Created => Key::ShellWorkbenchCreated.t(locale).to_owned(),
        ExplorerOrder::Title => Key::ShellWorkbenchTitle.t(locale).to_owned(),
        ExplorerOrder::Tags => Key::ShellWorkbenchTags.t(locale).to_owned(),
        ExplorerOrder::CreatedBy => Key::SettingsWorkspacePropertyKindsCreatedBy
            .t(locale)
            .to_owned(),
        ExplorerOrder::UpdatedBy => Key::SettingsWorkspacePropertyKindsLastEditedBy
            .t(locale)
            .to_owned(),
        ExplorerOrder::EdgelessTheme => Key::SettingsWorkspacePropertyKindsEdgelessTheme
            .t(locale)
            .to_owned(),
        ExplorerOrder::PageWidth => Key::ShellWorkbenchPageWidth.t(locale).to_owned(),
        ExplorerOrder::Template => Key::SettingsWorkspacePropertyKindsTemplate
            .t(locale)
            .to_owned(),
        ExplorerOrder::DocPrimaryMode => Key::ShellWorkbenchDocMode.t(locale).to_owned(),
        ExplorerOrder::Journal => Key::ShellLabelsJournal.t(locale).to_owned(),
        ExplorerOrder::Property(id) => custom_defs
            .iter()
            .find(|def| &def.id == id)
            .and_then(|def| def.name.as_deref())
            .filter(|name| !name.is_empty())
            .unwrap_or(Key::ShellWorkbenchProperty.t(locale))
            .to_owned(),
    };
    let ordering_stop = next_stop();
    let ordering_focus = ordering_stop.0.clone();
    let ordering_open = active_submenu == Some(DisplaySubmenu::Ordering);
    content = content.child(submenu_trigger(
        (
            "desktop.explorer.display.ordering",
            ui::snap_id!("desktop.explorer.display.ordering"),
        ),
        Key::ShellLabelsOrdering.t(locale),
        (&order_label, Some(order_direction_icon(prefs.ascending))),
        DisplaySubmenu::Ordering,
        ordering_open,
        palette,
        ordering_stop,
        ordering_open.then(|| trigger_out.clone()),
        menu_entity,
    ));

    content = content.child(menu_divider(palette)).child(section_label(
        Key::ShellWorkbenchDisplayProperties.t(locale),
        palette,
    ));
    let mut prop_wrap = div()
        .flex()
        .flex_wrap()
        .gap(px(4.0))
        .pt(px(4.0))
        .pb(px(8.0));
    for (index, (key, label, snapshot)) in system_properties.into_iter().enumerate() {
        let active = prefs.has_property(key);
        let controls = controls.clone();
        prop_wrap = prop_wrap.child(property_pill(
            (("explorer_display_prop", index).into(), snapshot),
            label.into(),
            active,
            (palette, theme),
            next_stop(),
            menu_entity,
            move |_, app| {
                controls.update_display_prefs(scope, app, move |p| p.toggle_property(key));
            },
        ));
    }
    content = content.child(prop_wrap);
    let mut workspace_wrap = div()
        .flex()
        .flex_wrap()
        .gap(px(4.0))
        .pt(px(4.0))
        .pb(px(8.0));
    for (index, (key, label, snapshot)) in workspace_builtin_properties.into_iter().enumerate() {
        let active = prefs.has_property(key);
        let controls = controls.clone();
        workspace_wrap = workspace_wrap.child(property_pill(
            (("explorer_display_ws_prop", index).into(), snapshot),
            label.into(),
            active,
            (palette, theme),
            next_stop(),
            menu_entity,
            move |_, app| {
                controls.update_display_prefs(scope, app, move |p| p.toggle_property(key));
            },
        ));
    }
    for def in custom_defs {
        let label = def
            .name
            .as_deref()
            .filter(|n| !n.is_empty())
            .map(SharedString::from)
            .unwrap_or_else(|| Key::ShellWorkbenchProperty.t(locale).into());
        let active = prefs.has_custom_property(&def.id);
        let id = SharedString::from(def.id.as_str());
        let controls = controls.clone();
        workspace_wrap = workspace_wrap.child(property_pill(
            (
                ("explorer_display_custom", ui::hash(&id)).into(),
                ui::snap_id!("desktop.explorer.display.prop.property:{id}"),
            ),
            label,
            active,
            (palette, theme),
            next_stop(),
            menu_entity,
            move |_, app| {
                controls.update_display_prefs(scope, app, |p| p.toggle_custom_property(&id));
            },
        ));
    }
    content = content.child(workspace_wrap);

    content = content.child(menu_divider(palette));
    let view_label = if view == ExplorerViewMode::List {
        Key::ShellLabelsListViewOptions.t(locale)
    } else {
        Key::ShellLabelsCardViewOptions.t(locale)
    };
    let mut view_wrap = div()
        .flex()
        .flex_wrap()
        .gap(px(4.0))
        .pt(px(4.0))
        .pb(px(8.0));
    if view == ExplorerViewMode::List {
        let controls = controls.clone();
        view_wrap = view_wrap.child(property_pill(
            (
                "explorer_display_icon".into(),
                ui::snap_id!("desktop.explorer.display.icon"),
            ),
            Key::ShellLabelsIcon.t(locale).into(),
            prefs.show_doc_icon,
            (palette, theme),
            next_stop(),
            menu_entity,
            move |_, app| {
                controls.update_display_prefs(scope, app, |p| p.show_doc_icon = !p.show_doc_icon);
            },
        ));
    }
    {
        let controls = controls.clone();
        view_wrap = view_wrap.child(property_pill(
            (
                "explorer_display_body".into(),
                ui::snap_id!("desktop.explorer.display.body"),
            ),
            Key::ShellWorkbenchBody.t(locale).into(),
            prefs.show_doc_preview,
            (palette, theme),
            next_stop(),
            menu_entity,
            move |_, app| {
                controls.update_display_prefs(scope, app, |p| {
                    p.show_doc_preview = !p.show_doc_preview;
                });
            },
        ));
    }
    content = content
        .child(section_label(view_label, palette))
        .child(view_wrap)
        .child(menu_divider(palette));
    let qa_stop = next_stop();
    let qa_focus = qa_stop.0.clone();
    let quick_open = active_submenu == Some(DisplaySubmenu::QuickActions);
    content = content.child(submenu_trigger(
        (
            "desktop.explorer.display.quick_actions",
            ui::snap_id!("desktop.explorer.display.quick_actions"),
        ),
        Key::ShellLabelsQuickActions.t(locale),
        ("", None),
        DisplaySubmenu::QuickActions,
        quick_open,
        palette,
        qa_stop,
        quick_open.then_some(trigger_out),
        menu_entity,
    ));

    let handles: Vec<FocusHandle> = stops
        .into_iter()
        .take(stop_cursor)
        .map(|(h, _)| h)
        .collect();
    let submenu = active_submenu.map(|kind| {
        let parent_focus = match kind {
            DisplaySubmenu::Grouping => grouping_focus.clone(),
            DisplaySubmenu::Ordering => ordering_focus.clone(),
            DisplaySubmenu::QuickActions => qa_focus.clone(),
        };
        render_submenu_panel(
            kind,
            &prefs,
            custom_defs,
            scope,
            controls,
            (palette, theme, writable, can_split),
            locale,
            menu_entity,
            parent_focus,
            window,
            app,
        )
    });
    let parent_menu = build_menu_panel(
        ("explorer-menu", ui::snap_id!("desktop.explorer.menu")),
        "desktop.explorer.display.scroll",
        menu_w,
        content,
        (scroll_offset, scroll_max_cell, viewport_cell),
        handles,
        (palette, theme),
        menu_entity,
        |m| &mut m.main,
        controls,
        move |kind| match kind {
            DisplaySubmenu::Grouping => grouping_focus.clone(),
            DisplaySubmenu::Ordering => ordering_focus.clone(),
            DisplaySubmenu::QuickActions => qa_focus.clone(),
        },
    );
    (parent_menu, submenu)
}

#[cfg(test)]
mod tests {
    use ui::{PlatformWindow as _, size};

    use super::*;
    use crate::{DesktopAppState, views_extra::docs_explorer::tests::ExplorerShell};

    fn open_narrow_display() -> ExplorerShell {
        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-11-28");
        state.open_doc_in_split("doc-arch");
        state.split.focus_pane(1);
        state.split.set_split_ratio(0.75);
        state.sidebar.open = false;
        state
            .store
            .set_workspace_frozen(Some(state.store.active_workspace().id.clone()));
        let shell = ExplorerShell::open(800, 900, state);
        shell.click("pane.1/desktop.explorer.nav.menu");
        shell.click("pane.1/desktop.explorer.menu.nav.display");
        assert!(shell.contains("pane.1/desktop.explorer.masonry"));
        shell
    }

    #[test]
    fn display_menu_keeps_keyboard_target_when_view_buttons_move_to_toolbar() {
        let shell = open_narrow_display();
        let focused = || shell.update(|_, window, cx| window.focused(cx));
        let order_row = "pane.1/desktop.explorer.display.order.title";

        for _ in 0..4 {
            shell.key("down");
        }
        let ordering = focused().expect("keyboard focus on Ordering");
        shell.key("enter");
        assert!(
            shell.contains(order_row),
            "Enter in the narrow menu opens Ordering"
        );
        shell.key("left");
        assert!(!shell.contains(order_row));
        assert_eq!(focused().as_ref(), Some(&ordering));

        shell.window.clone().resize(size(px(1920.0), px(900.0)));
        shell.window.request_frame();
        assert_eq!(focused().as_ref(), Some(&ordering));
        shell.key("enter");
        assert!(
            shell.contains(order_row),
            "Enter after widening opens Ordering"
        );
    }

    #[test]
    fn display_menu_focus_moves_from_view_button_to_grouping_after_resize() {
        let shell = open_narrow_display();
        let focused = || shell.update(|_, window, cx| window.focused(cx));
        let first_view = focused().expect("initial view button focus");
        shell.key("down");
        assert_ne!(focused().as_ref(), Some(&first_view));
        shell.key("up");
        assert_eq!(focused().as_ref(), Some(&first_view));

        shell.window.clone().resize(size(px(1920.0), px(900.0)));
        shell.window.request_frame();
        assert_ne!(focused().as_ref(), Some(&first_view));
        shell.key("enter");
        assert!(shell.contains("pane.1/desktop.explorer.display.group.createdAt"));
    }

    #[test]
    fn display_menu_and_submenus_use_0_27_5_metrics() {
        let seed = || DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-03");
        let shell = ExplorerShell::open(1280, 800, seed());
        shell.click("desktop.explorer.display");
        let menu = shell.bounds("desktop.explorer.menu");
        let grouping = shell.bounds("desktop.explorer.display.grouping");
        let ordering = shell.bounds("desktop.explorer.display.ordering");
        assert_eq!(menu.width, 296.0);
        assert_eq!((grouping.x - menu.x, grouping.y - menu.y), (8.0, 8.0));
        assert_eq!(grouping.height, 30.0);
        assert_eq!(ordering.height, 30.0);
        assert_eq!(ordering.y - grouping.bottom(), 0.0);

        shell.click("desktop.explorer.display.grouping");
        let sub = shell.bounds("desktop.explorer.submenu");
        let g1 = shell.bounds("desktop.explorer.display.group.tags");
        let g2 = shell.bounds("desktop.explorer.display.group.createdBy");
        assert_eq!((g1.x - sub.x, g1.y - sub.y), (8.0, 8.0));
        assert_eq!(g1.height, 30.0);
        assert_eq!(g2.y - g1.bottom(), 4.0);

        shell.click("desktop.explorer.display.ordering");
        let o1 = shell.bounds("desktop.explorer.display.order.title");
        let o2 = shell.bounds("desktop.explorer.display.order.tags");
        assert_eq!(o1.height, 30.0);
        assert_eq!(o2.y - o1.bottom(), 4.0);

        shell.click("desktop.explorer.display.quick_actions");
        let q1 = shell.bounds("desktop.explorer.display.qa.favorite");
        let q_trash = shell.bounds("desktop.explorer.display.qa.trash");
        let q_split = shell.bounds("desktop.explorer.display.qa.split");
        let q2 = shell.bounds("desktop.explorer.display.qa.tab");
        assert_eq!(
            (q1.height, q_trash.height, q_split.height, q2.height),
            (30.0, 30.0, 30.0, 30.0)
        );
        assert_eq!(q_trash.y - q1.bottom(), 4.0);
        assert_eq!(q_split.y - q_trash.bottom(), 4.0);
        assert_eq!(q2.y - q_split.bottom(), 4.0);

        // Short window: scroll Grouping submenu to its last item (`Remove group`) and click it.
        let short = ExplorerShell::open(640, 320, seed());
        short.click("desktop.explorer.display");
        short.click("desktop.explorer.display.grouping");
        let sub = short.bounds("desktop.explorer.submenu");
        short.scroll(
            ui::point(px(sub.x + sub.width / 2.0), px(sub.y + sub.height / 2.0)),
            -1200.0,
        );
        short.click("desktop.explorer.display.group.remove");
        let text = short.update(|_, window, _| {
            window.frame_snapshot().elements["desktop.explorer.display.grouping"]
                .text
                .clone()
        });
        assert_eq!(text.as_deref(), Some("Grouping\n"));
    }
}
