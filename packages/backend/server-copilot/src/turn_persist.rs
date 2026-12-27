//! Assistant turn revert and millisecond-aligned replay persistence for
//! `ai_sessions_messages` (`TIMESTAMPTZ(3)` safe ordering).

use chrono::{DateTime, Utc};
use serde_json::Value;
use uuid::Uuid;

use super::CopilotRuntime;
use server_types::DomainError;

type ReplayBoundsRow = (DateTime<Utc>, DateTime<Utc>, Option<DateTime<Utc>>, Option<String>);

fn id_strictly_after(uid: &str) -> String {
  if let Ok(u_uuid) = Uuid::parse_str(uid) {
    let u_val = u_uuid.as_u128();
    if u_val < u128::MAX {
      let span = u128::MAX - u_val;
      let rand_u = Uuid::new_v4().as_u128();
      let cand = u_val + 1 + (rand_u % span);
      let s = Uuid::from_u128(cand).to_string();
      if s.as_str() > uid {
        return s;
      }
    }
  }
  if uid.len() < 36 {
    return format!("{uid}~");
  }
  Uuid::new_v4().to_string()
}

fn id_strictly_between(uid: &str, next_id: &str) -> String {
  if let (Ok(u_uuid), Ok(next_uuid)) = (Uuid::parse_str(uid), Uuid::parse_str(next_id)) {
    let u_val = u_uuid.as_u128();
    let next_val = next_uuid.as_u128();
    if u_val < next_val {
      let mid = (u_val >> 1) + (next_val >> 1) + (u_val & next_val & 1);
      if mid > u_val && mid < next_val {
        let s = Uuid::from_u128(mid).to_string();
        if s.as_str() > uid && s.as_str() < next_id {
          return s;
        }
      }
    }
  }
  Uuid::new_v4().to_string()
}

pub(super) fn compute_replay_slot(
  u_created: DateTime<Utc>,
  uid: &str,
  now: DateTime<Utc>,
  next: Option<(DateTime<Utc>, &str)>,
) -> (DateTime<Utc>, String) {
  let u_ms = u_created.timestamp_millis();
  let now_ms = now.timestamp_millis();
  let dt_of = |ms: i64| DateTime::from_timestamp_millis(ms).unwrap_or(now);

  match next {
    None => {
      let id = Uuid::new_v4().to_string();
      if now_ms > u_ms || (now_ms == u_ms && id.as_str() > uid) {
        (dt_of(now_ms), id)
      } else {
        (dt_of(u_ms.saturating_add(1)), id)
      }
    }
    Some((next_created, next_id)) => {
      let next_ms = next_created.timestamp_millis();
      if next_ms >= u_ms.saturating_add(2) {
        let target_ms = now_ms.clamp(u_ms + 1, next_ms - 1);
        (dt_of(target_ms), Uuid::new_v4().to_string())
      } else if next_ms == u_ms.saturating_add(1) {
        (dt_of(u_ms), id_strictly_after(uid))
      } else {
        (dt_of(u_ms), id_strictly_between(uid, next_id))
      }
    }
  }
}

impl CopilotRuntime {
  pub(super) async fn revert_latest_assistant_in_tx(
    &self,
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    session_id: &str,
  ) -> Result<(), DomainError> {
    sqlx::query(
      r#"DELETE FROM ai_sessions_messages m
         USING (
           SELECT created_at, id FROM ai_sessions_messages
           WHERE session_id = $1 AND role = 'user'::"AiPromptRole"
           ORDER BY created_at DESC, id DESC
           LIMIT 1
         ) u
         WHERE m.session_id = $1
           AND m.role = 'assistant'::"AiPromptRole"
           AND (m.created_at, m.id) > (u.created_at, u.id)"#,
    )
    .bind(session_id)
    .execute(&mut **tx)
    .await
    .map_err(|err| DomainError::Internal(format!("delete latest assistant message: {err}")))?;
    Ok(())
  }

  pub(super) async fn revert_turn_assistant_in_tx(
    &self,
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    session_id: &str,
    user_message_id: &str,
  ) -> Result<(), DomainError> {
    sqlx::query(
      r#"DELETE FROM ai_sessions_messages m
         USING (
           SELECT u.created_at AS u_created_at, u.id AS u_id,
                  next_u.created_at AS next_created_at, next_u.id AS next_id
           FROM ai_sessions_messages u
           LEFT JOIN LATERAL (
             SELECT created_at, id FROM ai_sessions_messages
             WHERE session_id = $1
               AND role = 'user'::"AiPromptRole"
               AND (created_at, id) > (u.created_at, u.id)
             ORDER BY created_at ASC, id ASC
             LIMIT 1
           ) next_u ON true
           WHERE u.session_id = $1 AND u.id = $2
         ) bounds
         WHERE m.session_id = $1
           AND m.role = 'assistant'::"AiPromptRole"
           AND (m.created_at, m.id) > (bounds.u_created_at, bounds.u_id)
           AND (bounds.next_id IS NULL OR (m.created_at, m.id) < (bounds.next_created_at, bounds.next_id))"#,
    )
    .bind(session_id)
    .bind(user_message_id)
    .execute(&mut **tx)
    .await
    .map_err(|err| DomainError::Internal(format!("delete turn assistant message: {err}")))?;
    Ok(())
  }

