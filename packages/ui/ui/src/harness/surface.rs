//! The snapshot surface stack: the ordered segments that key the element
//! snapshots of one surface apart from those of another in the same frame.

use crate::{SharedString, fast::retained::FastPaintIndex};
use frame_audit::{DebugElementSnapshot, FrameSnapshot, frame_key};

/// Owner recorded for an overlay whose host declared none.
const UNKNOWN_OWNER: &str = "unknown";

#[derive(Clone, Debug, PartialEq)]
struct Segment {
    name: SharedString,
    /// `Some` for an overlay: the owner key that its host declared, if any.
    overlay_owner: Option<Option<SharedString>>,
}

/// The surfaces around the element that paints now, outermost first.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct SurfaceStack(Vec<Segment>);

/// A surface that an element opens around itself and its descendants.
#[derive(Clone, Debug)]
pub(crate) struct SurfaceSpec(Segment);

/// The surface stack where a paint index stood. Two marks are always equal:
/// a mark tells how the snapshots after the index were keyed, and paint
/// indices compare as places in the frame's lists.
#[derive(Clone, Debug, Default)]
pub(crate) struct SurfaceMark(pub(crate) SurfaceStack);

impl PartialEq for SurfaceMark {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

/// The surface an element opens, if any.
pub(crate) type SurfaceSlot = Option<Box<SurfaceSpec>>;

pub(crate) fn surface_slot(
    name: impl Into<SharedString>,
    overlay_owner: Option<Option<SharedString>>,
) -> SurfaceSlot {
    Some(Box::new(SurfaceSpec(Segment {
        name: name.into(),
        overlay_owner,
    })))
}

impl SurfaceStack {
    /// Pushes a segment and returns the depth to truncate back to.
    pub(crate) fn push(
        &mut self,
        name: impl Into<SharedString>,
        overlay_owner: Option<Option<SharedString>>,
    ) -> usize {
        self.0.push(Segment {
            name: name.into(),
            overlay_owner,
        });
        self.0.len() - 1
    }

    /// Pushes the surface of `slot`, if any, and returns the depth to
    /// truncate back to.
    pub(crate) fn enter(&mut self, slot: &SurfaceSlot) -> usize {
        let depth = self.0.len();
        if let Some(spec) = slot {
            self.0.push(spec.0.clone());
        }
        depth
    }

    pub(crate) fn truncate(&mut self, depth: usize) {
        self.0.truncate(depth);
    }

    fn segments(&self) -> Vec<String> {
        self.0.iter().map(|s| s.name.to_string()).collect()
    }

    /// Keys `snap` by the surfaces around it. A parent ID resolves to the
    /// innermost surface whose element of that local ID `frame` already
    /// holds, else stays as given. Inside an overlay the snapshot carries the
    /// declared owner of the innermost overlay, or `"unknown"`.
    pub(crate) fn place(
        &self,
        snap: DebugElementSnapshot,
        frame: &FrameSnapshot,
    ) -> DebugElementSnapshot {
        if self.0.is_empty() {
            return snap;
        }
        let segments = self.segments();
        let parent = snap.parent_id.as_ref().map(|parent| {
            (0..=segments.len())
                .rev()
                .map(|depth| frame_key(&segments[..depth], parent))
                .find(|key| frame.elements.get_key(key).is_some())
                .unwrap_or_else(|| parent.clone())
        });
        let owner = self.0.iter().rev().find_map(|s| s.overlay_owner.as_ref());
        let mut snap = snap.with_surface(segments);
        snap.parent_id = parent;
        if let Some(owner) = owner {
            snap.owner = Some(owner.as_deref().unwrap_or(UNKNOWN_OWNER).to_owned());
        }
        snap
    }
}

impl SurfaceMark {
    /// This mark with its base `from` replaced by `to`, for a paint index
    /// that moves with a subtree painted again from an earlier frame.
    pub(crate) fn rebase(&self, from: &FastPaintIndex, to: &FastPaintIndex) -> SurfaceMark {
        let (from, to) = (&from.snapshot_surfaces.0.0, &to.snapshot_surfaces.0.0);
        let inner = self.0.0.get(from.len()..).unwrap_or_default();
        SurfaceMark(SurfaceStack(to.iter().chain(inner).cloned().collect()))
    }

