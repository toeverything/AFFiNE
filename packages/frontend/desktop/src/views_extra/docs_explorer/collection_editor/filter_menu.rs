//! The menus of the filters: `Add Filter Rule`, and the method and value menus of each
//! condition. A menu taller than the window scrolls, and the arrow keys, `Enter`, and `Space`
//! choose a row as a click does.

use blocksuite_editor::scroll::{ScrollAxis, wheel_delta};
use ui::{
    App, Div, InteractiveElement, ParentElement, SharedString, Stateful,
    StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder as _, px, svg,
};
use ui_tokens::icons;

use super::{
    EditorCx, EditorMenu,
    filter_bar::{FILTERS, ValueKind, definition, has_value},
};
use crate::{DesktopFlexExt as _, doc_store::DesktopDocStore, state::CollectionEditor};

/// The height of one menu row.
const ROW_HEIGHT: f32 = 32.0;
/// The height of the title and its divider: `2px` padding around a 22 px line, and the 1 px
/// divider with 4 px margins.
const TITLE_HEIGHT: f32 = 35.0;
/// The padding and the border of the panel.
const CHROME_HEIGHT: f32 = 10.0;
/// The space that the menu keeps from the top and the bottom of the window.
const WINDOW_MARGIN: f32 = 8.0;

/// What a row does to the collection editor. It returns the menu to show next.
type Action = Box<dyn Fn(&mut CollectionEditor) -> Option<EditorMenu>>;

struct MenuRow {
    label: SharedString,
    icon: Option<&'static [u8]>,
    checked: bool,
    action: Action,
}

/// The title and the rows of `menu`, or `None` for a menu that has no rows to choose.
fn menu_rows(
    menu: EditorMenu,
    editor: &CollectionEditor,
    store: &DesktopDocStore,
    ecx: &EditorCx,
) -> Option<(Option<&'static str>, Vec<MenuRow>)> {
    let row = |label: SharedString, icon, checked, action: Action| MenuRow {
        label,
        icon,
        checked,
        action,
    };
    let mut rows = Vec::new();
    match menu {
        EditorMenu::AddFilter => {
            for def in FILTERS.iter().filter(|def| def.default.is_some()) {
                let key = def.key;
                rows.push(row(
                    def.name.into(),
                    Some(def.icon),
                    false,
                    Box::new(move |editor| {
                        let index = editor.add_filter(key)?;
                        let filter = &editor.value.filters[index];
                        let opens_value = definition(filter).is_some_and(|def| {
                            has_value(def, &filter.method)
                                && !matches!(def.value, ValueKind::Date | ValueKind::Text)
                        });
                        opens_value.then_some(EditorMenu::Value(index))
                    }),
                ));
            }
            return Some((Some(ecx.t.filter), rows));
        }
        EditorMenu::Method(index) => {
            let filter = editor.value.filters.get(index)?;
            for (method, label) in definition(filter)?.methods {
                rows.push(row(
                    (*label).into(),
                    None,
                    filter.method == *method,
                    Box::new(move |editor| {
                        editor.set_filter_method(index, method);
                        None
                    }),
                ));
            }
        }
        EditorMenu::Value(index) => {
            let filter = editor.value.filters.get(index)?;
            let value = filter.value.as_deref().unwrap_or_default();
            match definition(filter)?.value {
                ValueKind::Tags => {
                    let selected: Vec<&str> = value.split(',').collect();
                    for (tag, _, _) in store.all_tags_with_counts() {
                        let checked = selected.contains(&tag.as_str());
                        rows.push(row(
                            store.tag_label(&tag).into(),
                            Some(icons::TAG.svg.as_bytes()),
                            checked,
                            Box::new(move |editor| {
                                editor.toggle_filter_tag(index, &tag);
                                Some(EditorMenu::Value(index))
                            }),
                        ));
                    }
                }
                ValueKind::Flag => {
                    for (stored, label) in [
                        ("true", crate::i18n::bool_label(ecx.locale, true)),
                        ("false", crate::i18n::bool_label(ecx.locale, false)),
                    ] {
                        rows.push(row(
                            label.into(),
                            None,
                            value == stored,
                            Box::new(move |editor| {
                                editor.set_filter_value(index, Some(stored.into()));
                                None
                            }),
                        ));
                    }
                }
                ValueKind::Choice(choices) => {
                    for (stored, label) in choices {
                        rows.push(row(
                            (*label).into(),
                            None,
                            value == *stored,
                            Box::new(move |editor| {
                                editor.set_filter_value(index, Some((*stored).into()));
                                None
                            }),
                        ));
                    }
                }
                ValueKind::Date | ValueKind::Text => return None,
            }
        }
    }
    Some((None, rows))
}

/// The height of the rows area in a window `viewport` pixels high, and the height of all rows.
fn rows_height(count: usize, title: bool, viewport: f32) -> (f32, f32) {
    let total = count.max(1) as f32 * ROW_HEIGHT;
    let room =
        viewport - 2.0 * WINDOW_MARGIN - CHROME_HEIGHT - if title { TITLE_HEIGHT } else { 0.0 };
    (total.min(room.max(ROW_HEIGHT)), total)
}

/// The rows of the open menu with the editor and the store of the shell.
fn open_rows(ecx: &EditorCx, app: &App) -> Option<(Option<&'static str>, Vec<MenuRow>)> {
    let menu = ecx.view.read(app).menu?.0;
    let state = &ecx.shell.read(app).state;
    menu_rows(menu, state.collection_editor.as_ref()?, &state.store, ecx)
}

