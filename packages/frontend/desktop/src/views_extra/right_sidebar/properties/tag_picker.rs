use affine_i18n::Key;
use ui::{
    App, Context, Div, Entity, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, WeakEntity, canvas, div, prelude::FluentBuilder as _, px,
    svg,
};
use ui_kit::VirtualList;

use super::{
    Properties, PropertiesScrollState, PropertyTarget, keyed_id, resolve_tag_color,
    tag_input::{TAG_ROW_GAP, TAG_ROW_HEIGHT, TAG_ROW_STRIDE, TagInput, TagOption, tag_options},
    update_tag,
};
use crate::{DesktopFlexExt, workbench::DesktopShellView};

#[derive(Default)]
pub(super) struct Tags {
    /// Search field of the open tag picker.
    pub(super) input: Option<Entity<TagInput>>,
    pub(super) error: bool,
    pub(super) target: Option<PropertyTarget>,
}

pub(super) enum TagEdit {
    Select(TagOption),
    Remove(String),
}

pub(super) fn apply_tag_edit(
    shell: &mut DesktopShellView,
    picker: &WeakEntity<Tags>,
    doc: &str,
    workspace: &str,
    edit: TagEdit,
    cx: &mut Context<DesktopShellView>,
) {
    let Some(picker_entity) = picker.upgrade() else {
        return;
    };
    let success = picker_entity
        .read(cx)
        .target
        .as_ref()
        .is_some_and(|t| t.doc == doc && t.workspace == workspace && !t.is_readonly(shell))
        && match edit {
            TagEdit::Select(TagOption::Existing(tag)) => {
                let add = shell
                    .state
                    .store
                    .get_doc(doc)
                    .is_some_and(|e| !e.meta.tags.contains(&tag));
                update_tag(&mut shell.state, doc, &tag, add)
            }
            TagEdit::Remove(tag) => update_tag(&mut shell.state, doc, &tag, false),
            TagEdit::Select(TagOption::Create(name)) => {
                let store = &mut shell.state.store;
                store.create_tag(&name)
                    && store
                        .all_tags_with_counts()
                        .into_iter()
                        .find(|(id, _, _)| store.tag_label(id) == name)
                        .is_some_and(|(id, _, _)| update_tag(&mut shell.state, doc, &id, true))
            }
        };
    picker_entity.update(cx, |picker, cx| {
        picker.error = !success;
        cx.notify();
    });
    cx.notify();
}

impl Properties {
    pub(super) fn tag_picker(
        &self,
        input: &Entity<TagInput>,
        attached: &[String],
        outer_offset: f32,
        scroll: &Entity<PropertiesScrollState>,
        app: &App,
    ) -> Div {
        let palette = self.palette;
        let shell = self.shell.read(app);
        let (store, theme) = (&shell.state.store, shell.state.theme);
        let field = input.read(app);
        let options = tag_options(store, field.query());
        let highlighted = field.effective_highlighted(options.len());
        let prefix = self.location.snapshot_prefix();
        let list_snapshot = ["desktop.header.info.tag.list", "desktop.inspector.tag.list"]
            [usize::from(self.location.is_inspector())];
        let count = options.len();
        let (offset, height) = field.list_viewport(count);
        let slice = VirtualList::fixed(count, TAG_ROW_STRIDE).window(height, offset, 0.0);
        let mut rows = div()
            .relative()
            .top(px(slice.leading_spacer - offset))
            .flex()
            .flex_col()
            .gap(px(TAG_ROW_GAP));
        for (index, option) in options
            .into_iter()
            .enumerate()
            .take(slice.visible_range.end)
            .skip(slice.visible_range.start)
        {
            let row_top = index as f32 * TAG_ROW_STRIDE - offset;
            let visible = row_top >= 0.0 && row_top + TAG_ROW_HEIGHT <= height;
            let row = div()
                .id(keyed_id("inspector-tag-option", &option))
                .flex()
                .items_center()
                .gap(px(5.0))
                .h(px(TAG_ROW_HEIGHT))
                .flex_shrink(0.0)
                .px(px(8.0))
                .rounded(px(6.0))
                .cursor_pointer()
                .when(highlighted == Some(index), |row| {
                    row.bg(palette.hover_color)
                });
            let (snap_id, inner) = match &option {
                TagOption::Create(name) => (
                    ui::snap_id!("{prefix}.tag.create"),
                    row.child(
                        div()
                            .min_w_0()
                            .truncate()
                            .child(format!("Create \"{name}\"")),
                    ),
                ),
                TagOption::Existing(tag) => (
                    ui::snap_id!("{prefix}.tag.option.{tag}"),
                    row.child(
                        div()
                            .size(px(6.0))
                            .flex_shrink(0.0)
                            .rounded(px(3.0))
                            .bg(ui::rgb(resolve_tag_color(tag, store, theme) & 0x00ff_ffff)),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .truncate()
                            .child(store.tag_label(tag)),
                    )
                    .children(attached.contains(tag).then(|| {
                        svg()
                            .data(ui_tokens::icons::DONE.svg.as_bytes())
                            .size(px(16.0))
                            .flex_shrink(0.0)
                            .text_color(palette.text_primary)
                    })),
                ),
            };
            let row = if visible {
                inner
                    .snapshot(snap_id, Some(ui::snap_id!("{list_snapshot}")))
                    .snapshot_focused(highlighted == Some(index))
            } else {
                inner
            };
            let (hi, sel) = (input.clone(), input.clone());
            rows = rows.child(
                row.on_mouse_move(move |_, _, a| hi.update(a, |i, cx| i.highlight(index, cx)))
                    .on_click(move |_, w, app| {
                        sel.update(app, |i, cx| {
                            i.select(option.clone(), w, cx);
                            i.focus(w, cx);
                        });
                    }),
            );
        }
        let list_body = if count == 0 {
            scroll.read(app).tag_list_top.set(None);
            div()
                .px(px(8.0))
                .py(px(4.0))
                .text_color(palette.text_muted)
                .child(Key::DocPageHeaderNoMatchingWorkspaceTags.t(shell.state.locale()))
                .into_any_element()
        } else {
            let (field, list_scroll) = (input.clone(), scroll.clone());
            let measure_list = canvas(
                move |bounds, window, app| {
                    let mask = window.content_mask().bounds;
                    let s = list_scroll.read(app);
                    s.tag_list_top.set(Some(
                        f32::from(bounds.origin.y) - f32::from(mask.origin.y) + outer_offset,
                    ));
                    s.viewport_height.set(Some(f32::from(mask.size.height)));
                },
                |_, (), _, _| {},
            )
            .absolute()
            .inset_0();
            div()
                .relative()
                .w_full()
                .child(
                    div()
                        .id(list_snapshot)
                        .snapshot(
                            ui::snap_id!("{list_snapshot}"),
                            Some(ui::snap_id!("{}", self.location.parent_snapshot())),
                        )
                        .h(px(height))
                        .overflow_hidden()
                        .on_scroll(move |event, _, app| {
                            field.update(app, |f, cx| f.scroll_list(event, count, cx))
                        })
                        .child(rows),
                )
                .child(measure_list)
                .into_any_element()
        };
        div()
            .flex()
            .flex_col()
            .gap(px(4.0))
            .p(px(4.0))
            .rounded(px(10.0))
            .border_1()
            .border_color(palette.border)
            .text_size(px(13.0))
            .text_color(palette.text_primary)
            .child(input.clone())
            .child(list_body)
    }
}
