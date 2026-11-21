//! Element snapshot IDs that only snapshot builds keep.
//!
//! Build a [`SnapshotId`] with [`snap_id!`](crate::snap_id) and give it to
//! `InteractiveElement::snapshot`. A helper that forwards an ID to `snapshot` takes a
//! `SnapshotId`, so the ID text never reaches a production binary.

use crate::SharedString;

/// The ID of an element snapshot. Under `harness` it holds the ID text. In other builds it has
/// zero size, and [`snap_id!`](crate::snap_id) does not evaluate its arguments.
#[cfg(any(test, feature = "harness"))]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SnapshotId(SharedString);

/// The ID of an element snapshot. Under `harness` it holds the ID text. In other builds it has
/// zero size, and [`snap_id!`](crate::snap_id) does not evaluate its arguments.
#[cfg(not(any(test, feature = "harness")))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SnapshotId;

#[cfg(any(test, feature = "harness"))]
impl SnapshotId {
    #[doc(hidden)]
    pub fn from_args(args: core::fmt::Arguments<'_>) -> Self {
        Self(args.into())
    }
}

#[cfg(not(any(test, feature = "harness")))]
impl SnapshotId {
    #[doc(hidden)]
    pub const NONE: Self = Self;
}

impl From<SnapshotId> for SharedString {
    #[cfg(any(test, feature = "harness"))]
    fn from(id: SnapshotId) -> Self {
        id.0
    }

    #[cfg(not(any(test, feature = "harness")))]
    #[inline]
    fn from(_: SnapshotId) -> Self {
        SharedString::new_static("")
    }
}

/// Builds a [`SnapshotId`] with `format!` syntax, inline captures included.
///
/// Under `harness` the arguments are formatted. In other builds they are type-checked in a
/// branch that never runs, and the macro gives the zero-size ID.
#[cfg(any(test, feature = "harness"))]
#[macro_export]
macro_rules! snap_id {
    ($($arg:tt)+) => {
        $crate::SnapshotId::from_args(::core::format_args!($($arg)+))
    };
}

/// Builds a [`SnapshotId`] with `format!` syntax, inline captures included.
///
/// Under `harness` the arguments are formatted. In other builds they are type-checked in a
/// branch that never runs, and the macro gives the zero-size ID.
#[cfg(not(any(test, feature = "harness")))]
#[macro_export]
macro_rules! snap_id {
    ($($arg:tt)+) => {{
        if false {
            let _ = ::core::format_args!($($arg)+);
        }
        $crate::SnapshotId::NONE
    }};
}

#[cfg(test)]
mod tests {
    use super::SnapshotId;
    use crate::SharedString;

    #[test]
    fn snap_id_formats_literals_and_captures() {
        let bar = "val";
        let index = 3;
        let cases: [(SnapshotId, &str); 4] = [
            (crate::snap_id!("foo.bar"), "foo.bar"),
            (crate::snap_id!("foo.{bar}"), "foo.val"),
            (crate::snap_id!("foo.{}.{index}", bar), "foo.val.3"),
            (crate::snap_id!("foo.{{bar}}"), "foo.{bar}"),
        ];
        for (id, expected) in cases {
            assert_eq!(SharedString::from(id).as_ref(), expected);
        }
    }
}