/// Do what a click on row `row` of the open menu does.
pub(super) fn choose(ecx: &EditorCx, row: usize, app: &mut App) {
    let Some(action) = open_rows(ecx, app)
        .and_then(|(_, rows)| rows.into_iter().nth(row))
        .map(|row| row.action)
    else {
        return;
    };
    let mut next = None;
    ecx.edit(app, |editor| next = action(editor));
    let anchor = ecx.view.read(app).menu.map(|(_, point)| point);
    ecx.set_menu(app, next.zip(anchor));
}

/// Move the highlight of the open menu `step` rows down, and scroll the row into view.
pub(super) fn move_highlight(ecx: &EditorCx, step: isize, window: &Window, app: &mut App) {
    let Some((title, rows)) = open_rows(ecx, app) else {
        return;
    };
    let count = rows.len();
    if count == 0 {
        return;
    }
    let (height, _) = rows_height(
        count,
        title.is_some(),
        f32::from(window.viewport_size().height),
    );
    ecx.view.update(app, |view, cx| {
        let row = match view.menu_highlight {
            None if step > 0 => 0,
            None => count - 1,
            Some(row) => (row as isize + step).rem_euclid(count as isize) as usize,
        };
        view.menu_highlight = Some(row);
        let top = row as f32 * ROW_HEIGHT;
        view.menu_scroll = view.menu_scroll.min(top).max(top + ROW_HEIGHT - height);
        cx.notify();
    });
    ecx.shell.update(app, |_, cx| cx.notify());
}

/// The panel of `menu` in a window `viewport` pixels high.
pub(super) fn render(
    menu: EditorMenu,
    editor: &CollectionEditor,
    store: &DesktopDocStore,
    ecx: &EditorCx,
    viewport: f32,
    app: &App,
) -> Option<Stateful<Div>> {
    let palette = ecx.palette;
    let (title, rows) = menu_rows(menu, editor, store, ecx)?;
    let (height, total) = rows_height(rows.len(), title.is_some(), viewport);
    let max_scroll = total - height;
    let view = ecx.view.read(app);
    let offset = ScrollAxis::new(view.menu_scroll, max_scroll).offset;
    let highlight = view.menu_highlight;
    let close = ecx.clone();
    let mut panel = div()
        .id("desktop.collection_editor.menu")
        .snapshot(
            "desktop.collection_editor.menu",
            Some("desktop.collection_editor"),
        )
        .occlude()
        .flex()
        .flex_col()
        .w(px(230.0))
        .overflow_hidden()
        .p(px(4.0))
        .rounded(px(8.0))
        .border_1()
        .border_color(palette.border)
        .bg(palette.bg_elevated)
        .text_color(palette.text_primary)
        .shadow(crate::theme_shadow(ecx.theme, "--affine-menu-shadow"))
        .on_click(|_, _, app| app.stop_propagation())
        .on_mouse_down_out(move |_, _, app| close.set_menu(app, None));
    if let Some(title) = title {
        panel = panel
            .child(
                div()
                    .px(px(12.0))
                    .py(px(2.0))
                    .text_size(px(14.0))
                    .font_weight(ui::FontWeight::MEDIUM)
                    .line_height(px(22.0))
                    .child(title),
            )
            .child(div().h(px(1.0)).my(px(4.0)).bg(palette.border));
    }
    let mut list = div().relative().top(px(-offset)).flex().flex_col();
    if rows.is_empty() {
        list = list.child(
            div()
                .h(px(ROW_HEIGHT))
                .px(px(8.0))
                .py(px(6.0))
                .text_size(px(14.0))
                .text_color(palette.text_muted)
                .child(ecx.t.no_tags),
        );
    }
    for (row, item) in rows.into_iter().enumerate() {
        let ecx = ecx.clone();
        list = list.child(
            div()
                .id(("desktop.collection_editor.menu.item", row))
                .snapshot(
                    ui::snap_id!("desktop.collection_editor.menu.item.{row}"),
                    Some("desktop.collection_editor.menu"),
                )
                .snapshot_text(item.label.clone())
                .snapshot_focused(item.checked)
                .flex()
                .flex_shrink(0.0)
                .items_center()
                .gap(px(8.0))
                .h(px(ROW_HEIGHT))
                .px(px(8.0))
                .rounded(px(4.0))
                .text_size(px(14.0))
                .cursor_pointer()
                .when(highlight == Some(row), |row| row.bg(palette.hover_color))
                .hover(move |style| style.bg(palette.hover_color))
                .children(item.icon.map(|icon| {
                    svg()
                        .data(icon)
                        .size(px(20.0))
                        .flex_shrink(0.0)
                        .text_color(palette.text_secondary)
                }))
                .child(div().flex_1().min_w_0().truncate().child(item.label))
                .when(item.checked, |row| {
                    row.child(
                        svg()
                            .data(icons::DONE.svg.as_bytes())
                            .size(px(20.0))
                            .flex_shrink(0.0)
                            .text_color(palette.accent),
                    )
                })
                .on_click(move |_, _, app| {
                    app.stop_propagation();
                    choose(&ecx, row, app);
                }),
        );
    }
    let scroll = ecx.view.clone();
    Some(
        panel.child(
            div()
                .id("desktop.collection_editor.menu.rows")
                .snapshot(
                    "desktop.collection_editor.menu.rows",
                    Some("desktop.collection_editor.menu"),
                )
                .flex_shrink(0.0)
                .h(px(height))
                .overflow_hidden()
                .on_scroll(move |event, _, app| {
                    scroll.update(app, |view, cx| {
                        let (_, dy) = wheel_delta(event, 0.0);
                        let mut axis = ScrollAxis::new(view.menu_scroll, max_scroll);
                        if axis.apply(dy) {
                            view.menu_scroll = axis.offset;
                            cx.stop_propagation();
                            cx.notify();
                        }
                    });
                })
                .child(list),
        ),
    )
}
