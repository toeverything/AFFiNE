use std::collections::BTreeSet;

use y_octo::{Any, SessionReadValue, SessionValue, TypeTarget};

use super::WorkspaceRootDoc;
use crate::error::{StoreError, StoreResult};

impl WorkspaceRootDoc {
    /// Set the `tags` of `page_id` in `meta.pages` to the set `tags`. Edits the existing
    /// `Y.Array` in place: it removes the tags that are not in `tags` and appends the missing
    /// ones, so a concurrent edit of another tag merges. Only a page without a `tags` array
    /// gets a new one. Returns `Ok(None)` when the set is unchanged.
    pub fn set_page_tags(
        &mut self,
        page_id: &str,
        tags: &[String],
    ) -> StoreResult<Option<Vec<u8>>> {
        let Some(target) = self.find_page_map_target(page_id)? else {
            return Err(StoreError::DocNotFound(page_id.to_string()));
        };
        let prev_rev = self.revision();
        let update = self.write_page_tags(&target, tags)?;
        // Read the merged array back so the cached tags keep the order of `list_pages`. If the
        // read fails, the cache stays behind and the next list scans `meta.pages` again.
        if update.is_some()
            && let Ok(Some(value)) = self.root.get_map_value(&target, "tags")
            && let Ok(tags) = self.read_page_tags(value)
        {
            self.sync_page_edit(prev_rev, page_id, |page| page.tags = tags);
        }
        Ok(update)
    }

    fn write_page_tags(
        &mut self,
        target: &TypeTarget,
        tags: &[String],
    ) -> StoreResult<Option<Vec<u8>>> {
        let wanted: BTreeSet<&str> = tags.iter().map(String::as_str).collect();
        let current = self
            .root
            .get_map_value(target, "tags")
            .map_err(|err| StoreError::YOcto(err.to_string()))?;
        let Some(SessionReadValue::Array(array_id)) = current else {
            let mut seen = BTreeSet::new();
            let tags = tags
                .iter()
                .filter(|tag| seen.insert(tag.as_str()))
                .map(|tag| SessionValue::Any(Any::String(tag.clone())))
                .collect();
            return self.with_tx(|root| {
                root.map_set(target, "tags".to_string(), SessionValue::Array(tags))
                    .map(drop)
                    .map_err(|err| StoreError::YOcto(err.to_string()))
            });
        };
        let array = TypeTarget::Identity(array_id);
        let items = self
            .root
            .read_array(&array)
            .map_err(|err| StoreError::YOcto(err.to_string()))?;
        let mut kept = BTreeSet::new();
        let mut removed = Vec::new();
        for (index, item) in items.iter().enumerate() {
            match item {
                SessionReadValue::Any(Any::String(tag))
                    if wanted.contains(tag.as_str()) && kept.insert(tag.as_str()) => {}
                _ => removed.push(index as u64),
            }
        }
        let mut seen = kept.clone();
        let added: Vec<SessionValue> = tags
            .iter()
            .filter(|tag| seen.insert(tag.as_str()))
            .map(|tag| SessionValue::Any(Any::String(tag.clone())))
            .collect();
        if removed.is_empty() && added.is_empty() {
            return Ok(None);
        }
        self.with_tx(|root| {
            for index in removed.into_iter().rev() {
                root.array_remove(&array, index, 1)
                    .map_err(|err| StoreError::YOcto(err.to_string()))?;
            }
            if !added.is_empty() {
                root.array_push(&array, added)
                    .map_err(|err| StoreError::YOcto(err.to_string()))?;
            }
            Ok(())
        })
    }

    pub(super) fn read_page_tags(&self, value: SessionReadValue) -> StoreResult<Vec<String>> {
        let SessionReadValue::Array(id) = value else {
            return Ok(Vec::new());
        };
        let mut tags = Vec::new();
        for value in self
            .root
            .read_array(&TypeTarget::Identity(id))
            .map_err(|err| StoreError::YOcto(err.to_string()))?
        {
            if let SessionReadValue::Any(Any::String(tag)) = value
                && !tags.contains(&tag)
            {
                tags.push(tag);
            }
        }
        Ok(tags)
    }
}
