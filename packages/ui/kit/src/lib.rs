//! Domain-neutral cross-platform UI component kit (`ui-kit`).
//!
//! All components are built strictly on logical inline geometry (`Direction::Ltr` / `Direction::Rtl`)
//! and closed-form scheduler-clock motion (`ui::Motion` / `ui::MotionCurve`).

#![forbid(unsafe_code)]

pub mod breadcrumb;
pub mod colorful_avatar;
pub mod hairline;
pub mod logical;
pub mod measured_popover;
pub mod micro_icon;
pub mod motion;
pub mod notification;
pub mod presence_motion;
pub mod progress_ring;
pub mod rotated;
pub mod safe_area;
pub mod sheet;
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
pub use micro_icon::{
    BakedMicroIconSpec, BakedStroke, MicroIconFrame, MicroIconKeyframe, MicroIconKind, VecPoint,
    evaluate_micro_icon, micro_icon_spec,
};
pub use motion::{
    HoverTransition, MotionPolicy, MotionPreset, PresenceTransition, ScalarTransition,
    SkeletonPulse, TransformOpacityLayer, lerp_hsla,
};
pub use presence_motion::{DelayedHoverPresence, ScrollbarFadeState};
pub use progress_ring::{ProgressRing, ProgressRingArc, ProgressRingMode, ProgressRingState};
pub use rotated::{Rotated, rotated};
pub use safe_area::{SafeArea, SafeAreaEdges};
pub use sheet::{
    SWIPE_DIALOG_CLOSE_MS, SWIPE_DIALOG_OPEN_MS, Sheet, SwipeDialog, SwipeDialogSnapshot,
    SwipeDialogState,
};
pub use virtual_list::{ScrollAnchor, VirtualList, VirtualListMetrics, VirtualWindow};

pub mod polychrome_svg;
pub mod raster_cache;
