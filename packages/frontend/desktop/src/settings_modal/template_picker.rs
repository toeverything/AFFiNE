//! Template toggle and template-document picker widgets for workspace settings.

use std::{ops::Range, rc::Rc};

use affine_i18n::Key;
use affine_store::workspace_db::{WorkspaceDbTableName, YjsTableDoc};
use ui_i18n::Locale;

use ui::{
    Anchor, App, Entity, FontWeight, InteractiveElement, IntoElement, MouseButton, ParentElement,
    StatefulInteractiveElement, Styled, Window, anchored, deferred, div, point,
    prelude::FluentBuilder as _, px, svg,
};
use ui_tokens::{ThemeMode, icons};

use super::{
    MODAL_ID,
    controls::{FocusStops, ScrollRegion, focus_stop, scroll_area},
};
use crate::{
    DesktopFlexExt, DesktopPalette,
    doc_store::DesktopDocStore,
    widgets::menu_item::{MenuRowStyle, menu_row},
    workbench::DesktopShellView,
};

const ROW_HEIGHT: f32 = 28.0;
const ROW_GAP: f32 = 2.0;
const ROW_STRIDE: f32 = ROW_HEIGHT + ROW_GAP;
const LIST_PADDING: f32 = 6.0;
const DIVIDER_HEIGHT: f32 = 1.0;
const DIVIDER_MARGIN: f32 = 2.0;
const MAX_VIEWPORT_HEIGHT: f32 = 200.0;

struct TemplateOption {
    id: String,
    title: String,
}

#[derive(PartialEq, Eq)]
struct TemplateRevision {
    workspace: String,
    meta: u64,
    order: u64,
    properties: Option<u64>,
}

impl TemplateRevision {
    fn matches(&self, store: &DesktopDocStore, properties: Option<u64>) -> bool {
        self.workspace == store.active_workspace().id
            && self.meta == store.derived.meta_rev
            && self.order == store.directory.db().root().revision()
            && self.properties == properties
    }
}

fn template_properties(store: &DesktopDocStore) -> Option<&YjsTableDoc> {
    store
        .directory
        .db()
        .db_table(WorkspaceDbTableName::DocProperties)
}

fn template_title<'a>(
    store: &'a DesktopDocStore,
    properties: &YjsTableDoc,
    id: &str,
) -> Option<&'a str> {
    let entry = store.get_doc(id)?;
    (!entry.meta.trashed && properties.get_row_bool(id, "isTemplate") == Some(true))
        .then_some(entry.meta.title.as_str())
}

fn display_title<'a>(title: &'a str, untitled: &'a str) -> &'a str {
    if title.trim().is_empty() {
        untitled
    } else {
        title
    }
}

fn registered_templates(
    store: &DesktopDocStore,
    properties: Option<&YjsTableDoc>,
) -> Vec<TemplateOption> {
    let Some(properties) = properties else {
        return Vec::new();
    };
    store
        .directory
        .db()
        .root()
        .list_pages()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|page| {
            let title = template_title(store, properties, &page.id)?.to_owned();
            Some(TemplateOption { id: page.id, title })
        })
        .collect()
}

