use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Utc};
use server_db::WorkloadTier;
use server_spi::{
  CopilotChatMessageRecord, CopilotHistoryOrder, CopilotHistoryRecord, CopilotScopeMode, CopilotSessionSummaryRecord,
  ListCopilotChatsSpiInput, ListCopilotHistoriesSpiInput, ListCopilotSessionsSpiInput, PaginatedCopilotHistoriesRecord,
};
use sqlx::{Postgres, Row, Transaction};

use super::{CopilotRuntime, load_sessions_messages_batch, project_prompt_preload};
use server_types::DomainError;

fn doc_filter_parts(doc_id: &Option<Option<String>>) -> (i32, Option<&str>) {
  match doc_id {
    None => (0, None),
    Some(None) => (1, None),
    Some(Some(id)) => (2, Some(id.as_str())),
  }
}

fn summary_from_row(row: &sqlx::postgres::PgRow) -> CopilotSessionSummaryRecord {
  CopilotSessionSummaryRecord {
    id: row.get("id"),
    doc_id: row.get("doc_id"),
    parent_session_id: row.get("parent_session_id"),
    pinned: row.get("pinned"),
    prompt_name: row.get("prompt_name"),
    title: row.get("title"),
  }
}

pub(super) fn history_from_row(
  row: &sqlx::postgres::PgRow,
  messages: Vec<CopilotChatMessageRecord>,
) -> CopilotHistoryRecord {
  let action: Option<String> = row.get("prompt_action");
  CopilotHistoryRecord {
    session_id: row.get("id"),
    workspace_id: row.get("workspace_id"),
    doc_id: row.get("doc_id"),
    parent_session_id: row.get("parent_session_id"),
    prompt_name: row.get("prompt_name"),
    action: action.filter(|s| !s.is_empty()),
    pinned: row.get("pinned"),
    title: row.get("title"),
    created_at: row.get("created_at"),
    updated_at: row.get("updated_at"),
    messages,
  }
}

impl CopilotRuntime {
  pub(super) async fn get_session_v2(
    &self,
    user_id: &str,
    workspace_id: Option<&str>,
    session_id: &str,
  ) -> Result<CopilotSessionSummaryRecord, DomainError> {
    let mut tiered = self
      .db()?
      .begin_tiered(WorkloadTier::InteractiveRead)
      .await
      .map_err(|err| DomainError::Internal(format!("begin get session: {err}")))?;
    let row = sqlx::query(
      "SELECT id, workspace_id, doc_id, parent_session_id, pinned, prompt_name, title \
       FROM ai_sessions_metadata \
       WHERE id = $1 AND user_id = $2 AND ($3::text IS NULL OR workspace_id = $3) AND deleted_at IS NULL",
    )
    .bind(session_id)
    .bind(user_id)
    .bind(workspace_id)
    .fetch_optional(&mut **tiered.tx_mut())
    .await
    .map_err(|err| DomainError::Internal(format!("get session: {err}")))?
    .ok_or_else(|| DomainError::NotFound("copilot_session_not_found".to_owned()))?;
    let ws: String = row.get("workspace_id");
    let doc: Option<String> = row.get("doc_id");
    let action_override = doc.as_deref().map(|_| "Doc.Read");
    self
      .validate_session_resource_in_tx(
        tiered.tx_mut(),
        user_id,
        &ws,
        doc.as_deref(),
        action_override,
        &[session_id.to_owned()],
      )
      .await?;
    let _ = tiered.rollback().await;
    Ok(summary_from_row(&row))
  }