    /// Moves `snap`, recorded after this mark in an earlier frame, to the
    /// surfaces `new` around the subtree that paints it again.
    pub(crate) fn rekey(
        &self,
        new: &SurfaceStack,
        snap: &DebugElementSnapshot,
    ) -> DebugElementSnapshot {
        let old = &self.0;
        let mut snap = snap.clone();
        if old == new {
            return snap;
        }
        let (old_segments, new_segments) = (old.segments(), new.segments());
        if let Some(parent) = snap.parent_id.take() {
            let old_prefix = frame_key(&old_segments, "");
            snap.parent_id = Some(match parent.strip_prefix(&old_prefix) {
                Some(rest) if !old_segments.is_empty() => frame_key(&new_segments, rest),
                _ => parent,
            });
        }
        let inner = snap.surface.get(old_segments.len()..).unwrap_or_default();
        let surface = new_segments.iter().chain(inner).cloned().collect();
        snap.with_surface(surface)
    }
}

#[cfg(test)]
mod tests {
    use crate::{
        AnyElement, App, AppContext, Application, Bounds, Context, Element, ElementId,
        GlobalElementId, HeadlessPlatform, InspectorElementId, IntoElement, LayoutId,
        ParentElement, Pixels, Render, SharedString, Styled, Window, WindowBounds, WindowOptions,
        deferred, div, point, prelude::*, px, size,
    };

    /// Paints its child inside `Window::with_snapshot_surface`.
    struct Scoped(crate::SnapshotId, AnyElement);

    impl Element for Scoped {
        type RequestLayoutState = ();
        type PrepaintState = ();

        fn id(&self) -> Option<ElementId> {
            None
        }

        fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
            None
        }

        fn request_layout(
            &mut self,
            _: Option<&GlobalElementId>,
            _: Option<&InspectorElementId>,
            window: &mut Window,
            app: &mut App,
        ) -> (LayoutId, ()) {
            (self.1.request_layout(window, app), ())
        }

        fn prepaint(
            &mut self,
            _: Option<&GlobalElementId>,
            _: Option<&InspectorElementId>,
            _: Bounds<Pixels>,
            _: &mut (),
            window: &mut Window,
            app: &mut App,
        ) {
            let child = &mut self.1;
            window.with_snapshot_surface(self.0.clone(), |window| child.prepaint(window, app));
        }

        fn paint(
            &mut self,
            _: Option<&GlobalElementId>,
            _: Option<&InspectorElementId>,
            _: Bounds<Pixels>,
            _: &mut (),
            _: &mut (),
            window: &mut Window,
            app: &mut App,
        ) {
            let child = &mut self.1;
            window.with_snapshot_surface(self.0.clone(), |window| child.paint(window, app));
        }
    }

    struct Panes;

