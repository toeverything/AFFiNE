//! Notification states, views, and overlay layers.
//!
//! - [`DesktopNotificationState`] and [`DesktopNotificationLayer`]: the desktop card stack.
//! - [`MobileNotificationState`] and [`MobileNotificationLayer`]: the phone pill and its detail
//!   dialog.
//! - [`LineToastState`] and [`LineToastLayer`]: short text-only line toasts on both.
//!
//! The host owns each state directly (never as a global), steps it at the start of each render
//! pass (`advance`), schedules a single wakeup timer from `next_wakeup_ms`, and mounts the layer
//! with read-only state access.

mod card;
mod entry;
mod layer;
mod line_toast;
mod pill;
mod pill_layer;
mod slot;
mod stack;

use std::borrow::Cow;

use ui::{BoxShadow, Hsla, SharedString};

pub use layer::{DesktopNotificationEvent, DesktopNotificationLayer};
pub use line_toast::{
    LINE_TOAST_BOTTOM_PX, LINE_TOAST_DURATION_MS, LINE_TOAST_EDGE_PX, LINE_TOAST_ENTER_DELAY_MS,
    LINE_TOAST_MAX_WIDTH_PX, LineToastLayer, LineToastPalette, LineToastState, LineToastView,
    line_toast_bottom, line_toast_max_width, line_toast_surface,
};
pub use pill::{
    MobileNotificationDetailView, MobileNotificationState, MobilePillView, PILL_COLLAPSED_WIDTH_PX,
    PILL_TOP_OFFSET_PX, PressSource,
};
pub use pill_layer::{MobileNotificationEvent, MobileNotificationLayer, MobileNotificationPalette};
pub use stack::{
    DEFAULT_DURATION_MS, DESKTOP_CARD_WIDTH_PX, DESKTOP_EDGE_OFFSET_PX, DESKTOP_STACK_GAP_PX,
    DESKTOP_VISIBLE_COUNT, DesktopNotificationCardLayout, DesktopNotificationEntryView,
    DesktopNotificationState, SWIPE_DISMISS_THRESHOLD_PX, SWIPE_VELOCITY_THRESHOLD_PX_PER_MS,
    UNMOUNT_DELAY_MS,
};

/// Visual tone of a notification card.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tone {
    #[default]
    Info,
    Success,
    Warning,
    Error,
}

/// Opaque identifier for a queued notification instance.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct NotificationId(pub u64);

/// Why a notification closed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CloseCause {
    AutoClose,
    UserDismiss,
    SwipeDismiss,
    ActionDismiss,
    Programmatic,
}

/// Record returned by [`DesktopNotificationState::advance`] when an entry begins closing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClosedNotice {
    pub id: NotificationId,
    pub key: Option<&'static str>,
    pub cause: CloseCause,
}

/// Plain action button shown in a notification footer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NotificationAction {
    pub key: &'static str,
    pub label: SharedString,
    /// When `true` (the default), clicking the action also dismisses the notification.
    pub auto_close: bool,
}

impl NotificationAction {
    pub fn new(key: &'static str, label: impl Into<SharedString>) -> Self {
        Self {
            key,
            label: label.into(),
            auto_close: true,
        }
    }

    pub fn auto_close(mut self, auto_close: bool) -> Self {
        self.auto_close = auto_close;
        self
    }
}

/// Optional checkbox row rendered inside a notification card.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NotificationCheck {
    pub label: SharedString,
    pub checked: bool,
}

impl NotificationCheck {
    pub fn new(label: impl Into<SharedString>, checked: bool) -> Self {
        Self {
            label: label.into(),
            checked,
        }
    }
}

/// Content and timing parameters of a desktop notification card (`Normal` style).
#[derive(Clone, Debug, PartialEq)]
pub struct Notification {
    pub tone: Tone,
    pub title: SharedString,
    pub message: Option<SharedString>,
    pub show_icon: bool,
    pub icon_color: Option<Hsla>,
    pub actions: Vec<NotificationAction>,
    pub check: Option<NotificationCheck>,
    /// Auto-close lifetime in milliseconds. Pass [`f64::INFINITY`] to disable auto-close.
    pub duration_ms: f64,
}

impl Notification {
    pub fn new(tone: Tone, title: impl Into<SharedString>) -> Self {
        Self {
            tone,
            title: title.into(),
            message: None,
            show_icon: true,
            icon_color: None,
            actions: Vec::new(),
            check: None,
            duration_ms: DEFAULT_DURATION_MS,
        }
    }

    pub fn info(title: impl Into<SharedString>) -> Self {
        Self::new(Tone::Info, title)
    }

    pub fn success(title: impl Into<SharedString>) -> Self {
        Self::new(Tone::Success, title)
    }

    pub fn warning(title: impl Into<SharedString>) -> Self {
        Self::new(Tone::Warning, title)
    }

    pub fn error(title: impl Into<SharedString>) -> Self {
        Self::new(Tone::Error, title)
    }

    pub fn message(mut self, message: impl Into<SharedString>) -> Self {
        self.message = Some(message.into());
        self
    }

    pub fn show_icon(mut self, show_icon: bool) -> Self {
        self.show_icon = show_icon;
        self
    }

    pub fn icon_color(mut self, color: Hsla) -> Self {
        self.icon_color = Some(color);
        self
    }

    pub fn action(mut self, action: NotificationAction) -> Self {
        self.actions.push(action);
        self
    }

    pub fn actions(mut self, actions: impl IntoIterator<Item = NotificationAction>) -> Self {
        self.actions = actions.into_iter().collect();
        self
    }

    pub fn check(mut self, check: NotificationCheck) -> Self {
        self.check = Some(check);
        self
    }

    pub fn duration_ms(mut self, duration_ms: f64) -> Self {
        self.duration_ms = if duration_ms.is_nan() {
            DEFAULT_DURATION_MS
        } else {
            duration_ms.max(0.0)
        };
        self
    }
}

/// Visual colors and shadows for a `Normal` desktop notification card.
#[derive(Clone, Debug)]
pub struct NotificationPalette {
    pub background: Hsla,
    pub border: Hsla,
    pub foreground: Hsla,
    pub icon_info: Hsla,
    pub icon_success: Hsla,
    pub icon_warning: Hsla,
    pub icon_error: Hsla,
    pub close_icon: Hsla,
    pub hover: Hsla,
    pub shadow: Cow<'static, [BoxShadow]>,
}

impl NotificationPalette {
    pub(crate) fn icon_color(&self, tone: Tone) -> Hsla {
        match tone {
            Tone::Info => self.icon_info,
            Tone::Success => self.icon_success,
            Tone::Warning => self.icon_warning,
            Tone::Error => self.icon_error,
        }
    }
}
