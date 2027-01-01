//! Template `db$docProperties` copying and connected-session authoritative mirroring.

use affine_store::workspace_db::{WorkspaceDb, WorkspaceDbTableName};
use serde_json::Value as JsonValue;

use super::{DesktopDocStore, DocMode, PageWidth, encode_property_mirror_update};

pub(super) const DOC_PROPERTIES: WorkspaceDbTableName = WorkspaceDbTableName::DocProperties;

/// Collect transferable `db$docProperties` fields from `template_id`, stripping `id`,
/// `isTemplate`, `journal`, and `$$DELETED` (matching `0.27.5` `docs.ts:390-396`).
pub(super) fn copied_template_properties(
    db: &WorkspaceDb,
    template_id: &str,
) -> (
    serde_json::Map<String, JsonValue>,
    Option<PageWidth>,
    Option<DocMode>,
) {
    let mut copied = serde_json::Map::new();
    let Some(JsonValue::Object(raw)) = db
        .db_table(DOC_PROPERTIES)
        .and_then(|table| table.get_raw_row(template_id))
    else {
        return (copied, None, None);
    };
    for (key, value) in raw {
        if matches!(key.as_str(), "id" | "isTemplate" | "journal" | "$$DELETED") {
            continue;
        }
        copied.insert(key, value);
    }
    let page_width = copied
        .get("pageWidth")
        .and_then(JsonValue::as_str)
        .and_then(|wire| PageWidth::from_wire(Some(wire)));
    let primary_mode = copied
        .get("primaryMode")
        .and_then(JsonValue::as_str)
        .map(|wire| DocMode::from_wire(Some(wire)));
    (copied, page_width, primary_mode)
}

fn merge_copied_properties(
    target: &mut serde_json::Map<String, JsonValue>,
    copied_props: &serde_json::Map<String, JsonValue>,
) -> bool {
    let mut changed = false;
    for (key, value) in copied_props {
        if key == "journal" && target.contains_key("journal") {
            continue;
        }
        if target.get(key) != Some(value) {
            target.insert(key.clone(), value.clone());
            changed = true;
        }
    }
    changed
}

impl DesktopDocStore {
    /// Copy transferable `db$docProperties` from `template_id` onto `target_id` (matching
    /// `0.27.5` `docs.ts:390-396`), preserving any already-set `journal` field on `target_id`,
    /// never inheriting `id`, `isTemplate`, `journal`, or `$$DELETED`, and syncing copied
    /// `pageWidth` / `primaryMode` fields to `entry.meta`.
    pub(crate) fn apply_copied_template_properties(
        &mut self,
        template_id: &str,
        target_id: &str,
        now_ms: i64,
    ) -> bool {
        if self.is_readonly_sqlite() {
            return false;
        }
        let local_sv = self
            .directory
            .db()
            .db_table(DOC_PROPERTIES)
            .and_then(|table| table.encode_state_vector_v1().ok());
        let synced = self.with_session(now_ms, |ws_session| {
            let (row_changed, copied_page_width, copied_primary_mode, diff, pending, mirror) = {
                let mut dir = ws_session.directory().lock_directory();
                let (copied_props, copied_page_width, copied_primary_mode) =
                    copied_template_properties(dir.db(), template_id);
                if copied_props.is_empty() {
                    return Ok((false, None, None, None));
                }
                let mut merged = dir
                    .db()
                    .db_table(DOC_PROPERTIES)
                    .and_then(|table| table.get_raw_row(target_id))
                    .and_then(|v| v.as_object().cloned())
                    .unwrap_or_default();
                let (row_changed, diff, pending) =
                    if merge_copied_properties(&mut merged, &copied_props) {
                        merged.insert("id".to_owned(), JsonValue::String(target_id.to_owned()));
                        let diff = dir
                            .db_mut()
                            .upsert_db_row(DOC_PROPERTIES, &JsonValue::Object(merged))?;
                        let pending = dir.db_mut().drain_pending_updates();
                        (true, diff, pending)
                    } else {
                        (false, Vec::new(), Vec::new())
                    };
                let mirror = dir
                    .db()
                    .db_table(DOC_PROPERTIES)
                    .and_then(|table| encode_property_mirror_update(table, local_sv.as_deref()));
                (
                    row_changed,
                    copied_page_width,
                    copied_primary_mode,
                    diff,
                    pending,
                    mirror,
                )
            };
            if !diff.is_empty() && diff != [0, 0] {
                let table_doc_id = DOC_PROPERTIES.local_doc_id();
                let _ = ws_session.queue_doc_update(&table_doc_id, diff, now_ms);
            }
            if !pending.is_empty() {
                ws_session.enqueue_pending_persist_updates(pending);
            }
            Ok((row_changed, copied_page_width, copied_primary_mode, mirror))
        });
        let (row_changed, copied_page_width, copied_primary_mode, persisted) = match synced {
            Some(Ok((changed, page_width, primary_mode, Some(bytes)))) => {
                let _ = self
                    .directory
                    .db_mut()
                    .load_db_table(DOC_PROPERTIES, &bytes);
                (changed, page_width, primary_mode, true)
            }
            Some(Ok((changed, page_width, primary_mode, None))) => {
                (changed, page_width, primary_mode, true)
            }
            Some(Err(_)) => (false, None, None, false),
            None => {
                let (copied_props, copied_page_width, copied_primary_mode) =
                    copied_template_properties(self.directory.db(), template_id);
                if copied_props.is_empty() {
                    return false;
                }
                let mut row = self
                    .directory
                    .db()
                    .db_table(DOC_PROPERTIES)
                    .and_then(|table| table.get_raw_row(target_id))
                    .and_then(|v| v.as_object().cloned())
                    .unwrap_or_default();
                if merge_copied_properties(&mut row, &copied_props) {
                    row.insert("id".to_owned(), JsonValue::String(target_id.to_owned()));
                    let ok = self
                        .directory
                        .db_mut()
                        .upsert_db_row(DOC_PROPERTIES, &JsonValue::Object(row))
                        .is_ok();
                    (true, copied_page_width, copied_primary_mode, ok)
                } else {
                    (false, copied_page_width, copied_primary_mode, true)
                }
            }
        };
        if !persisted {
            return false;
        }
        if let Some(entry) = self.docs.get_mut(target_id) {
            if let Some(width) = copied_page_width {
                entry.meta.page_width = Some(width);
            }
            if let Some(mode) = copied_primary_mode {
                entry.meta.default_mode = mode;
            }
        }
        row_changed
    }
}
