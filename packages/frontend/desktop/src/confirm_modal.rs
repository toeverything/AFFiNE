//! The Web `ConfirmModal` that desktop confirmations render: the card, the close
//! button, the scrolling body, the `Cancel` and confirm buttons, and their keys.

use std::{cell::Cell, rc::Rc};

use affine_i18n::Key;
use blocksuite_editor::scroll::{ScrollAxis, wheel_delta};
use ui::{
    AnyElement, App, BoxShadow, Div, EntityId, FocusHandle, FontWeight, Hsla, InteractiveElement,
    IntoElement, KeyDownEvent, ParentElement, SharedString, SnapshotId, Stateful,
    StatefulInteractiveElement, StyleRefinement, Styled, Window, canvas, div, px, svg,
};
use ui_i18n::Locale;
use ui_tokens::{FONT_SANS, TYPOGRAPHY, ThemeMode, icons};

use crate::{DesktopPalette, theme_color, theme_shadow, theme_tokens_for, token_color};

/// The button, input, and border colors that dialogs share. A fill can be translucent, so a
/// caller blends it over its own surface.
pub(crate) struct DialogColors {
    pub(crate) border: Hsla,
    pub(crate) primary_border: Hsla,
    pub(crate) secondary: Hsla,
    pub(crate) primary: Hsla,
    pub(crate) input: Hsla,
}

pub(crate) fn dialog_colors(mode: ThemeMode) -> DialogColors {
    let token = |name| token_color(theme_tokens_for(mode), name);
    DialogColors {
        border: token("--affine-v2-layer-insideBorder-blackBorder"),
        primary_border: token("--affine-v2-layer-insideBorder-primaryBorder"),
        secondary: token("--affine-v2-button-secondary"),
        primary: token("--affine-v2-button-primary"),
        input: token("--affine-v2-input-background"),
    }
}

/// The 1 px outline of a focused dialog button.
pub(crate) fn focus_ring(color: Hsla) -> impl Fn(StyleRefinement) -> StyleRefinement + Copy {
    move |style| {
        let ring = BoxShadow::new(px(0.0), px(0.0), color).spread_radius(px(1.0));
        style.shadow([ring].into_iter().collect())
    }
}

/// A vertical scroll viewport that keeps its offset between frames.
#[derive(Default)]
pub(crate) struct OverlayScroll(Rc<Cell<ScrollAxis>>);

impl OverlayScroll {
    /// Clips `content` and scrolls it with the wheel. `entity` renders the viewport.
    pub(crate) fn viewport(&self, content: Div, entity: EntityId) -> Div {
        let offset = self.0.get().offset;
        let measure = Rc::clone(&self.0);
        let wheel = Rc::clone(&self.0);
        let measure_content = canvas(
            move |bounds, window, app| {
                let height = window.content_mask().bounds.size.height;
                let axis = ScrollAxis::new(offset, (bounds.size.height - height).into());
                measure.set(axis);
                if axis.offset != offset {
                    app.notify(entity);
                }
            },
            |_, (), _, _| {},
        )
        .absolute()
        .inset_0();

        div()
            .flex()
            .flex_col()
            .min_h_0()
            .overflow_hidden()
            .on_scroll(move |event, _, app| {
                let mut axis = wheel.get();
                if axis.apply(wheel_delta(event, 0.0).1) {
                    wheel.set(axis);
                    app.stop_propagation();
                    app.notify(entity);
                }
            })
            .child(
                content
                    .relative()
                    .top(px(-offset))
                    .flex_shrink(0.0)
                    .child(measure_content),
            )
    }
}

/// The focus stops of a confirmation, in Tab order.
#[derive(Clone)]
pub(crate) struct ConfirmFocus {
    pub(crate) close: FocusHandle,
    pub(crate) cancel: FocusHandle,
    pub(crate) confirm: FocusHandle,
}

impl ConfirmFocus {
    pub(crate) fn new(app: &App) -> Self {
        Self {
            close: app.focus_handle(),
            cancel: app.focus_handle(),
            confirm: app.focus_handle(),
        }
    }

    /// The button that takes the focus when the confirmation opens.
    pub(crate) fn initial(&self, writable: bool) -> &FocusHandle {
        if writable {
            &self.confirm
        } else {
            &self.cancel
        }
    }

