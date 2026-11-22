//! User profile, avatar, and user lookup GraphQL resolvers.

use std::{io::Read as _, sync::Arc};

use async_graphql::{Context, ID, InputObject, Object, Result, SimpleObject, Union, Upload};
use chrono::{DateTime, Utc};
use server_domain::users::{CurrentUserView, UpdateProfileInput};
use server_types::DomainError;

use super::{FeatureType, current_authenticated_user, require_authenticated_user};
use crate::{
  AppState,
  legacy_compat::{
    errors::domain_error_to_graphql,
    quota::{SafeInt, UserQuotaType, UserQuotaUsageType, user_quota_from_grant},
  },
};

const MAX_AVATAR_BYTES: usize = 5 * 1024 * 1024;

#[derive(SimpleObject, Clone, Debug, Eq, PartialEq)]
#[graphql(name = "PublicUserType")]
pub struct PublicUserType {
  pub id: String,
  pub name: String,
  pub avatar_url: Option<String>,
}

#[derive(SimpleObject, Clone, Debug, Eq, PartialEq)]
#[graphql(name = "WorkspaceUserType")]
pub struct WorkspaceUserType {
  pub id: String,
  pub name: String,
  pub email: String,
  pub avatar_url: Option<String>,
}

#[derive(SimpleObject, Clone, Debug, Eq, PartialEq)]
#[graphql(name = "LimitedUserType")]
pub struct LimitedUserType {
  pub email: String,
  pub has_password: Option<bool>,
}

#[derive(Union)]
#[graphql(name = "UserOrLimitedUser")]
pub enum UserOrLimitedUser {
  Limited(LimitedUserType),
  User(Box<UserType>),
}

#[derive(SimpleObject, Clone, Debug, Eq, PartialEq)]
#[graphql(name = "RemoveAvatar")]
pub struct RemoveAvatar {
  pub success: bool,
}

#[derive(SimpleObject, Clone, Debug, Eq, PartialEq)]
#[graphql(name = "DeleteAccount")]
pub struct DeleteAccount {
  pub success: bool,
}

#[derive(SimpleObject, Clone, Copy, Debug, Eq, PartialEq)]
#[graphql(name = "UserSettingsType")]
pub struct UserSettingsType {
  pub receive_invitation_email: bool,
  pub receive_mention_email: bool,
  pub receive_comment_email: bool,
}

#[derive(InputObject, Clone, Copy, Debug)]
#[graphql(name = "UpdateUserSettingsInput")]
pub struct UpdateUserSettingsInput {
  pub receive_invitation_email: Option<bool>,
  pub receive_mention_email: Option<bool>,
  pub receive_comment_email: Option<bool>,
}

#[derive(InputObject, Clone, Debug)]
#[graphql(name = "UpdateUserInput")]
pub struct UpdateUserInput {
  pub name: Option<String>,
}

#[derive(InputObject, Clone, Debug, Default)]
#[graphql(name = "ListUserInput")]
pub struct ListUserInput {
  #[graphql(default_with = "Some(0)")]
  pub skip: Option<i32>,
  #[graphql(default_with = "Some(20)")]
  pub first: Option<i32>,
  pub keyword: Option<String>,
  pub features: Option<Vec<FeatureType>>,
}

#[derive(InputObject, Clone, Debug)]
#[graphql(name = "CreateUserInput")]
pub struct CreateUserInput {
  pub email: String,
  pub name: Option<String>,
  pub password: Option<String>,
}

#[derive(InputObject, Clone, Debug)]
#[graphql(name = "ImportUsersInput")]
pub struct ImportUsersInput {
  pub users: Vec<CreateUserInput>,
}

#[derive(InputObject, Clone, Debug)]
#[graphql(name = "ManageUserInput")]
pub struct ManageUserInput {
  pub email: Option<String>,
  pub name: Option<String>,
}

#[derive(SimpleObject, Clone, Debug, Eq, PartialEq)]
#[graphql(name = "UserImportFailedType")]
pub struct UserImportFailedType {
  pub email: String,
  pub error: String,
}

#[derive(Union)]
#[graphql(name = "UserImportResultType")]
pub enum UserImportResultType {
  Failed(UserImportFailedType),
  User(Box<UserType>),
}

#[derive(SimpleObject, Clone, Debug, Eq, PartialEq)]
#[graphql(name = "tokenType")]
pub struct ClientTokenType {
  pub token: String,
  pub refresh: String,
  pub session_token: Option<String>,
}

pub struct UserType {
  pub(crate) view: CurrentUserView,
  pub(crate) created_at: Option<DateTime<Utc>>,
}

impl UserType {
  pub(crate) fn session(view: CurrentUserView) -> Self {
    Self { view, created_at: None }
  }
}

#[Object(name = "UserType")]
impl UserType {
  async fn id(&self) -> ID {
    ID(self.view.id.clone())
  }

  async fn name(&self) -> &str {
    &self.view.name
  }

  async fn email(&self) -> &str {
    &self.view.email
  }

  async fn avatar_url(&self) -> Option<&str> {
    self.view.avatar_url.as_deref()
  }

  async fn disabled(&self) -> bool {
    self.view.disabled
  }

  #[graphql(deprecation = "useless")]
  async fn created_at(&self) -> Option<DateTime<Utc>> {
    self.created_at
  }

  async fn email_verified(&self) -> bool {
    self.view.email_verified
  }

  async fn has_password(&self) -> Option<bool> {
    Some(self.view.has_password)
  }

  async fn features(&self) -> Vec<FeatureType> {
    if self.view.is_admin() {
      vec![FeatureType::Admin]
    } else {
      vec![]
    }
  }

  async fn quota(&self, ctx: &Context<'_>) -> Result<UserQuotaType> {
    let caller = require_authenticated_user(ctx).await?;
    if self.view.id != caller.id {
      return Err(domain_error_to_graphql(&DomainError::Forbidden("access_denied".into())));
    }
    let state = ctx.data_unchecked::<Arc<AppState>>();
    let (grant, used_storage_quota) = compute_user_quota_and_storage(state, &self.view.id).await?;
    Ok(user_quota_from_grant(&grant, used_storage_quota))
  }

  async fn quota_usage(&self, ctx: &Context<'_>) -> Result<UserQuotaUsageType> {
    let caller = require_authenticated_user(ctx).await?;
    if self.view.id != caller.id {
      return Err(domain_error_to_graphql(&DomainError::Forbidden("access_denied".into())));
    }
    let state = ctx.data_unchecked::<Arc<AppState>>();
    let (_grant, used_storage_quota) = compute_user_quota_and_storage(state, &self.view.id).await?;
    let safe_used = SafeInt::try_from_i64(used_storage_quota)
      .map_err(|_| domain_error_to_graphql(&DomainError::Internal("storage quota overflow".into())))?;
    Ok(UserQuotaUsageType {
      storage_quota: safe_used,
    })
  }

  async fn copilot(&self, ctx: &Context<'_>, workspace_id: Option<String>) -> Result<super::copilot::Copilot> {
    let caller = require_authenticated_user(ctx).await?;
    if self.view.id != caller.id {
      return Err(domain_error_to_graphql(&DomainError::Forbidden("access_denied".into())));
    }
    super::copilot::resolve_user_copilot(ctx, workspace_id).await
  }

