//! `Settings -> Workspace -> Properties`: the `0.27.5` workspace property manager.
//!
//! The page lists every workspace property (the built-in ones and the custom ones) in index
//! order as one compact row each. `Add property` opens the property type menu, and a row or its
//! `⋯` button opens the edit menu of that property (`property_row.rs`).

use std::{cell::Cell, rc::Rc};

use affine_i18n::Key;
use affine_store::workspace_db::DocCustomPropertyInfoRow;
use ui::{
    App, Div, Entity, FocusHandle, FontWeight, InteractiveElement, KeyDownEvent, MouseButton,
    ParentElement, SharedString, Stateful, StatefulInteractiveElement, Styled, Window, div, px,
};
use ui_i18n::Locale;
use ui_tokens::icons::{self, IconDef};

pub(super) use crate::motion::anchored_overlay::trigger_probe;

use super::{
    MODAL_ID, SettingsModal,
    controls::{FocusStop, FocusStops, focus_stop},
    property_row::{MenuEntry, menu_header, menu_item, menu_panel},
    text_input::SettingsTextInput,
};
use crate::{
    DesktopPalette,
    confirm_modal::{ConfirmFocus, OverlayScroll},
    doc_store::SYSTEM_PROPERTIES,
    locale_format::PROPERTY_KINDS,
    motion::anchored_overlay::{AnchoredOverlay, OverlayPlacement, TriggerBounds},
    widgets::menu_item::menu_divider,
    workbench::DesktopShellView,
};

const ADD_PROPERTY_ID: &str = "desktop.settings.properties.add";
const CREATE_MENU_ID: &str = "desktop.settings.properties.menu.create";

pub(super) fn can_write_properties(view: &DesktopShellView, workspace: &str) -> bool {
    !view.is_workspace_readonly() && view.state.store.active_workspace().id == workspace
}

/// The open menu of the page.
#[derive(Clone, PartialEq)]
pub(super) struct PropertyMenu {
    pub(super) workspace_id: String,
    pub(super) kind: PropertyMenuKind,
}

#[derive(Clone, PartialEq)]
pub(super) enum PropertyMenuKind {
    Create,
    Edit(String),
}

pub(super) struct DeleteProperty {
    pub(super) workspace_id: String,
    pub(super) id: String,
    pub(super) name: String,
    pub(super) opener: FocusHandle,
}

pub(super) struct PropertiesPageState {
    pub(super) menu: Option<PropertyMenu>,
    /// The menu item that the arrow keys marked.
    pub(super) highlight: Option<usize>,
    /// The control that opened the menu, focused again when the menu closes.
    pub(super) opener: Option<FocusHandle>,
    /// The name field of the edit menu and the name that it showed when the menu opened.
    pub(super) name_field: Option<(Entity<SettingsTextInput>, String)>,
    /// The property whose delete confirmation is open.
    pub(super) delete: Option<DeleteProperty>,
    pub(super) delete_focus: FocusHandle,
    pub(super) delete_buttons: ConfirmFocus,
    pub(super) delete_scroll: OverlayScroll,
    pub(super) delete_needs_focus: Cell<bool>,
}

impl PropertiesPageState {
    pub(super) fn keyed(window: &mut Window, app: &mut App) -> Entity<Self> {
        window.use_keyed_state("desktop.settings.properties.state", app, |_, cx| Self {
            menu: None,
            highlight: None,
            opener: None,
            name_field: None,
            delete: None,
            delete_focus: cx.focus_handle(),
            delete_buttons: ConfirmFocus::new(cx),
            delete_scroll: OverlayScroll::default(),
            delete_needs_focus: Cell::new(false),
        })
    }

    pub(super) fn discard_stale(&mut self, workspace_id: Option<&str>) -> bool {
        let stale_menu = self
            .menu
            .as_ref()
            .is_some_and(|menu| Some(menu.workspace_id.as_str()) != workspace_id);
        let stale_delete = self
            .delete
            .as_ref()
            .is_some_and(|target| Some(target.workspace_id.as_str()) != workspace_id);
        if stale_menu {
            self.menu = None;
            self.highlight = None;
            self.opener = None;
            self.name_field = None;
        }
        if stale_delete {
            self.delete = None;
            self.delete_needs_focus.set(false);
        }
        stale_menu || stale_delete
    }
}

/// One workspace property as the manager lists it.
#[derive(Clone)]
pub(super) struct PropertyEntry {
    pub(super) id: String,
    pub(super) kind: String,
    pub(super) name: Option<String>,
    pub(super) icon: Option<String>,
    pub(super) show: Option<String>,
    /// The workspace table holds a row for the property. A built-in property without a row
    /// shows its default visibility.
    pub(super) stored: bool,
}

