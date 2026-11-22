//! Cross-tenant admin console SPI.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use server_types::DomainError;

use crate::doc_analytics::AdminTimeWindow;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum AdminWorkspaceSortOrder {
  #[default]
  CreatedAt,
  SnapshotSize,
  BlobCount,
  BlobSize,
  SnapshotCount,
  MemberCount,
  PublicPageCount,
}

#[derive(Clone, Debug, Default)]
pub struct AdminWorkspaceFilter {
  pub skip: i32,
  pub first: i32,
  pub keyword: Option<String>,
  pub order_by: AdminWorkspaceSortOrder,
  pub public: Option<bool>,
  pub enable_ai: Option<bool>,
  pub enable_sharing: Option<bool>,
  pub enable_url_preview: Option<bool>,
  pub enable_doc_embedding: Option<bool>,
}

#[derive(Clone, Debug, Default)]
pub struct AdminUpdateWorkspaceParams {
  pub id: String,
  pub name: Option<Option<String>>,
  pub avatar_key: Option<Option<String>>,
  pub public: Option<bool>,
  pub enable_ai: Option<bool>,
  pub enable_sharing: Option<bool>,
  pub enable_url_preview: Option<bool>,
  pub enable_doc_embedding: Option<bool>,
}

impl AdminUpdateWorkspaceParams {
  pub fn has_changes(&self) -> bool {
    self.name.is_some()
      || self.avatar_key.is_some()
      || self.public.is_some()
      || self.enable_ai.is_some()
      || self.enable_sharing.is_some()
      || self.enable_url_preview.is_some()
      || self.enable_doc_embedding.is_some()
  }
}

#[derive(Clone, Debug)]
pub struct AdminWorkspaceOwner {
  pub id: String,
  pub name: String,
  pub email: String,
  pub avatar_url: Option<String>,
}

#[derive(Clone, Debug)]
pub struct AdminWorkspaceSummary {
  pub id: String,
  pub public: bool,
  pub created_at: DateTime<Utc>,
  pub name: Option<String>,
  pub avatar_key: Option<String>,
  pub enable_ai: bool,
  pub enable_sharing: bool,
  pub enable_url_preview: bool,
  pub enable_doc_embedding: bool,
  pub owner: Option<AdminWorkspaceOwner>,
  pub member_count: i32,
  pub public_page_count: i32,
  pub snapshot_count: i32,
  pub snapshot_size: i64,
  pub blob_count: i32,
  pub blob_size: i64,
}

#[derive(Clone, Debug)]
pub struct AdminWorkspaceMemberRow {
  pub id: String,
  pub name: String,
  pub email: String,
  pub avatar_url: Option<String>,
  pub role: String,
  pub status: String,
}

#[derive(Clone, Debug)]
pub struct AdminWorkspaceSharedLinkRow {
  pub doc_id: String,
  pub title: Option<String>,
  pub published_at: Option<DateTime<Utc>>,
}

#[derive(Clone, Debug, Default)]
pub struct AdminDashboardQuery {
  pub timezone: Option<String>,
  pub storage_history_days: Option<i32>,
  pub sync_history_hours: Option<i32>,
  pub shared_link_window_days: Option<i32>,
  pub copilot_window_days: Option<i32>,
  pub include_top_shared_links: bool,
}

#[derive(Clone, Debug)]
pub struct AdminDashboardMinutePoint {
  pub minute: DateTime<Utc>,
  pub active_users: i32,
}

#[derive(Clone, Debug)]
pub struct AdminDashboardDayPoint {
  pub date: DateTime<Utc>,
  pub value: i64,
}

#[derive(Clone, Debug)]
pub struct AdminSharedLinkRow {
  pub workspace_id: String,
  pub doc_id: String,
  pub title: Option<String>,
  pub published_at: Option<DateTime<Utc>>,
  pub doc_updated_at: Option<DateTime<Utc>>,
  pub workspace_owner_id: Option<String>,
  pub last_updater_id: Option<String>,
  pub views: i64,
  pub unique_views: i64,
  pub guest_views: i64,
  pub last_accessed_at: Option<DateTime<Utc>>,
}