  async fn settings(&self, ctx: &Context<'_>) -> Result<UserSettingsType> {
    let caller = require_authenticated_user(ctx).await?;
    if self.view.id != caller.id {
      return Err(domain_error_to_graphql(&DomainError::Forbidden("access_denied".into())));
    }
    let state = ctx.data_unchecked::<Arc<AppState>>();
    let s = state
      .users
      .get_settings(&self.view.id)
      .await
      .map_err(|e| domain_error_to_graphql(&e))?;
    Ok(UserSettingsType {
      receive_invitation_email: s.receive_invitation_email,
      receive_mention_email: s.receive_mention_email,
      receive_comment_email: s.receive_comment_email,
    })
  }

  async fn notifications(
    &self,
    ctx: &Context<'_>,
    pagination: super::doc::PaginationInput,
  ) -> Result<super::notification::PaginatedNotificationObjectType> {
    let caller = require_authenticated_user(ctx).await?;
    if self.view.id != caller.id {
      return Err(domain_error_to_graphql(&DomainError::Forbidden("access_denied".into())));
    }
    super::notification::resolve_user_notifications(ctx, pagination).await
  }

  #[graphql(deprecation = "use auth session exchange instead")]
  async fn token(&self, ctx: &Context<'_>) -> Result<ClientTokenType> {
    let caller = require_authenticated_user(ctx).await?;
    super::enforce_strict_throttle_graphql(ctx).await?;
    if self.view.id != caller.id {
      return Err(domain_error_to_graphql(&DomainError::Forbidden(
        "You are not allowed to perform this action.".into(),
      )));
    }
    let state = ctx.data_unchecked::<Arc<AppState>>();
    let issued = state
      .auth
      .issue_cookie_session_for_user(&self.view.id)
      .await
      .map_err(|e| domain_error_to_graphql(&e))?;
    Ok(ClientTokenType {
      session_token: Some(issued.session_id.clone()),
      token: issued.session_id,
      refresh: String::new(),
    })
  }

  async fn calendar_accounts(&self, ctx: &Context<'_>) -> Result<Vec<super::calendar::CalendarAccountObjectType>> {
    super::calendar::resolve_user_calendar_accounts(ctx, &self.view.id).await
  }

  async fn subscriptions(&self, ctx: &Context<'_>) -> Result<Vec<super::billing::SubscriptionType>> {
    super::billing::resolve_user_subscriptions(ctx, &self.view.id).await
  }

  async fn subscription_billing(&self, ctx: &Context<'_>) -> Result<super::billing::SubscriptionBillingInfo> {
    super::billing::resolve_user_subscription_billing(ctx, &self.view.id).await
  }

  /// Get user invoice count
  async fn invoice_count(&self, ctx: &Context<'_>) -> Result<i32> {
    super::billing::resolve_user_invoice_count(ctx, &self.view.id).await
  }

  async fn invoices(
    &self,
    ctx: &Context<'_>,
    #[graphql(default_with = "Some(8)")] take: Option<i32>,
    skip: Option<i32>,
  ) -> Result<Vec<super::billing::InvoiceType>> {
    super::billing::resolve_user_invoices(ctx, &self.view.id, take, skip).await
  }
}

async fn compute_user_quota_and_storage(state: &AppState, user_id: &str) -> Result<(server_types::AccessGrant, i64)> {
  let mut tx = state
    .db
    .begin_tiered(server_db::WorkloadTier::InteractiveRead)
    .await
    .map_err(|e| domain_error_to_graphql(&DomainError::Unavailable(e.to_string())))?;
  let now: DateTime<Utc> = sqlx::query_scalar("SELECT clock_timestamp()")
    .fetch_one(&mut **tx.tx_mut())
    .await
    .map_err(|e| domain_error_to_graphql(&DomainError::Internal(format!("load user quota clock: {e}"))))?;
  let grant = state
    .extension
    .quota_gate()
    .resolve_user_grant(tx.tx_mut(), user_id, now)
    .await
    .map_err(|e| domain_error_to_graphql(&e))?;

  let owned_workspaces: Vec<String> = sqlx::query_scalar(
    "SELECT workspace_id FROM workspace_members WHERE user_id = $1 AND role = 'owner' AND state = 'active'",
  )
  .bind(user_id)
  .fetch_all(&mut **tx.tx_mut())
  .await
  .map_err(|e| domain_error_to_graphql(&DomainError::Internal(format!("load owned workspaces: {e}"))))?;

  let mut personal_ws_ids = Vec::with_capacity(owned_workspaces.len());
  for ws_id in owned_workspaces {
    let ws_grant = state
      .extension
      .quota_gate()
      .resolve_workspace_grant(tx.tx_mut(), &ws_id, now)
      .await
      .map_err(|e| domain_error_to_graphql(&e))?;
    if ws_grant.billing_subject == server_types::BillingSubject::Owner {
      personal_ws_ids.push(ws_id);
    }
  }

  let used_storage_quota: i64 = if personal_ws_ids.is_empty() {
    0
  } else {
    sqlx::query_scalar(
      r#"SELECT (
           COALESCE((
             SELECT SUM(b.size)::bigint
             FROM blobs b
             WHERE b.workspace_id = ANY($1)
               AND b.deleted_at IS NULL
               AND (b.status = 'completed' OR (b.status = 'pending' AND b.reservation_expires_at > $2))
           ), 0)
           + COALESCE((
             SELECT SUM(ca.size)::bigint
             FROM comment_attachments ca
             WHERE ca.workspace_id = ANY($1)
               AND ca.deleted_at IS NULL
               AND (ca.status = 'completed' OR (ca.status = 'pending' AND ca.reservation_expires_at > $2))
           ), 0)
         )::bigint"#,
    )
    .bind(&personal_ws_ids)
    .bind(now)
    .fetch_one(&mut **tx.tx_mut())
    .await
    .map_err(|e| domain_error_to_graphql(&DomainError::Internal(format!("load user storage usage: {e}"))))?
  };
  let _ = tx.rollback().await;
  Ok((grant, used_storage_quota))
}

pub(crate) fn resolve_current_user(ctx: &Context<'_>) -> Option<UserType> {
  let auth = current_authenticated_user(ctx)?;
  if let Some(view) = &auth.user {
    return Some(UserType::session(view.clone()));
  }
  Some(UserType::session(CurrentUserView {
    id: auth.user_id.clone(),
    name: String::new(),
    email: String::new(),
    avatar_url: None,
    disabled: false,
    has_password: false,
    email_verified: false,
    features: Vec::new(),
  }))
}

pub(crate) async fn resolve_user_by_email(ctx: &Context<'_>, email: String) -> Result<Option<UserOrLimitedUser>> {
  super::enforce_strict_throttle_graphql(ctx).await?;
  let canonical = server_domain::auth::canonical_email(&email).map_err(|e| domain_error_to_graphql(&e))?;
  let Some(auth) = current_authenticated_user(ctx) else {
    return Ok(None);
  };
  let state = ctx.data_unchecked::<Arc<AppState>>();
  let view = state
    .users
    .get_user_by_email_for_actor(&auth.user_id, &canonical)
    .await
    .map_err(|e| domain_error_to_graphql(&e))?;
  Ok(view.map(|v| UserOrLimitedUser::User(Box::new(UserType::session(v)))))
}