impl PropertyEntry {
    pub(super) fn display_name(&self, locale: Locale) -> String {
        self.name
            .as_deref()
            .filter(|name| !name.is_empty())
            .or_else(|| crate::locale_format::property_kind_name(locale, &self.kind))
            .unwrap_or(Key::SettingsWorkspaceUnnamed.t(locale))
            .to_owned()
    }

    /// The icon that `0.27.5` `WorkspacePropertyIcon` shows: the chosen icon, else the icon of
    /// the type, else the text icon.
    pub(super) fn glyph(&self) -> IconDef {
        let chosen = self.icon.as_deref().and_then(|name| {
            let mut chars = name.chars();
            let first = chars.next()?;
            let name = format!("{}{}Icon", first.to_uppercase(), chars.as_str());
            icons::icon_by_name(&name).copied()
        });
        chosen.unwrap_or_else(|| kind_icon(&self.kind))
    }
}

/// The icon of property type `kind` in the `0.27.5` `WorkspacePropertyTypes` table.
pub(super) fn kind_icon(kind: &str) -> IconDef {
    match kind {
        "tags" => icons::TAG,
        "number" => icons::NUMBER,
        "checkbox" => icons::CHECKBOX_CHECKED_LINEAR,
        "date" | "updatedAt" => icons::DATE_TIME,
        "createdBy" | "updatedBy" => icons::MEMBER,
        "createdAt" => icons::HISTORY,
        "docPrimaryMode" => icons::FILE,
        "journal" => icons::TODAY,
        "edgelessTheme" => icons::EDGELESS,
        "pageWidth" => icons::PAGE_WIDTH,
        "template" => icons::TEMPLATE,
        "text" => icons::TEXT,
        _ => icons::PROPERTY,
    }
}

/// The live workspace properties in index order: the stored rows that are not deleted, and the
/// built-in properties without a row.
pub(super) fn property_entries(definitions: &[DocCustomPropertyInfoRow]) -> Vec<PropertyEntry> {
    let mut entries: Vec<(String, PropertyEntry)> = definitions
        .iter()
        .filter(|row| row.is_deleted != Some(true))
        .map(|row| {
            (
                row.index.clone().unwrap_or_default(),
                PropertyEntry {
                    id: row.id.clone(),
                    kind: row.property_type.clone(),
                    name: row.name.clone(),
                    icon: row.icon.clone(),
                    show: row.show.clone(),
                    stored: true,
                },
            )
        })
        .collect();
    for (id, index, show) in SYSTEM_PROPERTIES {
        if definitions.iter().all(|row| row.id != id) {
            entries.push((
                index.to_owned(),
                PropertyEntry {
                    id: id.to_owned(),
                    kind: id.to_owned(),
                    name: None,
                    icon: None,
                    show: Some(show.to_owned()),
                    stored: false,
                },
            ));
        }
    }
    affine_client::sort_slice_by(&mut entries, |a, b| a.0.cmp(&b.0));
    entries.into_iter().map(|(_, entry)| entry).collect()
}

/// Closes the open menu, saves a changed name of the edit menu, and focuses its opener again.
pub(super) fn close_menu(
    page: &Entity<PropertiesPageState>,
    shell: &ui::WeakEntity<DesktopShellView>,
    window: &mut Window,
    app: &mut App,
) {
    if let Some(opener) = commit_and_close_menu(page, shell, app) {
        window.focus(&opener, app);
    }
}

fn commit_and_close_menu(
    page: &Entity<PropertiesPageState>,
    shell: &ui::WeakEntity<DesktopShellView>,
    app: &mut App,
) -> Option<FocusHandle> {
    let (menu, field, opener) = page.update(app, |state, cx| {
        cx.notify();
        state.highlight = None;
        (
            state.menu.take(),
            state.name_field.take(),
            state.opener.take(),
        )
    });
    if let (
        Some(PropertyMenu {
            workspace_id,
            kind: PropertyMenuKind::Edit(id),
        }),
        Some((field, shown)),
    ) = (menu, field)
    {
        let name = field.read(app).text().trim().to_owned();
        if !name.is_empty() && name != shown {
            let _ = shell.update(app, |view, cx| {
                if can_write_properties(view, &workspace_id)
                    && view.state.store.edit_workspace_custom_property(
                        &id,
                        Some(&name),
                        None,
                        false,
                    )
                {
                    view.flush_persistence();
                    cx.notify();
                }
            });
        }
    }
    opener
}

