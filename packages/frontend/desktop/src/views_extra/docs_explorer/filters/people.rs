use affine_i18n::Key;
use ui::{
    App, AppContext, Div, Entity, InteractiveElement, ParentElement, StatefulInteractiveElement,
    Styled, div, px, svg,
};
use ui_tokens::icons;

use super::{FilterCx, FilterEdits as _, TextField, max_width};
use crate::{DesktopFlexExt as _, DesktopPalette, doc_store::DesktopDocStore};

pub(super) fn search(fcx: &FilterCx, app: &mut App) -> Entity<TextField> {
    let state = fcx.menu.downgrade();
    let notify = fcx.shell.downgrade();
    let owner = fcx.menu.entity_id();
    let shell = fcx.shell.clone();
    let root = fcx.menu_root();
    let placeholder = Key::ShellWorkbenchSearch.t(fcx.locale);
    app.new(|cx| {
        let input = cx.entity_id();
        TextField::new(
            cx.focus_handle(),
            shell,
            (format!("{root}.search").into(), ui::snap_id!("{root}")),
            placeholder,
            String::new(),
            move |text, app| {
                let query = text.trim();
                let changed = state.update(app, |state, cx| {
                    if state.query == query
                        || !state
                            .search
                            .as_ref()
                            .is_some_and(|search| search.entity_id() == input)
                    {
                        return false;
                    }
                    state.query = query.to_owned();
                    state.highlight = None;
                    state.scroll = 0.0;
                    cx.notify();
                    true
                });
                if matches!(changed, Ok(true)) {
                    let _ = notify.update(app, |shell, cx| {
                        shell.request_filter_members(owner, query, true, cx);
                        cx.notify();
                    });
                }
            },
        )
        .plain(14.0)
    })
}

pub(super) fn avatar(label: &str, size: f32, palette: DesktopPalette) -> Div {
    ui_kit::render_colorful_avatar(
        label,
        size,
        size / 2.0,
        palette.bg_canvas.l < 0.5,
        palette.bg_pill,
    )
}

pub(super) fn chips(
    value: &str,
    store: &DesktopDocStore,
    fcx: &FilterCx,
    remove: Option<usize>,
) -> Div {
    let palette = fcx.palette;
    let mut list = div()
        .flex()
        .items_center()
        .gap(px(6.0))
        .min_w_0()
        .overflow_hidden();
    for id in value.split(',').filter(|id| !id.is_empty()) {
        let label = store
            .member_display_name(id)
            .unwrap_or(Key::DocPageHeaderNoRecord.t(fcx.locale));
        let mut chip = max_width(div(), px(128.0))
            .flex()
            .items_center()
            .h(px(22.0))
            .min_w_0()
            .px(px(6.0))
            .gap(px(4.0))
            .rounded(px(10.0))
            .border_1()
            .border_color(palette.border)
            .bg(palette.bg_canvas)
            .child(avatar(label, 16.0, palette))
            .child(div().min_w_0().truncate().child(label.to_owned()));
        if let Some(index) = remove {
            let fcx = fcx.clone();
            let id = id.to_owned();
            chip = chip.child(
                div()
                    .id(("filters.people.remove", ui::hash(&id)))
                    .flex_shrink(0.0)
                    .size(px(12.0))
                    .cursor_pointer()
                    .child(svg().data(icons::CLOSE.svg.as_bytes()).size_full())
                    .on_click(move |_, _, app| {
                        app.stop_propagation();
                        fcx.edit(app, |filters| filters.toggle_tag(index, &id));
                    }),
            );
        }
        list = list.child(chip);
    }
    list
}

pub(super) const HEADER_HEIGHT: f32 = 51.0;

pub(super) fn header(
    value: &str,
    index: usize,
    search: Entity<TextField>,
    store: &DesktopDocStore,
    fcx: &FilterCx,
) -> Div {
    let palette = fcx.palette;
    let root = fcx.menu_root();
    let clear = fcx.clone();
    let done = fcx.clone();
    div()
        .flex()
        .flex_col()
        .flex_shrink(0.0)
        .h(px(HEADER_HEIGHT))
        .px(px(4.0))
        .pt(px(10.0))
        .gap(px(5.0))
        .child(
            div()
                .flex()
                .items_center()
                .h(px(30.0))
                .gap(px(4.0))
                .children((!value.is_empty()).then(|| chips(value, store, fcx, Some(index))))
                .child(div().flex_1().min_w(px(66.0)).child(search))
                .child(
                    div()
                        .flex()
                        .flex_shrink(0.0)
                        .items_center()
                        .gap(px(4.0))
                        .children((!value.is_empty()).then(|| {
                            div()
                                .id("filters.people.clear")
                                .snapshot(
                                    ui::snap_id!("{root}.clear"),
                                    Some(ui::snap_id!("{root}")),
                                )
                                .snapshot_text(Key::ShellWorkbenchClear.t(fcx.locale))
                                .px(px(6.0))
                                .rounded(px(4.0))
                                .line_height(px(24.0))
                                .text_size(px(13.0))
                                .cursor_pointer()
                                .hover(move |style| style.bg(palette.hover_color))
                                .child(Key::ShellWorkbenchClear.t(fcx.locale))
                                .on_click(move |_, _, app| {
                                    app.stop_propagation();
                                    clear.edit(app, |filters| filters.set_value(index, None));
                                })
                        }))
                        .child(
                            div()
                                .id("filters.people.done")
                                .snapshot(ui::snap_id!("{root}.done"), Some(ui::snap_id!("{root}")))
                                .snapshot_text(Key::ShellLabelsDone.t(fcx.locale))
                                .flex()
                                .size(px(28.0))
                                .items_center()
                                .justify_center()
                                .rounded(px(4.0))
                                .cursor_pointer()
                                .hover(move |style| style.bg(palette.hover_color))
                                .child(svg().data(icons::DONE.svg.as_bytes()).size(px(20.0)))
                                .on_click(move |_, window, app| {
                                    app.stop_propagation();
                                    done.set_menu(app, None);
                                    window.focus(&done.focus, app);
                                }),
                        ),
                ),
        )
        .child(div().h(px(1.0)).bg(palette.border))
}