pub(crate) async fn resolve_public_user_by_id(ctx: &Context<'_>, id: String) -> Result<Option<PublicUserType>> {
  super::enforce_strict_throttle_graphql(ctx).await?;
  let state = ctx.data_unchecked::<Arc<AppState>>();
  let view = state
    .users
    .get_public_user(&id)
    .await
    .map_err(|e| domain_error_to_graphql(&e))?;
  Ok(view.map(|v| PublicUserType {
    id: v.id,
    name: v.name,
    avatar_url: v.avatar_url,
  }))
}

pub(crate) async fn publish_user_updated_realtime(state: &AppState, user_id: &str) {
  let req_id = super::graphql_request_id(state);
  let _ = state
    .event_bus
    .publish_event(
      "realtime.topic.changed",
      serde_json::json!({
        "topic": "user.profile.changed",
        "room": format!("user:{user_id}:profile"),
        "input": {},
        "event": { "changed": true, "reason": "user-updated" },
      }),
      Some(req_id.as_str()),
    )
    .await;
  let ws_ids = match state.db.acquire_tiered(server_db::WorkloadTier::InteractiveRead).await {
    Ok(mut conn) => sqlx::query_scalar::<_, String>(
      "SELECT workspace_id FROM workspace_members WHERE user_id = $1 AND state = 'active' ORDER BY workspace_id ASC",
    )
    .bind(user_id)
    .fetch_all(&mut *conn)
    .await
    .unwrap_or_default(),
    Err(_) => Vec::new(),
  };
  for ws_id in ws_ids {
    let _ = state
      .event_bus
      .publish_event(
        "realtime.topic.changed",
        serde_json::json!({
          "topic": "workspace.members.changed",
          "room": format!("workspace:{ws_id}:members"),
          "input": { "workspaceId": ws_id },
          "event": { "changed": true, "reason": "user-updated" },
        }),
        Some(req_id.as_str()),
      )
      .await;
  }
  let doc_rows = match state.db.acquire_tiered(server_db::WorkloadTier::InteractiveRead).await {
    Ok(mut conn) => sqlx::query_as::<_, (String, String)>(
      "SELECT workspace_id, doc_id FROM doc_grants WHERE principal_type = 'user' AND principal_id = $1 ORDER BY \
       workspace_id ASC, doc_id ASC",
    )
    .bind(user_id)
    .fetch_all(&mut *conn)
    .await
    .unwrap_or_default(),
    Err(_) => Vec::new(),
  };
  let mut docs_by_ws: std::collections::BTreeMap<String, Vec<String>> = std::collections::BTreeMap::new();
  for (ws_id, doc_id) in doc_rows {
    docs_by_ws.entry(ws_id).or_default().push(doc_id);
  }
  for (ws_id, doc_ids) in docs_by_ws {
    let aliases = state.doc_sharing.get_doc_id_aliases(&ws_id).await.unwrap_or_default();
    for doc_id in doc_ids {
      let mut targets = std::collections::BTreeSet::from([doc_id.clone()]);
      for (logical, physical) in &aliases {
        if physical == &doc_id {
          targets.insert(logical.clone());
        }
      }
      for target_id in targets {
        let _ = state
          .event_bus
          .publish_event(
            "realtime.topic.changed",
            serde_json::json!({
              "topic": "doc.grants.changed",
              "room": format!("workspace:{ws_id}:doc:{target_id}:grants"),
              "input": { "workspaceId": ws_id, "docId": target_id },
              "event": { "changed": true, "reason": "user-updated" },
            }),
            Some(req_id.as_str()),
          )
          .await;
      }
    }
  }
}

pub(crate) async fn mutate_update_profile(ctx: &Context<'_>, input: UpdateUserInput) -> Result<UserType> {
  let user = require_authenticated_user(ctx).await?;
  if input.name.is_none() {
    return Ok(UserType::session(user));
  }
  let state = ctx.data_unchecked::<Arc<AppState>>();
  let updated = state
    .users
    .update_profile(
      &user.id,
      UpdateProfileInput {
        name: input.name,
        avatar_url: None,
      },
    )
    .await
    .map_err(|e| domain_error_to_graphql(&e))?;
  publish_user_updated_realtime(state, &updated.id).await;
  Ok(UserType::session(updated))
}

fn image_format_not_supported_error(format_name: &str) -> async_graphql::Error {
  domain_error_to_graphql(&DomainError::Validation(format!(
    "image_format_not_supported:{format_name}"
  )))
}

fn transcode_avatar_to_webp(bytes: &[u8]) -> std::result::Result<Vec<u8>, async_graphql::Error> {
  use std::io::Cursor;

  use image::{
    GenericImageView as _, ImageDecoder as _, ImageFormat, ImageReader, Limits, imageops::FilterType,
    metadata::Orientation,
  };

  const MAX_AVATAR_DIMENSION: u32 = 16_384;
  const MAX_AVATAR_PIXELS: u64 = 40_000_000;
  const MAX_AVATAR_DECODE_ALLOC: u64 = 192 * 1024 * 1024;

  let format = image::guess_format(bytes).map_err(|_| image_format_not_supported_error("unknown"))?;
  let format_label = format.extensions_str().first().copied().unwrap_or("unknown");
  let mut limits = Limits::default();
  limits.max_image_width = Some(MAX_AVATAR_DIMENSION);
  limits.max_image_height = Some(MAX_AVATAR_DIMENSION);
  limits.max_alloc = Some(MAX_AVATAR_DECODE_ALLOC);

  // Check dimensions before allocating pixel buffers.
  let mut dim_reader = ImageReader::with_format(Cursor::new(bytes), format);
  dim_reader.limits(limits.clone());
  let (width, height) = dim_reader
    .into_dimensions()
    .map_err(|_| image_format_not_supported_error(format_label))?;
  if width == 0
    || height == 0
    || width > MAX_AVATAR_DIMENSION
    || height > MAX_AVATAR_DIMENSION
    || u64::from(width) * u64::from(height) > MAX_AVATAR_PIXELS
  {
    return Err(image_format_not_supported_error(format_label));
  }

  // Animated WebP: validate via WebPDecoder and preserve animation directly
  // when within bounds.
  if format == ImageFormat::WebP
    && let Ok(mut webp_dec) = image::codecs::webp::WebPDecoder::new(Cursor::new(bytes))
    && webp_dec.set_limits(limits.clone()).is_ok()
    && webp_dec.has_animation()
  {
    if width <= 512 && height <= 512 {
      return Ok(bytes.to_vec());
    }
    // Oversized animated WebP: fall back to decoding the first frame and
    // resizing.
    use image::AnimationDecoder as _;
    let first_frame = webp_dec
      .into_frames()
      .next()
      .and_then(std::result::Result::ok)
      .ok_or_else(|| image_format_not_supported_error(format_label))?;
    let img = image::DynamicImage::ImageRgba8(first_frame.into_buffer());
    let resized = img.resize(512, 512, FilterType::Lanczos3);
    let mut out = Cursor::new(Vec::new());
    resized
      .write_to(&mut out, ImageFormat::WebP)
      .map_err(|e| domain_error_to_graphql(&DomainError::Internal(format!("encode webp avatar: {e}"))))?;
    return Ok(out.into_inner());
  }

  let mut reader = ImageReader::with_format(Cursor::new(bytes), format);
  reader.limits(limits);
  let mut decoder = reader
    .into_decoder()
    .map_err(|_| image_format_not_supported_error(format_label))?;
  let orientation = decoder.orientation().unwrap_or(Orientation::NoTransforms);
  let mut img =
    image::DynamicImage::from_decoder(decoder).map_err(|_| image_format_not_supported_error(format_label))?;
  img.apply_orientation(orientation);

  let (w, h) = img.dimensions();
  let resized = if w > 512 || h > 512 {
    img.resize(512, 512, FilterType::Lanczos3)
  } else {
    img
  };

  let mut out = Cursor::new(Vec::new());
  resized
    .write_to(&mut out, ImageFormat::WebP)
    .map_err(|e| domain_error_to_graphql(&DomainError::Internal(format!("encode webp avatar: {e}"))))?;
  let encoded = out.into_inner();
  // If original upload was already a compact lossy WebP within 512x512, keep
  // the smaller payload.
  if format == ImageFormat::WebP
    && w <= 512
    && h <= 512
    && orientation == Orientation::NoTransforms
    && bytes.len() < encoded.len()
  {
    return Ok(bytes.to_vec());
  }
  Ok(encoded)
}

