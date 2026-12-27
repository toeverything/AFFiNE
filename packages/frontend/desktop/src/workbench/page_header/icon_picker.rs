//! Curated emoji/icon picker popover for the Page Header (`db$explorerIcon`).

use std::{ops::Range, sync::LazyLock};

use blocksuite_editor::scroll::{ScrollAxis, wheel_delta};
use ui::{
    AnyElement, App, AppContext, Context, Div, Entity, EntityId, FocusHandle, InteractiveElement,
    IntoElement, KeyDownEvent, MouseButton, ParentElement, SnapshotId, Styled, Window, div, px,
    svg,
};

use super::{PageHeaderOverlay, emoji_font};
use crate::{
    DesktopFlexExt, DesktopPalette,
    doc_store::ExplorerIconData,
    sidebar::icon_picker::{IconPicker, anchored_picker},
    widgets::{
        ClickPreedit, LinePaint, input_canvas, single_line_ime,
        single_line_input::{
            EditKeyOutcome, LineStyle, SingleLineCore, SingleLineHost, notify_ime,
        },
    },
    workbench::DesktopShellView,
};

static PICKER_FONT: LazyLock<ui::Font> = LazyLock::new(emoji_font);

const PREFIX: &str = "desktop.page_header.icon_picker";

pub(super) fn prepare(
    shell: &DesktopShellView,
    overlay: &PageHeaderOverlay,
    cx: &mut Context<DesktopShellView>,
) {
    let search_id = overlay.search.entity_id();
    let weak = cx.weak_entity();
    let dismiss = std::rc::Rc::new(move |window: &mut Window, app: &mut App| {
        let _ = weak.update(app, |shell, cx| {
            if shell
                .page_header_overlay
                .as_ref()
                .is_some_and(|active| active.search.entity_id() == search_id)
            {
                shell.close_page_header_overlay(window, cx);
            }
        });
    });
    let weak = cx.weak_entity();
    let doc = overlay.doc_id.clone();
    let pick = std::rc::Rc::new(
        move |icon: Option<ExplorerIconData>, window: &mut Window, app: &mut App| {
            let _ = weak.update(app, |shell, cx| {
                if !shell.page_header_overlay.as_ref().is_some_and(|active| {
                    active.search.entity_id() == search_id && active.is_current(shell)
                }) {
                    return;
                }
                IconPicker::remember(icon.as_ref(), cx);
                if shell.state.store.set_doc_icon(&doc, icon.as_ref()) {
                    shell.flush_persistence();
                }
                shell.close_page_header_overlay(window, cx);
            });
        },
    );
    let picker = cx.new(|_| {
        IconPicker::new(
            shell.page_header_focus.clone(),
            shell,
            shell.state.store.doc_icon(&overlay.doc_id),
            crate::palette_for(shell.state.theme),
            PREFIX,
            (pick, dismiss),
        )
    });
    overlay
        .search
        .update(cx, |search, _| search.icon_picker = Some(picker));
}

pub(super) fn render(
    shell: &DesktopShellView,
    overlay: &PageHeaderOverlay,
    palette: DesktopPalette,
    cx: &mut Context<DesktopShellView>,
) -> Option<AnyElement> {
    let picker = overlay.search.read(cx).icon_picker.clone()?;
    IconPicker::sync(
        &picker,
        shell.state.theme,
        &shell.state.display_language,
        palette,
        shell.state.store.doc_icon(&overlay.doc_id),
        cx,
    );
    Some(
        anchored_picker(
            PREFIX,
            ui::point(px(overlay.anchor_x), px(overlay.anchor_y)),
            picker,
            cx,
        )
        .into_any_element(),
    )
}

pub(super) struct PickerSearch {
    owner: EntityId,
    focus: FocusHandle,
    pub(super) buffer: SingleLineCore,
    pub(super) selected: Option<usize>,
    scroll: f32,
    icon_picker: Option<Entity<IconPicker>>,
}

