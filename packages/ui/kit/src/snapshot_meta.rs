//! Snapshot evidence that a view gives a frame and a harness host writes into
//! the frame snapshot: whether a one-line label fits its control
//! (`text_metrics`), and the semantic states of a control (`state`).
//!
//! A view adds [`snapshot_meta`] as a child of an element in the same
//! snapshot surfaces as the element that the evidence is for (its owner). The
//! child is a zero-size marker whose local ID is [`META_MARKER`] followed by
//! the local ID of the owner, so the evidence goes with the frame that drew it
//! and with the exact key of its owner: equal local IDs in two panes keep
//! their own evidence, and a frame that draws no marker has none. Without
//! snapshot support the function returns `None` and never calls its closure.
//!
//! A harness host calls [`apply_snapshot_meta`] on each frame snapshot that it
//! reads. It moves the evidence of each marker to its owner and removes the
//! markers. A marker whose owner is not in the frame changes nothing, so the
//! values stay unmeasured.

use ui::{AnyElement, SharedString, SnapshotId, div, harness::SnapshotStorage, prelude::*, px};

/// The local ID prefix of the evidence markers.
pub const META_MARKER: &str = "meta~";

/// How a one-line label sits in its control, in logical pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TextFit {
    /// Width of the label shaped in full.
    pub natural_width: f32,
    /// Space before the label in the control: the padding and the icon with
    /// its gap.
    pub leading: f32,
    /// Space after the label in the control: the chevron with its gap and the
    /// padding.
    pub trailing: f32,
    pub ascent: f32,
    pub descent: f32,
    /// The design truncates the label with an ellipsis on purpose.
    pub ellipsis_allowed: bool,
}

/// One semantic state of a control.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SnapshotState {
    Flag(bool),
    /// A text without line breaks, such as the local ID of the submenu that
    /// the control opens.
    Text(SharedString),
}

/// The evidence for one element.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SnapshotMeta {
    pub fit: Option<TextFit>,
    pub states: Vec<(&'static str, SnapshotState)>,
}

impl SnapshotMeta {
    fn encode(&self) -> String {
        let mut out = String::new();
        if let Some(f) = self.fit {
            out.push_str(&format!(
                "fit {} {} {} {} {} {}\n",
                f.natural_width,
                f.leading,
                f.trailing,
                f.ascent,
                f.descent,
                u8::from(f.ellipsis_allowed)
            ));
        }
        for (name, value) in &self.states {
            match value {
                SnapshotState::Flag(flag) => out.push_str(&format!("flag {name} {flag}\n")),
                SnapshotState::Text(text) => out.push_str(&format!("text {name} {text}\n")),
            }
        }
        out
    }
}

/// A zero-size marker that carries `meta` for the element `owner` in the same
/// snapshot surfaces. `None` without snapshot support.
pub fn snapshot_meta(
    owner: &SnapshotId,
    meta: impl FnOnce() -> SnapshotMeta,
) -> Option<AnyElement> {
    if SnapshotStorage::<()>::default().is_empty() {
        return None;
    }
    // `SnapshotId` is `Copy` only without snapshot support, where this never runs.
    let owner: SharedString = Clone::clone(owner).into();
    let marker = div()
        .absolute()
        .w(px(0.0))
        .h(px(0.0))
        .snapshot(ui::snap_id!("{META_MARKER}{owner}"), None)
        .snapshot_text(meta().encode());
    Some(marker.into_any_element())
}