pub(super) fn cancel_menu(
    page: &Entity<PropertiesPageState>,
    shell: &ui::WeakEntity<DesktopShellView>,
    window: &mut Window,
    app: &mut App,
) {
    page.update(app, |state, _| state.name_field = None);
    close_menu(page, shell, window, app);
}

/// Opens `menu` from the control with `opener`, or closes it when it is open.
pub(super) fn toggle_menu(
    page: &Entity<PropertiesPageState>,
    shell: &ui::WeakEntity<DesktopShellView>,
    menu: PropertyMenu,
    opener: FocusHandle,
    keyboard: bool,
    entries: &[MenuEntry],
    window: &mut Window,
    app: &mut App,
) {
    if shell
        .upgrade()
        .is_none_or(|view| view.read(app).state.store.active_workspace().id != menu.workspace_id)
    {
        return;
    }
    if page.read(app).menu.as_ref() == Some(&menu) {
        close_menu(page, shell, window, app);
        return;
    }
    if page.read(app).menu.is_some() {
        close_menu(page, shell, window, app);
    }
    window.focus(&opener, app);
    let highlight = keyboard
        .then(|| entries.iter().position(|entry| entry.enabled))
        .flatten();
    page.update(app, |state, cx| {
        state.menu = Some(menu);
        state.highlight = highlight;
        state.opener = Some(opener);
        cx.notify();
    });
}

/// Handles a key on the trigger of `menu`: `Enter`, `Space`, or `ArrowDown` opens it, and in the
/// open menu the arrow keys mark an enabled item, `Enter` or `Space` runs it, and `Escape` closes
/// it. Returns `true` when the key was used.
pub(super) fn menu_key(
    page: &Entity<PropertiesPageState>,
    shell: &ui::WeakEntity<DesktopShellView>,
    menu: &PropertyMenu,
    opener: &FocusStop,
    entries: &[MenuEntry],
    event: &KeyDownEvent,
    window: &mut Window,
    app: &mut App,
) -> bool {
    if event.keystroke.modifiers.modified() {
        return false;
    }
    let key = event.keystroke.key.as_str();
    let (open, highlight) = {
        let state = page.read(app);
        (state.menu.as_ref() == Some(menu), state.highlight)
    };
    if !open {
        if !matches!(key, "enter" | "space" | "down") {
            return false;
        }
        opener.reveal(window);
        toggle_menu(
            page,
            shell,
            menu.clone(),
            opener.handle.clone(),
            true,
            entries,
            window,
            app,
        );
        return true;
    }
    let enabled: Vec<usize> = (0..entries.len())
        .filter(|&index| entries[index].enabled)
        .collect();
    let position = highlight.and_then(|index| enabled.iter().position(|&i| i == index));
    let next = match key {
        "down" => position.map_or(0, |at| (at + 1).min(enabled.len().saturating_sub(1))),
        "up" => position.map_or(0, |at| at.saturating_sub(1)),
        "home" => 0,
        "end" => enabled.len().saturating_sub(1),
        "enter" | "space" => {
            if let Some(entry) = highlight.and_then(|index| entries.get(index))
                && entry.enabled
            {
                run_entry(entry, page, shell, window, app);
            }
            return true;
        }
        _ => return false,
    };
    let next = enabled.get(next).copied();
    page.update(app, |state, cx| {
        state.highlight = next;
        cx.notify();
    });
    true
}

/// Runs a menu item and closes the menu unless the item keeps it open.
pub(super) fn run_entry(
    entry: &MenuEntry,
    page: &Entity<PropertiesPageState>,
    shell: &ui::WeakEntity<DesktopShellView>,
    window: &mut Window,
    app: &mut App,
) {
    if !entry.keep_open {
        close_menu(page, shell, window, app);
    }
    (entry.action)(window, app);
}