fn is_owned_avatar_key(user_id: &str, key: &str) -> bool {
  key.starts_with(&format!("{user_id}-avatar-"))
    && !key.contains('/')
    && !key.contains('\\')
    && !key.contains("..")
    && !key.contains('\0')
}

pub(crate) async fn mutate_upload_avatar(ctx: &Context<'_>, avatar: Upload) -> Result<UserType> {
  let user = require_authenticated_user(ctx).await?;
  let state = ctx.data_unchecked::<Arc<AppState>>();
  let mut upload = avatar
    .value(ctx)
    .map_err(|e| domain_error_to_graphql(&DomainError::Validation(format!("invalid avatar upload: {e}"))))?;
  let mut bytes = Vec::new();
  upload
    .content
    .by_ref()
    .take((MAX_AVATAR_BYTES + 1) as u64)
    .read_to_end(&mut bytes)
    .map_err(|e| domain_error_to_graphql(&DomainError::Validation(format!("failed to read avatar: {e}"))))?;
  if bytes.is_empty() || bytes.len() > MAX_AVATAR_BYTES {
    return Err(domain_error_to_graphql(&DomainError::Validation(
      "avatar must be between 1 byte and 5 MB".into(),
    )));
  }

  let permit = state
    .avatar_transcode_sem
    .clone()
    .acquire_owned()
    .await
    .map_err(|_| domain_error_to_graphql(&DomainError::Internal("avatar transcoder unavailable".into())))?;
  let webp_bytes = tokio::task::spawn_blocking(move || {
    let _permit = permit;
    transcode_avatar_to_webp(&bytes)
  })
  .await
  .map_err(|e| domain_error_to_graphql(&DomainError::Internal(format!("avatar decode task failed: {e}"))))??;

  let short_uuid = &uuid::Uuid::new_v4().simple().to_string()[..8];
  let key = format!("{}-avatar-{}-{short_uuid}", user.id, Utc::now().timestamp_millis());
  state
    .avatars
    .put(&key, webp_bytes, "image/webp")
    .await
    .map_err(|e| domain_error_to_graphql(&DomainError::Unavailable(format!("store avatar failed: {e}"))))?;

  let cfg = state.config.load();
  let req_host = ctx
    .data_opt::<axum::http::HeaderMap>()
    .and_then(|h| h.get(axum::http::header::HOST))
    .and_then(|v| v.to_str().ok());
  let req_origin = crate::rest::calendar_callback_origin(
    &cfg.external_url,
    &cfg.app_config_baseline.server.hosts,
    cfg.app_config_baseline.server.port,
    req_host,
  );
  let public_path = state
    .app_config
    .get_effective_app_config()
    .await
    .ok()
    .and_then(|c| c.pointer("/storages/avatar/publicPath")?.as_str().map(str::to_owned))
    .unwrap_or_else(|| "/api/avatars/".to_owned());
  let avatar_url = format_avatar_url(&public_path, &key, &req_origin);
  let (updated, created_at) = state
    .users
    .update_profile_with_created_at(
      &user.id,
      UpdateProfileInput {
        name: None,
        avatar_url: Some(Some(avatar_url)),
      },
    )
    .await
    .map_err(|e| domain_error_to_graphql(&e))?;

  if let Some(old_url) = user.avatar_url.as_deref()
    && let Some(old_key) = old_url
      .split(['?', '#'])
      .next()
      .and_then(|p| p.trim_end_matches('/').rsplit('/').next())
    && !old_key.is_empty()
    && old_key != key
    && is_owned_avatar_key(&user.id, old_key)
  {
    let _ = state.avatars.delete(old_key).await;
  }

  publish_user_updated_realtime(state, &updated.id).await;

  Ok(UserType {
    view: updated,
    created_at: Some(created_at),
  })
}

fn format_avatar_url(public_path: &str, key: &str, req_origin: &str) -> String {
  let link = format!("{public_path}{key}");
  if link.starts_with('/') {
    url::Url::parse(req_origin)
      .and_then(|u| u.join(&link))
      .map(String::from)
      .unwrap_or_else(|_| format!("{}{link}", req_origin.trim_end_matches('/')))
  } else {
    link
  }
}

pub(crate) async fn mutate_remove_avatar(ctx: &Context<'_>) -> Result<RemoveAvatar> {
  let user = require_authenticated_user(ctx).await?;
  let state = ctx.data_unchecked::<Arc<AppState>>();
  state
    .users
    .update_profile(
      &user.id,
      UpdateProfileInput {
        name: None,
        avatar_url: Some(None),
      },
    )
    .await
    .map_err(|e| domain_error_to_graphql(&e))?;
  Ok(RemoveAvatar { success: true })
}

pub(crate) async fn mutate_update_settings(ctx: &Context<'_>, input: UpdateUserSettingsInput) -> Result<bool> {
  let user = require_authenticated_user(ctx).await?;
  let state = ctx.data_unchecked::<Arc<AppState>>();
  state
    .users
    .update_settings(
      &user.id,
      server_domain::users::UpdateUserSettingsInput {
        receive_invitation_email: input.receive_invitation_email,
        receive_mention_email: input.receive_mention_email,
        receive_comment_email: input.receive_comment_email,
      },
    )
    .await
    .map_err(|e| domain_error_to_graphql(&e))?;
  let req_id = super::graphql_request_id(state);
  let _ = state
    .event_bus
    .publish_event(
      "realtime.topic.changed",
      serde_json::json!({
        "topic": "user.settings.changed",
        "room": format!("user:{}:settings", user.id),
        "input": {},
        "event": { "changed": true, "reason": "settings-updated" },
      }),
      Some(req_id.as_str()),
    )
    .await;
  Ok(true)
}

