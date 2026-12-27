//! Zero-JNA / zero-UniFFI Android native-island narrow state machines:
//! `ShareIntent`: Incoming `ACTION_SEND` / `ACTION_SEND_MULTIPLE` queue with scheme allowlists,
//! 64 MiB per-item & cumulative attachment caps, non-destructive `peek_pending`, and
//! commit-gated `mark_consumed` deduplication.

use std::collections::{BTreeSet, VecDeque};

use affine_store::share_ingest::MAX_SHARE_ATTACHMENT_BYTES;
use serde::{Deserialize, Serialize};

/// Supported Android `ACTION_SEND` payload kinds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AndroidShareKind {
    Url,
    Text,
    Image,
    Pdf,
}

/// One queued item received from Android `ACTION_SEND` / `ACTION_SEND_MULTIPLE`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AndroidShareItem {
    pub id: String,
    pub kind: AndroidShareKind,
    pub title: String,
    pub content: String,
    pub mime_type: String,
    #[serde(default, skip_serializing)]
    pub attachment_bytes: Vec<u8>,
}

/// Pure-Rust incoming share queue with scheme, size, and idempotent duplicate validation.
#[derive(Debug, Default)]
pub struct AndroidShareQueue {
    items: VecDeque<AndroidShareItem>,
    consumed_ids: BTreeSet<String>,
    live_delivered_ids: BTreeSet<String>,
}

impl AndroidShareQueue {
    pub fn enqueue(&mut self, item: AndroidShareItem) -> Result<(), &'static str> {
        self.enqueue_for_target(item, false)
    }

    pub fn enqueue_for_target(
        &mut self,
        item: AndroidShareItem,
        allow_upgrade_from_live_delivery: bool,
    ) -> Result<(), &'static str> {
        if item.id.trim().is_empty() {
            return Err("share id must be non-empty");
        }
        let trimmed = item.content.trim();
        if trimmed.is_empty() {
            return Err("share content must be non-empty");
        }
        match item.kind {
            AndroidShareKind::Url => {
                if !(trimmed.starts_with("https://") || trimmed.starts_with("http://")) {
                    return Err("share url must use http(s) scheme");
                }
            }
            AndroidShareKind::Image | AndroidShareKind::Pdf => {
                if !(trimmed.starts_with("content://")
                    || trimmed.starts_with("https://")
                    || trimmed.starts_with("http://"))
                {
                    return Err("share attachment uri must use content:// or http(s):// scheme");
                }
                if item.attachment_bytes.is_empty() {
                    return Err("share attachment must carry non-empty attachment bytes");
                }
                if item.attachment_bytes.len() > MAX_SHARE_ATTACHMENT_BYTES {
                    return Err("share attachment exceeds 64 MiB limit");
                }
                let queued_bytes: usize = self
                    .items
                    .iter()
                    .map(|existing| existing.attachment_bytes.len())
                    .sum();
                if queued_bytes
                    .checked_add(item.attachment_bytes.len())
                    .is_none_or(|sum| sum > MAX_SHARE_ATTACHMENT_BYTES)
                {
                    return Err("cumulative queued share attachments exceed 64 MiB limit");
                }
            }
            AndroidShareKind::Text => {}
        }
        let blocked_by_live =
            !allow_upgrade_from_live_delivery && self.live_delivered_ids.contains(&item.id);
        if self.consumed_ids.contains(&item.id)
            || blocked_by_live
            || self.items.iter().any(|existing| existing.id == item.id)
        {
            return Err("duplicate share id");
        }
        self.items.push_back(item);
        Ok(())
    }

    pub fn pending_count(&self) -> usize {
        self.items.len()
    }

    /// Non-destructively clones pending items so failed or blocked ingestion attempts
    /// never lose queued shares or mark `consumed_ids` prematurely.
    pub fn peek_pending(&self) -> Vec<AndroidShareItem> {
        self.items.iter().cloned().collect()
    }

    /// Commits a subset of pending share IDs as durably consumed after SQLite commit.
    pub fn mark_consumed(&mut self, ids: &[String]) {
        if ids.is_empty() {
            return;
        }
        let done: BTreeSet<&str> = ids.iter().map(String::as_str).collect();
        self.items.retain(|item| !done.contains(item.id.as_str()));
        for id in ids {
            self.live_delivered_ids.remove(id);
            self.consumed_ids.insert(id.clone());
        }
    }

    /// Marks share IDs delivered to the in-memory editor (without SQLite persistence yet).
    pub fn mark_live_delivered(&mut self, ids: &[String]) {
        if ids.is_empty() {
            return;
        }
        let done: BTreeSet<&str> = ids.iter().map(String::as_str).collect();
        self.items.retain(|item| !done.contains(item.id.as_str()));
        for id in ids {
            if !self.consumed_ids.contains(id) {
                self.live_delivered_ids.insert(id.clone());
            }
        }
    }

    /// Returns `true` when `id` has been durably committed or delivered in this session.
    pub fn is_consumed(&self, id: &str) -> bool {
        self.consumed_ids.contains(id) || self.live_delivered_ids.contains(id)
    }

    pub fn drain_all(&mut self) -> Vec<AndroidShareItem> {
        let drained: Vec<AndroidShareItem> = self.items.drain(..).collect();
        for item in &drained {
            self.consumed_ids.insert(item.id.clone());
        }
        drained
    }
}

