//! The pane header of the document lists (`AllDocsHeader`), and the breadcrumbs of a collection
//! and a tag.

use affine_i18n::Key;
use ui::{
    AnyElement, App, AppContext as _, Context, Div, FontWeight, InteractiveElement, IntoElement,
    ParentElement, RenderOnce, Stateful, StatefulInteractiveElement, Styled, Window, div,
    prelude::FluentBuilder as _, px, svg,
};
use ui_i18n::Locale;
use ui_tokens::{FONT_SANS, ThemeMode, icons, icons::ARROW_DOWN_SMALL};

use super::{
    Controls, Destination, Menu, PaneLocation, display_sections::view_toggle, text_field::TextField,
};
use crate::{
    COLLECTION_ICON_SVG, DOC_ICON_SVG, DesktopFlexExt, DesktopPalette, PLUS_ICON_SVG, TAG_ICON_SVG,
    doc_store::DesktopDocStore,
    split_view::DesktopRoute,
    views_extra::{button, resolve_tag_color},
    workbench::DesktopShellView,
};

/// How much the header controls shrink in a narrow pane.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Density {
    /// The sizes of the web header.
    Full,
    /// Smaller navigation, and a plus icon in place of the `New doc` label.
    Compact,
    /// `Display` is an icon too, and `New doc` keeps only its menu.
    Tight,
    /// Navigation uses a menu and `Display` holds the view buttons.
    Narrow,
}

impl Density {
    fn for_width(width: f32) -> Self {
        match width {
            width if width >= 520.0 => Self::Full,
            width if width >= 400.0 => Self::Compact,
            width if width >= 230.0 => Self::Tight,
            _ => Self::Narrow,
        }
    }
}

impl DesktopShellView {
    /// The navigation and the actions of the document list in pane `pane_idx`, inside the pane
    /// header `frame` and before its `trailing` controls.
    pub(crate) fn docs_explorer_header(
        frame: Stateful<Div>,
        trailing: Vec<AnyElement>,
        pane_idx: usize,
        (density_width, inline_width): (f32, f32),
        palette: DesktopPalette,
        cx: &mut Context<Self>,
    ) -> (AnyElement, bool) {
        let density = Density::for_width(density_width);
        let header =
            ui::ViewElement::new(super::DocsExplorerPart::Header(DocsExplorerTopbarHeader {
                frame,
                trailing,
                pane_idx,
                density,
                inline_width,
                palette,
                shell: cx.entity(),
            }))
            .into_any_element();
        (header, density == Density::Narrow)
    }
}

/// Holds the identified `frame`, not the other way around: see [`Controls::keyed`].
pub(super) struct DocsExplorerTopbarHeader {
    frame: Stateful<Div>,
    trailing: Vec<AnyElement>,
    pane_idx: usize,
    density: Density,
    inline_width: f32,
    palette: DesktopPalette,
    shell: ui::Entity<DesktopShellView>,
}

