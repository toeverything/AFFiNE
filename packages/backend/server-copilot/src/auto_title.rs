//! Automatic Copilot session title generation using the active upstream LLM
//! with fallback to sanitized first-line extraction, plus periodic backfill for
//! untitled completed sessions.

use std::collections::BTreeMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde_json::json;
use server_db::WorkloadTier;
use sqlx::Row;
use tracing::warn;

use super::{
  CopilotRuntime, StreamCapability, StreamRouteRequest, StreamTarget, collect_action_text, resolve_stream_target,
};
use server_types::DomainError;

const MAX_AUTO_TITLE_CHARS: usize = 80;
const AUTO_TITLE_TIMEOUT: Duration = Duration::from_secs(15);
const BACKFILL_COOLDOWN_TTL: Duration = Duration::from_secs(1800);
const MAX_COOLDOWN_ENTRIES: usize = 4_096;

static BACKFILL_COOLDOWN: OnceLock<Mutex<BTreeMap<String, Instant>>> = OnceLock::new();

fn cooldown_map() -> &'static Mutex<BTreeMap<String, Instant>> {
  BACKFILL_COOLDOWN.get_or_init(|| Mutex::new(BTreeMap::new()))
}

async fn is_session_in_cooldown(redis_conn: &mut Option<redis::aio::MultiplexedConnection>, session_id: &str) -> bool {
  let now = Instant::now();
  if let Ok(mut map) = cooldown_map().lock()
    && let Some(&until) = map.get(session_id)
  {
    if until > now {
      return true;
    }
    map.remove(session_id);
  }
  if let Some(conn) = redis_conn.as_mut() {
    let key = format!("copilot:title-cooldown:{session_id}");
    if let Ok(exists) = redis::cmd("EXISTS").arg(&key).query_async::<i64>(conn).await
      && exists > 0
    {
      return true;
    }
  }
  false
}

async fn record_session_cooldown(redis_conn: &mut Option<redis::aio::MultiplexedConnection>, session_id: &str) {
  let now = Instant::now();
  if let Ok(mut map) = cooldown_map().lock() {
    if map.len() >= MAX_COOLDOWN_ENTRIES {
      map.retain(|_, until| *until > now);
      if map.len() >= MAX_COOLDOWN_ENTRIES
        && let Some(earliest_key) = map.iter().min_by_key(|(_, until)| **until).map(|(k, _)| k.clone())
      {
        map.remove(&earliest_key);
      }
    }
    map.insert(session_id.to_owned(), now + BACKFILL_COOLDOWN_TTL);
  }
  if let Some(conn) = redis_conn.as_mut() {
    let key = format!("copilot:title-cooldown:{session_id}");
    let _: Result<String, _> = redis::cmd("SET")
      .arg(&key)
      .arg("1")
      .arg("EX")
      .arg(BACKFILL_COOLDOWN_TTL.as_secs())
      .query_async(conn)
      .await;
  }
}

/// Generates a concise session title when `title IS NULL`.
/// Uses the active upstream model and leaves `title` NULL on upstream failure
/// or empty output so periodic backfill can retry. Never overwrites an existing
/// manual title.
pub async fn maybe_generate_auto_title(
  runtime: &CopilotRuntime,
  session_id: &str,
  user_content: &str,
  assistant_content: &str,
  target: &StreamTarget,
) {
  let Ok(db) = runtime.db() else {
    return;
  };
  let lock_key = format!("MutexLock:copilot:auto-title:{session_id}");
  let Ok(lock) = runtime.locks().acquire(runtime.redis(), lock_key).await else {
    return;
  };
  let Ok(mut tx) = db.begin_tiered(WorkloadTier::InteractiveRead).await else {
    lock.release().await;
    return;
  };
  let existing: Option<(Option<String>, Option<String>, String, String)> = sqlx::query_as(
    "SELECT title, prompt_action, workspace_id, user_id FROM ai_sessions_metadata WHERE id = $1 AND deleted_at IS NULL",
  )
  .bind(session_id)
  .fetch_optional(&mut **tx.tx_mut())
  .await
  .ok()
  .flatten();
  let _ = tx.rollback().await;
  let Some((None, prompt_action, workspace_id, user_id)) = existing else {
    lock.release().await;
    return;
  };
  if prompt_action.as_deref().is_some_and(|a| !a.is_empty()) {
    lock.release().await;
    return;
  }

  let default_target =
    super::resolve_stream_target(runtime, &workspace_id, &user_id, super::StreamRouteRequest::default())
      .await
      .ok();
  let title_target = default_target.as_ref().unwrap_or(target);
  let Some(candidate) = request_llm_session_title(runtime, title_target, user_content, assistant_content)
    .await
    .filter(|t| !t.is_empty())
  else {
    lock.release().await;
    return;
  };

  let Ok(mut write_tx) = db.begin_tiered(WorkloadTier::InteractiveWrite).await else {
    lock.release().await;
    return;
  };
  if let Err(err) =
    sqlx::query("UPDATE ai_sessions_metadata SET title = $2 WHERE id = $1 AND title IS NULL AND deleted_at IS NULL")
      .bind(session_id)
      .bind(&candidate)
      .execute(&mut **write_tx.tx_mut())
      .await
  {
    warn!(session_id = %session_id, error = %err, "failed to persist auto-generated session title");
    let _ = write_tx.rollback().await;
    lock.release().await;
    return;
  }
  let _ = write_tx.commit().await;
  lock.release().await;
}