    /// Moves the focus from the disabled confirm button to `Cancel` in a read-only workspace.
    pub(crate) fn settle(&self, writable: bool, window: &mut Window, app: &mut App) {
        if !writable && self.confirm.is_focused(window) {
            window.focus(&self.cancel, app);
        }
    }
}

/// What a key pressed in an open confirmation asks for.
pub(crate) enum ConfirmKey {
    Dismiss,
    Confirm,
}

/// Keeps every key except `Escape` inside an open confirmation. `Tab` and `Shift+Tab` cycle
/// through `Close`, `Cancel` and the confirm button (only `Close` and `Cancel` in a read-only
/// workspace), and `Enter` or `Space` presses the focused button once. `Escape` goes on to the
/// dismiss stack, which closes the top layer.
pub(crate) fn confirm_key(
    focus: &ConfirmFocus,
    writable: bool,
    event: &KeyDownEvent,
    window: &mut Window,
    app: &mut App,
) -> Option<ConfirmKey> {
    if event.keystroke.key == "escape" {
        return None;
    }
    window.prevent_default();
    app.stop_propagation();
    focus.settle(writable, window, app);
    let modifiers = &event.keystroke.modifiers;
    match event.keystroke.key.as_str() {
        "tab" if modifiers.number_of_modifiers() == u8::from(modifiers.shift) => {
            let stops = [&focus.close, &focus.cancel, &focus.confirm];
            let len = if writable { 3 } else { 2 };
            let current = stops[..len].iter().position(|stop| stop.is_focused(window));
            let next = match (current, modifiers.shift) {
                (Some(index), true) => (index + len - 1) % len,
                (Some(index), false) => (index + 1) % len,
                (None, true) => len - 1,
                (None, false) => 0,
            };
            window.focus(stops[next], app);
            None
        }
        "enter" | "space" | " " if !modifiers.modified() && !event.is_held => {
            if focus.close.is_focused(window) || focus.cancel.is_focused(window) {
                Some(ConfirmKey::Dismiss)
            } else if writable && focus.confirm.is_focused(window) {
                Some(ConfirmKey::Confirm)
            } else {
                None
            }
        }
        _ => None,
    }
}

/// The element and snapshot IDs of one confirmation.
pub(crate) struct ConfirmIds {
    pub(crate) dialog: &'static str,
    pub(crate) close: &'static str,
    pub(crate) cancel: &'static str,
    pub(crate) confirm: &'static str,
    pub(crate) close_icon: SnapshotId,
    pub(crate) title: SnapshotId,
    pub(crate) body: SnapshotId,
    pub(crate) description: SnapshotId,
}

/// Separate harness snapshot IDs for a confirmation whose `ConfirmIds` use short local keys.
pub(crate) struct ConfirmSnapshots {
    pub(crate) dialog: SnapshotId,
    pub(crate) close: SnapshotId,
    pub(crate) cancel: SnapshotId,
    pub(crate) confirm: SnapshotId,
}

pub(crate) type ConfirmAction = Rc<dyn Fn(&mut Window, &mut App)>;

/// One confirmation with the Web `ConfirmModal` geometry and `@toeverything/theme` buttons.
pub(crate) struct ConfirmModal<'a> {
    pub(crate) ids: ConfirmIds,
    pub(crate) title: SharedString,
    pub(crate) description: SharedString,
    pub(crate) confirm_label: SharedString,
    pub(crate) language: &'a str,
    pub(crate) writable: bool,
    pub(crate) focus: &'a ConfirmFocus,
    pub(crate) scroll: &'a OverlayScroll,
    /// The view that renders the confirmation.
    pub(crate) entity: EntityId,
    pub(crate) viewport: (f32, f32),
    pub(crate) theme: ThemeMode,
    pub(crate) palette: DesktopPalette,
    pub(crate) dismiss: ConfirmAction,
    pub(crate) confirm: ConfirmAction,
}

fn click(action: &ConfirmAction) -> impl Fn(&ui::ClickEvent, &mut Window, &mut App) + 'static {
    let action = Rc::clone(action);
    move |_, window, app| {
        app.stop_propagation();
        action(window, app);
    }
}