  pub(super) async fn list_sessions_v2(
    &self,
    input: ListCopilotSessionsSpiInput,
  ) -> Result<Vec<CopilotSessionSummaryRecord>, DomainError> {
    let mut tiered = self
      .db()?
      .begin_tiered(WorkloadTier::InteractiveRead)
      .await
      .map_err(|err| DomainError::Internal(format!("begin list sessions: {err}")))?;
    let (doc_mode, explicit_doc) = doc_filter_parts(&input.doc_id);
    let scope_mode = self
      .validate_workspace_collection_in_tx(tiered.tx_mut(), &input.user_id, &input.workspace_id, explicit_doc, None)
      .await?;
    let limit = input.limit.unwrap_or(50).clamp(1, 200) as usize;
    let skip = input.skip.unwrap_or(0).max(0) as usize;
    let rows = sqlx::query(
      r#"SELECT id, doc_id, parent_session_id, pinned, prompt_name, title
         FROM ai_sessions_metadata
         WHERE user_id = $1 AND workspace_id = $2 AND deleted_at IS NULL
           AND ($3 = 0 OR ($3 = 1 AND doc_id IS NULL) OR ($3 = 2 AND doc_id = $4))
           AND ($5::bool IS NULL OR pinned = $5)
           AND ($6::bool IS NULL
                OR ($6 = true AND prompt_action IS NOT NULL AND prompt_action <> '')
                OR ($6 = false AND (prompt_action IS NULL OR prompt_action = '')))
           AND ($7::bool IS NULL OR ($7 = true AND parent_session_id IS NOT NULL) OR ($7 = false AND parent_session_id IS NULL))
         ORDER BY updated_at DESC, id DESC"#,
    )
    .bind(&input.user_id)
    .bind(&input.workspace_id)
    .bind(doc_mode)
    .bind(explicit_doc)
    .bind(input.pinned)
    .bind(input.action)
    .bind(input.fork)
    .fetch_all(&mut **tiered.tx_mut())
    .await
    .map_err(|err| DomainError::Internal(format!("list sessions: {err}")))?;

    let kept = self
      .filter_rows_by_doc_access(
        tiered.tx_mut(),
        scope_mode,
        &input.workspace_id,
        &input.user_id,
        input.doc_id.is_none(),
        true,
        rows,
      )
      .await?;
    let _ = tiered.rollback().await;
    Ok(kept.iter().skip(skip).take(limit).map(summary_from_row).collect())
  }

  #[allow(clippy::too_many_arguments)]
  async fn filter_rows_by_doc_access(
    &self,
    tx: &mut Transaction<'_, Postgres>,
    scope_mode: CopilotScopeMode,
    workspace_id: &str,
    user_id: &str,
    unfiltered_docs: bool,
    require_update: bool,
    rows: Vec<sqlx::postgres::PgRow>,
  ) -> Result<Vec<sqlx::postgres::PgRow>, DomainError> {
    if scope_mode != CopilotScopeMode::Canonical || !unfiltered_docs || rows.is_empty() {
      return Ok(rows);
    }
    let unique_docs: Vec<String> = rows
      .iter()
      .filter_map(|r| r.get::<Option<String>, _>("doc_id"))
      .filter(|d| !d.is_empty())
      .collect::<HashSet<_>>()
      .into_iter()
      .collect();
    if unique_docs.is_empty() {
      return Ok(rows);
    }
    let allowed = self
      .filter_accessible_doc_ids_in_tx(tx, workspace_id, user_id, &unique_docs, require_update)
      .await?;
    Ok(
      rows
        .into_iter()
        .filter(|r| match r.get::<Option<String>, _>("doc_id") {
          None => true,
          Some(ref d) if d.is_empty() => true,
          Some(ref d) => allowed.contains(d),
        })
        .collect(),
    )
  }

