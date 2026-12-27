//! Deterministic headless snapshot, `#[track_caller]` source tracing, and
//! structural UI audit primitives. Snapshot surfaces (`Window::with_snapshot_surface`) key equal element IDs
//! of different panes, peeks, and overlays in one frame apart.
//!
//! The snapshot schema and the audit rules live in the renderer-independent
//! `frame-audit` crate (repository `tools/frame-audit`) and are re-exported
//! here. Full snapshot collection and auditing are active under
//! `#[cfg(any(test, feature = "harness"))]`; non-harness release builds compile
//! down to zero-cost no-op stubs so layout and view code never need inline
//! `#[cfg(...)]` tester branches.

pub use frame_audit::{AuditViolation, SnapshotRect};

/// Storage that occupies no space and holds no elements without snapshot support.
pub type SnapshotStorage<T> = [T; cfg!(any(test, feature = "harness")) as usize];

/// Build child elements that only contribute snapshot regions.
pub fn snapshot_children(
    build: impl FnOnce(&mut Vec<crate::AnyElement>),
) -> Vec<crate::AnyElement> {
    let mut children = Vec::new();
    if cfg!(any(test, feature = "harness")) {
        build(&mut children);
    }
    children
}

#[cfg(any(test, feature = "harness"))]
mod paint;
#[cfg(any(test, feature = "harness"))]
mod surface;

#[cfg(any(test, feature = "harness"))]
pub(crate) use paint::paint_snapshot;
#[cfg(any(test, feature = "harness"))]
pub(crate) use surface::{SurfaceMark, SurfaceSlot, SurfaceStack, surface_slot};

#[cfg(any(test, feature = "harness"))]
mod active {
    use crate::SharedString;
    use std::panic::Location;

    pub use frame_audit::{
        CursorStyle as SnapshotCursor, DebugElementSnapshot, FrameElements, FrameSnapshot,
        PaintSnapshot, ResolveError, audit_frame_snapshot, local_id_of,
    };

    impl From<crate::Bounds<crate::Pixels>> for frame_audit::SnapshotRect {
        fn from(b: crate::Bounds<crate::Pixels>) -> Self {
            let (o, s) = (b.origin, b.size);
            Self::new(o.x.into(), o.y.into(), s.width.into(), s.height.into())
        }
    }

    /// Metadata attached to an element so `Interactivity::paint` records a real
    /// post-layout `DebugElementSnapshot` into `Frame::element_snapshots`.
    #[derive(Clone, Debug)]
    pub(crate) struct SnapshotSpec {
        pub(crate) id: SharedString,
        pub(crate) parent_id: Option<SharedString>,
        pub(crate) callsite: &'static Location<'static>,
        pub(crate) focused: bool,
        pub(crate) text: Option<SharedString>,
    }

    /// Normalizes a `#[track_caller]` file path into a workspace-relative crate
    /// path so snapshots stay byte-identical across OSes and checkout roots.
    pub(crate) fn normalize_callsite_path(raw: &str) -> String {
        let normalized = if raw.contains('\\') {
            std::borrow::Cow::Owned(raw.replace('\\', "/"))
        } else {
            std::borrow::Cow::Borrowed(raw)
        };
        let path = normalized.as_ref();
        if let Some((_, rest)) = find_rightmost_marker(path, "/packages/ui/ui/") {
            return format!("crates/ui/{rest}");
        }
        if let Some((_, rest)) = find_rightmost_marker(path, "/packages/ui/kit/") {
            return format!("crates/kit/{rest}");
        }
        match (
            find_rightmost_marker(path, "/packages/"),
            find_rightmost_marker(path, "/crates/"),
        ) {
            (Some((pkg_idx, pkg_rest)), Some((crate_idx, crate_rest))) => {
                if crate_idx > pkg_idx {
                    format!("crates/{crate_rest}")
                } else {
                    format!("packages/{pkg_rest}")
                }
            }
            (Some((_, pkg_rest)), None) => format!("packages/{pkg_rest}"),
            (None, Some((_, crate_rest))) => format!("crates/{crate_rest}"),
            (None, None) => normalized.into_owned(),
        }
    }

