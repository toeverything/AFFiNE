//! Document view analytics SPI.

use chrono::{DateTime, Utc};
use server_types::DomainError;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AdminTimeBucket {
  Day,
  Hour,
  Minute,
}

#[derive(Clone, Debug)]
pub struct AdminTimeWindow {
  pub from: DateTime<Utc>,
  pub to: DateTime<Utc>,
  pub timezone: String,
  pub bucket: AdminTimeBucket,
  pub requested_size: i32,
  pub effective_size: i32,
}

#[derive(Clone, Debug)]
pub struct DocPageAnalyticsPointData {
  pub date: DateTime<Utc>,
  pub total_views: i64,
  pub unique_views: i64,
  pub guest_views: i64,
}

#[derive(Clone, Debug, Default)]
pub struct DocPageAnalyticsSummaryData {
  pub total_views: i64,
  pub unique_views: i64,
  pub guest_views: i64,
  pub last_accessed_at: Option<DateTime<Utc>>,
}

#[derive(Clone, Debug)]
pub struct DocPageAnalyticsData {
  pub window: AdminTimeWindow,
  pub series: Vec<DocPageAnalyticsPointData>,
  pub summary: DocPageAnalyticsSummaryData,
  pub generated_at: DateTime<Utc>,
}

#[derive(Clone, Debug)]
pub struct DocMemberLastAccessItem {
  pub user_id: String,
  pub user_name: String,
  pub user_avatar_url: Option<String>,
  pub last_accessed_at: DateTime<Utc>,
  pub last_doc_id: Option<String>,
  pub cursor: String,
}

#[derive(Clone, Debug)]
pub struct DocMemberLastAccessPage {
  pub items: Vec<DocMemberLastAccessItem>,
  pub has_next_page: bool,
  pub has_previous_page: bool,
  pub start_cursor: Option<String>,
  pub end_cursor: Option<String>,
  pub total_count: Option<i32>,
}

/// Filter and page of the last-accessed members of one document.
#[derive(Clone, Debug, Default)]
pub struct DocMemberLastAccessQuery {
  pub first: i32,
  pub offset: i32,
  pub after: Option<String>,
  pub keyword: Option<String>,
  pub include_total: bool,
}

/// Without this SPI the server records no document views and refuses the reads.
#[async_trait::async_trait]
pub trait DocAnalyticsSpi: Send + Sync + 'static {
  async fn record_doc_view(
    &self,
    workspace_id: &str,
    doc_id: &str,
    is_guest: bool,
    viewer_user_id: Option<&str>,
    visitor_id: Option<&str>,
  );

  async fn get_doc_page_analytics(
    &self,
    workspace_id: &str,
    doc_id: &str,
    actor_user_id: &str,
    window_days: Option<i32>,
    timezone: Option<&str>,
  ) -> Result<DocPageAnalyticsData, DomainError>;

  async fn paginate_doc_last_accessed_members(
    &self,
    workspace_id: &str,
    doc_id: &str,
    actor_user_id: &str,
    query: &DocMemberLastAccessQuery,
  ) -> Result<DocMemberLastAccessPage, DomainError>;
}