impl PickerSearch {
    pub(super) fn new(owner: EntityId, focus: FocusHandle) -> Self {
        Self {
            owner,
            focus,
            buffer: SingleLineCore::default(),
            selected: None,
            scroll: 0.0,
            icon_picker: None,
        }
    }

    fn changed(&mut self, before: &str, window: &Window, cx: &mut Context<Self>) {
        if self.buffer.display_text() != before {
            self.selected = None;
            self.scroll = 0.0;
        }
        notify_ime(&self.focus, window);
        App::notify(cx, self.owner);
    }
}

impl SingleLineHost for PickerSearch {
    fn input(&self) -> &SingleLineCore {
        &self.buffer
    }
    fn input_mut(&mut self) -> &mut SingleLineCore {
        &mut self.buffer
    }
    fn line_style(&self) -> LineStyle {
        LineStyle {
            font: Some(|| PICKER_FONT.clone()),
            ..LineStyle::new(px(12.0))
        }
    }
    fn ime_edit(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        edit: impl FnOnce(&mut SingleLineCore),
    ) {
        let before = self.buffer.display_text();
        edit(&mut self.buffer);
        self.changed(&before, window, cx);
    }
}
single_line_ime!(PickerSearch);

pub(super) fn picker_search_bar(
    entity: &Entity<PickerSearch>,
    (id, snapshot, parent): (&'static str, SnapshotId, &'static str),
    placeholder: &'static str,
    icon: &'static str,
    height: f32,
    palette: DesktopPalette,
    cx: &App,
) -> impl IntoElement {
    let search = entity.read(cx);
    let empty = search.buffer.text().is_empty() && !search.buffer.composing();
    let style = LineStyle {
        text: palette.text_primary,
        ..search.line_style()
    };
    let mouse = entity.clone();
    div()
        .id(id)
        .snapshot(snapshot, Some(ui::snap_id!("{parent}")))
        .h(px(height))
        .flex_shrink(0.0)
        .px(px(8.0))
        .rounded(px(4.0))
        .border_1()
        .border_color(palette.border)
        .bg(palette.bg_canvas)
        .flex()
        .items_center()
        .gap(px(6.0))
        .child(
            svg()
                .data(icon.as_bytes())
                .size(px(14.0))
                .flex_shrink(0.0)
                .text_color(palette.text_secondary),
        )
        .child(
            div()
                .relative()
                .flex_1()
                .h(px(18.0))
                .min_w_0()
                .overflow_hidden()
                .children(empty.then(|| {
                    div()
                        .pl(px(2.0))
                        .text_size(px(12.0))
                        .text_color(palette.text_muted)
                        .child(placeholder)
                }))
                .child(
                    input_canvas(
                        entity.clone(),
                        search.focus.clone(),
                        style,
                        LinePaint {
                            solid_selection: true,
                            mark: palette.text_primary,
                            ..palette.into()
                        },
                        true,
                        false,
                    )
                    .absolute()
                    .inset_0(),
                ),
        )
        .on_mouse_down(MouseButton::Left, move |event, window, cx| {
            mouse.update(cx, |search, cx| {
                let before = search.buffer.display_text();
                if search.buffer.click(
                    event,
                    &search.focus,
                    style,
                    ClickPreedit::Commit,
                    window,
                    cx,
                ) {
                    search.changed(&before, window, cx);
                }
            });
            cx.stop_propagation();
        })
}

#[derive(Clone, Copy)]
pub(super) struct PickerResults {
    pub(super) count: usize,
    pub(super) columns: usize,
    pub(super) row_height: f32,
    pub(super) gap: f32,
    pub(super) max_height: f32,
}

impl PickerResults {
    fn content_height(self) -> f32 {
        (self.count.div_ceil(self.columns) as f32 * (self.row_height + self.gap) - self.gap)
            .max(0.0)
    }