  async fn query_filtered_history_rows(
    &self,
    tx: &mut Transaction<'_, Postgres>,
    input: &ListCopilotHistoriesSpiInput,
  ) -> Result<Vec<sqlx::postgres::PgRow>, DomainError> {
    let (doc_mode, explicit_doc) = doc_filter_parts(&input.doc_id);
    let action_override = explicit_doc.map(|_| "Doc.Read");
    let scope_mode = self
      .validate_workspace_collection_in_tx(tx, &input.user_id, &input.workspace_id, explicit_doc, action_override)
      .await?;
    let order_sql = match input.session_order.unwrap_or(CopilotHistoryOrder::Desc) {
      CopilotHistoryOrder::Asc => "ORDER BY updated_at ASC, id ASC",
      CopilotHistoryOrder::Desc => "ORDER BY updated_at DESC, id DESC",
    };
    let sql = format!(
      r#"SELECT id, workspace_id, doc_id, parent_session_id, prompt_name, prompt_action, pinned, title, created_at, updated_at
         FROM ai_sessions_metadata
         WHERE user_id = $1 AND workspace_id = $2 AND deleted_at IS NULL
           AND ($3::text IS NULL OR id = $3)
           AND ($4 = 0 OR ($4 = 1 AND doc_id IS NULL) OR ($4 = 2 AND doc_id = $5))
           AND ($6::bool IS NULL OR pinned = $6)
           AND ($7::bool IS NULL
                OR ($7 = true AND prompt_action IS NOT NULL AND prompt_action <> '')
                OR ($7 = false AND (prompt_action IS NULL OR prompt_action = '')))
           AND ($8::bool IS NULL
                OR ($8 = true AND parent_session_id IS NOT NULL)
                OR ($8 = false AND parent_session_id IS NULL))
         {order_sql}"#
    );
    let rows = sqlx::query(&sql)
      .bind(&input.user_id)
      .bind(&input.workspace_id)
      .bind(input.session_id.as_deref())
      .bind(doc_mode)
      .bind(explicit_doc)
      .bind(input.pinned)
      .bind(input.action)
      .bind(input.fork)
      .fetch_all(&mut **tx)
      .await
      .map_err(|err| DomainError::Internal(format!("list histories: {err}")))?;
    self
      .filter_rows_by_doc_access(
        tx,
        scope_mode,
        &input.workspace_id,
        &input.user_id,
        input.doc_id.is_none(),
        false,
        rows,
      )
      .await
  }

  async fn fetch_history_hydration_data(
    tx: &mut Transaction<'_, Postgres>,
    rows: &[sqlx::postgres::PgRow],
    with_messages: bool,
    msg_order: CopilotHistoryOrder,
  ) -> Result<
    (
      HashMap<String, Vec<CopilotChatMessageRecord>>,
      HashMap<String, Option<serde_json::Value>>,
    ),
    DomainError,
  > {
    if rows.is_empty() || !with_messages {
      return Ok((HashMap::new(), HashMap::new()));
    }
    let sids: Vec<String> = rows.iter().map(|r| r.get::<String, _>("id")).collect();
    load_sessions_messages_batch(tx, &sids, msg_order).await
  }

