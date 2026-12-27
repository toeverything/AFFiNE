//! Search input header and tag-filter pill for the Quick Search modal.

use affine_i18n::Key;
use blocksuite_editor::inline_input::Utf16ImeBuffer;
use ui::{
    AnyElement, CursorStyle, FocusHandle, FontWeight, Hsla, InteractiveElement, IntoElement,
    MouseButton, ParentElement, StatefulInteractiveElement, Styled, div, px, svg,
};

use super::INPUT_HEIGHT;
use crate::{
    DesktopFlexExt, DesktopPalette, Locale, TAG_ICON_SVG,
    workbench::{DesktopShellView, search_input_handler},
};

#[allow(clippy::too_many_arguments)]
pub(super) fn build_search_input(
    shell: &ui::Entity<DesktopShellView>,
    focus: FocusHandle,
    ime_input: &Utf16ImeBuffer,
    raw_query: &str,
    tag_filter_mode: bool,
    locale: Locale,
    palette: DesktopPalette,
    selected_bg: Hsla,
    accepts_input: bool,
) -> AnyElement {
    let empty = raw_query.is_empty();
    let input_element = if accepts_input {
        search_input_handler(ime_input, focus.clone(), palette, shell.clone()).into_any_element()
    } else {
        div()
            .text_size(px(18.0))
            .line_height(px(28.0))
            .text_color(palette.text_primary)
            .text_ellipsis()
            .child(raw_query.to_owned())
            .into_any_element()
    };
    let mut input = div()
        .id("desktop.qs.input")
        .snapshot(
            ui::snap_id!("desktop.qs.input"),
            Some(ui::snap_id!("desktop.qs.modal")),
        )
        .snapshot_text(raw_query.to_owned())
        .snapshot_focused(accepts_input);
    if accepts_input {
        let input_shell = shell.clone();
        input = input
            .track_focus(&focus)
            .cursor(CursorStyle::IBeam)
            .on_mouse_down(MouseButton::Left, move |event, window, app| {
                input_shell.update(app, |shell, cx| shell.click_search_input(event, window, cx));
            });
    }
    let input = input
        .flex()
        .items_center()
        .gap(px(if tag_filter_mode { 8.0 } else { 0.0 }))
        .px(px(16.0))
        .h(px(INPUT_HEIGHT))
        .flex_shrink(0.0)
        .border_b_1()
        .border_color(palette.border)
        .children(tag_filter_mode.then(|| {
            let mut pill = div()
                .id("desktop.qs.tag_pill")
                .snapshot(
                    ui::snap_id!("desktop.qs.tag_pill"),
                    Some(ui::snap_id!("desktop.qs.input")),
                )
                .flex_shrink(0.0)
                .flex()
                .items_center()
                .gap(px(4.0))
                .rounded(px(4.0))
                .px(px(8.0))
                .py(px(2.0))
                .bg(palette.bg_pill)
                .text_size(px(12.0))
                .font_weight(FontWeight::MEDIUM)
                .line_height(px(20.0))
                .text_color(palette.text_secondary);
            if accepts_input {
                let pill_shell = shell.clone();
                pill = pill
                    .cursor_pointer()
                    .hover(move |s| s.bg(selected_bg))
                    .on_mouse_down(MouseButton::Left, |_, _, app| {
                        app.stop_propagation();
                    })
                    .on_click(move |_, window, app| {
                        pill_shell.update(app, |shell, cx| shell.exit_tag_filter_mode(window, cx));
                        app.stop_propagation();
                    });
            }
            pill.child(
                svg()
                    .data(TAG_ICON_SVG)
                    .size(px(14.0))
                    .flex_shrink(0.0)
                    .text_color(palette.text_secondary),
            )
            .child(Key::ShellLabelsTagSingular.t(locale))
        }))
        .child(
            div()
                .relative()
                .flex_1()
                .min_w_0()
                .h(px(28.0))
                .overflow_hidden()
                .children(empty.then(|| {
                    div()
                        .absolute()
                        .inset_0()
                        .text_color(palette.text_muted)
                        .text_ellipsis()
                        .text_size(px(18.0))
                        .line_height(px(28.0))
                        .child(if tag_filter_mode {
                            Key::ShellWorkbenchQsFilterTagPlaceholder.t(locale)
                        } else {
                            Key::DesktopQsPlaceholder.t(locale)
                        })
                }))
                .child(input_element),
        )
        .into_any_element();

    input
}
