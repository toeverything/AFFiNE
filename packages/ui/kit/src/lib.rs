//! Domain-neutral cross-platform UI component kit (`ui-kit`).
//!
//! All components are built strictly on logical inline geometry (`Direction::Ltr` / `Direction::Rtl`)
//! and closed-form scheduler-clock motion (`ui::Motion` / `ui::MotionCurve`).

#![forbid(unsafe_code)]

pub mod breadcrumb;
pub mod colorful_avatar;
pub mod hairline;
pub mod inline_input;
pub mod logical;
pub mod measured_popover;
pub mod menu;
pub mod modal;
pub mod motion;
pub mod notification;
pub mod progress_ring;
pub mod resize_handle;
pub mod rotated;
pub mod safe_area;
pub mod sheet;
pub mod single_line_ime;
pub mod snapshot_meta;
pub mod tooltip;
pub mod vertical_scrollbar;
pub mod virtual_list;

pub use breadcrumb::{
    BIDI_FSI, BIDI_PDI, BreadcrumbBarConfig, BreadcrumbBarLayout, BreadcrumbItem,
    BreadcrumbItemKind, BreadcrumbSlotKind, LaidOutBreadcrumbSlot, LaidOutSeparator,
    MIN_TOUCH_HEIGHT, MIN_TOUCH_WIDTH, bidi_isolate, layout_breadcrumb_bar,
    layout_breadcrumb_bar_with_measurer,
};
pub use colorful_avatar::{colorful_avatar_image, colorful_avatar_variant, render_colorful_avatar};
pub use hairline::{
    HAIRLINE_LOGICAL_PX, Hairline, HairlineAlign, hairline_h, hairline_v, snap_hairline_span,
};
pub use logical::{LogicalEdges, LogicalStyled};
pub use measured_popover::{MeasuredPopover, effective_min_width, measured_popover};
pub use menu::{
    MENU_GAP, MENU_ICON_SIZE, MENU_MIN_WIDTH, MENU_PADDING, MENU_ROW_HEIGHT, MENU_SEPARATOR_HEIGHT,
    MenuColors, MenuRowKind, apply_menu_row_hover, menu_label, menu_panel, menu_row, menu_row_box,
    menu_row_icon, menu_separator, menu_surface_base,
};
pub use modal::{
    DismissCallback, DismissLayer, DismissPolicy, DismissReason, DismissStack, Modal,
    dismiss_layer, modal,
};
pub use motion::{
    MotionPolicy, MotionPreset, PresenceTransition, ScalarTransition, TransformOpacityLayer,
};
pub use progress_ring::{ProgressRing, ProgressRingArc, ProgressRingMode, ProgressRingState};
pub use resize_handle::{
    HitDock, ResizeEdge, ResizeHandle, ResizeHitSpan, hit_span, resize_handle, resolve_width,
};
pub use rotated::{Rotated, rotated};
pub use safe_area::{SafeArea, SafeAreaEdges};
pub use sheet::{
    SWIPE_DIALOG_CLOSE_MS, SWIPE_DIALOG_OPEN_MS, Sheet, SwipeDialog, SwipeDialogSnapshot,
    SwipeDialogState,
};
pub use single_line_ime::SingleLineImeHost;
#[cfg(any(test, feature = "harness"))]
pub use snapshot_meta::apply_snapshot_meta;
pub use snapshot_meta::{META_MARKER, SnapshotMeta, SnapshotState, TextFit, snapshot_meta};
pub use tooltip::{static_tooltip, tooltip_bubble};
pub use virtual_list::{ScrollAnchor, VirtualList, VirtualListMetrics, VirtualWindow};

/// The `ui` paths that [`impl_single_line_ime!`] expands to.
#[doc(hidden)]
pub use ui as __ui;

pub mod polychrome_svg;
pub mod raster_cache;