async fn request_llm_session_title(
  runtime: &CopilotRuntime,
  target: &StreamTarget,
  user_content: &str,
  assistant_content: &str,
) -> Option<String> {
  let user_excerpt: String = user_content.chars().take(600).collect();
  let assistant_excerpt: String = assistant_content.chars().take(600).collect();
  let messages = vec![
    json!({
      "role": "system",
      "content": "Generate a concise chat title (at most 10 words, plain text, no quotes or markdown) in the same language as the conversation."
    }),
    json!({
      "role": "user",
      "content": format!("User: {user_excerpt}\nAssistant: {assistant_excerpt}")
    }),
  ];
  let (raw, _) = tokio::time::timeout(
    AUTO_TITLE_TIMEOUT,
    collect_action_text(runtime, target, &messages, None),
  )
  .await
  .ok()?
  .ok()?;
  let sanitized = sanitize_title(&raw);
  (!sanitized.is_empty()).then_some(sanitized)
}

fn sanitize_title(raw: &str) -> String {
  let without_nul = raw.replace('\0', "");
  let first_line = without_nul
    .lines()
    .map(str::trim)
    .find(|line| !line.is_empty())
    .unwrap_or_default();
  let cleaned: String = first_line
    .trim_matches(['"', '\'', '`'])
    .trim_start_matches(['#', '>', '-', '*', ' '])
    .split_whitespace()
    .collect::<Vec<_>>()
    .join(" ");
  cleaned.chars().take(MAX_AUTO_TITLE_CHARS).collect()
}

/// Scans completed untitled sessions (`title IS NULL`) from the last 24 hours
/// that have both user and assistant messages, newest first.
pub async fn backfill_untitled_sessions_once(runtime: &CopilotRuntime, limit: i64) -> Result<u64, DomainError> {
  let db = runtime.db()?;
  let clamped = limit.clamp(1, 50);
  let fetch_limit = (clamped * 5).min(200);
  let mut tx = db
    .begin_tiered(WorkloadTier::LongQuery)
    .await
    .map_err(|e| DomainError::Internal(format!("begin backfill untitled sessions: {e}")))?;
  let rows = sqlx::query(
    r#"SELECT s.id, s.workspace_id, s.user_id,
              COALESCE((SELECT m.content FROM ai_sessions_messages m
                        WHERE m.session_id = s.id AND m.role = 'user'::"AiPromptRole"
                        ORDER BY m.created_at ASC LIMIT 1), '') AS user_content,
              (SELECT m.content FROM ai_sessions_messages m
               WHERE m.session_id = s.id AND m.role = 'assistant'::"AiPromptRole"
               ORDER BY m.created_at ASC LIMIT 1) AS assistant_content
       FROM ai_sessions_metadata s
       WHERE s.title IS NULL
         AND s.deleted_at IS NULL
         AND COALESCE(s.prompt_action, '') = ''
         AND s.updated_at >= now() - interval '24 hours'
         AND EXISTS (
           SELECT 1 FROM ai_sessions_messages m
           WHERE m.session_id = s.id AND m.role = 'user'::"AiPromptRole"
         )
         AND EXISTS (
           SELECT 1 FROM ai_sessions_messages m
           WHERE m.session_id = s.id AND m.role = 'assistant'::"AiPromptRole"
         )
       ORDER BY s.updated_at DESC
       LIMIT $1"#,
  )
  .bind(fetch_limit)
  .fetch_all(&mut **tx.tx_mut())
  .await
  .map_err(|e| DomainError::Internal(format!("query untitled sessions: {e}")))?;
  let _ = tx.rollback().await;

  let mut redis_conn = if let Some(client) = runtime.redis() {
    client.get_multiplexed_async_connection().await.ok()
  } else {
    None
  };
  let mut updated = 0u64;
  let mut attempted = 0i64;
  for row in rows {
    if attempted >= clamped {
      break;
    }
    let session_id: String = row.get("id");
    if is_session_in_cooldown(&mut redis_conn, &session_id).await {
      continue;
    }
    attempted += 1;
    let workspace_id: String = row.get("workspace_id");
    let user_id: String = row.get("user_id");
    let user_content: String = row.get("user_content");
    let assistant_content: String = row.get::<Option<String>, _>("assistant_content").unwrap_or_default();
    let llm_title = match resolve_stream_target(
      runtime,
      &workspace_id,
      &user_id,
      StreamRouteRequest {
        capability: Some(StreamCapability::TextChat),
        ..StreamRouteRequest::default()
      },
    )
    .await
    {
      Ok(target) => request_llm_session_title(runtime, &target, &user_content, &assistant_content).await,
      Err(_) => None,
    };
    let Some(candidate) = llm_title.filter(|t| !t.is_empty()) else {
      record_session_cooldown(&mut redis_conn, &session_id).await;
      continue;
    };
    let mut write_tx = db
      .begin_tiered(WorkloadTier::InteractiveWrite)
      .await
      .map_err(|e| DomainError::Internal(format!("begin persist backfilled title: {e}")))?;
    let res =
      sqlx::query("UPDATE ai_sessions_metadata SET title = $2 WHERE id = $1 AND title IS NULL AND deleted_at IS NULL")
        .bind(&session_id)
        .bind(&candidate)
        .execute(&mut **write_tx.tx_mut())
        .await
        .map_err(|e| DomainError::Internal(format!("persist backfilled title: {e}")))?;
    write_tx
      .commit()
      .await
      .map_err(|e| DomainError::Internal(format!("commit backfilled title: {e}")))?;
    updated += res.rows_affected();
  }
  Ok(updated)
}
