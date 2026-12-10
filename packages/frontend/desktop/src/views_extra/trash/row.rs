use std::rc::Rc;

use affine_i18n::Key;
use ui::{
    AnyElement, App, AppContext as _, Context, Div, FocusHandle, InteractiveElement, IntoElement,
    ParentElement, Pixels, Render, Stateful, StatefulInteractiveElement, Styled, Window, div, px,
    svg,
};
use ui_tokens::{ThemeMode, icons};

use super::{TrashControls, TrashSelection, action_button};
use crate::{
    DesktopFlexExt, DesktopPalette,
    doc_store::DesktopDocMeta,
    peek_view::tooltip_bubble,
    views_extra::{
        button, display_time,
        docs_explorer::{resolve_overview_tag_color, rows::doc_icon},
        max_width,
        scroll::{TRASH_ROW_HEIGHT, doc_identity},
        selection_icon,
    },
    workbench::{DesktopShellView, page_header::doc_icon::doc_icon_or_svg},
};

pub(super) fn trash_row(
    doc: &DesktopDocMeta,
    created_at_ms: Option<i64>,
    shell: &DesktopShellView,
    state: &TrashSelection,
    (palette, writable, width): (DesktopPalette, bool, Pixels),
    controls: &TrashControls,
    select_bar: &FocusHandle,
) -> AnyElement {
    let identity = doc_identity(&doc.id);
    // Leave room for the title, updated date, and actions in a narrow pane.
    let compact = width < px(480.0);
    let theme = shell.state.theme;
    let store = &shell.state.store;
    let views = store.views();
    let locale = shell.state.locale();
    let toggle = writable.then(|| {
        let id = doc.id.clone();
        let toggle = Rc::new(controls.action(move |selection, _| {
            selection.select_mode = true;
            if !selection.selected.remove(&id) {
                selection.selected.insert(id.clone());
            }
        }));
        let select_bar = select_bar.clone();
        move |event: &ui::ClickEvent, window: &mut Window, app: &mut App| {
            toggle(event, window, app);
            window.focus(&select_bar, app);
        }
    });
    let checked = state.selected.contains(&doc.id);
    let select = button(("DesktopTrashSelect", identity), "", palette, writable)
        .snapshot(
            ui::snap_id!("desktop.trash.select.{}", doc.id),
            Some("desktop.trash.view"),
        )
        .child(selection_icon(checked, palette));
    let select = match toggle.clone() {
        Some(toggle) => select.on_click(toggle),
        None => select,
    };
    let title_text = if doc.title.trim().is_empty() {
        Key::ShellWorkbenchUntitled.t(locale).to_owned()
    } else {
        doc.title.clone()
    };
    let custom_icon = store.doc_icon(&doc.id);
    let title = div()
        .id(("DesktopTrashOpen", identity))
        .snapshot(
            ui::snap_id!("desktop.trash.open.{}", doc.id),
            Some("desktop.trash.view"),
        )
        .snapshot_text(title_text.clone())
        .flex()
        .items_center()
        .flex_grow(1.0)
        .flex_basis(px(72.0))
        .min_w(px(24.0))
        .h(px(28.0))
        .overflow_hidden()
        .gap(px(8.0))
        .cursor_pointer()
        .child(
            div()
                .snapshot(
                    ui::snap_id!("desktop.trash.icon.{}", doc.id),
                    Some("desktop.trash.view"),
                )
                .flex_shrink(0.0)
                .child(doc_icon_or_svg(
                    custom_icon.as_ref(),
                    doc_icon(doc, &shell.state.today_date),
                    18.0,
                    16.0,
                    palette.text_secondary,
                    theme,
                )),
        )
        .child(div().min_w_0().truncate().child(title_text));
    let title = match toggle.filter(|_| state.select_mode) {
        Some(toggle) => title.on_click(toggle),
        None => title.on_click(controls.open(doc.id.clone())),
    };
    let tags = (!compact && !doc.tags.is_empty()).then(|| {
        max_width(div(), ui::relative(0.35))
            .snapshot(
                ui::snap_id!("desktop.trash.tags.{}", doc.id),
                Some("desktop.trash.view"),
            )
            .flex()
            .min_w_0()
            .overflow_hidden()
            .gap(px(4.0))
            .children(doc.tags.iter().map(|tag| {
                let color = ui::rgb(resolve_overview_tag_color(tag, store, theme));
                max_width(div(), ui::relative(1.0))
                    .flex()
                    .flex_shrink(0.0)
                    .items_center()
                    .gap(px(5.0))
                    .px(px(7.0))
                    .py(px(2.0))
                    .rounded(px(6.0))
                    .bg(palette.bg_pill)
                    .text_size(px(11.0))
                    .text_color(palette.text_secondary)
                    .child(
                        div()
                            .size(px(6.0))
                            .flex_shrink(0.0)
                            .rounded(px(3.0))
                            .bg(color),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .child(views.tag_label(tag).to_owned()),
                    )
            }))
    });

    let date = |snapshot, ms| {
        let label = display_time(ms);
        div()
            .snapshot(snapshot, Some("desktop.trash.view"))
            .snapshot_text(label.clone())
            .text_size(px(12.0))
            .text_color(palette.text_muted)
            .child(label)
    };
    let restore = quick_action(
        ("DesktopTrashRestore", identity),
        ui::snap_id!("desktop.trash.restore.{}", doc.id),
        Key::ShellWorkbenchRestore.t(locale),
        (icons::RESET.svg.as_bytes(), false),
        (palette, theme, writable),
    );
    let delete = quick_action(
        ("DesktopTrashDelete", identity),
        ui::snap_id!("desktop.trash.delete.{}", doc.id),
        Key::ShellWorkbenchDeletePermanently.t(locale),
        (icons::DELETE_PERMANENTLY.svg.as_bytes(), true),
        (palette, theme, writable),
    );
    let (restore, delete) = if writable {
        let id = doc.id.clone();
        let restore = action_button(
            restore,
            palette,
            controls.restore(move |_| vec![id.clone()]),
        );
        let id = doc.id.clone();
        let delete = action_button(delete, palette, controls.delete(move |_| vec![id.clone()]));
        (restore, delete)
    } else {
        (restore, delete)
    };
    div()
        .id(("DesktopTrashRow", identity))
        .snapshot(
            ui::snap_id!("desktop.trash.row.{}", doc.id),
            Some("desktop.workbench"),
        )
        .flex()
        .items_center()
        .min_w_0()
        .h(px(TRASH_ROW_HEIGHT))
        .overflow_hidden()
        .gap(px(if compact { 4.0 } else { 8.0 }))
        .rounded(px(6.0))
        .hover(move |style| style.bg(palette.hover_overlay))
        .child(select)
        .child(title)
        .children(tags)
        .children((!compact).then(|| {
            date(
                ui::snap_id!("desktop.trash.created.{}", doc.id),
                created_at_ms,
            )
            .min_w_0()
            .truncate()
        }))
        .child(
            date(
                ui::snap_id!("desktop.trash.updated.{}", doc.id),
                Some(doc.updated_at_ms),
            )
            .flex_shrink(0.0),
        )
        .child(restore)
        .child(delete)
        .into_any_element()
}