fn row_window(len: usize, offset: f32, viewport: f32) -> Range<usize> {
    const OVERSCAN: usize = 2;
    let top = (offset - LIST_PADDING).max(0.0);
    let start = (top / ROW_STRIDE).floor() as usize;
    let end = ((top + viewport) / ROW_STRIDE).ceil() as usize;
    start.saturating_sub(OVERSCAN).min(len)..end.saturating_add(OVERSCAN).min(len)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum TemplateTarget {
    Journal,
    Page,
}

#[derive(Default)]
pub(super) struct TemplateMenuState {
    pub(super) open: Option<TemplateTarget>,
    highlight: usize,
    options: Option<(TemplateRevision, Rc<Vec<TemplateOption>>)>,
}

impl TemplateMenuState {
    fn options(
        menu: &Entity<Self>,
        shell: &Entity<DesktopShellView>,
        app: &mut App,
    ) -> Rc<Vec<TemplateOption>> {
        let store = &shell.read(app).state.store;
        let properties = template_properties(store);
        let properties_rev = properties.map(YjsTableDoc::revision);
        if let Some((key, options)) = &menu.read(app).options
            && key.matches(store, properties_rev)
        {
            return Rc::clone(options);
        }
        let key = TemplateRevision {
            workspace: store.active_workspace().id.clone(),
            meta: store.derived.meta_rev,
            order: store.directory.db().root().revision(),
            properties: properties_rev,
        };
        let options = Rc::new(registered_templates(store, properties));
        menu.update(app, |state, _| {
            state.options = Some((key, Rc::clone(&options)))
        });
        options
    }
}

pub(super) fn menu_state(window: &mut Window, app: &mut App) -> Entity<TemplateMenuState> {
    window.use_keyed_state("desktop.settings.preference.template_menu", app, |_, _| {
        TemplateMenuState::default()
    })
}

pub(super) fn close_if_open(menu: &Entity<TemplateMenuState>, app: &mut App) -> bool {
    if menu.read(app).open.is_some() {
        menu.update(app, |state, cx| {
            state.open = None;
            cx.notify();
        });
        true
    } else {
        false
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn toggle_switch(
    id: &'static str,
    checked: bool,
    disabled: bool,
    mode: ThemeMode,
    stops: &mut FocusStops,
    window: &mut Window,
    app: &mut App,
    on_toggle: Rc<dyn Fn(bool, &mut App)>,
) -> impl IntoElement + use<> {
    toggle_switch_snap(
        id,
        ui::snap_id!("{id}"),
        checked,
        disabled,
        mode,
        stops,
        window,
        app,
        on_toggle,
    )
}

/// Web `Switch` geometry: a `46 x 26` track with `3px` padding and a `20px` knob that travels
/// `20px`.
pub(super) const SWITCH_WIDTH: f32 = 46.0;
pub(super) const SWITCH_HEIGHT: f32 = 26.0;
const SWITCH_KNOB: f32 = 20.0;
const SWITCH_INSET: f32 = 3.0;

#[allow(clippy::too_many_arguments)]
pub(super) fn toggle_switch_snap(
    id: &'static str,
    snap: ui::SnapshotId,
    checked: bool,
    disabled: bool,
    mode: ThemeMode,
    stops: &mut FocusStops,
    window: &mut Window,
    app: &mut App,
    on_toggle: Rc<dyn Fn(bool, &mut App)>,
) -> impl IntoElement + use<> {
    let palette = crate::palette_for(mode);
    let tokens = crate::theme_tokens_for(mode);
    let off = crate::theme_color(
        tokens,
        "--affine-toggle-disable-background-color",
        tokens.text_secondary,
    );
    let knob = crate::theme_color(
        tokens,
        "--affine-toggle-circle-background-color",
        ui_tokens::Rgba::new(255, 255, 255, 255),
    );
    let stop = (!disabled).then(|| focus_stop(id, stops, window, app));
    let focused = stop.as_ref().is_some_and(|s| s.handle.is_focused(window));
    let keyboard = window.last_input_was_keyboard();
    let travel = SWITCH_WIDTH - 2.0 * SWITCH_INSET - SWITCH_KNOB;
    let (knob_offset, _) = crate::motion::scalar(
        (ui::ElementId::from(id), "toggle-knob"),
        if checked { travel } else { 0.0 },
        ui_kit::motion::TOGGLE_KNOB,
        window,
        app,
    );
    let pill = div()
        .relative()
        .w(px(SWITCH_WIDTH))
        .h(px(SWITCH_HEIGHT))
        .p(px(SWITCH_INSET))
        .rounded(px(SWITCH_HEIGHT * 0.5))
        .bg(if checked { palette.accent } else { off })
        .flex()
        .items_center()
        .child(
            div()
                .relative()
                .left(px(knob_offset))
                .flex_shrink(0.0)
                .size(px(SWITCH_KNOB))
                .rounded(px(SWITCH_KNOB * 0.5))
                .bg(knob)
                .shadow(crate::theme_shadow(mode, "--affine-toggle-circle-shadow")),
        );
    let pill = if focused && keyboard {
        pill.child(
            div()
                .absolute()
                .inset_0()
                .rounded(px(SWITCH_HEIGHT * 0.5))
                .border_1()
                .border_color(palette.text_primary),
        )
    } else {
        pill
    };
    let mut track = div()
        .w(px(SWITCH_WIDTH))
        .h(px(SWITCH_HEIGHT))
        .flex()
        .items_center()
        .id(id)
        .snapshot(snap, Some(MODAL_ID))
        .snapshot_focused(focused)
        .child(pill);
    if disabled {
        return track.opacity(0.5).cursor(ui::CursorStyle::Arrow);
    }
    if let Some(stop) = stop {
        let click_focus = stop.handle.clone();
        let key_stop = stop.clone();
        let click_toggle = on_toggle.clone();
        track = track
            .track_focus(&stop.handle)
            .cursor_pointer()
            .on_mouse_down(MouseButton::Left, move |_, window, app| {
                window.focus(&click_focus, app);
            })
            .on_click(move |_, _, app| {
                click_toggle(!checked, app);
            })
            .on_key_down(move |event, window, app| {
                if matches!(event.keystroke.key.as_str(), "enter" | "space")
                    && !event.keystroke.modifiers.modified()
                {
                    key_stop.reveal(window);
                    on_toggle(!checked, app);
                    window.prevent_default();
                    app.stop_propagation();
                }
            })
            .child(stop.probe());
    }
    track
}

#[allow(clippy::too_many_arguments)]
pub(super) fn template_selector(
    id: &'static str,
    target: TemplateTarget,
    current_id: Option<&str>,
    disabled: bool,
    locale: Locale,
    menu_state: &Entity<TemplateMenuState>,
    shell: &Entity<DesktopShellView>,
    palette: DesktopPalette,
    mode: ThemeMode,
    stops: &mut FocusStops,
    window: &mut Window,
    app: &mut App,
) -> impl IntoElement + use<> {
    let tpl_scroll = ScrollRegion::use_state(
        match target {
            TemplateTarget::Journal => "settings-tpl-journal-scroll-state",
            TemplateTarget::Page => "settings-tpl-page-scroll-state",
        },
        window,
        app,
    );
    let snapshot = menu_state.read(app);
    let is_open = !disabled && snapshot.open == Some(target);
    let highlight = snapshot.highlight;
    let store = &shell.read(app).state.store;
    let current_label = current_id
        .and_then(|id| template_title(store, template_properties(store)?, id))
        .map_or(Key::SettingsGeneralNoneOption.t(locale), |title| {
            display_title(title, Key::SettingsGeneralUntitled.t(locale))
        })
        .to_owned();
    let template_docs = is_open.then(|| TemplateMenuState::options(menu_state, shell, app));
    let stop = (!disabled).then(|| focus_stop(id, stops, window, app));
    let focused = stop.as_ref().is_some_and(|s| s.handle.is_focused(window));
    let keyboard = window.last_input_was_keyboard();

    let mut wrapper = div().relative().w(px(210.0)).flex_shrink(0.0);
    wrapper.style().max_size.width = Some(ui::relative(1.0).into());

    let apply_choice = {
        let shell = shell.downgrade();
        let menu_state = menu_state.clone();
        let scroll = tpl_scroll.clone();
        Rc::new(move |doc_id: Option<String>, app: &mut App| {
            scroll.reset();
            let _ = shell.update(app, |view, cx| {
                let mut current = view.state.store.template_settings();
                match target {
                    TemplateTarget::Journal => current.journal_template_id = doc_id,
                    TemplateTarget::Page => current.page_template_id = doc_id,
                }
                if view.state.store.set_template_settings(current) {
                    view.flush_persistence();
                    cx.notify();
                }
            });
            menu_state.update(app, |state, cx| {
                state.open = None;
                cx.notify();
            });
        })
    };

    let mut trigger = div()
        .id(id)
        .snapshot(ui::snap_id!("{id}"), Some(MODAL_ID))
        .snapshot_focused(focused)
        .relative()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(8.0))
        .w_full()
        .h(px(32.0))
        .px(px(10.0))
        .rounded(px(8.0))
        .bg(palette.bg_elevated)
        .border_1()
        .border_color(if is_open || (focused && keyboard) {
            palette.accent
        } else {
            palette.border
        })
        .text_size(px(12.0))
        .font_weight(FontWeight::MEDIUM)
        .text_color(palette.text_primary)
        .child(div().min_w_0().truncate().child(current_label))
        .child(
            svg()
                .data(icons::ARROW_DOWN_SMALL.svg.as_bytes())
                .size(px(16.0))
                .flex_shrink(0.0)
                .text_color(palette.text_secondary),
        );

    if disabled {
        trigger = trigger.opacity(0.5).cursor(ui::CursorStyle::Arrow);
    } else if let Some(stop) = stop.clone() {
        let click_focus = stop.handle.clone();
        let click_menu = menu_state.clone();
        let key_menu = menu_state.clone();
        let key_stop = stop.clone();
        let key_apply = apply_choice.clone();
        let docs_for_keys = template_docs.clone();
        let click_scroll = tpl_scroll.clone();
        let key_scroll = tpl_scroll.clone();
        trigger = trigger
            .track_focus(&stop.handle)
            .hover(move |s| s.bg(palette.hover_overlay))
            .cursor_pointer()
            .on_mouse_down(MouseButton::Left, move |_, window, app| {
                window.focus(&click_focus, app);
            })
            .on_click(move |_, _, app| {
                click_scroll.reset();
                click_menu.update(app, |state, cx| {
                    state.open = (state.open != Some(target)).then_some(target);
                    state.highlight = 0;
                    cx.notify();
                });
            })
            .on_key_down(move |event, window, app| {
                if event.keystroke.modifiers.modified() {
                    return;
                }
                let open = key_menu.read(app).open == Some(target);
                match event.keystroke.key.as_str() {
                    "escape" if open => {
                        key_menu.update(app, |state, cx| {
                            state.open = None;
                            cx.notify();
                        });
                    }
                    "up" | "down" | "home" | "end" if open => {
                        let Some(docs) = &docs_for_keys else {
                            return;
                        };
                        key_menu.update(app, |state, cx| {
                            let last = docs.len();
                            let current = state.highlight.min(last);
                            state.highlight = match event.keystroke.key.as_str() {
                                "up" => current.checked_sub(1).unwrap_or(last),
                                "down" => (current + 1) % (last + 1),
                                "end" => last.saturating_sub(1),
                                _ => 0,
                            };
                            if docs.is_empty() {
                                key_scroll.reveal_end();
                            } else {
                                let mut top = LIST_PADDING + state.highlight as f32 * ROW_STRIDE;
                                if state.highlight == last {
                                    top += DIVIDER_HEIGHT + 2.0 * DIVIDER_MARGIN + ROW_GAP;
                                }
                                key_scroll.reveal(top, ROW_HEIGHT);
                            }
                            cx.notify();
                        });
                    }
                    "enter" | "space" => {
                        key_stop.reveal(window);
                        if open {
                            if let Some(docs) = &docs_for_keys {
                                let idx = key_menu.read(app).highlight;
                                key_apply(docs.get(idx).map(|doc| doc.id.clone()), app);
                            }
                        } else {
                            key_scroll.reset();
                            key_menu.update(app, |state, cx| {
                                state.open = Some(target);
                                state.highlight = 0;
                                cx.notify();
                            });
                        }
                    }
                    _ => return,
                }
                window.prevent_default();
                app.stop_propagation();
            })
            .child(stop.probe());
    }

    wrapper = wrapper.child(trigger);
    if let (Some(template_docs), Some(stop)) = (template_docs, stop) {
        let bounds = stop.bounds.get();
        let tokens = crate::theme_tokens_for(mode);
        let panel_bg = crate::rgba_to_hsla(tokens.background_overlay_panel);
        let trigger_bounds = stop.bounds.clone();
        let close_out = menu_state.clone();
        let (menu_id, menu_snap, scroll_id, empty_snap, remove_snap) = match target {
            TemplateTarget::Journal => (
                "desktop.settings.preference.journal_template.menu",
                ui::snap_id!("desktop.settings.preference.journal_template.menu"),
                "settings-tpl-journal-scroll",
                ui::snap_id!("desktop.settings.preference.journal_template.menu.empty"),
                ui::snap_id!("desktop.settings.preference.journal_template.menu.remove"),
            ),
            TemplateTarget::Page => (
                "desktop.settings.preference.page_template.menu",
                ui::snap_id!("desktop.settings.preference.page_template.menu"),
                "settings-tpl-page-scroll",
                ui::snap_id!("desktop.settings.preference.page_template.menu.empty"),
                ui::snap_id!("desktop.settings.preference.page_template.menu.remove"),
            ),
        };
        let mut items_list = div()
            .flex()
            .flex_col()
            .flex_shrink(0.0)
            .gap(px(ROW_GAP))
            .p(px(LIST_PADDING));

        let visible_rows = template_docs.len().max(1) + 1;
        let content_h = visible_rows as f32 * ROW_STRIDE
            + 2.0 * LIST_PADDING
            + DIVIDER_HEIGHT
            + 2.0 * DIVIDER_MARGIN
            - ROW_GAP;
        let viewport_h = content_h.min(MAX_VIEWPORT_HEIGHT);
        let offset = tpl_scroll.offset().min(content_h - viewport_h);
        let rows = row_window(template_docs.len(), offset, viewport_h);
        let mut window_rows = div()
            .flex()
            .flex_col()
            .flex_shrink(0.0)
            .gap(px(ROW_GAP))
            .mt(px(rows.start as f32 * ROW_STRIDE))
            .mb(px((template_docs.len() - rows.end) as f32 * ROW_STRIDE));
        for idx in rows {
            let TemplateOption { id: doc_id, title } = &template_docs[idx];
            let selected = current_id == Some(doc_id.as_str());
            let highlighted = idx == highlight;
            let pick = apply_choice.clone();
            let chosen_id = doc_id.clone();
            window_rows = window_rows.child(
                div()
                    .id((
                        "settings-tpl-opt",
                        ui::hash(&(target as usize, doc_id.as_str())),
                    ))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(6.0))
                    .h(px(ROW_HEIGHT))
                    .px(px(8.0))
                    .rounded(px(6.0))
                    .flex_shrink(0.0)
                    .cursor_pointer()
                    .bg(if highlighted || selected {
                        palette.hover_color
                    } else {
                        ui::transparent_black()
                    })
                    .hover(move |s| s.bg(palette.hover_color))
                    .text_size(px(12.0))
                    .text_color(palette.text_primary)
                    .on_click(move |_, _, app| pick(Some(chosen_id.clone()), app))
                    .child(div().min_w_0().truncate().child(
                        display_title(title, Key::SettingsGeneralUntitled.t(locale)).to_owned(),
                    ))
                    .children(selected.then(|| {
                        svg()
                            .data(icons::DONE.svg.as_bytes())
                            .size(px(14.0))
                            .flex_shrink(0.0)
                            .text_color(palette.accent)
                    })),
            );
        }
        if template_docs.is_empty() {
            items_list = items_list.child(
                div()
                    .snapshot(empty_snap, Some(MODAL_ID))
                    .px(px(8.0))
                    .py(px(6.0))
                    .flex_shrink(0.0)
                    .text_size(px(12.0))
                    .text_color(palette.text_muted)
                    .child(Key::SettingsGeneralNoTemplatesYet.t(locale)),
            );
        } else {
            items_list = items_list.child(window_rows);
        }
        let remove_idx = template_docs.len();
        let remove_pick = apply_choice;
        let remove_group =
            ui::SharedString::from(format!("settings-tpl-remove.{}", target as usize));
        items_list = items_list
            .child(
                div()
                    .h(px(DIVIDER_HEIGHT))
                    .my(px(DIVIDER_MARGIN))
                    .flex_shrink(0.0)
                    .bg(palette.border),
            )
            .child(
                // Matches JS 0.27.5 `com.affine.settings.workspace.template.remove`.
                menu_row(
                    ("settings-tpl-remove", target as usize),
                    remove_group,
                    Key::SettingsGeneralRemoveTemplate.t(locale),
                    icons::DELETE.svg.as_bytes(),
                    MenuRowStyle::new(ROW_HEIGHT, 8.0, 6.0, 6.0, 12.0, 14.0, palette),
                    true,
                    true,
                    palette,
                )
                .snapshot(remove_snap, Some(MODAL_ID))
                .when(highlight == remove_idx, |row| row.bg(palette.hover_color))
                .on_click(move |_, _, app| remove_pick(None, app)),
            );

        let mut scroll = scroll_area(scroll_id, &tpl_scroll, items_list);
        if template_docs.is_empty() {
            scroll.style().max_size.height = Some(px(MAX_VIEWPORT_HEIGHT).into());
        } else {
            scroll = scroll.h(px(viewport_h));
        }
        let out_scroll = tpl_scroll.clone();
        let menu_box = div()
            .id(menu_id)
            .snapshot(menu_snap, Some(MODAL_ID))
            .occlude()
            .w(px(210.0))
            .flex()
            .flex_col()
            .rounded(px(8.0))
            .bg(panel_bg)
            .border_1()
            .border_color(palette.border)
            .shadow(crate::theme_shadow(mode, "--affine-popover-shadow"))
            .on_mouse_down_out(move |event, _, app| {
                if !trigger_bounds.get().contains(&event.position) {
                    out_scroll.reset();
                    close_out.update(app, |state, cx| {
                        if state.open == Some(target) {
                            state.open = None;
                            cx.notify();
                        }
                    });
                }
            })
            .child(scroll);

        wrapper = wrapper.child(
            deferred(
                anchored()
                    .attach(bounds, Anchor::BottomLeft)
                    .offset(point(px(0.0), px(4.0)))
                    .child(menu_box),
            )
            .priority(2),
        );
    }
    wrapper
}

#[cfg(test)]
mod tests {
    use ui::{MouseMoveEvent, PlatformInput, point, px};
    use ui_tokens::ThemeMode;

    use crate::settings_modal::{Page, tests::Session};

    #[test]
    fn template_remove_menu_item_turns_danger_only_on_hover() {
        const REMOVE_ITEM: &str = "desktop.settings.preference.journal_template.menu.remove";
        let is_red_ink = |px: &image::Rgba<u8>| {
            px[0] > px[1].saturating_add(25) && px[0] > px[2].saturating_add(25)
        };
        for theme in [ThemeMode::Light, ThemeMode::Dark] {
            let palette = crate::palette_for(theme);
            let session = Session::new(1280, 800, theme);
            session.click(Page::Preference.id());
            session.click("desktop.settings.preference.journal_template");
            session
                .window
                .dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                    position: point(px(0.0), px(0.0)),
                    ..Default::default()
                }));
            session.window.request_frame();

            let inspect = || {
                session.shell(|_, window, _| {
                    let bounds = window.frame_snapshot().elements[REMOVE_ITEM].bounds;
                    let scene = window.rendered_scene();
                    let inside = |x: f32, y: f32| {
                        x >= bounds.x
                            && x <= bounds.right()
                            && y >= bounds.y
                            && y <= bounds.bottom()
                    };
                    let icon_color = scene
                        .monochrome_sprites
                        .iter()
                        .rev()
                        .find(|sprite| {
                            let c = sprite.bounds.center();
                            (sprite.bounds.size.width.0 - 14.0).abs() <= 0.5 && inside(c.x.0, c.y.0)
                        })
                        .expect("remove delete icon")
                        .color;
                    let has_soft_quad = scene.quads.iter().any(|quad| {
                        let c = quad.bounds.center();
                        inside(c.x.0, c.y.0) && quad.background == palette.danger_soft.into()
                    });
                    let image = window.render_to_image().expect("template menu frame");
                    (bounds, icon_color, has_soft_quad, image)
                })
            };

            let (bounds, rest_icon, rest_soft, rest_img) = inspect();
            assert_eq!(rest_icon, palette.text_secondary, "{theme:?} rest icon");
            assert!(!rest_soft, "{theme:?} rest soft quad");
            let (x0, y0, x1, y1) = (
                bounds.x.ceil() as u32 + 1,
                bounds.y.ceil() as u32 + 1,
                bounds.right().floor() as u32 - 1,
                bounds.bottom().floor() as u32 - 1,
            );
            let rest_red = (y0..y1)
                .flat_map(|y| (x0..x1).map(move |x| (x, y)))
                .filter(|&(x, y)| is_red_ink(rest_img.get_pixel(x, y)))
                .count();
            assert_eq!(rest_red, 0, "{theme:?} resting remove must have 0 red");

            session
                .window
                .dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                    position: point(
                        px(bounds.x + bounds.width * 0.5),
                        px(bounds.y + bounds.height * 0.5),
                    ),
                    ..Default::default()
                }));
            session.window.request_frame();

            let (_, hover_icon, hover_soft, hover_img) = inspect();
            assert_eq!(hover_icon, palette.danger, "{theme:?} hover icon");
            assert!(hover_soft, "{theme:?} hover soft quad");
            let icon_split_x = (bounds.x + 24.0).round() as u32;
            let (mut icon_red, mut label_red) = (0usize, 0usize);
            for y in y0..y1 {
                for x in x0..x1 {
                    if is_red_ink(hover_img.get_pixel(x, y)) {
                        if x < icon_split_x {
                            icon_red += 1;
                        } else {
                            label_red += 1;
                        }
                    }
                }
            }
            assert!(icon_red > 5, "{theme:?} hover red icon");
            assert!(label_red > 5, "{theme:?} hover red label");
        }
    }
}