impl ConfirmModal<'_> {
    /// Renders the card. `window` marks the focused button in snapshots when it is given.
    pub(crate) fn render(self, window: Option<&Window>) -> Stateful<Div> {
        self.render_with_fill(true, None, None, None, window)
    }

    /// Renders the card with separate harness snapshot IDs.
    pub(crate) fn render_with_snapshots(
        self,
        snaps: ConfirmSnapshots,
        window: Option<&Window>,
    ) -> Stateful<Div> {
        self.render_with_fill(true, None, Some(snaps), None, window)
    }

    /// Renders the card with separate harness snapshot IDs and `content` between the
    /// description and the footer, as the `children` of the Web `ConfirmModal`.
    pub(crate) fn render_with_snapshots_and_content(
        self,
        snaps: ConfirmSnapshots,
        content: AnyElement,
        window: Option<&Window>,
    ) -> Stateful<Div> {
        self.render_with_fill(true, None, Some(snaps), Some(content), window)
    }

    /// Renders the card with explicit `destructive` styling and optional custom cancel label.
    pub(crate) fn render_styled(
        self,
        destructive: bool,
        cancel_label: Option<SharedString>,
        snaps: Option<ConfirmSnapshots>,
        window: Option<&Window>,
    ) -> Stateful<Div> {
        self.render_with_fill(destructive, cancel_label, snaps, None, window)
    }

    /// Renders the card with the primary button fill.
    pub(crate) fn render_primary(
        self,
        cancel_label: &'static str,
        window: Option<&Window>,
    ) -> Stateful<Div> {
        self.render_with_fill(false, Some(cancel_label.into()), None, None, window)
    }

    /// Renders the card with the primary button fill, separate harness snapshot IDs, and
    /// `content` between the description and the footer, as the `children` of the Web
    /// `ConfirmModal`.
    pub(crate) fn render_primary_with_content(
        self,
        cancel_label: &'static str,
        snaps: ConfirmSnapshots,
        content: AnyElement,
        window: Option<&Window>,
    ) -> Stateful<Div> {
        self.render_with_fill(
            false,
            Some(cancel_label.into()),
            Some(snaps),
            Some(content),
            window,
        )
    }

    /// Renders the card with the primary button fill and separate harness snapshot IDs.
    pub(crate) fn render_primary_with_snapshots(
        self,
        cancel_label: &'static str,
        snaps: ConfirmSnapshots,
        window: Option<&Window>,
    ) -> Stateful<Div> {
        self.render_with_fill(false, Some(cancel_label.into()), Some(snaps), None, window)
    }

    fn render_with_fill(
        self,
        destructive: bool,
        custom_cancel: Option<SharedString>,
        snaps: Option<ConfirmSnapshots>,
        extra: Option<AnyElement>,
        window: Option<&Window>,
    ) -> Stateful<Div> {
        let Self {
            ids,
            palette,
            focus,
            writable,
            ..
        } = self;
        let dialog_parent = snaps.is_none().then(|| ui::snap_id!("{}", ids.dialog));
        let close_parent = snaps.is_none().then(|| ui::snap_id!("{}", ids.close));
        let (dialog_snap, close_snap, cancel_snap, confirm_snap) = match snaps {
            Some(snaps) => (snaps.dialog, snaps.close, snaps.cancel, snaps.confirm),
            None => (
                ui::snap_id!("{}", ids.dialog),
                ui::snap_id!("{}", ids.close),
                ui::snap_id!("{}", ids.cancel),
                ui::snap_id!("{}", ids.confirm),
            ),
        };
        let focused = |handle: &FocusHandle| window.is_some_and(|window| handle.is_focused(window));
        let locale = Locale::parse(self.language);
        let close_label = Key::SettingsGeneralClose.t(locale);
        let cancel_label: SharedString =
            custom_cancel.unwrap_or_else(|| Key::SettingsGeneralCancel.t(locale).into());
        let tokens = theme_tokens_for(self.theme);
        let panel_bg = theme_color(
            tokens,
            "--affine-background-overlay-panel-color",
            tokens.background_overlay_panel,
        );
        let colors = dialog_colors(self.theme);
        let border = colors.border;
        let confirm_fill = if destructive {
            token_color(tokens, "--affine-v2-button-error")
        } else {
            colors.primary
        };
        let ring = focus_ring(colors.primary_border);
        // An opaque fill covers the part of the shadow inside the button.
        let surface = panel_bg.blend(colors.secondary);
        let close = div()
            .id(ids.close)
            .snapshot(close_snap, dialog_parent.clone())
            .snapshot_text(close_label)
            .snapshot_focused(focused(&focus.close))
            .track_focus(&focus.close)
            .tab_index(0)
            .absolute()
            .top(px(22.0))
            .right(px(20.0))
            .w(px(24.0))
            .h(px(24.0))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(4.0))
            .cursor_pointer()
            .bg(panel_bg)
            .hover(move |style| style.bg(panel_bg.blend(palette.hover_overlay)))
            .focus_visible(ring)
            .on_click(click(&self.dismiss))
            .child(
                svg()
                    .snapshot(ids.close_icon, close_parent)
                    .data(icons::CLOSE.svg.as_bytes())
                    .size(px(20.0))
                    .flex_shrink(0.0)
                    .text_color(palette.text_secondary),
            );
        let heading = div()
            .snapshot(ids.title, dialog_parent.clone())
            .snapshot_text(self.title.clone())
            .flex_shrink(0.0)
            .mr(px(24.0))
            .mb(px(12.0))
            .text_size(px(18.0))
            .line_height(px(26.0))
            .font_weight(FontWeight::SEMIBOLD)
            .child(self.title.clone());
        let content = div()
            .snapshot(ids.description, dialog_parent.clone())
            .snapshot_text(self.description.clone())
            .text_size(px(14.0))
            .line_height(px(22.0))
            .child(self.description.clone());
        let body = self
            .scroll
            .viewport(content, self.entity)
            .snapshot(ids.body, dialog_parent.clone())
            .snapshot_text(self.description);

        let footer_button =
            |id: &'static str, snap: SnapshotId, label: SharedString, handle: &FocusHandle| {
                div()
                    .id(id)
                    .snapshot(snap, dialog_parent.clone())
                    .snapshot_text(label.clone())
                    .snapshot_focused(focused(handle))
                    .track_focus(handle)
                    .flex()
                    .flex_shrink(0.0)
                    .items_center()
                    .justify_center()
                    .h(px(28.0))
                    .px(px(12.0))
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(border)
                    .text_size(px(TYPOGRAPHY.font_xs_px))
                    .line_height(px(20.0))
                    .font_weight(FontWeight::MEDIUM)
                    .child(label)
            };
        let cancel = footer_button(ids.cancel, cancel_snap, cancel_label, &focus.cancel)
            .tab_index(0)
            .bg(surface)
            .text_color(palette.text_primary)
            .cursor_pointer()
            .hover(move |style| style.bg(surface.blend(palette.hover_overlay)))
            .focus(ring)
            .on_click(click(&self.dismiss));
        // The confirm button keeps its focus handle in a read-only workspace, so the keys stay
        // inside a confirmation whose workspace turns read-only while it is open.
        let confirm = footer_button(
            ids.confirm,
            confirm_snap,
            self.confirm_label,
            &focus.confirm,
        )
        .bg(confirm_fill)
        .text_color(ui::white());
        let confirm = if writable {
            confirm
                .tab_index(0)
                .cursor_pointer()
                .hover(move |style| style.bg(confirm_fill.blend(palette.hover_overlay)))
                .focus(ring)
                .on_click(click(&self.confirm))
        } else {
            confirm.opacity(0.5)
        };
        let mut footer = div()
            .flex()
            .flex_wrap()
            .flex_shrink(0.0)
            .pt(px(if extra.is_some() { 20.0 } else { 40.0 }))
            .gap(px(20.0))
            .child(cancel)
            .child(confirm);
        footer.style().margin.top = Some(ui::Length::Auto);
        footer.style().justify_content = Some(ui::JustifyContent::FlexEnd);

        let (width, height) = self.viewport;
        let max_height = (height - 32.0).max(0.0);
        let mut card = div()
            .id(ids.dialog)
            .snapshot(dialog_snap, Some(ui::snap_id!("desktop.shell.root")))
            .snapshot_text(self.title)
            .relative()
            .w(px((width - 20.0).clamp(0.0, 480.0)))
            .min_h(px(194.0_f32.min(max_height)))
            .overflow_hidden()
            .flex()
            .flex_col()
            .px(px(24.0))
            .py(px(20.0))
            .rounded(px(12.0))
            .bg(panel_bg)
            .shadow(theme_shadow(self.theme, "--affine-popover-shadow"))
            .text_color(palette.text_primary)
            .occlude()
            .child(close)
            .child(heading)
            .child(body)
            .children(extra)
            .child(footer);
        card.style().max_size.height = Some(px(max_height).into());
        card
    }
}

