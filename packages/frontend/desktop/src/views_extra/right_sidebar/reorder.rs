use blocksuite_editor::edgeless::{PresentationFrame, presentation_frames};
use blocksuite_playground_doc::{
    DocError, DocResult,
    fractional_index::{generate_key_between, generate_n_keys_between},
    read::PageSnapshot,
    session::PageDocSession,
};
use ui::{
    AppContext as _, Div, FocusHandle, Hsla, InteractiveElement, IntoElement, MouseButton,
    ParentElement, Stateful, Styled, Window, div, px,
};
use y_octo::{Any, SessionValue};

#[derive(Clone)]
pub(super) struct ReorderList {
    focus: ui::FocusHandle,
    active: std::rc::Rc<std::cell::Cell<bool>>,
    previous_focus: std::rc::Rc<std::cell::RefCell<Option<FocusHandle>>>,
}

struct ReorderDrag {
    source: String,
    list: ReorderList,
}

impl ui::Render for ReorderDrag {
    fn render(&mut self, _: &mut Window, _: &mut ui::Context<Self>) -> impl IntoElement {
        div()
    }
}

impl ReorderList {
    pub(super) fn new(app: &ui::App) -> Self {
        Self {
            focus: app.focus_handle(),
            active: Default::default(),
            previous_focus: Default::default(),
        }
    }

    fn stop(&self, window: &mut Window, app: &mut ui::App) -> bool {
        if !self.active.replace(false) {
            return false;
        }
        let previous = self.previous_focus.take();
        if self.focus.is_focused(window) {
            if let Some(previous) = previous {
                previous.focus(window, app);
            } else {
                window.blur(app);
            }
        }
        true
    }

    pub(super) fn container(&self, element: Div) -> Div {
        let escape = self.clone();
        let outside = self.clone();
        let inside = self.clone();
        let focus = div()
            .absolute()
            .size(px(0.0))
            .track_focus(&self.focus)
            .on_key_down(move |event, window, app| {
                if event.keystroke.key == "escape"
                    && app.has_active_drag()
                    && escape.stop(window, app)
                {
                    app.stop_propagation();
                    window.prevent_default();
                }
            });
        element
            .child(focus)
            .on_mouse_up_out(MouseButton::Left, move |_, window, app| {
                outside.stop(window, app);
            })
            .on_mouse_up(MouseButton::Left, move |_, window, app| {
                inside.stop(window, app);
            })
    }

    pub(super) fn row(
        &self,
        element: Stateful<Div>,
        id: &str,
        color: Hsla,
        drop: impl Fn(&str, bool, &mut Window, &mut ui::App) + 'static,
    ) -> Stateful<Div> {
        let center = std::rc::Rc::new(std::cell::Cell::new(px(0.0)));
        let center_measure = center.clone();
        let center_drop = center.clone();
        let target = id.to_owned();
        let owner = self.active.clone();
        let accepts = move |drag: &ReorderDrag| {
            drag.source != target && owner.get() && std::rc::Rc::ptr_eq(&owner, &drag.list.active)
        };
        let same_list = self.active.clone();
        let target = id.to_owned();
        let mut element = element.relative().child(
            ui::canvas(
                move |bounds, _, _| center_measure.set(bounds.center().y),
                |_, (), _, _| {},
            )
            .absolute()
            .inset_0(),
        );
        element.interactivity().on_drag(
            ReorderDrag {
                source: id.to_owned(),
                list: self.clone(),
            },
            |drag, _, window, app| {
                drag.list.active.set(true);
                drag.list.previous_focus.replace(window.focused(app));
                drag.list.focus.focus(window, app);
                app.new(|_| ReorderDrag {
                    source: drag.source.clone(),
                    list: drag.list.clone(),
                })
            },
        );
        element
            .drag_over::<ReorderDrag>(move |style, drag, window, _| {
                if !accepts(drag) {
                    return style;
                }
                let style = if window.mouse_position().y < center.get() {
                    style.border_t(px(2.0))
                } else {
                    style.border_b(px(2.0))
                };
                style.border_color(color)
            })
            .on_drop(move |drag: &ReorderDrag, window, app| {
                if std::rc::Rc::ptr_eq(&same_list, &drag.list.active)
                    && drag.list.stop(window, app)
                    && drag.source != target
                {
                    drop(
                        &drag.source,
                        window.mouse_position().y >= center_drop.get(),
                        window,
                        app,
                    );
                }
            })
    }
}

pub(super) fn frame_order_updates(
    snapshot: &PageSnapshot,
    source: &str,
    target: &str,
    after: bool,
) -> DocResult<Option<Vec<(String, String)>>> {
    let mut frames = presentation_frames(snapshot);
    let Some(from) = frames.iter().position(|frame| frame.id == source) else {
        return Ok(None);
    };
    let Some(to) = frames.iter().position(|frame| frame.id == target) else {
        return Ok(None);
    };
    let to = to + usize::from(after) - usize::from(from < to + usize::from(after));
    if from == to {
        return Ok(None);
    }
    let frame = frames.remove(from);
    let key = |frame: &PresentationFrame| {
        snapshot
            .block(&frame.id)?
            .props
            .get("prop:presentationIndex")?
            .as_str()
            .filter(|key| !key.is_empty())
    };
    let lower = to.checked_sub(1).and_then(|index| frames.get(index));
    let upper = frames.get(to);
    let lo = lower.and_then(key);
    let hi = upper.and_then(key);
    let updates = if (lower.is_none() || lo.is_some())
        && (upper.is_none() || hi.is_some())
        && let Ok(index) = generate_key_between(lo, hi)
    {
        vec![(frame.id, index)]
    } else {
        frames.insert(to, frame);
        generate_n_keys_between(None, None, frames.len())
            .map_err(DocError::InvalidState)?
            .into_iter()
            .zip(frames)
            .map(|(index, frame)| (frame.id, index))
            .collect()
    };
    Ok(Some(updates))
}

pub(super) fn write_frame_order(
    updates: Vec<(String, String)>,
    page: &mut PageDocSession,
) -> DocResult {
    page.structural_edit(0, |page| {
        for (id, index) in &updates {
            page.set_block_prop(
                id,
                "prop:presentationIndex",
                SessionValue::Any(Any::String(index.clone())),
                0,
            )?;
        }
        Ok(())
    })?;
    Ok(())
}