#[derive(Clone, Debug)]
pub struct AdminDashboardData {
  pub sync_active_users: i32,
  pub sync_active_users_timeline: Vec<AdminDashboardMinutePoint>,
  pub sync_window: AdminTimeWindow,
  pub copilot_conversations: i64,
  pub copilot_window: AdminTimeWindow,
  pub workspace_storage_bytes: i64,
  pub blob_storage_bytes: i64,
  pub workspace_storage_history: Vec<AdminDashboardDayPoint>,
  pub blob_storage_history: Vec<AdminDashboardDayPoint>,
  pub storage_window: AdminTimeWindow,
  pub top_shared_links: Vec<AdminSharedLinkRow>,
  pub top_shared_links_window: AdminTimeWindow,
  pub generated_at: DateTime<Utc>,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum AdminSharedLinksOrderBy {
  #[default]
  UpdatedAtDesc,
  PublishedAtDesc,
  ViewsDesc,
}

#[derive(Clone, Debug)]
pub struct AdminAllSharedLinksQuery {
  pub keyword: Option<String>,
  pub workspace_id: Option<String>,
  pub updated_after: Option<DateTime<Utc>>,
  pub order_by: AdminSharedLinksOrderBy,
  pub analytics_window_days: Option<i32>,
  pub include_total: bool,
  pub first: i32,
  pub offset: i32,
  pub after: Option<String>,
}

#[derive(Clone, Debug)]
pub struct AdminSharedLinkEdgeRow {
  pub cursor: String,
  pub node: AdminSharedLinkRow,
}

#[derive(Clone, Debug)]
pub struct AdminAllSharedLinksPage {
  pub edges: Vec<AdminSharedLinkEdgeRow>,
  pub has_next_page: bool,
  pub has_previous_page: bool,
  pub start_cursor: Option<String>,
  pub end_cursor: Option<String>,
  pub total_count: Option<i32>,
  pub analytics_window: AdminTimeWindow,
}

#[derive(Clone, Debug)]
pub struct AdminMailDeliveryPoint {
  pub bucket: DateTime<Utc>,
  pub count: i32,
}

#[derive(Clone, Debug)]
pub struct AdminMailDeliverySeries {
  pub key: String,
  pub label: String,
  pub total: i32,
  pub points: Vec<AdminMailDeliveryPoint>,
}

#[derive(Clone, Debug, Default)]
pub struct AdminMailDeliverySummary {
  pub total: i32,
  pub sent: i32,
  pub failed: i32,
  pub skipped: i32,
  pub canceled: i32,
  pub queued: i32,
  pub sending: i32,
  pub retry_wait: i32,
  pub success_rate: f64,
}

#[derive(Clone, Debug)]
pub struct AdminMailDeliveryReport {
  pub window: AdminTimeWindow,
  pub summary: AdminMailDeliverySummary,
  pub by_status: Vec<AdminMailDeliverySeries>,
  pub by_type: Vec<AdminMailDeliverySeries>,
  pub by_outcome: Vec<AdminMailDeliverySeries>,
}

#[derive(Clone, Debug)]
pub struct ImportUserInput {
  pub email: String,
  pub name: Option<String>,
  pub password: Option<String>,
}

#[derive(Clone, Debug)]
pub enum ImportUserOutcome {
  Created { user_id: String },
  Failed { email: String, error: DomainError },
}

#[async_trait::async_trait]
pub trait CloudAdminSpi: Send + Sync + 'static {
  async fn list_workspaces(&self, filter: &AdminWorkspaceFilter) -> Result<Vec<AdminWorkspaceSummary>, DomainError>;

  async fn count_workspaces(&self, filter: &AdminWorkspaceFilter) -> Result<i64, DomainError>;

  async fn get_workspace(&self, id: &str) -> Result<Option<AdminWorkspaceSummary>, DomainError>;

  async fn list_workspace_members(
    &self,
    workspace_id: &str,
    skip: i32,
    take: i32,
    query: Option<&str>,
  ) -> Result<Vec<AdminWorkspaceMemberRow>, DomainError>;

  async fn list_workspace_shared_links(
    &self,
    workspace_id: &str,
  ) -> Result<Vec<AdminWorkspaceSharedLinkRow>, DomainError>;

  async fn update_workspace(
    &self,
    params: &AdminUpdateWorkspaceParams,
  ) -> Result<Option<AdminWorkspaceSummary>, DomainError>;

  async fn get_dashboard(&self, query: &AdminDashboardQuery) -> Result<AdminDashboardData, DomainError>;

  async fn paginate_all_shared_links(
    &self,
    query: &AdminAllSharedLinksQuery,
  ) -> Result<AdminAllSharedLinksPage, DomainError>;

  async fn aggregate_mail_deliveries(&self, hours: Option<i32>) -> Result<AdminMailDeliveryReport, DomainError>;

  /// Creates the users in email order and returns the outcomes in input order.
  async fn import_users(
    &self,
    users: Vec<ImportUserInput>,
    password_min_length: usize,
    password_max_length: usize,
  ) -> Vec<ImportUserOutcome>;
}
