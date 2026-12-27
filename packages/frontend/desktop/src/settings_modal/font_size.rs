//! Font size control for the editor settings.

use ui::{
    App, AppContext, Bounds, Entity, InteractiveElement, IntoElement, MouseButton, ParentElement,
    Pixels, Render, Styled, WeakEntity, Window, canvas, div, px,
};

use super::controls::{FocusStops, focus_stop};
use crate::{DesktopFlexExt, DesktopPalette, DesktopShellView, state::EditorFontPreferences};

const SLIDER_ID: &str = "settings-font-size";
const THUMB: f32 = 14.0;
const HIT_HEIGHT: f32 = 28.0;

struct FontSizeDrag;

impl Render for FontSizeDrag {
    fn render(&mut self, _: &mut ui::Window, _: &mut ui::Context<Self>) -> impl IntoElement {
        div()
    }
}

pub(super) fn slider(
    shell: &Entity<DesktopShellView>,
    size: u8,
    palette: DesktopPalette,
    stops: &mut FocusStops,
    window: &mut Window,
    app: &mut App,
) -> impl IntoElement + use<> {
    let tokens = crate::theme_tokens_for(shell.read(app).state.theme);
    let track_color = crate::theme_color(
        tokens,
        "--affine-v2-layer-insideBorder-border",
        tokens.border,
    );
    let thumb_color = crate::theme_color(tokens, "--affine-v2-icon-primary", tokens.text_primary);
    let stop = focus_stop(SLIDER_ID, stops, window, app);
    let focus = stop.handle.clone();
    let pointer_focus = focus.clone();
    let key_stop = stop.clone();
    let range = EditorFontPreferences::SIZES;
    let fraction = f32::from(size - range.start()) / f32::from(range.end() - range.start());
    let bounds = stop.bounds.clone();
    let pointer_bounds = bounds.clone();
    let pointer_shell = shell.downgrade();
    let drag_shell = shell.downgrade();
    let keyboard_shell = shell.downgrade();
    let mut thumb = div()
        .snapshot(
            ui::snap_id!("desktop.settings.font.size.thumb"),
            Some(ui::snap_id!("desktop.settings.font.size")),
        )
        .absolute()
        .left(ui::relative(fraction))
        .top(px((HIT_HEIGHT - THUMB) / 2.0))
        .size(px(THUMB))
        .rounded(px(THUMB / 2.0))
        .bg(thumb_color);
    thumb.style().margin.left = Some(px(-THUMB * fraction).into());
    let focus_ring = focus.is_focused(window) && window.last_input_was_keyboard();
    let mut track = div()
        .id(SLIDER_ID)
        .snapshot(
            ui::snap_id!("desktop.settings.font.size"),
            Some(ui::snap_id!("{}", super::MODAL_ID)),
        )
        .track_focus(&focus)
        .snapshot_focused(focus.is_focused(window))
        .rounded(px(6.0))
        .focus_visible(move |style| style.bg(palette.hover_overlay))
        .relative()
        .flex()
        .flex_1()
        .min_w_0()
        .items_center()
        .h(px(HIT_HEIGHT))
        .cursor_pointer()
        .on_mouse_down(MouseButton::Left, move |event, window, app| {
            window.focus(&pointer_focus, app);
            set_from_pointer(&pointer_shell, pointer_bounds.get(), event.position.x, app);
        })
        .on_drag_move::<FontSizeDrag>(move |event, _, app| {
            set_from_pointer(&drag_shell, event.bounds, event.event.position.x, app);
        })
        .on_key_down(move |event, window, app| {
            if event.keystroke.modifiers.modified() {
                return;
            }
            let range = EditorFontPreferences::SIZES;
            let next = match event.keystroke.key.as_str() {
                "left" | "down" => size.saturating_sub(1),
                "right" | "up" => size.saturating_add(1),
                "home" => *range.start(),
                "end" => *range.end(),
                _ => return,
            };
            key_stop.reveal(window);
            apply_size(&keyboard_shell, next, app);
            window.prevent_default();
            app.stop_propagation();
        })
        .child(
            div()
                .flex_1()
                .mx(px(THUMB / 2.0))
                .h(px(1.0))
                .bg(track_color)
                .child(
                    div()
                        .w(ui::relative(fraction))
                        .h_full()
                        .rounded(px(1.0))
                        .bg(thumb_color),
                ),
        )
        .child(thumb);
    if focus_ring {
        track = track.child(
            div()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .rounded(px(6.0))
                .border_1()
                .border_color(palette.accent),
        );
    }
    track = track.child(
        canvas(move |area, _, _| bounds.set(area), |_, (), _, _| {})
            .absolute()
            .size_full(),
    );
    track
        .interactivity()
        .on_drag(FontSizeDrag, |_, _, _, app| app.new(|_| FontSizeDrag));

    let mut row = div().w(px(250.0));
    row.style().max_size.width = Some(ui::relative(1.0).into());
    row.flex().items_center().gap(px(12.0)).child(track).child(
        div()
            .w(px(40.0))
            .text_color(palette.text_secondary)
            .child(format!("{size}px")),
    )
}

fn set_from_pointer(
    shell: &WeakEntity<DesktopShellView>,
    bounds: Bounds<Pixels>,
    x: Pixels,
    app: &mut App,
) {
    let width = f32::from(bounds.size.width) - THUMB;
    if width > 0.0 {
        let fraction = ((f32::from(x - bounds.origin.x) - THUMB / 2.0) / width).clamp(0.0, 1.0);
        let range = EditorFontPreferences::SIZES;
        let size =
            range.start() + (fraction * f32::from(range.end() - range.start())).round() as u8;
        apply_size(shell, size, app);
    }
}

fn apply_size(shell: &WeakEntity<DesktopShellView>, size: u8, app: &mut App) {
    let _ = shell.update(app, |shell, cx| {
        let before = shell.state.editor_font.clone();
        shell.state.editor_font.set_size(size);
        if shell.state.editor_font != before {
            shell.save_editor_font_preference(&before);
            cx.notify();
        }
    });
}