    /// Finds the rightmost `marker` (which starts with `/`) in `path`, or `path`
    /// starting with the marker without its `/`.
    fn find_rightmost_marker<'a>(path: &'a str, marker: &str) -> Option<(usize, &'a str)> {
        if let Some(idx) = path.rfind(marker) {
            return Some((idx + 1, &path[idx + marker.len()..]));
        }
        path.strip_prefix(&marker[1..]).map(|rest| (0, rest))
    }
}

#[cfg(not(any(test, feature = "harness")))]
mod no_surface;
#[cfg(not(any(test, feature = "harness")))]
pub(crate) use no_surface::{SurfaceSlot, SurfaceStack};

#[cfg(not(any(test, feature = "harness")))]
mod active {
    use super::{AuditViolation, SnapshotRect};

    /// Zero-cost no-op snapshot builder used when the `harness` feature is disabled.
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub struct DebugElementSnapshot;

    impl DebugElementSnapshot {
        #[inline]
        pub fn new(_id: &str, _bounds: SnapshotRect, _content_mask: SnapshotRect) -> Self {
            Self
        }

        #[inline]
        pub fn with_parent(self, _parent_id: &str) -> Self {
            self
        }

        #[inline]
        pub fn with_opacity(self, _opacity: f32) -> Self {
            self
        }

        #[inline]
        pub fn with_interactive(self, _interactive: bool) -> Self {
            self
        }

        #[inline]
        pub fn with_focused(self, _focused: bool) -> Self {
            self
        }

        #[inline]
        pub fn with_corner_radius(self, _radius: f32) -> Self {
            self
        }

        #[inline]
        pub fn with_padding(self, _padding: f32) -> Self {
            self
        }

        #[inline]
        pub fn with_text(self, _text: &str) -> Self {
            self
        }
    }

    /// Zero-cost no-op frame snapshot collector used when the `harness` feature is disabled.
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub struct FrameSnapshot(());

    impl FrameSnapshot {
        #[inline]
        pub fn new(_width: f32, _height: f32, _scale_factor: f32) -> Self {
            Self(())
        }

        #[inline]
        pub fn reset(&mut self, _width: f32, _height: f32, _scale_factor: f32) {}

        #[inline]
        pub fn clear(&mut self) {}

        #[inline]
        pub fn record(&mut self, _snapshot: DebugElementSnapshot) {}

        #[inline]
        pub fn debug_element_snapshots(&self) -> Vec<&DebugElementSnapshot> {
            Vec::new()
        }

        #[inline]
        pub fn sources_at(&self, _x: f32, _y: f32) -> Vec<String> {
            Vec::new()
        }
    }

    #[inline]
    pub fn audit_frame_snapshot(_snapshot: &FrameSnapshot) -> Vec<AuditViolation> {
        Vec::new()
    }
}

pub use active::{DebugElementSnapshot, FrameSnapshot, audit_frame_snapshot};
#[cfg(any(test, feature = "harness"))]
pub use active::{FrameElements, PaintSnapshot, ResolveError, local_id_of};
#[cfg(any(test, feature = "harness"))]
pub(crate) use active::{SnapshotCursor, SnapshotSpec, normalize_callsite_path};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_callsite_path_strips_host_prefixes() {
        let cases = [
            (
                "/home/runner/work/repo/repo/crates/playground/src/chrome.rs",
                "crates/playground/src/chrome.rs",
            ),
            (
                "/Users/dev/packages/repo/crates/playground/src/chrome.rs",
                "crates/playground/src/chrome.rs",
            ),
            (
                "/Users/runner/work/repo/repo/packages/ui/ui/src/lib.rs",
                "crates/ui/src/lib.rs",
            ),
            (
                "/Users/runner/work/repo/repo/packages/ui/kit/src/button.rs",
                "crates/kit/src/button.rs",
            ),
            (
                r"C:\work\repo\packages\frontend\mobile\src\lib.rs",
                "packages/frontend/mobile/src/lib.rs",
            ),
            (
                "../../crates/playground/src/lib.rs",
                "crates/playground/src/lib.rs",
            ),
        ];
        for (raw, expected) in cases {
            assert_eq!(normalize_callsite_path(raw), expected, "raw={raw}");
        }
    }
}
