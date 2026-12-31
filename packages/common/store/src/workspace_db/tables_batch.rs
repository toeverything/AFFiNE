//! Single-transaction batch row upsert helpers for [`YjsTableDoc`].

use serde::Serialize;
use serde_json::Value as JsonValue;
use y_octo::Value;

use super::{
    table_serde::json_to_any,
    tables::{DELETED_FLAG_KEY, YjsTableDoc, y_octo_err},
};
use crate::error::{StoreError, StoreResult};

impl YjsTableDoc {
    /// Upsert multiple typed rows in a single CRDT transaction, removing `$$DELETED` if previously
    /// soft-deleted. Returns `Ok(Vec::new())` when `rows` is empty.
    pub fn upsert_rows<T: Serialize>(&mut self, rows: &[T]) -> StoreResult<Vec<u8>> {
        if rows.is_empty() {
            return Ok(Vec::new());
        }
        let mut prepared = Vec::with_capacity(rows.len());
        for row in rows {
            let JsonValue::Object(obj) = serde_json::to_value(row)? else {
                return Err(StoreError::InvalidProtocol(
                    "table row must serialize as a JSON object".into(),
                ));
            };
            let Some(key) = obj
                .get(self.key_field)
                .and_then(JsonValue::as_str)
                .map(str::to_owned)
            else {
                return Err(StoreError::InvalidProtocol(format!(
                    "missing string primary key field `{}`",
                    self.key_field
                )));
            };
            prepared.push((key, obj));
        }

        let mut created_maps = Vec::with_capacity(prepared.len());
        let delta = self.capture_local_mutation(|doc| {
            let mut maps = Vec::with_capacity(prepared.len());
            for (key, _) in &prepared {
                let map = doc.get_or_create_map(key).map_err(y_octo_err)?;
                maps.push((key.clone(), map));
            }
            doc.transact_mut(None, |tx| {
                for ((_, obj), (_, map)) in prepared.iter().zip(&maps) {
                    let mut mw = tx.map(map)?;
                    for (field, val) in obj {
                        mw.insert(field.clone(), Value::Any(json_to_any(val)))?;
                    }
                    mw.remove(DELETED_FLAG_KEY);
                }
                Ok(())
            })
            .map_err(y_octo_err)?;
            created_maps = maps;
            Ok(true)
        })?;
        let mut cache = self.write_cache();
        for (key, map) in created_maps {
            cache.insert(key, map);
        }
        delta.ok_or_else(|| {
            StoreError::YOcto("table upsert reported changes but emitted no CRDT update".into())
        })
    }
}