  fn hydrate_histories_in_memory(
    &self,
    rows: Vec<sqlx::postgres::PgRow>,
    mut msg_map: HashMap<String, Vec<CopilotChatMessageRecord>>,
    first_params: HashMap<String, Option<serde_json::Value>>,
    with_messages: bool,
    with_prompt: bool,
    msg_order: CopilotHistoryOrder,
  ) -> Vec<CopilotHistoryRecord> {
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
      let sid: String = row.get("id");
      let mut msgs = msg_map.remove(&sid).unwrap_or_default();
      if with_messages && with_prompt {
        let pname: String = row.get("prompt_name");
        let created_at: DateTime<Utc> = row.get("created_at");
        let params_map = first_params
          .get(&sid)
          .and_then(|opt| opt.as_ref())
          .and_then(serde_json::Value::as_object)
          .cloned()
          .unwrap_or_default();
        let mut preloaded = self.render_history_preload(&pname, &params_map, created_at);
        if !preloaded.is_empty() {
          if matches!(msg_order, CopilotHistoryOrder::Desc) {
            preloaded.reverse();
            msgs.extend(preloaded);
          } else {
            preloaded.extend(msgs);
            msgs = preloaded;
          }
        }
      }
      out.push(history_from_row(&row, msgs));
    }
    out
  }

  pub(super) async fn list_histories_v2(
    &self,
    input: ListCopilotHistoriesSpiInput,
  ) -> Result<Vec<CopilotHistoryRecord>, DomainError> {
    let mut tiered = self
      .db()?
      .begin_tiered(WorkloadTier::InteractiveRead)
      .await
      .map_err(|err| DomainError::Internal(format!("begin list histories: {err}")))?;
    let rows = self.query_filtered_history_rows(tiered.tx_mut(), &input).await?;
    let limit = input.limit.unwrap_or(100).clamp(1, 200) as usize;
    let skip = input.skip.unwrap_or(0).max(0) as usize;
    let page_rows: Vec<sqlx::postgres::PgRow> = rows.into_iter().skip(skip).take(limit).collect();
    // `Copilot.histories` always loads & projects messages regardless of `options.withMessages`.
    let with_prompt = input.with_prompt == Some(true);
    let msg_order = input.message_order.unwrap_or(CopilotHistoryOrder::Asc);
    let (msg_map, first_params) =
      Self::fetch_history_hydration_data(tiered.tx_mut(), &page_rows, true, msg_order).await?;
    let _ = tiered.rollback().await;
    Ok(self.hydrate_histories_in_memory(page_rows, msg_map, first_params, true, with_prompt, msg_order))
  }

  pub(super) async fn list_chats_paginated_v2(
    &self,
    input: ListCopilotChatsSpiInput,
  ) -> Result<PaginatedCopilotHistoriesRecord, DomainError> {
    let cursor_ts = match input.after_cursor.as_deref() {
      Some(raw) => Some(
        DateTime::parse_from_rfc3339(raw)
          .map(|dt| dt.with_timezone(&Utc))
          .map_err(|_| DomainError::Validation("bad_request:Invalid pagination cursor".to_owned()))?,
      ),
      None => None,
    };

    let mut tiered = self
      .db()?
      .begin_tiered(WorkloadTier::InteractiveRead)
      .await
      .map_err(|err| DomainError::Internal(format!("begin list chats paginated: {err}")))?;
    let all_rows = self.query_filtered_history_rows(tiered.tx_mut(), &input.query).await?;
    let total_count = all_rows.len() as i64;

    let order = input.query.session_order.unwrap_or(CopilotHistoryOrder::Desc);
    let after_rows: Vec<sqlx::postgres::PgRow> = if let Some(ts) = cursor_ts {
      let cursor_ms = ts.timestamp_millis();
      all_rows
        .into_iter()
        .filter(|row| {
          let updated_ms = row.get::<DateTime<Utc>, _>("updated_at").timestamp_millis();
          match order {
            CopilotHistoryOrder::Desc => updated_ms < cursor_ms,
            CopilotHistoryOrder::Asc => updated_ms > cursor_ms,
          }
        })
        .collect()
    } else {
      all_rows
    };

    let offset = input.offset.max(0) as usize;
    let first = input.first.clamp(1, 200) as usize;
    let has_next_page = offset.saturating_add(first) < after_rows.len();
    let has_previous_page = input.offset > 0 || cursor_ts.is_some();

    let with_messages = input.query.with_messages == Some(true);
    let with_prompt = input.query.with_prompt == Some(true);
    let msg_order = input.query.message_order.unwrap_or(CopilotHistoryOrder::Asc);
    let page_rows: Vec<sqlx::postgres::PgRow> = after_rows.into_iter().skip(offset).take(first).collect();
    let (msg_map, first_params) =
      Self::fetch_history_hydration_data(tiered.tx_mut(), &page_rows, with_messages, msg_order).await?;
    let _ = tiered.rollback().await;
    let items =
      self.hydrate_histories_in_memory(page_rows, msg_map, first_params, with_messages, with_prompt, msg_order);

    Ok(PaginatedCopilotHistoriesRecord {
      items,
      total_count,
      has_next_page,
      has_previous_page,
    })
  }
}

impl CopilotRuntime {
  pub fn render_history_preload(
    &self,
    name: &str,
    params: &serde_json::Map<String, serde_json::Value>,
    created_at: DateTime<Utc>,
  ) -> Vec<CopilotChatMessageRecord> {
    let entries: Vec<_> = super::prompt_catalog::render_builtin_prompt_at(name, params, created_at)
      .unwrap_or_default()
      .into_iter()
      .filter(|(role, _)| role != "system")
      .map(|(role, content)| (role, content, None, None))
      .collect();
    project_prompt_preload(created_at, &entries)
  }
}