/// Combined narrow-bridge state for Android native islands.
#[derive(Debug, Default)]
pub struct AndroidNativeIslandsState {
    pub share_queue: AndroidShareQueue,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn android_native_islands_share_intent_state_machine() {
        let mut islands = AndroidNativeIslandsState::default();
        assert!(
            islands
                .share_queue
                .enqueue(AndroidShareItem {
                    id: "bad-url".into(),
                    kind: AndroidShareKind::Url,
                    title: "".into(),
                    content: "file:///etc/passwd".into(),
                    mime_type: "text/plain".into(),
                    attachment_bytes: Vec::new(),
                })
                .is_err()
        );
        // Image with file:// scheme or empty bytes must fail closed.
        assert!(
            islands
                .share_queue
                .enqueue(AndroidShareItem {
                    id: "bad-img-file".into(),
                    kind: AndroidShareKind::Image,
                    title: "".into(),
                    content: "file:///sdcard/secret.png".into(),
                    mime_type: "image/png".into(),
                    attachment_bytes: vec![0x89, b'P', b'N', b'G'],
                })
                .is_err()
        );
        assert!(
            islands
                .share_queue
                .enqueue(AndroidShareItem {
                    id: "bad-img-empty".into(),
                    kind: AndroidShareKind::Image,
                    title: "".into(),
                    content: "content://media/external/images/media/1".into(),
                    mime_type: "image/png".into(),
                    attachment_bytes: Vec::new(),
                })
                .is_err()
        );
        islands
            .share_queue
            .enqueue(AndroidShareItem {
                id: "intent-1".into(),
                kind: AndroidShareKind::Url,
                title: "AFFiNE".into(),
                content: "https://affine.pro".into(),
                mime_type: "text/plain".into(),
                attachment_bytes: Vec::new(),
            })
            .expect("enqueue url");
        islands
            .share_queue
            .enqueue(AndroidShareItem {
                id: "intent-img-1".into(),
                kind: AndroidShareKind::Image,
                title: "Photo".into(),
                content: "content://media/external/images/media/1".into(),
                mime_type: "image/png".into(),
                attachment_bytes: vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a],
            })
            .expect("enqueue content:// image with bytes");
        assert_eq!(islands.share_queue.pending_count(), 2);
        let peeked = islands.share_queue.peek_pending();
        assert_eq!(peeked.len(), 2);
        assert_eq!(islands.share_queue.pending_count(), 2);
        islands.share_queue.mark_consumed(&["intent-1".into()]);
        assert_eq!(islands.share_queue.pending_count(), 1);
        // Re-enqueuing an already-consumed ID must fail idempotently.
        assert!(
            islands
                .share_queue
                .enqueue(AndroidShareItem {
                    id: "intent-1".into(),
                    kind: AndroidShareKind::Url,
                    title: "AFFiNE".into(),
                    content: "https://affine.pro".into(),
                    mime_type: "text/plain".into(),
                    attachment_bytes: Vec::new(),
                })
                .is_err()
        );
    }
}