impl RenderOnce for DocsExplorerTopbarHeader {
    fn render(self, window: &mut Window, app: &mut App) -> impl IntoElement {
        let Some(location) = PaneLocation::read(self.shell.read(app), self.pane_idx) else {
            return self.frame.children(self.trailing);
        };
        let (density, palette) = (self.density, self.palette);
        let controls = Controls::keyed(self.shell, location, window, app);
        let destination = controls.destination(app);
        let all_docs = controls.location.route == DesktopRoute::AllDocs;
        let placeholder = collection_is_unconfigured(
            &controls.location.route,
            &controls.shell.read(app).state.store,
        );
        let show_view_toggle = !matches!(controls.location.route, DesktopRoute::Tag(_));
        let writable = !controls.shell.read(app).is_workspace_readonly();
        let has_actions = !placeholder && (!all_docs || destination == Destination::Docs);
        let narrow = density == Density::Narrow;
        // Navigation takes 38 px. Display adds 28 px and a 4 px gap. New doc adds
        // 30 px including its border, and a 4 px gap.
        let display = has_actions && (!narrow || self.inline_width >= 70.0);
        let can_create = has_actions && all_docs && (!narrow || writable);
        let create = can_create && (!narrow || self.inline_width >= 104.0);
        let actions = (display || create).then(|| {
            div()
                .flex()
                .flex_shrink(0.0)
                .items_center()
                .gap(px(match density {
                    Density::Full => 16.0,
                    Density::Compact => 8.0,
                    Density::Tight | Density::Narrow => 4.0,
                }))
                .when(show_view_toggle && !narrow, |actions| {
                    let gap = if density == Density::Full { 8.0 } else { 4.0 };
                    actions.child(view_toggle(&controls, gap, palette, app, None))
                })
                .when(display, |actions| {
                    actions.child(display_button(&controls, density, palette, app))
                })
                .when(create, |actions| {
                    actions.child(new_doc_button(&controls, density, palette, writable, app))
                })
        });
        let nav_menu = Menu::Navigation {
            display: has_actions && !display,
            create: can_create && !create,
        };
        self.frame
            .font_family(FONT_SANS)
            .on_key_down(controls.escape_key())
            .child(if placeholder {
                placeholder_breadcrumb(&controls, palette, app)
            } else {
                navigation(
                    &controls,
                    destination,
                    (density, self.inline_width),
                    nav_menu,
                    palette,
                    app,
                )
            })
            .children(actions)
            .children(
                (all_docs
                    && destination == Destination::Collections
                    && (!narrow || self.inline_width >= 70.0)
                    && controls.state.read(app).navigation_list.show_header_create
                    && !controls.shell.read(app).state.store.collections.is_empty())
                .then(|| {
                    super::overview::header_create(&controls, palette, writable)
                        .when(writable, |button| button.block_mouse_except_scroll())
                        .into_any_element()
                }),
            )
            .children(self.trailing)
    }
}

pub(super) fn collection_is_unconfigured(route: &DesktopRoute, store: &DesktopDocStore) -> bool {
    let DesktopRoute::Collection(id) = route else {
        return false;
    };
    store.collections.iter().find(|row| row.id == *id).is_some_and(|row| {
        row.rules.iter().all(|rule| matches!(rule, affine_client::domain::CollectionRule::IncludeDocIds(ids) if ids.is_empty()))
    })
}

fn placeholder_breadcrumb(controls: &Controls, palette: DesktopPalette, app: &App) -> Div {
    let shell = controls.shell.read(app);
    let locale = shell.state.locale();
    let title = shell.state.route_title(&controls.location.route);
    div()
        .flex()
        .flex_1()
        .min_w_0()
        .items_center()
        .gap(px(8.))
        .text_size(px(14.))
        .text_color(palette.text_secondary)
        .child(
            div()
                .id("desktop.explorer.breadcrumb.collections")
                .snapshot(
                    ui::snap_id!("desktop.explorer.breadcrumb.collections"),
                    Some(ui::snap_id!("desktop.workbench")),
                )
                .flex()
                .min_h(px(24.))
                .items_center()
                .gap(px(4.))
                .tab_stop(true)
                .block_mouse_except_scroll()
                .cursor_pointer()
                .child(
                    svg()
                        .data(icons::VIEW_LAYERS.svg.as_bytes())
                        .size(px(14.))
                        .text_color(palette.text_secondary),
                )
                .child(Key::ShellWorkbenchCollections.t(locale))
                .on_click(controls.navigate(DesktopRoute::AllDocs, Some(Destination::Collections))),
        )
        .child("/")
        .child(
            div()
                .snapshot(
                    ui::snap_id!("desktop.explorer.heading"),
                    Some(ui::snap_id!("desktop.workbench")),
                )
                .snapshot_text(title.clone())
                .min_w_0()
                .truncate()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(palette.text_primary)
                .child(title),
        )
}