impl SettingsModal {
    pub(super) fn workspace_properties_sections(
        &self,
        stops: &mut FocusStops,
        window: &mut Window,
        app: &mut App,
    ) -> Vec<Div> {
        let palette = self.palette;
        let state = self.shell.read(app).state();
        let locale = state.locale();
        let mode = state.theme;
        let workspace_id = state.store.active_workspace().id.clone();
        let page = PropertiesPageState::keyed(window, app);
        let (readonly, definitions) = self.shell.update(app, |view, _| {
            (
                view.is_workspace_readonly(),
                view.state.store.workspace_property_definitions(),
            )
        });
        let entries = property_entries(&definitions);
        let open = page.read(app).menu.clone();
        if let Some(PropertyMenu {
            kind: PropertyMenuKind::Edit(id),
            ..
        }) = &open
            && !entries.iter().any(|entry| &entry.id == id)
        {
            let shell = self.shell.downgrade();
            close_menu(&page, &shell, window, app);
        }

        let add = self.render_add_property(
            &page,
            &workspace_id,
            &entries,
            readonly,
            locale,
            palette,
            mode,
            stops,
            window,
            app,
        );
        let mut list = div().flex().flex_col();
        for entry in &entries {
            list = list.child(self.render_property_row(
                entry,
                &page,
                &workspace_id,
                readonly,
                locale,
                palette,
                mode,
                stops,
                window,
                app,
            ));
        }
        let mut sections = vec![
            div()
                .flex()
                .flex_col()
                .w_full()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .py(px(6.0))
                        .mb(px(16.0))
                        .child(add),
                )
                .child(list),
        ];
        sections
            .extend(self.render_delete_property_confirm(&page, locale, palette, mode, window, app));
        sections
    }

    pub(super) fn property_menu_overlay(
        &self,
        trigger: TriggerBounds,
        placement: OverlayPlacement,
        panel: Stateful<Div>,
        page: &Entity<PropertiesPageState>,
        menu: PropertyMenu,
    ) -> AnchoredOverlay {
        let shell = self.shell.downgrade();
        let (dismiss_page, dismiss_shell) = (page.clone(), shell.clone());
        let (escape_page, escape_shell) = (page.clone(), shell.clone());
        let page = page.clone();
        let fallback_focus = self.focus.clone();
        AnchoredOverlay::for_trigger(trigger, placement, panel)
            .priority(10)
            .dismiss_layer("settings-property-menu-layer", move |window, app| {
                cancel_menu(&escape_page, &escape_shell, window, app);
            })
            .on_dismiss(move |window, app| {
                close_menu(&dismiss_page, &dismiss_shell, window, app);
            })
            .on_missing_trigger(move |window, app| {
                let (page, shell, menu, fallback_focus) = (
                    page.clone(),
                    shell.clone(),
                    menu.clone(),
                    fallback_focus.clone(),
                );
                window.defer(app, move |window, app| {
                    if page.read(app).menu.as_ref() == Some(&menu) {
                        commit_and_close_menu(&page, &shell, app);
                        window.focus(&fallback_focus, app);
                    }
                });
            })
    }

    #[allow(clippy::too_many_arguments)]
    fn render_add_property(
        &self,
        page: &Entity<PropertiesPageState>,
        workspace_id: &str,
        entries: &[PropertyEntry],
        readonly: bool,
        locale: Locale,
        palette: DesktopPalette,
        mode: ui_tokens::ThemeMode,
        stops: &mut FocusStops,
        window: &mut Window,
        app: &mut App,
    ) -> Div {
        let tokens = crate::theme_tokens_for(mode);
        let fill = crate::theme_color(tokens, "--affine-v2-button-primary", tokens.text_primary);
        let ink = crate::theme_color(
            tokens,
            "--affine-v2-button-pureWhiteText",
            tokens.text_primary,
        );
        let edge = crate::theme_color(
            tokens,
            "--affine-v2-layer-insideBorder-blackBorder",
            tokens.border,
        );
        let button = div()
            .id(ADD_PROPERTY_ID)
            .snapshot(
                ui::snap_id!("{ADD_PROPERTY_ID}"),
                Some(ui::snap_id!("{MODAL_ID}")),
            )
            .snapshot_text(Key::SettingsWorkspaceAddProperty.t(locale))
            .relative()
            .h(px(28.0))
            .px(px(12.0))
            .flex()
            .items_center()
            .rounded(px(8.0))
            .border_1()
            .border_color(edge)
            .bg(fill)
            .text_size(px(12.0))
            .line_height(px(20.0))
            .font_weight(FontWeight::MEDIUM)
            .text_color(ink)
            .child(Key::SettingsWorkspaceAddProperty.t(locale));
        if readonly {
            return div().child(button.opacity(0.5).cursor(ui::CursorStyle::Arrow));
        }
        let shell = self.shell.downgrade();
        let menu_entries = Rc::new(create_entries(entries, locale, &shell, workspace_id));
        let menu = PropertyMenu {
            workspace_id: workspace_id.to_owned(),
            kind: PropertyMenuKind::Create,
        };
        let stop = focus_stop(ADD_PROPERTY_ID, stops, window, app);
        let focused = stop.handle.is_focused(window);
        let keyboard = window.last_input_was_keyboard();
        let is_open = page.read(app).menu.as_ref() == Some(&menu);
        let (click_page, click_shell, click_stop, click_entries, click_menu) = (
            page.clone(),
            shell.clone(),
            stop.clone(),
            menu_entries.clone(),
            menu.clone(),
        );
        let (key_page, key_shell, key_stop, key_entries, key_menu) = (
            page.clone(),
            shell.clone(),
            stop.clone(),
            menu_entries.clone(),
            menu.clone(),
        );
        let mut button = button
            .snapshot_focused(focused)
            .track_focus(&stop.handle)
            .border_color(if focused && keyboard {
                palette.text_primary
            } else {
                edge
            })
            .cursor_pointer()
            .hover(move |s| s.bg(fill.opacity(0.88)))
            .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
            .on_click(move |_, window, app| {
                toggle_menu(
                    &click_page,
                    &click_shell,
                    click_menu.clone(),
                    click_stop.handle.clone(),
                    false,
                    &click_entries,
                    window,
                    app,
                );
            })
            .on_key_down(move |event, window, app| {
                if menu_key(
                    &key_page,
                    &key_shell,
                    &key_menu,
                    &key_stop,
                    &key_entries,
                    event,
                    window,
                    app,
                ) {
                    window.prevent_default();
                    app.stop_propagation();
                }
            })
            .child(stop.probe());
        let mut wrapper = div().relative();
        if is_open {
            let trigger = Rc::new(Cell::new(None));
            button = button.child(trigger_probe(trigger.clone()));
            let highlight = page.read(app).highlight;
            let mut panel = menu_panel(CREATE_MENU_ID, mode, palette)
                .child(menu_header(
                    Key::SettingsWorkspacePropertyType.t(locale),
                    palette,
                ))
                .child(menu_divider(palette));
            for (index, entry) in menu_entries.iter().enumerate() {
                panel = panel.child(menu_item(
                    entry,
                    highlight == Some(index),
                    page,
                    &shell,
                    palette,
                ));
            }
            wrapper = wrapper.child(self.property_menu_overlay(
                trigger,
                OverlayPlacement::Start,
                panel,
                page,
                menu,
            ));
        }
        wrapper.child(button)
    }
}