    impl Render for Panes {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let row = |w: f32| {
                div()
                    .w(px(w))
                    .h(px(20.0))
                    .snapshot(crate::snap_id!("row"), Some(crate::snap_id!("root")))
            };
            let popup = div()
                .snapshot_overlay(crate::snap_id!("overlay.popup"), None)
                .child(
                    div()
                        .size(px(30.0))
                        .snapshot(crate::snap_id!("item"), Some(crate::snap_id!("row"))),
                );
            div()
                .size_full()
                .snapshot(crate::snap_id!("root"), None)
                .child(
                    div()
                        .snapshot_surface(crate::snap_id!("pane.0"))
                        .child(row(40.0)),
                )
                .child(
                    div()
                        .snapshot_surface(crate::snap_id!("pane.1"))
                        .child(row(50.0))
                        .child(Scoped(
                            crate::snap_id!("peek"),
                            row(60.0).into_any_element(),
                        ))
                        .child(deferred(popup)),
                )
        }
    }

    #[test]
    fn nested_surfaces_key_equal_ids_apart_and_deferred_overlays_keep_their_surface() {
        let platform = HeadlessPlatform::new(400, 300, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
        let window = app
            .update(|cx| {
                cx.open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            point(px(0.0), px(0.0)),
                            size(px(400.0), px(300.0)),
                        ))),
                        ..Default::default()
                    },
                    |_, cx| cx.new(|_| Panes),
                )
            })
            .expect("open window");
        platform.run_until_parked();
        platform.windows()[0].request_frame();
        platform.run_until_parked();
        let frame = app
            .update(|cx| window.update(cx, |_, w, _| w.frame_snapshot().clone()))
            .expect("snapshot");
        assert!(
            frame.repeated_ids().is_empty(),
            "{:?}",
            frame.repeated_ids()
        );
        let rows: Vec<_> = frame
            .elements
            .values()
            .map(|el| {
                (
                    el.id.as_str(),
                    el.local_id.as_str(),
                    el.parent_id.as_deref(),
                    el.owner.as_deref(),
                    el.bounds.width,
                )
            })
            .collect();
        assert_eq!(
            rows,
            [
                ("pane.0/row", "row", Some("root"), None, 40.0),
                (
                    "pane.1/overlay.popup/item",
                    "item",
                    Some("pane.1/row"),
                    Some("unknown"),
                    30.0
                ),
                ("pane.1/peek/row", "row", Some("root"), None, 60.0),
                ("pane.1/row", "row", Some("root"), None, 50.0),
                ("root", "root", None, None, 400.0),
            ]
        );
        assert!(frame.resolve("row").is_err());
        assert_eq!(frame.resolve("item").map(|el| el.bounds.width), Ok(30.0));
    }

    #[test]
    fn dirty_view_keeps_its_snapshot_surface_during_splice() {
        use std::{cell::Cell, rc::Rc};

        struct Child(bool);
        impl Render for Child {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div()
                    .size(px(80.0))
                    .child(
                        div()
                            .size(px(20.0))
                            .snapshot(crate::snap_id!("row"), None)
                            .snapshot_focused(self.0),
                    )
                    .child(deferred(
                        div()
                            .size(px(20.0))
                            .snapshot(crate::snap_id!("popup"), None)
                            .snapshot_focused(self.0),
                    ))
            }
        }

        struct Root {
            child: crate::Entity<Child>,
            renders: Rc<Cell<usize>>,
        }
        impl Render for Root {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                self.renders.set(self.renders.get() + 1);
                div()
                    .size_full()
                    .snapshot_surface(crate::snap_id!("pane.0"))
                    .child(
                        self.child
                            .clone()
                            .cached(crate::StyleRefinement::default().size(px(80.0))),
                    )
                    .child(
                        div()
                            .size(px(20.0))
                            .snapshot(crate::snap_id!("sibling"), None),
                    )
            }
        }

        let platform = HeadlessPlatform::new(400, 300, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
        let renders = Rc::new(Cell::new(0));
        let (child, window) = app.update(|cx| {
            let child = cx.new(|_| Child(false));
            let window = cx
                .open_window(WindowOptions::default(), |_, cx| {
                    cx.new(|_| Root {
                        child: child.clone(),
                        renders: renders.clone(),
                    })
                })
                .expect("open window");
            (child, window)
        });
        platform.run_until_parked();
        platform.windows()[0].request_frame();
        let start = renders.get();

        app.update(|cx| {
            child.update(cx, |child, cx| {
                child.0 = true;
                cx.notify();
            })
        });
        platform.run_until_parked();
        platform.windows()[0].request_frame();

        assert_eq!(renders.get(), start);
        let frame = app
            .update(|cx| window.update(cx, |_, window, _| window.frame_snapshot().clone()))
            .expect("snapshot");
        for id in ["row", "popup"] {
            let snapshot = frame.elements.get_key(&format!("pane.0/{id}")).expect(id);
            assert!(snapshot.focused, "{id} was not rebuilt");
        }
        assert!(frame.elements.get_key("pane.0/sibling").is_some());
        assert!(frame.repeated_ids().is_empty());
    }

    #[test]
    fn spliced_panes_keep_snapshot_keys_when_a_copied_view_becomes_dirty() {
        use std::{cell::Cell, rc::Rc};

        struct Row(bool);
        impl Render for Row {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div()
                    .size(px(20.0))
                    .snapshot(crate::snap_id!("row"), None)
                    .snapshot_focused(self.0)
            }
        }

        struct Root {
            rows: [crate::Entity<Row>; 3],
            renders: Rc<Cell<usize>>,
        }
        impl Render for Root {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                self.renders.set(self.renders.get() + 1);
                let row = |i: usize| {
                    self.rows[i]
                        .clone()
                        .cached(crate::StyleRefinement::default().size(px(20.0)))
                };
                div()
                    .size_full()
                    .flex()
                    .child(
                        div()
                            .snapshot_surface(crate::snap_id!("pane.0"))
                            .child(row(0)),
                    )
                    .child(
                        div()
                            .snapshot_surface(crate::snap_id!("pane.1"))
                            .child(row(1))
                            .child(
                                div()
                                    .snapshot_surface(crate::snap_id!("nested"))
                                    .child(row(2)),
                            ),
                    )
            }
        }

        let platform = HeadlessPlatform::new(400, 300, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
        let renders = Rc::new(Cell::new(0));
        let (rows, window) = app.update(|cx| {
            let rows = std::array::from_fn(|_| cx.new(|_| Row(false)));
            let window = cx
                .open_window(WindowOptions::default(), |_, cx| {
                    cx.new(|_| Root {
                        rows: rows.clone(),
                        renders: renders.clone(),
                    })
                })
                .expect("open window");
            (rows, window)
        });
        platform.run_until_parked();
        let headless = &platform.windows()[0];
        headless.request_frame();
        let start = renders.get();

        let keys = ["pane.0/row", "pane.1/row", "pane.1/nested/row"];
        for (dirty, focused) in [
            (&rows[..2], [true, true, false]),
            (&rows[2..], [true, true, true]),
        ] {
            app.update(|cx| {
                for row in dirty {
                    row.update(cx, |row, cx| {
                        row.0 = true;
                        cx.notify();
                    });
                }
            });
            platform.run_until_parked();
            headless.request_frame();
            assert_eq!(renders.get(), start);
            let frame = app
                .update(|cx| window.update(cx, |_, window, _| window.frame_snapshot().clone()))
                .expect("snapshot");
            assert!(frame.repeated_ids().is_empty());
            for (key, focused) in keys.into_iter().zip(focused) {
                assert_eq!(
                    frame.elements.get_key(key).expect(key).focused,
                    focused,
                    "{key}"
                );
            }
        }
    }

    #[test]
    fn retained_view_takes_the_new_outer_surface_when_the_surface_changes() {
        use std::{cell::Cell, rc::Rc};

        struct Leaf(bool);
        impl Render for Leaf {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div()
                    .size(px(20.0))
                    .snapshot(crate::snap_id!("row"), None)
                    .snapshot_focused(self.0)
                    .child(deferred(
                        div()
                            .size(px(10.0))
                            .snapshot(crate::snap_id!("popup"), None)
                            .snapshot_focused(self.0),
                    ))
            }
        }

        struct Middle {
            leaf: crate::Entity<Leaf>,
            cached: bool,
            renders: Rc<Cell<usize>>,
        }
        impl Render for Middle {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                self.renders.set(self.renders.get() + 1);
                let leaf = if self.cached {
                    self.leaf
                        .clone()
                        .cached(crate::StyleRefinement::default().size(px(20.0)))
                        .into_any_element()
                } else {
                    self.leaf.clone().into_any_element()
                };
                div().size(px(40.0)).child(leaf)
            }
        }

        struct Outer {
            middle: crate::Entity<Middle>,
            cached: bool,
            surface_b: bool,
            renders: Rc<Cell<usize>>,
        }
        impl Render for Outer {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                self.renders.set(self.renders.get() + 1);
                let surface = if self.surface_b {
                    crate::snap_id!("B")
                } else {
                    crate::snap_id!("A")
                };
                let middle = if self.cached {
                    self.middle
                        .clone()
                        .cached(crate::StyleRefinement::default().size(px(40.0)))
                        .into_any_element()
                } else {
                    self.middle.clone().into_any_element()
                };
                div().size_full().snapshot_surface(surface).child(middle)
            }
        }

        // With the leaf unchanged, the middle view is drawn again from last
        // frame. With the leaf changed, it is spliced around its leaf.
        for (cached, leaf_changed) in [(false, false), (false, true), (true, false), (true, true)] {
            let case = format!("cached: {cached}, leaf changed: {leaf_changed}");
            let platform = HeadlessPlatform::new(400, 300, 1.0);
            let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
            let outer_renders = Rc::new(Cell::new(0));
            let middle_renders = Rc::new(Cell::new(0));
            let (leaf, outer, window) = app.update(|cx| {
                let leaf = cx.new(|_| Leaf(false));
                let middle = cx.new(|_| Middle {
                    leaf: leaf.clone(),
                    cached,
                    renders: middle_renders.clone(),
                });
                let mut outer = None;
                let window = cx
                    .open_window(WindowOptions::default(), |window, cx| {
                        window.set_view_retention(true);
                        let view = cx.new(|_| Outer {
                            middle,
                            cached,
                            surface_b: false,
                            renders: outer_renders.clone(),
                        });
                        outer = Some(view.clone());
                        view
                    })
                    .expect("open window");
                (leaf, outer.unwrap(), window)
            });
            platform.run_until_parked();
            let headless = &platform.windows()[0];
            headless.request_frame();

            // Each step draws the outer view again on the surface `B` or not,
            // and sets the leaf to `focused` if the leaf changes.
            for (step, (surface_b, focused)) in
                [(false, true), (true, false)].into_iter().enumerate()
            {
                let focused = leaf_changed && focused;
                let case = format!("{case}, step {step}");
                let outer_before = outer_renders.get();
                let middle_before = middle_renders.get();
                app.update(|cx| {
                    outer.update(cx, |outer, cx| {
                        outer.surface_b = surface_b;
                        cx.notify();
                    });
                    if leaf_changed {
                        leaf.update(cx, |leaf, cx| {
                            leaf.0 = focused;
                            cx.notify();
                        });
                    }
                });
                platform.run_until_parked();
                headless.request_frame();

                assert_eq!(outer_renders.get(), outer_before + 1, "{case}");
                // The middle view is built again only when the surface changes.
                assert_eq!(middle_renders.get() > middle_before, surface_b, "{case}");
                let frame = app
                    .update(|cx| window.update(cx, |_, window, _| window.frame_snapshot().clone()))
                    .expect("snapshot");
                assert!(frame.repeated_ids().is_empty(), "{case}");
                let (now, before) = if surface_b { ("B", "A") } else { ("A", "B") };
                for id in ["row", "popup"] {
                    assert!(
                        frame.elements.get_key(&format!("{before}/{id}")).is_none(),
                        "{case}"
                    );
                    let snapshot = frame
                        .elements
                        .get_key(&format!("{now}/{id}"))
                        .unwrap_or_else(|| panic!("{case}: {now}/{id}"));
                    assert_eq!(snapshot.focused, focused, "{case}: {id}");
                }
            }
        }
    }
}