pub(crate) async fn cleanup_deleted_workspace_objects(
  state: &AppState,
  workspace_id: &str,
  blob_keys: &[String],
  comment_attachments: &[(String, String)],
) {
  use sqlx::Connection as _;
  if blob_keys.is_empty() && comment_attachments.is_empty() {
    return;
  }
  let Ok(mut conn) = state.db.dedicated_session_conn().await else {
    return;
  };
  let lock_key = format!("storage-workspace:{workspace_id}");
  if sqlx::query("SELECT pg_advisory_lock(hashtextextended($1, 0))")
    .bind(&lock_key)
    .execute(&mut conn)
    .await
    .is_err()
  {
    let _ = conn.close().await;
    return;
  }

  let exists: Option<bool> = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM workspaces WHERE id = $1)")
    .bind(workspace_id)
    .fetch_one(&mut conn)
    .await
    .ok();
  if exists == Some(false) {
    for key in blob_keys {
      let object_key = format!("{workspace_id}/{key}");
      let _ = state.blobs.storage().delete(&object_key).await;
    }
    for (doc_id, key) in comment_attachments {
      let _ = state
        .comment_attachments
        .delete(&format!("{workspace_id}/{doc_id}/{key}"))
        .await;
      let object_key = format!("comment-attachments/{workspace_id}/{doc_id}/{key}");
      let _ = state.blobs.storage().delete(&object_key).await;
    }
  }

  let _ = sqlx::query("SELECT pg_advisory_unlock(hashtextextended($1, 0))")
    .bind(&lock_key)
    .execute(&mut conn)
    .await;
  let _ = conn.close().await;
}

#[derive(Default)]
struct WorkspaceCleanupItems {
  blob_keys: Vec<String>,
  attachments: Vec<(String, String)>,
}

async fn finish_deleted_user_cleanup(state: &AppState, cleanup: server_domain::users::DeletedUserCleanup) {
  let mut by_workspace: std::collections::BTreeMap<String, WorkspaceCleanupItems> = std::collections::BTreeMap::new();
  for ws_id in &cleanup.deleted_workspace_ids {
    by_workspace.entry(ws_id.clone()).or_default();
  }
  for (ws_id, key) in cleanup.blob_keys {
    by_workspace.entry(ws_id).or_default().blob_keys.push(key);
  }
  for (ws_id, doc_id, key) in cleanup.comment_attachment_keys {
    let items = by_workspace.entry(ws_id).or_default();
    items.attachments.push((doc_id, key));
  }

  for (ws_id, items) in by_workspace {
    let _ = state
      .invalidation
      .publish_invalidation(&server_domain::events::InvalidationHintV1::WorkspaceInventoryChanged {
        workspace_id: ws_id.clone(),
        doc_id: None,
      })
      .await;
    cleanup_deleted_workspace_objects(state, &ws_id, &items.blob_keys, &items.attachments).await;
  }
  if let Some(avatar_url) = cleanup.avatar_url
    && let Some(key) = avatar_url.rsplit('/').next().filter(|k| !k.is_empty())
  {
    let _ = state.avatars.delete(key).await;
  }
}

pub(crate) async fn mutate_delete_account(ctx: &Context<'_>) -> Result<DeleteAccount> {
  let user = require_authenticated_user(ctx).await?;
  let state = ctx.data_unchecked::<Arc<AppState>>();
  let quota_gate = state.extension.quota_gate();
  let billing = state.extension.billing_spi();
  match state
    .users
    .delete_user(None, &user.id, quota_gate.as_ref(), billing.as_ref())
    .await
  {
    Ok(cleanup) => {
      finish_deleted_user_cleanup(state, cleanup).await;
      Ok(DeleteAccount { success: true })
    }
    Err(del_err) => {
      if !del_err.partial_cleanup.is_empty() {
        finish_deleted_user_cleanup(state, *del_err.partial_cleanup).await;
      }
      Err(domain_error_to_graphql(&del_err.error))
    }
  }
}

pub(crate) async fn mutate_delete_user(ctx: &Context<'_>, id: String) -> Result<DeleteAccount> {
  let admin = super::require_admin_user(ctx).await?;
  if admin.id == id {
    return Err(domain_error_to_graphql(&DomainError::Validation(
      "cannot_delete_own_account".into(),
    )));
  }
  let state = ctx.data_unchecked::<Arc<AppState>>();
  let quota_gate = state.extension.quota_gate();
  let billing = state.extension.billing_spi();
  match state
    .users
    .delete_user(Some(&admin.id), &id, quota_gate.as_ref(), billing.as_ref())
    .await
  {
    Ok(cleanup) => {
      finish_deleted_user_cleanup(state, cleanup).await;
      Ok(DeleteAccount { success: true })
    }
    Err(del_err) => {
      if !del_err.partial_cleanup.is_empty() {
        finish_deleted_user_cleanup(state, *del_err.partial_cleanup).await;
      }
      Err(domain_error_to_graphql(&del_err.error))
    }
  }
}

fn feature_to_domain_name(f: FeatureType) -> String {
  match f {
    FeatureType::Admin => server_domain::users::ADMIN_FEATURE_NAME.to_owned(),
  }
}

fn to_domain_user_filter(f: ListUserInput) -> server_domain::users::ListUsersFilter {
  server_domain::users::ListUsersFilter {
    skip: f.skip.unwrap_or(0),
    first: f.first.unwrap_or(20),
    keyword: f.keyword,
    features: f
      .features
      .unwrap_or_default()
      .into_iter()
      .map(feature_to_domain_name)
      .collect(),
  }
}

pub(crate) async fn resolve_admin_users(ctx: &Context<'_>, filter: ListUserInput) -> Result<Vec<UserType>> {
  let _admin = super::require_admin_user(ctx).await?;
  let state = ctx.data_unchecked::<Arc<AppState>>();
  let rows = state
    .users
    .list_users(&to_domain_user_filter(filter))
    .await
    .map_err(|e| domain_error_to_graphql(&e))?;
  Ok(rows.into_iter().map(UserType::session).collect())
}

pub(crate) async fn resolve_admin_users_count(ctx: &Context<'_>, filter: Option<ListUserInput>) -> Result<i32> {
  let _admin = super::require_admin_user(ctx).await?;
  let state = ctx.data_unchecked::<Arc<AppState>>();
  let count = state
    .users
    .count_users(&to_domain_user_filter(filter.unwrap_or_default()))
    .await
    .map_err(|e| domain_error_to_graphql(&e))?;
  Ok(i32::try_from(count).unwrap_or(i32::MAX))
}

pub(crate) async fn resolve_admin_user_by_id(ctx: &Context<'_>, id: String) -> Result<UserType> {
  let _admin = super::require_admin_user(ctx).await?;
  let view = ctx
    .data_unchecked::<Arc<AppState>>()
    .users
    .get_user_by_id_admin(&id)
    .await
    .map_err(|e| domain_error_to_graphql(&e))?
    .ok_or_else(|| domain_error_to_graphql(&DomainError::NotFound("user_not_found".into())))?;
  Ok(UserType::session(view))
}

pub(crate) async fn resolve_admin_user_by_email(ctx: &Context<'_>, email: String) -> Result<Option<UserType>> {
  let _admin = super::require_admin_user(ctx).await?;
  let view = ctx
    .data_unchecked::<Arc<AppState>>()
    .users
    .get_user_by_email_admin(&email)
    .await
    .map_err(|e| domain_error_to_graphql(&e))?;
  Ok(view.map(UserType::session))
}