/// The items of the `Add property` menu: every property type, in the `0.27.5` order.
fn create_entries(
    entries: &[PropertyEntry],
    locale: Locale,
    shell: &ui::WeakEntity<DesktopShellView>,
    workspace_id: &str,
) -> Vec<MenuEntry> {
    PROPERTY_KINDS
        .iter()
        .filter(|(kind, _)| affine_client::WorkspaceSession::can_create_workspace_property(kind))
        .map(|&(kind, key)| {
            let name = key.t(locale);
            let added = affine_client::WorkspaceSession::workspace_property_unique_id(kind)
                .is_some_and(|id| entries.iter().any(|entry| entry.id == id));
            let shell = shell.clone();
            let workspace_id = workspace_id.to_owned();
            MenuEntry {
                id: SharedString::new_static(kind),
                snap: ui::snap_id!("desktop.settings.properties.create.{kind}"),
                icon: Some(kind_icon(kind)),
                label: name.into(),
                suffix: added.then_some(Key::SettingsWorkspaceAdded.t(locale)),
                selected: false,
                danger: false,
                enabled: !added,
                keep_open: false,
                action: Rc::new(move |_, app| {
                    let _ = shell.update(app, |view, cx| {
                        if can_write_properties(view, &workspace_id)
                            && view
                                .state
                                .store
                                .create_workspace_property_before(name, kind)
                                .is_some()
                        {
                            view.flush_persistence();
                            cx.notify();
                        }
                    });
                }),
            }
        })
        .collect()
}

impl DesktopShellView {
    pub(crate) fn workspace_property_name(locale: Locale, kind: &str) -> Option<&'static str> {
        crate::locale_format::property_kind_name(locale, kind)
    }

    pub(crate) fn workspace_property_icon(kind: &str) -> IconDef {
        kind_icon(kind)
    }
}

impl DesktopShellView {
    pub(crate) fn edgeless_theme_options(locale: Locale) -> [(&'static str, &'static str); 3] {
        [
            ("system", Key::SettingsGeneralThemeSystem.t(locale)),
            ("light", Key::SettingsGeneralThemeLight.t(locale)),
            ("dark", Key::SettingsGeneralThemeDark.t(locale)),
        ]
    }
}