/// Moves the evidence of each marker in `snapshot` to its owner and removes
/// the markers. A fit gives `text_metrics` from the box of the owner: the
/// label is centered in the space between `leading` and `trailing`, and it
/// overflows when its natural width is more than that space. Applying it again
/// changes nothing.
#[cfg(any(test, feature = "harness"))]
pub fn apply_snapshot_meta(snapshot: &mut ui::FrameSnapshot) {
    use ui::harness::SnapshotRect;
    for marker in snapshot.elements.take_local_prefix(META_MARKER) {
        let owner = &marker.local_id()[META_MARKER.len()..];
        let Some(text) = marker.text.as_deref() else {
            continue;
        };
        let Some(evidence) = snapshot.elements.evidence_mut(&marker.surface, owner) else {
            continue;
        };
        let bounds = evidence.bounds;
        for line in text.lines() {
            let mut parts = line.splitn(3, ' ');
            match (parts.next(), parts.next(), parts.next()) {
                (Some("fit"), Some(first), Some(rest)) => {
                    let values: Vec<f32> = std::iter::once(first)
                        .chain(rest.split(' '))
                        .filter_map(|v| v.parse().ok())
                        .collect();
                    let [natural, leading, trailing, ascent, descent, ellipsis] = values[..] else {
                        continue;
                    };
                    let room = (bounds.width - leading - trailing).max(0.0);
                    let shown = natural.min(room);
                    let start = (bounds.width - leading - shown - trailing) * 0.5;
                    let height = ascent + descent;
                    let top = bounds.center_y() - height * 0.5;
                    let metrics = evidence.text_metrics.get_or_insert_with(Default::default);
                    metrics.first_line =
                        SnapshotRect::new(bounds.x + start + leading, top, shown, height);
                    metrics.first_baseline = top + ascent;
                    metrics.line_count = 1;
                    metrics.overflowed = natural > room + 0.5;
                    metrics.ellipsis_allowed = ellipsis != 0.0;
                }
                (Some("flag"), Some(name), Some(value)) => {
                    evidence
                        .state
                        .insert(name.to_owned(), (value == "true").into());
                }
                (Some("text"), Some(name), Some(value)) => {
                    evidence
                        .state
                        .insert(name.to_owned(), value.to_owned().into());
                }
                _ => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ui::{DebugElementSnapshot, FrameSnapshot, harness::SnapshotRect};

    fn marker(owner: &str, meta: &SnapshotMeta, surface: &str) -> DebugElementSnapshot {
        let view = SnapshotRect::new(0.0, 0.0, 400.0, 100.0);
        DebugElementSnapshot::new(
            format!("{META_MARKER}{owner}"),
            SnapshotRect::default(),
            view,
        )
        .with_text(meta.encode())
        .with_surface(vec![surface.into()])
    }

    fn button(id: &str, width: f32, surface: &str) -> DebugElementSnapshot {
        let view = SnapshotRect::new(0.0, 0.0, 400.0, 100.0);
        DebugElementSnapshot::new(id, SnapshotRect::new(10.0, 20.0, width, 24.0), view)
            .with_surface(vec![surface.into()])
    }

    fn state(frame: &FrameSnapshot, key: &str) -> String {
        let state = &frame.elements.get_key(key).unwrap().state;
        state
            .iter()
            .map(|(name, value)| format!("{name}={value:?}"))
            .collect::<Vec<_>>()
            .join(" ")
    }

    #[test]
    fn markers_fill_their_owner_in_the_same_pane_only_and_apply_once() {
        let fit = |natural_width| SnapshotMeta {
            fit: Some(TextFit {
                natural_width,
                leading: 4.0,
                trailing: 16.0,
                ascent: 9.0,
                descent: 3.0,
                ellipsis_allowed: false,
            }),
            states: vec![],
        };
        let flags = |expanded| SnapshotMeta {
            fit: None,
            states: vec![
                ("expanded", SnapshotState::Flag(expanded)),
                ("submenu", SnapshotState::Text("bar.menu".into())),
            ],
        };
        // (pane, box width, natural width, overflowed, shown width, expanded)
        let cases = [
            ("pane.0", 80.0, 40.0, false, 40.0, true),
            ("pane.1", 50.0, 40.0, true, 30.0, false),
            ("pane.2", 60.0, 40.0, false, 40.0, true),
        ];
        let mut frame = FrameSnapshot::new(400.0, 100.0, 1.0);
        for (pane, width, natural, _, _, expanded) in cases {
            frame.record(button("bar.font", width, pane));
            frame.record(marker("bar.font", &fit(natural), pane));
            frame.record(button("bar.toggle", 24.0, pane));
            frame.record(marker("bar.toggle", &flags(expanded), pane));
        }
        // A pane that drew the buttons without markers keeps them unmeasured.
        frame.record(button("bar.font", 80.0, "pane.3"));
        // A marker without its owner changes nothing.
        frame.record(marker("bar.gone", &flags(true), "pane.0"));
        apply_snapshot_meta(&mut frame);
        let once = frame.clone();
        apply_snapshot_meta(&mut frame);
        assert_eq!(frame, once);
        assert!(frame.elements.keys().all(|key| !key.contains(META_MARKER)));
        for (pane, width, _, overflowed, shown, expanded) in cases {
            let el = frame.elements.get_key(&format!("{pane}/bar.font")).unwrap();
            let metrics = el.text_metrics.expect(pane);
            assert_eq!(metrics.overflowed, overflowed, "{pane}");
            assert_eq!(metrics.line_count, 1, "{pane}");
            assert_eq!(metrics.first_line.width, shown, "{pane}");
            assert_eq!(
                metrics.first_line.x,
                10.0 + (width - 20.0 - shown) * 0.5 + 4.0
            );
            assert_eq!((metrics.first_line.y, metrics.first_baseline), (26.0, 35.0));
            assert_eq!(
                state(&frame, &format!("{pane}/bar.toggle")),
                format!("expanded=Flag({expanded}) submenu=Text(\"bar.menu\")")
            );
        }
        let unmarked = frame.elements.get_key("pane.3/bar.font").unwrap();
        assert!(unmarked.text_metrics.is_none() && unmarked.state.is_empty());
    }

    #[test]
    fn snapshot_meta_builds_a_marker_only_with_snapshot_support() {
        let mut called = false;
        let marker = snapshot_meta(&ui::snap_id!("bar.font"), || {
            called = true;
            SnapshotMeta::default()
        });
        assert!(marker.is_some() && called);
    }
}