    pub(super) fn viewport(
        self,
        search: &Entity<PickerSearch>,
        id: &'static str,
        snapshot: SnapshotId,
        cx: &App,
        render_rows: impl FnOnce(Range<usize>) -> Div,
    ) -> AnyElement {
        let height = self.content_height().min(self.max_height);
        let limit = self.content_height() - height;
        let offset = search.read(cx).scroll.clamp(0.0, limit);
        let rows = ui_kit::VirtualList::fixed(
            self.count.div_ceil(self.columns),
            self.row_height + self.gap,
        )
        .window(height, offset, 0.0);
        let top = rows.leading_spacer - offset;
        let list = render_rows(rows.visible_range);
        let search = search.clone();
        div()
            .id(id)
            .snapshot(snapshot, None)
            .relative()
            .h(px(height))
            .flex_shrink(0.0)
            .overflow_hidden()
            .on_scroll(move |event, _, cx| {
                search.update(cx, |search, cx| {
                    let mut axis = ScrollAxis::new(search.scroll, limit);
                    if axis.apply(wheel_delta(event, height).1) {
                        search.scroll = axis.offset;
                        App::notify(cx, search.owner);
                    }
                });
                cx.stop_propagation();
            })
            .child(list.absolute().left(px(0.0)).right(px(0.0)).top(px(top)))
            .into_any_element()
    }

    fn step(self, search: &mut PickerSearch, key: &str) {
        let Some(last) = self.count.checked_sub(1) else {
            return;
        };
        let selected = match (key, search.selected) {
            ("up", None) => last,
            (_, None) => 0,
            ("up", Some(i)) => i.checked_sub(self.columns).unwrap_or(i),
            ("down", Some(i)) if i / self.columns < last / self.columns => i + self.columns,
            ("down", Some(i)) => i,
            ("left", Some(i)) => i.saturating_sub(1),
            (_, Some(i)) => i + 1,
        }
        .min(last);
        search.selected = Some(selected);
        let top = (selected / self.columns) as f32 * (self.row_height + self.gap);
        let min = (top + self.row_height - self.max_height).max(0.0);
        search.scroll = search.scroll.clamp(min, top.max(min));
    }
}

pub(super) fn handle_picker_key(
    shell: &mut DesktopShellView,
    results: PickerResults,
    event: &KeyDownEvent,
    window: &mut Window,
    cx: &mut Context<DesktopShellView>,
    submit: impl FnOnce(
        &mut DesktopShellView,
        Option<usize>,
        &mut Window,
        &mut Context<DesktopShellView>,
    ),
) {
    let Some(overlay) = shell.page_header_overlay.as_ref() else {
        return;
    };
    let key = event.keystroke.key.as_str();
    let modifiers = &event.keystroke.modifiers;
    let command = modifiers.platform || modifiers.control;
    let selected = overlay.search.read(cx).selected;
    let composing = overlay.search.read(cx).buffer.composing();
    match key {
        "escape" if !composing => shell.close_page_header_overlay(window, cx),
        _ if composing => {
            overlay.search.update(cx, |search, cx| {
                let before = search.buffer.display_text();
                if search.buffer.handle_edit_key(&event.keystroke, window, cx)
                    == EditKeyOutcome::Handled
                {
                    search.changed(&before, window, cx);
                }
            });
            return;
        }
        "enter" => submit(shell, selected, window, cx),
        _ => {
            let handled = overlay.search.update(cx, |search, cx| {
                if matches!(key, "up" | "down")
                    || (results.columns > 1
                        && selected.is_some()
                        && !command
                        && !modifiers.alt
                        && !modifiers.shift
                        && matches!(key, "left" | "right"))
                {
                    results.step(search, key);
                    App::notify(cx, search.owner);
                    return true;
                }
                let before = search.buffer.display_text();
                if !matches!(
                    search.buffer.handle_edit_key(&event.keystroke, window, cx),
                    EditKeyOutcome::Edited | EditKeyOutcome::Handled
                ) {
                    return false;
                }
                search.changed(&before, window, cx);
                true
            });
            if !handled {
                return;
            }
        }
    }
    window.prevent_default();
    cx.stop_propagation();
}
