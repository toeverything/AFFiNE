//! Dual-field `Text` + `Link` editor rows mounted inside the desktop `FormatToolbar`.
//!
//! New-link mode hides `Remove`; invalid or empty URLs disable `Apply`.

use std::{cell::Cell, rc::Rc};

use ui::{ClickEvent, Context, FontWeight, MouseButton, SharedString, Window, div, prelude::*, px};

use crate::{
    i18n::{Key, Locale},
    theme::{Palette, TYPOGRAPHY},
};

use super::{
    LINK_APPLY_WIDTH, LINK_GAP, LINK_REMOVE_WIDTH, LinkBar, LinkEditField, OverlayEvent,
    OverlayHost, POPOVER_BORDER, SingleLineInputSpec, TOOLBAR_BUTTON, emit, normalize_url,
    paint_single_line_input_inner_sized,
};

#[allow(clippy::too_many_arguments)]
fn render_link_field<V: OverlayHost>(
    bar: &LinkBar,
    shown: SharedString,
    kind: LinkEditField,
    field_width: f32,
    radius: f32,
    interactive: bool,
    focused: bool,
    locale: Locale,
    palette: &Palette,
    window: &mut Window,
    cx: &mut Context<V>,
) -> ui::Stateful<ui::Div> {
    let (id, snapshot, placeholder) = match kind {
        LinkEditField::Text => (
            "link_text_input",
            "overlay.format_toolbar.link_text_input",
            Key::EditorFormatToolbarDisplayText,
        ),
        LinkEditField::Url => (
            "link_url_input",
            "overlay.format_toolbar.link_input",
            Key::EditorFormatToolbarLinkPlaceholder,
        ),
    };
    let text_room = (field_width - 2.0 * (8.0 + POPOVER_BORDER)).max(16.0);
    let inner_height = TOOLBAR_BUTTON - 2.0 * POPOVER_BORDER;
    let caret_height = 16.0;
    let caret_top = (inner_height - caret_height) / 2.0;
    let input = paint_single_line_input_inner_sized(
        bar,
        &shown,
        SingleLineInputSpec {
            text_room,
            inner_height,
            caret_height,
            caret_top,
            placeholder: placeholder.t(locale),
            focused,
        },
        TYPOGRAPHY.font_xs_px,
        palette,
        window,
    );
    let mut inner = input.inner;
    let mut field = div()
        .id(id)
        .flex_none()
        .w(px(field_width))
        .h(px(TOOLBAR_BUTTON))
        .px(px(8.0))
        .rounded(px(radius))
        .bg(palette.background)
        .border_1()
        .border_color(if focused {
            palette.brand
        } else {
            palette.border
        })
        .flex()
        .items_center()
        .overflow_hidden()
        .text_size(px(TYPOGRAPHY.font_xs_px))
        .snapshot(snapshot, Some("overlay.format_toolbar"))
        .snapshot_focused(focused)
        .snapshot_text(shown);
    if interactive {
        let text_origin = Rc::new(Cell::new(px(0.0)));
        let origin = text_origin.clone();
        inner = inner.child(
            ui::canvas(
                move |bounds, _, _| origin.set(bounds.origin.x),
                |_, (), _, _| {},
            )
            .absolute()
            .inset_0(),
        );
        let line = input.line;
        let scroll_x = px(input.scroll_x);
        field = field
            .cursor(ui::CursorStyle::IBeam)
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(emit(cx, move |event: &ClickEvent| {
                if matches!(event, ClickEvent::Keyboard(_)) {
                    return OverlayEvent::FocusLinkField(kind);
                }
                let x = event.position().x - text_origin.get() + scroll_x;
                let byte = line.closest_index_for_x(x);
                OverlayEvent::LinkFieldClick {
                    field: kind,
                    offset: line.text[..byte].encode_utf16().count(),
                    extend: event.modifiers().shift,
                }
            }));
    }
    field.child(inner)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn render_toolbar_text_row<V: OverlayHost>(
    link_text: &LinkBar,
    inner_width: f32,
    btn_gap: f32,
    radius: f32,
    interactive: bool,
    focused: bool,
    locale: Locale,
    palette: &Palette,
    window: &mut Window,
    cx: &mut Context<V>,
) -> ui::Div {
    let field = render_link_field(
        link_text,
        link_text.text().into(),
        LinkEditField::Text,
        (inner_width - btn_gap).max(100.0),
        radius,
        interactive,
        focused,
        locale,
        palette,
        window,
        cx,
    );
    div()
        .flex_none()
        .w(px(inner_width))
        .h(px(TOOLBAR_BUTTON))
        .px(px(btn_gap / 2.0))
        .flex()
        .items_center()
        .child(field)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn render_toolbar_link_row<V: OverlayHost>(
    link: &LinkBar,
    inner_width: f32,
    btn_gap: f32,
    field_width: f32,
    radius: f32,
    interactive: bool,
    focused: bool,
    has_existing_link: bool,
    locale: Locale,
    palette: &Palette,
    window: &mut Window,
    cx: &mut Context<V>,
) -> ui::Div {
    let hover = palette.hover;
    let shown: SharedString = link.text().into();
    let url_valid = !normalize_url(&shown).is_empty();
    let field = render_link_field(
        link,
        shown,
        LinkEditField::Url,
        field_width,
        radius,
        interactive,
        focused,
        locale,
        palette,
        window,
        cx,
    );
    let label = |width: f32| {
        div()
            .flex_none()
            .w(px(width))
            .h(px(TOOLBAR_BUTTON))
            .rounded(px(radius))
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(TYPOGRAPHY.font_xs_px))
            .font_weight(FontWeight::MEDIUM)
    };
    let brand_hover = palette.brand.opacity(0.88);
    let mut apply = label(LINK_APPLY_WIDTH)
        .id("link_apply")
        .bg(if url_valid {
            palette.brand
        } else {
            palette.brand.opacity(0.38)
        })
        .text_color(palette.on_accent)
        .snapshot(
            "overlay.format_toolbar.link_apply",
            Some("overlay.format_toolbar"),
        )
        .snapshot_focused(url_valid)
        .snapshot_text(Key::EditorCommonApply.t(locale))
        .child(Key::EditorCommonApply.t(locale));
    if interactive && url_valid {
        apply = apply
            .cursor_pointer()
            .hover(move |style| style.bg(brand_hover))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(emit(cx, |_: &ClickEvent| OverlayEvent::LinkApply));
    }

    let mut row = div()
        .flex_none()
        .w(px(inner_width))
        .h(px(TOOLBAR_BUTTON))
        .px(px(btn_gap / 2.0))
        .flex()
        .items_center()
        .child(field.mr(px(LINK_GAP)))
        .child(apply);

    if has_existing_link {
        let mut remove_pill = label(LINK_REMOVE_WIDTH)
            .text_color(palette.text_secondary)
            .child(Key::EditorCommonRemove.t(locale));
        let mut remove = div()
            .id("link_remove")
            .group("link-remove")
            .flex_none()
            .w(px(LINK_REMOVE_WIDTH + LINK_GAP))
            .h(px(TOOLBAR_BUTTON))
            .pl(px(LINK_GAP))
            .rounded(px(radius))
            .snapshot(
                "overlay.format_toolbar.link_remove",
                Some("overlay.format_toolbar"),
            )
            .snapshot_text(Key::EditorCommonRemove.t(locale));
        if interactive {
            remove_pill = remove_pill.group_hover("link-remove", move |style| style.bg(hover));
            remove = remove
                .cursor_pointer()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(emit(cx, |_: &ClickEvent| OverlayEvent::LinkRemove));
        }
        row = row.child(remove.child(remove_pill));
    }
    row
}