/// `ExplorerNavigation`: the document, collection, and tag overviews.
fn navigation(
    controls: &Controls,
    destination: Destination,
    (density, width): (Density, f32),
    menu: Menu,
    palette: DesktopPalette,
    app: &App,
) -> Div {
    let locale = controls.shell.read(app).state.locale();
    let (size, gap, inset) = match density {
        Density::Full => (18.0, 12.0, 8.0),
        Density::Compact => (14.0, 8.0, 0.0),
        Density::Tight | Density::Narrow => (13.0, 4.0, 0.0),
    };
    if density == Density::Narrow {
        let (icon, label) = match destination {
            Destination::Docs => (DOC_ICON_SVG, Key::ShellWorkbenchDocsHeader),
            Destination::Collections => (COLLECTION_ICON_SVG, Key::ShellWorkbenchCollections),
            Destination::Tags => (TAG_ICON_SVG, Key::ShellWorkbenchTags),
        };
        let trigger = div()
            .id("desktop.explorer.nav.menu")
            .snapshot(
                ui::snap_id!("desktop.explorer.nav.menu"),
                Some(ui::snap_id!("desktop.workbench")),
            )
            .snapshot_text(label.t(locale))
            .tab_stop(true)
            .block_mouse_except_scroll()
            .h(px(28.0))
            .min_w(px(24.0))
            .px(px(4.0))
            .flex()
            .flex_shrink(0.0)
            .items_center()
            .gap(px(2.0))
            .rounded(px(4.0))
            .cursor_pointer()
            .hover(move |style| style.bg(palette.hover_overlay))
            .child(
                svg()
                    .data(icon)
                    .size(px(16.0))
                    .text_color(palette.text_primary),
            )
            .when(width >= 38.0, |trigger| {
                trigger.child(
                    svg()
                        .data(ARROW_DOWN_SMALL.svg.as_bytes())
                        .size(px(12.0))
                        .text_color(palette.text_secondary),
                )
            });
        return div()
            .flex()
            .items_center()
            .min_w_0()
            .flex_1()
            .child(controls.popup_button(trigger, menu, app));
    }
    div()
        .flex()
        .flex_1()
        .min_w_0()
        .items_center()
        .gap(px(gap))
        .pl(px(inset))
        .text_size(px(size))
        .line_height(px(26.0))
        .font_weight(FontWeight::SEMIBOLD)
        .children(
            [
                (
                    "desktop.explorer.nav.docs",
                    ui::snap_id!("desktop.explorer.nav.docs"),
                    Key::ShellWorkbenchDocsHeader.t(locale),
                    Destination::Docs,
                ),
                (
                    "desktop.explorer.nav.collections",
                    ui::snap_id!("desktop.explorer.nav.collections"),
                    Key::ShellWorkbenchCollections.t(locale),
                    Destination::Collections,
                ),
                (
                    "desktop.explorer.nav.tags",
                    ui::snap_id!("desktop.explorer.nav.tags"),
                    Key::ShellWorkbenchTags.t(locale),
                    Destination::Tags,
                ),
            ]
            .map(|(id, snapshot, label, target)| {
                div()
                    .id(id)
                    .snapshot(snapshot, Some(ui::snap_id!("desktop.workbench")))
                    .snapshot_text(label)
                    .tab_stop(true)
                    .block_mouse_except_scroll()
                    .min_w(px(24.0))
                    .truncate()
                    .cursor_pointer()
                    .text_color(if destination == target {
                        palette.text_primary
                    } else {
                        palette.text_secondary
                    })
                    .hover(move |style| style.text_color(palette.text_primary))
                    .child(label)
                    .on_click(controls.navigate(DesktopRoute::AllDocs, Some(target)))
            }),
        )
}

/// `ExplorerDisplayMenuButton`, a small secondary web `Button`.
fn display_button(
    controls: &Controls,
    density: Density,
    palette: DesktopPalette,
    app: &App,
) -> Stateful<Div> {
    let id = "desktop.explorer.display";
    let language = &controls.shell.read(app).state.display_language;
    let label = Key::ShellLabelsDisplay.t(Locale::parse(language));
    let button = div()
        .id(id)
        .snapshot(
            ui::snap_id!("desktop.explorer.display"),
            Some(ui::snap_id!("desktop.workbench")),
        )
        .snapshot_text(label)
        .tab_stop(true)
        .block_mouse_except_scroll()
        .flex()
        .flex_shrink(0.0)
        .items_center()
        .justify_center()
        .h(px(28.0))
        .rounded(px(8.0))
        .border_1()
        .border_color(palette.border)
        .bg(palette.bg_elevated)
        .text_size(px(12.0))
        .line_height(px(20.0))
        .font_weight(FontWeight::MEDIUM)
        .cursor_pointer()
        .hover(move |style| style.bg(palette.hover_color));
    let button = match density {
        Density::Full => button.px(px(12.0)).child(label),
        Density::Compact => button.px(px(8.0)).child(label),
        Density::Tight | Density::Narrow => button.w(px(28.0)).child(
            svg()
                .data(icons::SETTINGS.svg.as_bytes())
                .size(px(16.0))
                .text_color(palette.text_secondary),
        ),
    };
    controls.popup_button(button, Menu::Display, app)
}