pub(crate) async fn mutate_admin_create_user(ctx: &Context<'_>, input: CreateUserInput) -> Result<UserType> {
  let _admin = super::require_admin_user(ctx).await?;
  let state = ctx.data_unchecked::<Arc<AppState>>();
  let cfg = state.auth.config();
  let inp = server_domain::users::AdminCreateUserInput {
    email: input.email,
    name: input.name,
    password: input.password,
  };
  let view = state
    .users
    .create_user(&inp, cfg.password_min_length, cfg.password_max_length)
    .await
    .map_err(|e| domain_error_to_graphql(&e))?;
  Ok(UserType::session(view))
}

pub(crate) async fn mutate_admin_import_users(
  ctx: &Context<'_>,
  input: ImportUsersInput,
) -> Result<Vec<UserImportResultType>> {
  let _admin = super::require_admin_user(ctx).await?;
  let state = ctx.data_unchecked::<Arc<AppState>>();
  let cfg = state.auth.config();
  let domain_inputs: Vec<_> = input
    .users
    .into_iter()
    .map(|u| server_domain::users::AdminCreateUserInput {
      email: u.email,
      name: u.name,
      password: u.password,
    })
    .collect();
  Ok(
    state
      .users
      .import_users(&domain_inputs, cfg.password_min_length, cfg.password_max_length)
      .await
      .into_iter()
      .map(|res| match res {
        Ok(view) => UserImportResultType::User(Box::new(UserType::session(view))),
        Err((email, err)) => UserImportResultType::Failed(UserImportFailedType {
          email,
          error: crate::legacy_compat::errors::domain_error_to_envelope(&err).message,
        }),
      })
      .collect(),
  )
}

pub(crate) async fn mutate_admin_update_user(
  ctx: &Context<'_>,
  id: String,
  input: ManageUserInput,
) -> Result<UserType> {
  let _admin = super::require_admin_user(ctx).await?;
  let state = ctx.data_unchecked::<Arc<AppState>>();
  let view = state
    .users
    .admin_update_user(&id, input.email.as_deref(), input.name.as_deref())
    .await
    .map_err(|e| domain_error_to_graphql(&e))?;
  publish_user_updated_realtime(state, &view.id).await;
  Ok(UserType::session(view))
}

pub(crate) async fn mutate_admin_ban_user(ctx: &Context<'_>, id: String) -> Result<UserType> {
  let admin = super::require_admin_user(ctx).await?;
  if admin.id == id {
    return Err(domain_error_to_graphql(&DomainError::Forbidden(
      "cannot_ban_self".into(),
    )));
  }
  let state = ctx.data_unchecked::<Arc<AppState>>();
  let quota_gate = state.extension.quota_gate();
  let billing = state.extension.billing_spi();
  match state
    .users
    .ban_user(Some(&admin.id), &id, quota_gate.as_ref(), billing.as_ref())
    .await
  {
    Ok(result) => {
      finish_deleted_user_cleanup(state, result.cleanup).await;
      let req_id = super::graphql_request_id(state);
      let _ = state
        .event_bus
        .publish_event(
          "realtime.topic.changed",
          serde_json::json!({
            "topic": "user.profile.changed",
            "room": format!("user:{}:profile", result.old_user_id),
            "input": {},
            "event": { "changed": true, "reason": "user-banned" },
          }),
          Some(req_id.as_str()),
        )
        .await;
      let _ = state
        .event_bus
        .publish_event(
          "sync.permissions.changed",
          serde_json::json!({
            "spaceType": "userspace",
            "spaceId": result.old_user_id,
          }),
          Some(req_id.as_str()),
        )
        .await;
      Ok(UserType::session(result.new_user))
    }
    Err(del_err) => {
      if !del_err.partial_cleanup.is_empty() {
        finish_deleted_user_cleanup(state, *del_err.partial_cleanup).await;
      }
      Err(domain_error_to_graphql(&del_err.error))
    }
  }
}

pub(crate) async fn mutate_admin_enable_user(ctx: &Context<'_>, id: String) -> Result<UserType> {
  let _admin = super::require_admin_user(ctx).await?;
  let state = ctx.data_unchecked::<Arc<AppState>>();
  let view = state
    .users
    .enable_user(&id)
    .await
    .map_err(|e| domain_error_to_graphql(&e))?;
  publish_user_updated_realtime(state, &view.id).await;
  Ok(UserType::session(view))
}

pub(crate) async fn mutate_admin_update_user_features(
  ctx: &Context<'_>,
  id: String,
  features: Vec<FeatureType>,
) -> Result<Vec<FeatureType>> {
  let admin = super::require_admin_user(ctx).await?;
  let state = ctx.data_unchecked::<Arc<AppState>>();
  let names: Vec<String> = features.iter().copied().map(feature_to_domain_name).collect();
  let updated = state
    .users
    .update_user_features(&admin.id, &id, &names)
    .await
    .map_err(|e| domain_error_to_graphql(&e))?;
  publish_user_updated_realtime(state, &id).await;
  let out = updated
    .into_iter()
    .filter_map(|name| {
      if name == server_domain::users::ADMIN_FEATURE_NAME || name == "Admin" {
        Some(FeatureType::Admin)
      } else {
        None
      }
    })
    .collect();
  Ok(out)
}

#[cfg(test)]
mod tests {
  use std::sync::{Arc, Barrier};

  #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
  async fn owned_avatar_permit_stays_held_in_spawn_blocking_after_outer_future_cancelled() {
    let sem = Arc::new(tokio::sync::Semaphore::new(4));
    let entered = Arc::new(Barrier::new(5));
    let release = Arc::new(Barrier::new(5));

    let mut handles = Vec::new();
    for _ in 0..4 {
      let sem = Arc::clone(&sem);
      let entered = Arc::clone(&entered);
      let release = Arc::clone(&release);
      handles.push(tokio::spawn(async move {
        let permit = sem.acquire_owned().await.unwrap();
        tokio::task::spawn_blocking(move || {
          let _permit = permit;
          entered.wait();
          release.wait();
        })
        .await
        .unwrap();
      }));
    }

    // Wait until all 4 permits are inside their blocking closures.
    tokio::task::spawn_blocking({
      let entered = Arc::clone(&entered);
      move || entered.wait()
    })
    .await
    .unwrap();

    // Abort one outer request future (simulating client disconnect).
    handles[0].abort();
    let _ = (&mut handles[0]).await;

    // The 5th acquisition must still fail because the blocking closure holds
    // the permit.
    assert!(
      sem.try_acquire().is_err(),
      "5th permit must not be granted while blocking closure is still running"
    );

    // Release all 4 blocking closures and verify the 5th acquisition now
    // succeeds.
    tokio::task::spawn_blocking(move || release.wait()).await.unwrap();
    for h in handles.into_iter().skip(1) {
      h.await.unwrap();
    }
    // Wait briefly for the aborted task's blocking thread to drop its permit.
    let permit = tokio::time::timeout(std::time::Duration::from_secs(2), sem.acquire())
      .await
      .expect("5th permit must become available after blocking closure exits")
      .expect("semaphore open");
    drop(permit);
  }

