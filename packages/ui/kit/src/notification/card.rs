//! Desktop notification card rendering (`Normal` style) using strictly logical inline geometry.

use std::rc::Rc;

use ui::{
    AlignItems, App, CursorStyle, Direction, ElementId, FontWeight, InteractiveElement,
    IntoElement, JustifyContent, MouseButton, ParentElement, Styled, Window, div, px, svg,
};
use ui_tokens::icons::{
    CHECKBOX_CHECKED_SOLID, CHECKBOX_UNCHECKED, CLOSE, INFORMATION_FILL_DUOTONE,
    SINGLE_SELECT_CHECK_SOLID,
};

use crate::LogicalStyled;

use super::{DesktopNotificationEvent, Notification, NotificationId, NotificationPalette, Tone};

pub(super) type EventHandler = Rc<dyn Fn(DesktopNotificationEvent, &mut Window, &mut App)>;

pub(super) struct CardRenderParams<'a> {
    pub id: NotificationId,
    pub notification: &'a Notification,
    pub palette: &'a NotificationPalette,
    pub direction: Direction,
    pub accepts_input: bool,
    pub snapshot_id: Option<ui::SnapshotId>,
    pub snapshot_parent: Option<ui::SnapshotId>,
    pub on_event: Option<EventHandler>,
}

/// Icon of a notification tone: a check for success, an information mark for the others.
pub(super) fn tone_icon(tone: Tone) -> &'static [u8] {
    match tone {
        Tone::Success => SINGLE_SELECT_CHECK_SOLID.svg.as_bytes(),
        Tone::Info | Tone::Warning | Tone::Error => INFORMATION_FILL_DUOTONE.svg.as_bytes(),
    }
}