/// `PageListNewPageButton`, a small `DropdownButton`: the label creates a document of the
/// default mode, and the arrow opens the `CreateNewPagePopup` cards.
fn new_doc_button(
    controls: &Controls,
    density: Density,
    palette: DesktopPalette,
    writable: bool,
    app: &App,
) -> Div {
    let segment = |id: &'static str, snapshot: ui::SnapshotId| {
        div()
            .id(id)
            .snapshot(snapshot, Some(ui::snap_id!("desktop.workbench")))
            .h_full()
            .min_w(px(24.0))
            .flex()
            .items_center()
            .when(writable, |segment| {
                segment.block_mouse_except_scroll().cursor_pointer()
            })
    };
    let shell = &controls.shell.read(app).state;
    let locale = shell.locale();
    let tokens = crate::theme_tokens_for(shell.theme);
    let token = |name: &str| crate::theme_color(tokens, name, tokens.background_primary);
    let label_text = if matches!(controls.location.route, DesktopRoute::Collection(_)) {
        Key::ShellWorkbenchCollectionNewPage.t(locale)
    } else {
        Key::ShellWorkbenchNewDoc.t(locale)
    };
    let icon = |data: &'static [u8]| {
        svg()
            .data(data)
            .size(px(16.0))
            .text_color(palette.text_primary)
    };
    let label = segment(
        "desktop.explorer.new_doc",
        ui::snap_id!("desktop.explorer.new_doc"),
    )
    .pl(px(if density == Density::Full { 10.0 } else { 6.0 }))
    .pr(px(4.0))
    .text_size(px(12.0))
    .font_weight(FontWeight::MEDIUM)
    .snapshot_text(label_text)
    .map(|label| match density {
        Density::Full => label.child(label_text),
        _ => label.child(icon(PLUS_ICON_SVG)),
    })
    .when(writable, |label| label.on_click(controls.new_doc(None)));
    let arrow_hover = palette.hover_color;
    let arrow = segment(
        "desktop.explorer.new_doc.menu",
        ui::snap_id!("desktop.explorer.new_doc.menu"),
    )
    .pl(px(if density <= Density::Compact {
        4.0
    } else {
        6.0
    }))
    .pr(px(if density <= Density::Compact {
        10.0
    } else {
        6.0
    }))
    .justify_center()
    .child(
        div()
            .rounded(px(4.0))
            .when(writable, |icon| icon.hover(move |s| s.bg(arrow_hover)))
            .child(icon(if density <= Density::Compact {
                ARROW_DOWN_SMALL.svg.as_bytes()
            } else {
                PLUS_ICON_SVG
            })),
    )
    .when(writable, |arrow| {
        controls.popup_button(arrow, Menu::NewDoc, app)
    });
    let hover = token("--affine-hover-color-filled");
    div()
        .flex()
        .flex_shrink(0.0)
        .items_center()
        .h(px(28.0))
        .rounded(px(8.0))
        .overflow_hidden()
        .border_1()
        .border_color(palette.border)
        .bg(token("--affine-v2-button-secondary"))
        .text_color(palette.text_primary)
        .when(writable, |button| button.hover(move |s| s.bg(hover)))
        .when(!writable, |button| button.opacity(0.55))
        .when(density <= Density::Compact, |button| {
            button
                .child(label)
                .child(ui_kit::hairline_v(token("--affine-divider-color")).length(px(16.0)))
        })
        .child(arrow)
}

