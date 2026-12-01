//! The scroll viewport of the settings pages, menus, and navigation.

use std::{cell::Cell, rc::Rc};

use blocksuite_editor::scroll::{ScrollAxis, wheel_delta};
use ui::{
    App, Div, InteractiveElement, IntoElement, ParentElement, Stateful, Styled, Window, div, px,
};

use super::MODAL_ID;

#[derive(Clone)]
pub(crate) struct ScrollRegion {
    pub(super) axis: Rc<Cell<ScrollAxis>>,
    pub(super) viewport: Rc<Cell<ui::Bounds<ui::Pixels>>>,
    pending_reveal: Rc<Cell<Option<(f32, f32)>>>,
}

impl ScrollRegion {
    pub(crate) fn use_state(state_id: &'static str, window: &mut Window, app: &mut App) -> Self {
        window
            .use_keyed_state(state_id, app, |_, _| Self {
                axis: Rc::new(Cell::new(ScrollAxis::default())),
                viewport: Rc::new(Cell::new(ui::Bounds::default())),
                pending_reveal: Rc::new(Cell::new(None)),
            })
            .read(app)
            .clone()
    }

    pub(super) fn scrollbar(
        &self,
        id: &'static str,
        thumb_id: ui::SnapshotId,
        theme: &ui_tokens::ThemeTokens,
        app: &App,
    ) -> impl IntoElement + use<> {
        let axis = self.axis.clone();
        let range = self.axis.clone();
        ui::ViewElement::new(ui_kit::vertical_scrollbar::VerticalScrollbar {
            id,
            thumb_id,
            range: move || (range.get().offset, range.get().max),
            thumb: crate::theme_color(theme, "--affine-divider-color", theme.border),
            hover_thumb: crate::theme_color(theme, "--affine-icon-color", theme.text_primary),
            track: crate::theme_color(
                theme,
                "--affine-background-secondary-color",
                theme.background_secondary,
            ),
            border: crate::theme_color(theme, "--affine-border-color", theme.border),
            now_ms: crate::motion::now_ms(app),
            policy: crate::motion::policy(app),
            on_scroll: move |offset, window: &mut Window, _app: &mut App| {
                let old = axis.get();
                let next = ScrollAxis::new(offset, old.max);
                if next != old {
                    axis.set(next);
                    window.refresh();
                }
            },
        })
    }

    pub(super) fn offset(&self) -> f32 {
        self.axis.get().offset
    }

    pub(super) fn reset(&self) {
        self.axis.set(ScrollAxis::default());
        self.pending_reveal.set(None);
    }

    pub(super) fn reveal_on_layout(&self, top: f32, height: f32) {
        self.pending_reveal.set(Some((top, height)));
    }

    pub(super) fn reveal_end(&self) {
        let max = self.axis.get().max;
        self.axis.set(ScrollAxis::new(max, max));
    }

    pub(super) fn reveal(&self, top: f32, height: f32) {
        let axis = self.axis.get();
        let viewport = f32::from(self.viewport.get().size.height);
        let offset = if top < axis.offset {
            top
        } else {
            axis.offset.max(top + height - viewport)
        };
        self.axis.set(ScrollAxis::new(offset, axis.max));
    }

    fn scroll_handler(&self) -> impl Fn(&ui::ScrollEvent, &mut Window, &mut App) + use<> {
        let axis = self.axis.clone();
        move |event, window, app| {
            let mut scroll = axis.get();
            let (_, dy) = wheel_delta(event, 0.0);
            if scroll.apply(dy) {
                axis.set(scroll);
                window.refresh();
            }
            app.stop_propagation();
        }
    }
}

pub(crate) fn scroll_area(id: &'static str, region: &ScrollRegion, body: Div) -> Stateful<Div> {
    scroll_area_snap(id, ui::snap_id!("{id}"), region, body)
}

pub(super) fn scroll_area_snap(
    id: &'static str,
    snap: ui::SnapshotId,
    region: &ScrollRegion,
    body: Div,
) -> Stateful<Div> {
    div()
        .id(id)
        .snapshot(snap, Some(ui::snap_id!("{MODAL_ID}")))
        .flex()
        .flex_col()
        .min_h_0()
        .overflow_hidden()
        .on_scroll(region.scroll_handler())
        .snapshot_scroll_range(
            ui::point(px(0.0), px(region.axis.get().offset)),
            ui::point(px(0.0), px(region.axis.get().max)),
        )
        .child(ScrollBody {
            body: body.into_any_element(),
            region: region.clone(),
        })
}

struct ScrollBody {
    body: ui::AnyElement,
    region: ScrollRegion,
}

impl ui::Element for ScrollBody {
    type RequestLayoutState = ();
    type PrepaintState = ();
    fn id(&self) -> Option<ui::ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&ui::GlobalElementId>,
        _: Option<&ui::InspectorElementId>,
        window: &mut Window,
        app: &mut App,
    ) -> (ui::LayoutId, ()) {
        (self.body.request_layout(window, app), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&ui::GlobalElementId>,
        _: Option<&ui::InspectorElementId>,
        bounds: ui::Bounds<ui::Pixels>,
        _: &mut (),
        window: &mut Window,
        app: &mut App,
    ) {
        let viewport = window.content_mask().bounds;
        let max = f32::from(bounds.size.height - viewport.size.height);
        let axis = self.region.axis.get();
        let next = ScrollAxis::new(axis.offset, max);
        self.region.axis.set(next);
        // The render of this frame read the old range: render the view again on the next frame,
        // so that the scroll range and the wheel use the height that the body has now. A
        // refresh would do nothing here, because the window draws.
        if next.max != axis.max {
            window.request_animation_frame();
        }
        self.region.viewport.set(viewport);
        if let Some((top, height)) = self.region.pending_reveal.take() {
            self.region.reveal(top, height);
        }
        let offset = self.region.axis.get().offset;
        window.with_element_offset(ui::point(px(0.0), px(-offset)), |window| {
            self.body.prepaint(window, app);
        });
    }

    fn paint(
        &mut self,
        _: Option<&ui::GlobalElementId>,
        _: Option<&ui::InspectorElementId>,
        _: ui::Bounds<ui::Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut Window,
        app: &mut App,
    ) {
        self.body.paint(window, app);
    }
}