const TRASH_DELETE_GROUP: &str = "trash-delete";

fn quick_action(
    id: impl Into<ui::ElementId>,
    snapshot: ui::SnapshotId,
    label: &'static str,
    (icon, destructive): (&'static [u8], bool),
    (palette, theme, writable): (DesktopPalette, ThemeMode, bool),
) -> Stateful<Div> {
    let icon_color = if writable {
        palette.text_secondary
    } else {
        palette.text_muted
    };
    let mut glyph = svg().data(icon).size(px(20.0)).text_color(icon_color);
    if writable && destructive {
        glyph = glyph.group_hover(TRASH_DELETE_GROUP, move |style| {
            style.text_color(palette.danger)
        });
    }
    let mut button = div()
        .id(id)
        .snapshot(snapshot, Some("desktop.trash.view"))
        .flex()
        .flex_shrink(0.0)
        .size(px(28.0))
        .items_center()
        .justify_center()
        .rounded(px(6.0))
        .child(glyph);
    if writable {
        let hover_bg = if destructive {
            palette.danger_soft
        } else {
            palette.hover_color
        };
        if destructive {
            button = button.group(TRASH_DELETE_GROUP);
        }
        button = button
            .cursor_pointer()
            .hover(move |style| style.bg(hover_bg));
    }
    button
        .interactivity()
        .tooltip(move |_, app| app.new(|_| QuickActionTooltip(label, theme)).into());
    button
}

struct QuickActionTooltip(&'static str, ThemeMode);

impl Render for QuickActionTooltip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        tooltip_bubble(self.0, self.1)
    }
}