/// `TagListHeader`: `Tags` returns to the tag overview, and the tag chip opens the tag switcher.
pub(super) fn tag_breadcrumb(
    tag: &str,
    controls: &Controls,
    (palette, theme): (DesktopPalette, ThemeMode),
    store: &DesktopDocStore,
    app: &App,
) -> Div {
    let locale = controls.shell.read(app).state.locale();
    let color = ui::rgb(resolve_tag_color(tag, store, theme) & 0x00ff_ffff);
    let current = tag.to_owned();
    div()
        .flex()
        .items_center()
        .text_size(px(14.0))
        .line_height(px(22.0))
        .text_color(palette.text_secondary)
        .child(
            div()
                .id("desktop.explorer.breadcrumb.tags")
                .snapshot(
                    ui::snap_id!("desktop.explorer.breadcrumb.tags"),
                    Some(ui::snap_id!("desktop.workbench")),
                )
                .flex()
                .items_center()
                .min_h(px(24.0))
                .block_mouse_except_scroll()
                .cursor_pointer()
                .child(Key::ShellWorkbenchTags.t(locale))
                .on_click(controls.navigate(DesktopRoute::AllDocs, Some(Destination::Tags))),
        )
        .child(div().w(px(4.0)))
        .child(div().mr(px(8.0)).child("/"))
        .child({
            let button = div()
                .id("desktop.explorer.breadcrumb.tag")
                .snapshot(
                    ui::snap_id!("desktop.explorer.breadcrumb.tag"),
                    Some(ui::snap_id!("desktop.workbench")),
                )
                .snapshot_text(store.tag_label(tag))
                .flex()
                .min_w_0()
                .items_center()
                .gap(px(2.0))
                .px(px(2.0))
                .rounded(px(100.0))
                .border_1()
                .border_color(palette.border)
                .block_mouse_except_scroll()
                .cursor_pointer()
                .child(
                    div()
                        .w(px(18.0))
                        .h(px(16.0))
                        .flex()
                        .flex_shrink(0.0)
                        .items_center()
                        .justify_center()
                        .child(div().size(px(7.0)).rounded(px(3.5)).bg(color)),
                )
                .child(
                    div()
                        .snapshot(
                            ui::snap_id!("desktop.explorer.heading"),
                            Some(ui::snap_id!("desktop.explorer.breadcrumb.tag")),
                        )
                        .snapshot_text(store.tag_label(tag))
                        .min_w_0()
                        .truncate()
                        .text_color(palette.text_primary)
                        .child(store.tag_label(tag)),
                )
                .child(
                    div()
                        .size(px(24.0))
                        .flex()
                        .flex_shrink(0.0)
                        .items_center()
                        .justify_center()
                        .child(
                            svg()
                                .data(ARROW_DOWN_SMALL.svg.as_bytes())
                                .size(px(20.0))
                                .text_color(palette.text_secondary),
                        ),
                );
            let button = if let Some(popup) = controls.state.read(app).popup.as_ref()
                && matches!(&popup.menu, Menu::TagSwitch(tag, _) if tag == &current)
            {
                controls.track_popup_button(button, &popup.menu, app)
            } else {
                button
            };
            button.on_click({
                let controls = controls.clone();
                move |event, window, app| {
                    app.stop_propagation();
                    let explorer = controls.state.clone();
                    let shell = controls.shell.clone();
                    let search = app.new(|cx| {
                        TextField::tag_search(cx.focus_handle(), shell, move |_, app| {
                            explorer.update(app, |state, cx| {
                                state.tag_search_rev = state.tag_search_rev.wrapping_add(1);
                                cx.notify();
                            });
                        })
                    });
                    let focus = search.read(app).focus.clone();
                    controls.state.update(app, |state, cx| {
                        state.open_popup(Menu::TagSwitch(current.clone(), search), event, true);
                        cx.notify();
                    });
                    window.focus(&focus, app);
                }
            })
        })
}