/// Closes the top layer of the window's dismiss stack on a left press of a backdrop, as the
/// Web `onPointerDownOutside` does. A press that starts on a card and ends on the backdrop
/// closes nothing.
pub(crate) fn backdrop_press<E: InteractiveElement>(mask: E) -> E {
    mask.on_mouse_down(ui::MouseButton::Left, |_, window, app| {
        app.stop_propagation();
        ui_kit::DismissStack::dismiss_top_for(ui_kit::DismissReason::Backdrop, window, app);
    })
}

/// Floats `card` over the whole window above a backdrop, as one layer of the dismiss stack:
/// `Escape` and a press on the backdrop run `dismiss`, unless the layer is `persistent`. `layer`
/// is the element that fills the window, with the keys and focus of its caller.
pub(crate) fn float_confirm(
    layer: Stateful<Div>,
    backdrop: &'static str,
    card: Stateful<Div>,
    (palette, viewport): (DesktopPalette, ui::Size<ui::Pixels>),
    (dismiss, persistent): (&ConfirmAction, bool),
) -> AnyElement {
    let modal = crate::motion::modal_enter_layer(
        (ui::ElementId::from("confirm-modal"), backdrop),
        ui_kit::motion::MODAL_FADE_SCALE,
        move |mask_style, card_style, _, _| {
            let mut mask = div()
                .id(backdrop)
                .absolute()
                .inset_0()
                .occlude()
                .bg(palette.scrim);
            if !persistent {
                mask = backdrop_press(mask);
            }
            layer
                .w(viewport.width)
                .h(viewport.height)
                .relative()
                .flex()
                .items_center()
                .justify_center()
                .font_family(FONT_SANS)
                .text_color(palette.text_primary)
                .child(mask_style.wrap(
                    mask.into_any_element(),
                    crate::motion::OverlayTransform::MASK_FADE,
                ))
                .child(card_style.wrap(
                    card.into_any_element(),
                    crate::motion::OverlayTransform::MODAL_FADE_SCALE,
                ))
                .into_any_element()
        },
    );
    let dismiss = Rc::clone(dismiss);
    ui::deferred(
        ui::anchored().position(ui::point(px(0.0), px(0.0))).child(
            ui_kit::dismiss_layer(backdrop, modal, move |window, app| dismiss(window, app))
                .blocking(true)
                .persistent(persistent),
        ),
    )
    .priority(1)
    .into_any_element()
}

#[cfg(test)]
mod tests {
    use ui::Hsla;
    use ui_tokens::ThemeMode;

    use super::dialog_colors;
    use crate::{theme_tokens_for, token_color};

    #[test]
    fn both_themes_define_the_shared_dialog_tokens() {
        for mode in [ThemeMode::Light, ThemeMode::Dark] {
            let colors = dialog_colors(mode);
            let tokens = theme_tokens_for(mode);
            for (name, color) in [
                ("border", colors.border),
                ("primary border", colors.primary_border),
                ("secondary", colors.secondary),
                ("primary", colors.primary),
                ("input", colors.input),
                ("error", token_color(tokens, "--affine-v2-button-error")),
                ("icon", token_color(tokens, "--affine-v2-icon-primary")),
                (
                    "overlay panel",
                    token_color(tokens, "--affine-v2-layer-background-overlayPanel"),
                ),
                ("white 80", token_color(tokens, "--affine-white-80")),
            ] {
                assert_ne!(color, Hsla::default(), "{mode:?}: {name}");
            }
        }
    }
}