  pub(super) async fn persist_assistant_turn(
    &self,
    session_id: &str,
    content: &str,
    attachments: Option<Value>,
    stream_objects: Option<Value>,
    params: Option<Value>,
  ) -> Result<super::CopilotMessage, DomainError> {
    self
      .persist_assistant_turn_for_user(session_id, None, content, attachments, stream_objects, params, false)
      .await
  }

  #[allow(clippy::too_many_arguments)]
  pub(super) async fn persist_assistant_turn_for_user(
    &self,
    session_id: &str,
    user_message_id: Option<&str>,
    content: &str,
    attachments: Option<Value>,
    stream_objects: Option<Value>,
    params: Option<Value>,
    replace_for_turn: bool,
  ) -> Result<super::CopilotMessage, DomainError> {
    let mut tiered = self
      .db()?
      .begin_tiered(server_db::WorkloadTier::InteractiveWrite)
      .await
      .map_err(|err| DomainError::Internal(format!("begin persist assistant turn: {err}")))?;
    if replace_for_turn {
      if let Some(uid) = user_message_id {
        self
          .revert_turn_assistant_in_tx(tiered.tx_mut(), session_id, uid)
          .await?;
      } else {
        self.revert_latest_assistant_in_tx(tiered.tx_mut(), session_id).await?;
      }
    }
    let (msg_created_at, now, id): (DateTime<Utc>, DateTime<Utc>, String) = if let Some(uid) = user_message_id {
      if let Some((u_created, now_ts, next_created, next_id)) = sqlx::query_as::<_, ReplayBoundsRow>(
        r#"SELECT u.created_at, clock_timestamp(), next_u.created_at, next_u.id
           FROM ai_sessions_messages u
           LEFT JOIN LATERAL (
             SELECT created_at, id FROM ai_sessions_messages
             WHERE session_id = $1
               AND role = 'user'::"AiPromptRole"
               AND (created_at, id) > (u.created_at, u.id)
             ORDER BY created_at ASC, id ASC
             LIMIT 1
           ) next_u ON true
           WHERE u.session_id = $1 AND u.id = $2"#,
      )
      .bind(session_id)
      .bind(uid)
      .fetch_optional(&mut **tiered.tx_mut())
      .await
      .map_err(|err| DomainError::Internal(format!("read clock for assistant turn: {err}")))?
      {
        let next = next_created.zip(next_id.as_deref());
        let (slot_ts, slot_id) = compute_replay_slot(u_created, uid, now_ts, next);
        (slot_ts, now_ts, slot_id)
      } else {
        let now: DateTime<Utc> = sqlx::query_scalar("SELECT clock_timestamp()")
          .fetch_one(&mut **tiered.tx_mut())
          .await
          .map_err(|err| DomainError::Internal(format!("read clock for assistant turn: {err}")))?;
        (now, now, Uuid::new_v4().to_string())
      }
    } else {
      let now: DateTime<Utc> = sqlx::query_scalar("SELECT clock_timestamp()")
        .fetch_one(&mut **tiered.tx_mut())
        .await
        .map_err(|err| DomainError::Internal(format!("read clock for assistant turn: {err}")))?;
      (now, now, Uuid::new_v4().to_string())
    };
    let row = sqlx::query(
      r#"INSERT INTO ai_sessions_messages
           (id, session_id, role, content, attachments, "streamObjects", params, created_at, updated_at)
         VALUES ($1, $2, 'assistant'::"AiPromptRole", $3, $4, $5, $6, $7, $8)
         RETURNING id, session_id, role::text AS role, content, attachments, params, created_at, updated_at"#,
    )
    .bind(&id)
    .bind(session_id)
    .bind(content.replace('\0', ""))
    .bind(attachments)
    .bind(stream_objects)
    .bind(params)
    .bind(msg_created_at)
    .bind(now)
    .fetch_one(&mut **tiered.tx_mut())
    .await
    .map_err(|err| DomainError::Internal(format!("insert assistant turn: {err}")))?;
    sqlx::query("UPDATE ai_sessions_metadata SET updated_at = $2 WHERE id = $1")
      .bind(session_id)
      .bind(now)
      .execute(&mut **tiered.tx_mut())
      .await
      .map_err(|err| DomainError::Internal(format!("touch session updated_at: {err}")))?;
    tiered
      .commit()
      .await
      .map_err(|err| DomainError::Internal(format!("commit assistant turn: {err}")))?;
    super::message_from_row(&row)
  }
}
