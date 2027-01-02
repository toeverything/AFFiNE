//! External calendar provider SPI and the calendar types that it shares with
//! the built-in CalDAV provider.

use std::fmt;
use std::sync::Arc;

use chrono::{DateTime, Utc};
use serde_json::Value;
use server_types::DomainError;

#[derive(Debug, thiserror::Error)]
pub enum CalendarError {
  #[error("{message}")]
  BadRequest { code: String, message: String },
  #[error("calendar provider request failed ({status}): {message}")]
  ProviderRequest { status: u16, message: String },
  #[error("calendar sync token invalid: {0}")]
  SyncTokenInvalid(String),
  #[error(transparent)]
  Domain(#[from] DomainError),
  #[error("internal calendar error: {0}")]
  Internal(String),
}

impl CalendarError {
  pub fn bad_request(code: impl Into<String>, message: impl Into<String>) -> Self {
    Self::BadRequest {
      code: code.into(),
      message: message.into(),
    }
  }
}

#[derive(Clone)]
pub struct CalendarProviderTokens {
  pub access_token: String,
  pub refresh_token: Option<String>,
  pub expires_at: Option<DateTime<Utc>>,
  pub scope: Option<String>,
  pub token_type: Option<String>,
}

impl fmt::Debug for CalendarProviderTokens {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    f.debug_struct("CalendarProviderTokens")
      .field("access_token", &"[REDACTED]")
      .field("refresh_token", &self.refresh_token.as_ref().map(|_| "[REDACTED]"))
      .field("expires_at", &self.expires_at)
      .field("scope", &self.scope)
      .field("token_type", &self.token_type)
      .finish()
  }
}

#[derive(Clone, Debug)]
pub struct CalendarProviderCalendar {
  pub id: String,
  pub summary: Option<String>,
  pub time_zone: Option<String>,
  pub color_id: Option<String>,
  pub primary: bool,
}

#[derive(Clone, Debug, Default)]
pub struct CalendarProviderEventTime {
  pub date_time: Option<String>,
  pub date: Option<String>,
  pub time_zone: Option<String>,
}

#[derive(Clone, Debug)]
pub enum CalendarProviderEventRaw {
  Json(Value),
  Ical {
    ical: Arc<str>,
    href: String,
    etag: Option<String>,
    uid: String,
  },
}

impl CalendarProviderEventRaw {
  pub fn to_json_value(&self) -> Value {
    match self {
      Self::Json(v) => v.clone(),
      Self::Ical { ical, href, etag, uid } => serde_json::json!({
        "ical": ical.as_ref(),
        "href": href,
        "etag": etag,
        "uid": uid,
      }),
    }
  }
}

#[derive(Clone, Debug)]
pub struct CalendarProviderEvent {
  pub id: String,
  pub status: Option<String>,
  pub etag: Option<String>,
  pub summary: Option<String>,
  pub description: Option<String>,
  pub location: Option<String>,
  pub updated: Option<String>,
  pub recurring_event_id: Option<String>,
  pub original_start_time: Option<CalendarProviderEventTime>,
  pub start: CalendarProviderEventTime,
  pub end: CalendarProviderEventTime,
  pub raw: CalendarProviderEventRaw,
}

#[derive(Clone, Debug, Default)]
pub struct CalendarProviderListEventsResult {
  pub events: Vec<CalendarProviderEvent>,
  pub next_sync_token: Option<String>,
}

#[derive(Clone, Debug)]
pub struct CalendarProviderWatchResult {
  pub channel_id: String,
  pub resource_id: String,
  pub expiration: Option<DateTime<Utc>>,
}

/// Whether users can link accounts of an external calendar provider.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct CalendarLinkPolicy {
  pub configured: bool,
  pub allows_new_accounts: bool,
}

/// Page of events to pull. A `sync_token` replaces the time range.
#[derive(Clone, Copy, Debug, Default)]
pub struct CalendarEventsQuery<'a> {
  pub sync_token: Option<&'a str>,
  pub time_min: Option<&'a str>,
  pub time_max: Option<&'a str>,
}

/// OAuth calendar provider (stored as `google`) that an edition adds. Without
/// it the server does not claim the subscriptions of that provider. The
/// callers hold no database connection when they call these methods.
#[async_trait::async_trait]
pub trait CalendarProviderSpi: Send + Sync + 'static {
  async fn link_policy(&self) -> Result<CalendarLinkPolicy, CalendarError>;

  /// Saves the OAuth state and returns the authorization URL. `redirect_uri`
  /// is the validated page that the user returns to after `callback_url`.
  async fn begin_link(
    &self,
    user_id: &str,
    redirect_uri: Option<String>,
    callback_url: &str,
  ) -> Result<String, CalendarError>;

  async fn refresh_tokens(&self, refresh_token: &str) -> Result<CalendarProviderTokens, CalendarError>;

  async fn list_calendars(&self, access_token: &str) -> Result<Vec<CalendarProviderCalendar>, CalendarError>;

  async fn list_events(
    &self,
    access_token: &str,
    calendar_id: &str,
    query: CalendarEventsQuery<'_>,
  ) -> Result<CalendarProviderListEventsResult, CalendarError>;

  /// Address for change notifications, or `None` when they are not configured.
  async fn webhook_address(&self) -> Result<Option<String>, CalendarError>;

  /// Subscribes `address` to the changes of one calendar. It returns `None`
  /// when the calendar does not support notifications.
  async fn watch_calendar(
    &self,
    access_token: &str,
    calendar_id: &str,
    address: &str,
  ) -> Result<Option<CalendarProviderWatchResult>, CalendarError>;

  async fn stop_channel(&self, access_token: &str, channel_id: &str, resource_id: &str) -> Result<(), CalendarError>;
}