pub(super) fn collection_header(
    name: ui::SharedString,
    controls: &Controls,
    palette: DesktopPalette,
    writable: bool,
    app: &App,
) -> Div {
    let label = Key::ShellWorkbenchCollections.t(controls.shell.read(app).state.locale());
    div()
        .flex()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap(px(8.0))
        .child(
            div()
                .flex()
                .min_w_0()
                .items_center()
                .gap(px(8.0))
                .text_size(px(14.0))
                .text_color(palette.text_secondary)
                .child(
                    div()
                        .id("desktop.explorer.breadcrumb.collections")
                        .snapshot(
                            ui::snap_id!("desktop.explorer.breadcrumb.collections"),
                            Some(ui::snap_id!("desktop.workbench")),
                        )
                        .tab_stop(true)
                        .block_mouse_except_scroll()
                        .cursor_pointer()
                        .snapshot_text(label)
                        .child(label)
                        .on_click(
                            controls
                                .navigate(DesktopRoute::AllDocs, Some(Destination::Collections)),
                        ),
                )
                .child(div().child("/"))
                .child(
                    div()
                        .flex()
                        .min_w_0()
                        .items_center()
                        .gap(px(4.0))
                        .text_color(palette.text_primary)
                        .child(
                            svg()
                                .data(COLLECTION_ICON_SVG)
                                .size(px(16.0))
                                .flex_shrink(0.0)
                                .text_color(palette.text_secondary),
                        )
                        .child(
                            div()
                                .snapshot(
                                    ui::snap_id!("desktop.explorer.heading"),
                                    Some(ui::snap_id!("desktop.workbench")),
                                )
                                .snapshot_text(name.clone())
                                .min_w_0()
                                .truncate()
                                .child(name),
                        ),
                ),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(16.0))
                .children(collection_edit_action(
                    &controls.location.route,
                    controls,
                    palette,
                    writable,
                    app,
                ))
                .child(new_doc_button(
                    controls,
                    Density::Full,
                    palette,
                    writable,
                    app,
                )),
        )
}

fn open_collection_editor_click(
    controls: &Controls,
    id: &str,
    rules: Option<bool>,
) -> impl Fn(&ui::ClickEvent, &mut ui::Window, &mut ui::App) + 'static {
    let (shell, id) = (controls.shell.clone(), id.to_owned());
    move |_, _, app| {
        app.stop_propagation();
        shell.update(app, |shell, cx| {
            shell.state.open_collection_editor(&id, rules);
            cx.notify();
        });
    }
}

/// `Edit` on the header of a non-empty collection (`CollectionListHeader`).
fn collection_edit_action(
    route: &DesktopRoute,
    controls: &Controls,
    palette: DesktopPalette,
    writable: bool,
    app: &App,
) -> Option<ui::Stateful<Div>> {
    let DesktopRoute::Collection(id) = route else {
        return None;
    };
    let locale = controls.shell.read(app).state.locale();
    Some(
        button(
            "desktop.explorer.collection.edit",
            Key::ShellWorkbenchEdit.t(locale),
            palette,
            writable,
        )
        .snapshot(
            ui::snap_id!("desktop.explorer.collection.edit"),
            Some(ui::snap_id!("desktop.workbench")),
        )
        .border_1()
        .border_color(palette.border)
        .when(writable, |button| {
            button
                .block_mouse_except_scroll()
                .on_click(open_collection_editor_click(controls, id, None))
        }),
    )
}

/// `Add docs` and `Add rules` under an empty collection (`EmptyCollectionDetail`). Each one opens
/// the collection editor in its mode.
pub(super) fn collection_empty_actions(
    route: &DesktopRoute,
    controls: &Controls,
    palette: DesktopPalette,
    theme: ThemeMode,
    writable: bool,
    app: &App,
) -> Vec<AnyElement> {
    let DesktopRoute::Collection(id) = route else {
        return Vec::new();
    };
    let locale = controls.shell.read(app).state.locale();
    let action = |button_id: &'static str,
                  snapshot: ui::SnapshotId,
                  icon: icons::IconDef,
                  label: &'static str,
                  rules: bool| {
        super::empty_action_button(
            (button_id, snapshot),
            ui::snap_id!("desktop.workbench"),
            icon,
            label,
            palette,
            theme,
            writable,
        )
        .when(writable, |button| {
            button
                .block_mouse_except_scroll()
                .on_click(open_collection_editor_click(controls, id, Some(rules)))
        })
        .into_any_element()
    };
    vec![
        action(
            "desktop.explorer.collection.add_docs",
            ui::snap_id!("desktop.explorer.collection.add_docs"),
            icons::ALL_DOCS,
            Key::ShellWorkbenchAddDocs.t(locale),
            false,
        ),
        action(
            "desktop.explorer.collection.add_rules",
            ui::snap_id!("desktop.explorer.collection.add_rules"),
            icons::FILTER,
            Key::ShellLabelsAddRules.t(locale),
            true,
        ),
    ]
}