  #[test]
  fn deleted_workspace_object_cleanup_serializes_with_same_id_recreate_upload() {
    use std::sync::{
      Mutex,
      atomic::{AtomicBool, Ordering},
    };

    use async_trait::async_trait;
    use server_blob::{BlobService, BlobStorageBackend, LocalFsBlobStorage, ObjectMetadata, StorageError};
    use server_db::{DbConfig, ServerDb, phase_a_compat::sessions::PhaseASessionRepository};
    use server_domain::{
      app_config::AppConfigService,
      auth::{AuthConfig, AuthService},
      comments::CommentService,
      doc_sharing::DocSharingService,
      events::{EventBusPublisher, InvalidationPublisher, NoopEventPublisher},
      histories::DocHistoryService,
      notifications::NotificationService,
      selfhost_license::SelfhostLicenseService,
      users::{DeletedUserCleanup, UserService},
      workspaces::WorkspaceService,
    };
    use server_search::{SearchConfig, SearchRuntime};
    use server_spi::CommunityExtension;
    use server_types::ServerRole;
    use tokio::sync::oneshot;

    struct PauseDeleteStorage {
      inner: LocalFsBlobStorage,
      pause_next_delete: AtomicBool,
      entered_tx: Mutex<Option<oneshot::Sender<()>>>,
      release_rx: Mutex<Option<oneshot::Receiver<()>>>,
      pause_next_put: AtomicBool,
      put_entered_tx: Mutex<Option<oneshot::Sender<()>>>,
      put_release_rx: Mutex<Option<oneshot::Receiver<()>>>,
    }

    #[async_trait]
    impl BlobStorageBackend for PauseDeleteStorage {
      async fn put(
        &self,
        key: &str,
        data: Vec<u8>,
        content_type: &str,
      ) -> std::result::Result<ObjectMetadata, StorageError> {
        if self.pause_next_put.swap(false, Ordering::SeqCst) {
          let tx = self.put_entered_tx.lock().unwrap().take();
          if let Some(tx) = tx {
            let _ = tx.send(());
          }
          let rx = self.put_release_rx.lock().unwrap().take();
          if let Some(rx) = rx {
            let _ = rx.await;
          }
        }
        self.inner.put(key, data, content_type).await
      }
      async fn get(&self, key: &str) -> std::result::Result<Option<(Vec<u8>, ObjectMetadata)>, StorageError> {
        self.inner.get(key).await
      }
      async fn head(&self, key: &str) -> std::result::Result<Option<ObjectMetadata>, StorageError> {
        self.inner.head(key).await
      }
      async fn delete(&self, key: &str) -> std::result::Result<(), StorageError> {
        if self.pause_next_delete.swap(false, Ordering::SeqCst) {
          let tx = self.entered_tx.lock().unwrap().take();
          if let Some(tx) = tx {
            let _ = tx.send(());
          }
          let rx = self.release_rx.lock().unwrap().take();
          if let Some(rx) = rx {
            let _ = rx.await;
          }
        }
        self.inner.delete(key).await
      }
    }

    let cluster = test_db_harness::pg::PgCluster::from_env_or_docker().expect("test pg cluster");
    let migrations = test_db_harness::migrations::MigrationSet {
      migrations: vec![],
      digest: "5e20000000000099".to_owned(),
    };
    let template = cluster.ensure_template(&migrations).expect("ensure empty template");
    let lease = cluster
      .lease(&template, test_db_harness::pg::DEFAULT_LEASE_TTL)
      .expect("lease db");
    let db_url = lease.url().to_owned();

    let rt = tokio::runtime::Builder::new_multi_thread()
      .worker_threads(2)
      .enable_all()
      .build()
      .expect("build runtime");

    rt.block_on(async move {
      let mut db_cfg = DbConfig::new(&db_url);
      db_cfg.role = ServerRole::Allinone;
      db_cfg.max_connections = 8;
      db_cfg.statement_timeout_ms = 10_000;
      let db = ServerDb::connect(db_cfg).await.expect("connect db");
      sqlx::raw_sql("DROP SCHEMA public CASCADE; CREATE SCHEMA public;")
        .execute(db.pool())
        .await
        .expect("reset schema");
      db.ensure_schema_ready().await.expect("ensure schema");

      let root = std::env::temp_dir().join(format!("affine-ws-cleanup-lock-{}", uuid::Uuid::new_v4()));
      let root_str = root.to_string_lossy();
      let (entered_tx, entered_rx) = oneshot::channel();
      let (release_tx, release_rx) = oneshot::channel();
      let (put_entered_tx, put_entered_rx) = oneshot::channel();
      let (put_release_tx, put_release_rx) = oneshot::channel();
      let pause_storage = Arc::new(PauseDeleteStorage {
        inner: LocalFsBlobStorage::new(&root_str, "blobs").expect("blobs storage"),
        pause_next_delete: AtomicBool::new(true),
        entered_tx: Mutex::new(Some(entered_tx)),
        release_rx: Mutex::new(Some(release_rx)),
        pause_next_put: AtomicBool::new(false),
        put_entered_tx: Mutex::new(Some(put_entered_tx)),
        put_release_rx: Mutex::new(Some(put_release_rx)),
      });
      struct CleanupTestQuotaGate;
      #[async_trait]
      impl server_spi::QuotaGate for CleanupTestQuotaGate {
        async fn resolve_workspace_grant(
          &self,
          _tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
          _workspace_id: &str,
          _now: chrono::DateTime<chrono::Utc>,
        ) -> std::result::Result<server_types::AccessGrant, server_types::DomainError> {
          Ok(server_types::AccessGrant {
            tier: server_types::LicenseTier::SelfhostDefault,
            billing_subject: server_types::BillingSubject::Workspace,
            seat_quantity: None,
            expires_at: None,
            limits: server_types::Limits {
              blob_limit_bytes: 104_857_600,
              storage_quota_bytes: 107_374_182_400,
              seat_limit: 10,
              seat_quota_bytes: None,
              history_period_seconds: 2_592_000,
              copilot_action_limit: None,
            },
            rights: server_types::Rights {
              commercial: false,
              copilot_byok: true,
              unlimited_copilot: false,
            },
            diagnostics: Vec::new(),
          })
        }

        async fn check_seat_admission(
          &self,
          tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
          workspace_id: &str,
          _current_active_seats: i32,
          _adding_seats: i32,
          now: chrono::DateTime<chrono::Utc>,
        ) -> std::result::Result<server_types::AccessGrant, server_types::DomainError> {
          self.resolve_workspace_grant(tx, workspace_id, now).await
        }
      }
      struct CleanupTestExtension(CommunityExtension);
      impl server_spi::ServerExtension for CleanupTestExtension {
        fn edition_name(&self) -> &'static str {
          self.0.edition_name()
        }
        fn quota_gate(&self) -> Arc<dyn server_spi::QuotaGate> {
          if server_types::license::community_default_public_key().is_some() {
            self.0.quota_gate()
          } else {
            Arc::new(CleanupTestQuotaGate)
          }
        }
        fn session_policy(&self) -> Arc<dyn server_spi::SessionPolicyHook> {
          self.0.session_policy()
        }
        fn copilot_policy(&self) -> Arc<dyn server_spi::CopilotPolicySpi> {
          self.0.copilot_policy()
        }
        fn rate_limit_policy(&self) -> Arc<dyn server_spi::RateLimitPolicy> {
          self.0.rate_limit_policy()
        }
      }

      let extension: Arc<dyn server_spi::ServerExtension> = Arc::new(CleanupTestExtension(CommunityExtension::new()));
      let noop = Arc::new(NoopEventPublisher::default());
      let invalidation: Arc<dyn InvalidationPublisher> = noop.clone();
      let event_bus: Arc<dyn EventBusPublisher> = noop;
      let config = crate::RuntimeConfig::default();
      let doc_sharing = DocSharingService::new(
        db.clone(),
        extension.quota_gate(),
        Arc::clone(&invalidation),
        Arc::clone(&event_bus),
      );
      let auth_cfg = AuthConfig {
        private_key: format!("ephemeral-test-key-{}", uuid::Uuid::new_v4()),
        ..AuthConfig::default()
      };
      let auth = AuthService::new(
        db.clone(),
        Arc::new(PhaseASessionRepository),
        extension.session_policy(),
        auth_cfg,
      );
      let users = UserService::new(db.clone());
      let workspaces = WorkspaceService::new(db.clone(), extension.quota_gate(), Arc::clone(&invalidation))
        .with_event_bus(Arc::clone(&event_bus));
      let histories = DocHistoryService::new(db.clone(), extension.quota_gate(), doc_sharing.clone());
      let comments = CommentService::new(
        db.clone(),
        extension.quota_gate(),
        doc_sharing.clone(),
        Arc::clone(&event_bus),
      );
      let notifications = NotificationService::new(
        db.clone(),
        extension.quota_gate(),
        doc_sharing.clone(),
        Arc::clone(&event_bus),
      );
      let licenses = SelfhostLicenseService::new(db.clone(), extension.quota_gate(), Arc::clone(&invalidation));
      let app_config = AppConfigService::new(db.clone(), config.app_config_baseline.clone(), Arc::clone(&event_bus));
      let blobs = BlobService::new(db.clone(), pause_storage.clone(), extension.quota_gate());
      let search =
        Arc::new(SearchRuntime::new(db.pool().clone(), extension.quota_gate(), SearchConfig::default()).unwrap());
      let avatars = Arc::new(LocalFsBlobStorage::new(&root_str, "avatars").expect("avatars storage"));
      let comment_attachments =
        Arc::new(LocalFsBlobStorage::new(&root_str, "comment-attachments").expect("attachments storage"));
      let copilot_storage = Arc::new(LocalFsBlobStorage::new(&root_str, "copilot").expect("copilot storage"));
      let state = crate::AppState::with_services(
        db.clone(),
        None,
        config,
        extension,
        crate::AppServices {
          auth,
          users,
          workspaces,
          doc_sharing,
          histories,
          comments,
          notifications,
          licenses,
          app_config,
          blobs,
          search,
          avatars,
          comment_attachments,
          copilot_storage,
          invalidation,
          event_bus,
        },
      );

      // 1. Seed old object for deleted workspace `ws_same`, start cleanup, and
      //    pause inside DELETE after `SELECT EXISTS(SELECT 1 FROM workspaces)`
      //    confirmed absence.
      let ws_same = format!("ws-same-{}", uuid::Uuid::new_v4().simple());
      let object_key = format!("{ws_same}/k1");
      pause_storage
        .inner
        .put(&object_key, b"old-bytes".to_vec(), "application/octet-stream")
        .await
        .expect("seed old bytes");

      let cleanup_state = Arc::clone(&state);
      let cleanup_ws = ws_same.clone();
      let cleanup_handle = tokio::spawn(async move {
        super::finish_deleted_user_cleanup(
          &cleanup_state,
          DeletedUserCleanup {
            deleted_workspace_ids: vec![cleanup_ws.clone()],
            blob_keys: vec![(cleanup_ws, "k1".to_owned())],
            comment_attachment_keys: vec![],
            avatar_url: None,
          },
        )
        .await;
      });

      entered_rx.await.expect("cleanup entered delete");

      // While cleanup holds the exclusive `storage-workspace:<ws>` session
      // lock, recreating the same-ID workspace is fenced by
      // `guard_workspace_storage_lifecycle_insert()` (SQLSTATE 40001).
      let recreate_while_locked = sqlx::query("INSERT INTO workspaces (id) VALUES ($1)")
        .bind(&ws_same)
        .execute(db.pool())
        .await
        .expect_err("same-ID workspace insert must fail while cleanup holds exclusive lock");
      let db_err = recreate_while_locked.as_database_error().expect("pg database error");
      assert_eq!(db_err.code().as_deref(), Some("40001"));

      // Release old DELETE: old bytes are deleted and the exclusive session
      // lock is released.
      let _ = release_tx.send(());
      cleanup_handle.await.unwrap();

      // 2. Recreate same-ID workspace and pause inside `put_blob` while holding
      //    the shared `storage-workspace:<ws>` lock; start a stale cleanup
      //    concurrently and verify it waits for the upload to finish and then
      //    skips deleting the recreated workspace's object.
      sqlx::query("INSERT INTO workspaces (id) VALUES ($1)")
        .bind(&ws_same)
        .execute(db.pool())
        .await
        .unwrap();

      pause_storage.pause_next_put.store(true, Ordering::SeqCst);
      let upload_state = Arc::clone(&state);
      let upload_ws = ws_same.clone();
      let upload_handle = tokio::spawn(async move {
        upload_state
          .blobs
          .put_blob(&upload_ws, "k1", "application/octet-stream", b"new-bytes".to_vec())
          .await
      });

      put_entered_rx.await.expect("upload entered put under shared lock");

      let stale_state = Arc::clone(&state);
      let stale_ws = ws_same.clone();
      let stale_cleanup = tokio::spawn(async move {
        super::finish_deleted_user_cleanup(
          &stale_state,
          DeletedUserCleanup {
            deleted_workspace_ids: vec![stale_ws.clone()],
            blob_keys: vec![(stale_ws, "k1".to_owned())],
            comment_attachment_keys: vec![],
            avatar_url: None,
          },
        )
        .await;
      });

      for _ in 0..8 {
        tokio::task::yield_now().await;
      }
      assert!(
        !stale_cleanup.is_finished(),
        "stale cleanup must wait on in-flight upload's shared storage-workspace lock"
      );

      let _ = put_release_tx.send(());
      upload_handle.await.unwrap().expect("same-key upload succeeds");
      stale_cleanup.await.unwrap();

      let (still_there, _) = pause_storage
        .get(&object_key)
        .await
        .unwrap()
        .expect("recreated workspace object must not be deleted by stale cleanup");
      assert_eq!(still_there, b"new-bytes");

      db.pool().close().await;
      let _ = std::fs::remove_dir_all(&root);
    });
  }

  #[test]
  fn format_avatar_url_matches_v0275_three_states() {
    let origin = "http://127.0.0.1:3010";
    assert_eq!(super::format_avatar_url("", "K", origin), "K");
    assert_eq!(
      super::format_avatar_url("/custom-avatars", "K", origin),
      "http://127.0.0.1:3010/custom-avatarsK"
    );
    assert_eq!(
      super::format_avatar_url("/custom-avatars/", "K", origin),
      "http://127.0.0.1:3010/custom-avatars/K"
    );
  }
}