pub(super) fn render_desktop_card(params: CardRenderParams<'_>) -> impl IntoElement + use<> {
    let CardRenderParams {
        id,
        notification,
        palette,
        direction,
        accepts_input,
        snapshot_id,
        snapshot_parent,
        on_event,
    } = params;

    let icon_svg = tone_icon(notification.tone);
    let icon_color = notification
        .icon_color
        .unwrap_or_else(|| palette.icon_color(notification.tone));

    let close_button = build_close_button(id, palette, accepts_input, on_event.clone());

    let mut header = div().w_full().flex();
    header.style().justify_content = Some(JustifyContent::SpaceBetween);
    header.style().align_items = Some(AlignItems::FlexStart);
    header = header
        .children(notification.show_icon.then(|| {
            div()
                .w(px(24.0))
                .h(px(24.0))
                .flex_shrink(0.0)
                .flex()
                .items_center()
                .justify_center()
                .me(px(10.0), direction)
                .child(svg().data(icon_svg).size(px(24.0)).text_color(icon_color))
        }))
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .font_weight(FontWeight::NORMAL)
                .text_size(px(15.0))
                .line_height(px(24.0))
                .text_color(palette.foreground)
                .me(px(10.0), direction)
                .child(notification.title.clone()),
        )
        .child(close_button);

    let indent_body = notification.show_icon;

    let message_el = notification.message.as_ref().map(|message| {
        let mut el = div()
            .mt(px(5.0))
            .text_size(px(14.0))
            .line_height(px(22.0))
            .text_color(palette.foreground)
            .child(message.clone());
        if indent_body {
            el = el.ps(px(34.0), direction);
        }
        el
    });

    let check_el = notification.check.as_ref().map(|check| {
        let check_icon = if check.checked {
            CHECKBOX_CHECKED_SOLID.svg.as_bytes()
        } else {
            CHECKBOX_UNCHECKED.svg.as_bytes()
        };
        let check_color = if check.checked {
            palette.icon_info
        } else {
            palette.close_icon
        };
        let mut row = div()
            .id(ElementId::Name(format!("notify-check-{}", id.0).into()))
            .mt(px(8.0))
            .flex()
            .items_center()
            .cursor(CursorStyle::PointingHand)
            .child(
                svg()
                    .data(check_icon)
                    .size(px(16.0))
                    .text_color(check_color),
            )
            .child(
                div()
                    .ms(px(6.0), direction)
                    .text_size(px(14.0))
                    .line_height(px(22.0))
                    .text_color(palette.foreground)
                    .child(check.label.clone()),
            );
        if indent_body {
            row = row.ps(px(34.0), direction);
        }
        if accepts_input && let Some(handler) = on_event.clone() {
            row = row.on_mouse_down(MouseButton::Left, move |_, window, app| {
                app.stop_propagation();
                handler(DesktopNotificationEvent::ToggleCheck(id), window, app);
            });
        }
        row
    });

    let actions_el = (!notification.actions.is_empty()).then(|| {
        let hover_bg = palette.hover;
        let fg = palette.foreground;
        let mut footer = div()
            .mt(px(8.0))
            .w_full()
            .flex()
            .items_center()
            .gap(px(12.0));
        footer.style().justify_content = Some(JustifyContent::FlexEnd);
        for action in &notification.actions {
            let key = action.key;
            let mut button = div()
                .id(ElementId::Name(
                    format!("notify-action-{}-{key}", id.0).into(),
                ))
                .h(px(28.0))
                .px(px(8.0))
                .rounded(px(4.0))
                .flex()
                .items_center()
                .justify_center()
                .cursor(CursorStyle::PointingHand)
                .text_size(px(14.0))
                .line_height(px(22.0))
                .text_color(fg)
                .hover(move |s| s.bg(hover_bg))
                .child(action.label.clone());
            if accepts_input && let Some(handler) = on_event.clone() {
                button = button.on_mouse_down(MouseButton::Left, move |_, window, app| {
                    app.stop_propagation();
                    handler(DesktopNotificationEvent::Action(id, key), window, app);
                });
            }
            footer = footer.child(button);
        }
        footer
    });

    let inner = div()
        .w_full()
        .p(px(16.0))
        .flex()
        .flex_col()
        .child(header)
        .children(message_el)
        .children(check_el)
        .children(actions_el);

    let mut card = div()
        .id(ElementId::Name(format!("notify-card-{}", id.0).into()))
        .relative()
        .w_full()
        .rounded(px(8.0))
        .border_1()
        .border_color(palette.border)
        .bg(palette.background)
        .shadow(palette.shadow.iter().cloned().collect())
        .text_color(palette.foreground)
        .occlude()
        .child(inner);

    if let Some(snap_id) = snapshot_id {
        card = card
            .snapshot(snap_id, snapshot_parent)
            .snapshot_text(notification.title.clone());
    }

    if accepts_input && let Some(handler) = on_event {
        card = card.on_mouse_down(MouseButton::Left, move |event, window, app| {
            handler(
                DesktopNotificationEvent::SwipeStart(
                    id,
                    (event.position.x.into(), event.position.y.into()),
                ),
                window,
                app,
            );
        });
    }

    card
}

fn build_close_button(
    id: NotificationId,
    palette: &NotificationPalette,
    accepts_input: bool,
    on_event: Option<EventHandler>,
) -> impl IntoElement + use<> {
    let hover_bg = palette.hover;
    let mut btn = div()
        .id(ElementId::Name(format!("notify-close-{}", id.0).into()))
        .w(px(24.0))
        .h(px(24.0))
        .flex_shrink(0.0)
        .rounded(px(4.0))
        .flex()
        .items_center()
        .justify_center()
        .cursor(CursorStyle::PointingHand)
        .hover(move |s| s.bg(hover_bg))
        .child(
            svg()
                .data(CLOSE.svg.as_bytes())
                .size(px(16.0))
                .text_color(palette.close_icon),
        );
    if accepts_input && let Some(handler) = on_event {
        btn = btn.on_mouse_down(MouseButton::Left, move |_, window, app| {
            app.stop_propagation();
            handler(DesktopNotificationEvent::Dismiss(id), window, app);
        });
    }
    btn
}
