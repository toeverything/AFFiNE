//! Explorer icon (`db$explorerIcon`) CRDT storage and curated emoji catalog for
//! [`DesktopDocStore`].
//!
//! Row keys follow the `0.27.5` `schema.ts` format `"${doc|collection|folder|tag}:${id}"` and
//! store JSON `IconData` (`{"type":"emoji","unicode":"📝"}` or `{"type":"affine-icon",...}`).
//! Clearing an icon soft-deletes the row (`$$DELETED = true`) while preserving unknown fields.

use affine_client::ClientResult;
use affine_store::workspace_db::{PendingDocUpdate, WorkspaceDb, WorkspaceDbTableName};
use serde_json::{Value as JsonValue, json};

use super::DesktopDocStore;

const EXPLORER_ICON_TABLE: WorkspaceDbTableName = WorkspaceDbTableName::ExplorerIcon;

/// Entity namespace prefix in `db$explorerIcon` primary keys (`"${where}:${id}"`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ExplorerIconKind {
    Doc,
    Collection,
    Folder,
    Tag,
}

impl ExplorerIconKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Doc => "doc",
            Self::Collection => "collection",
            Self::Folder => "folder",
            Self::Tag => "tag",
        }
    }

    pub fn row_key(self, id: &str) -> String {
        format!("{}:{id}", self.as_str())
    }
}

/// Typed `0.27.5` `IconData` stored in `db$explorerIcon.icon`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExplorerIconData {
    Emoji(String),
    AffineIcon { name: String, color: String },
    Other(JsonValue),
}

impl ExplorerIconData {
    pub fn emoji(unicode: impl Into<String>) -> Self {
        Self::Emoji(unicode.into())
    }

    pub fn from_json(value: &JsonValue) -> Option<Self> {
        let obj = value.as_object()?;
        match obj.get("type").and_then(JsonValue::as_str) {
            Some("emoji") => {
                let text = obj
                    .get("unicode")
                    .or_else(|| obj.get("name"))
                    .and_then(JsonValue::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())?;
                Some(Self::Emoji(text.to_owned()))
            }
            Some("affine-icon" | "icon") => {
                let name = obj
                    .get("name")
                    .and_then(JsonValue::as_str)
                    .filter(|s| !s.is_empty())?
                    .to_owned();
                let color = obj
                    .get("color")
                    .and_then(JsonValue::as_str)
                    .unwrap_or_default()
                    .to_owned();
                Some(Self::AffineIcon { name, color })
            }
            _ if !value.is_null() => Some(Self::Other(value.clone())),
            _ => None,
        }
    }

    pub fn to_json(&self) -> JsonValue {
        match self {
            Self::Emoji(unicode) => json!({ "type": "emoji", "unicode": unicode }),
            Self::AffineIcon { name, color } => {
                json!({ "type": "affine-icon", "name": name, "color": color })
            }
            Self::Other(value) => value.clone(),
        }
    }

    pub fn emoji_str(&self) -> Option<&str> {
        match self {
            Self::Emoji(unicode) => Some(unicode.as_str()),
            Self::AffineIcon { .. } | Self::Other(_) => None,
        }
    }

    pub fn display_glyph(&self) -> Option<&str> {
        match self {
            Self::Emoji(unicode) => Some(unicode.as_str()),
            Self::AffineIcon { name, .. } => Some(name.as_str()),
            Self::Other(_) => None,
        }
    }
}

/// Curated compact emoji catalog shared by the Page Header icon picker (no Unicode/CLDR bloat).
pub const EXPLORER_EMOJI_CATALOG: &[(&str, &str)] = &[
    ("📝", "memo note writing pencil document"),
    ("📄", "page file document"),
    ("💡", "light bulb idea tip hint"),
    ("🚀", "rocket launch ship deploy"),
    ("⭐", "star favorite featured"),
    ("🔥", "fire flame hot urgent"),
    ("🎯", "target goal bullseye dart"),
    ("📌", "pushpin pin important"),
    ("✅", "check mark done complete success"),
    ("📚", "books library research reading"),
    ("📖", "open book read documentation"),
    ("📋", "clipboard task list checklist"),
    ("📁", "folder project directory"),
    ("🗂️", "card index dividers organize tabs"),
    ("📅", "calendar date schedule journal"),
    ("📊", "bar chart stats report"),
    ("📈", "chart trend growth graph"),
    ("💼", "briefcase business work"),
    ("💻", "laptop computer code"),
    ("🐛", "bug insect defect issue"),
    ("🔧", "wrench tool fix repair"),
    ("⚙️", "gear settings configure"),
    ("🔑", "key access password"),
    ("🔒", "lock locked secure private"),
    ("🔓", "unlocked open lock public"),
    ("🧪", "test tube experiment lab"),
    ("🔬", "microscope science research"),
    ("🧩", "puzzle piece integration"),
    ("🎨", "artist palette design art"),
    ("🔍", "magnifying glass search find zoom"),
    ("📣", "megaphone announce news"),
    ("💬", "speech balloon comment chat message"),
    ("✉️", "envelope mail message"),
    ("🔗", "link chain reference"),
    ("📷", "camera photo image"),
    ("📎", "paperclip attachment"),
    ("ℹ️", "information info help"),
    ("⚠️", "warning caution alert danger"),
    ("❌", "cross error no wrong cancel"),
    ("🚧", "construction work progress barrier"),
    ("🛑", "stop sign blocked"),
    ("🚨", "siren alarm emergency"),
    ("❗", "exclamation mark important"),
    ("❓", "question mark help unknown"),
    ("🔔", "bell reminder notification"),
    ("⏰", "alarm clock deadline reminder"),
    ("⏳", "hourglass waiting time pending"),
    ("⚡", "lightning bolt energy fast"),
    ("🏁", "checkered flag finish race"),
    ("❤️", "red heart love favorite"),
    ("👍", "thumbs up approve like"),
    ("🎉", "party popper celebration tada"),
    ("✨", "sparkles new magic shiny"),
    ("💯", "hundred points perfect"),
    ("🏆", "trophy award win"),
    ("🎁", "gift present"),
    ("👀", "eyes look review watch"),
    ("👏", "clap applause well done"),
    ("🙌", "raised hands celebrate hurray"),
    ("🤝", "handshake agreement partnership"),
    ("💪", "muscle strong power"),
    ("😀", "grinning face happy smile"),
    ("🙂", "slightly smiling face smile"),
    ("🤔", "thinking face think consider"),
    ("😎", "sunglasses face cool"),
    ("🌱", "seedling plant growth"),
    ("🌍", "earth globe world"),
    ("☀️", "sun sunny weather"),
    ("🌙", "crescent moon night"),
    ("🎵", "music note audio"),
    ("☕", "coffee hot drink break"),
    ("🏠", "house home"),
];

/// Filter [`EXPLORER_EMOJI_CATALOG`] by case-insensitive ASCII keyword substrings or direct emoji match.
pub fn matching_explorer_emoji(query: &str) -> impl Iterator<Item = (usize, &'static str)> {
    EXPLORER_EMOJI_CATALOG
        .iter()
        .enumerate()
        .filter_map(move |(index, &(emoji, terms))| {
            let trimmed = query.trim();
            if trimmed.is_empty() || emoji == trimmed {
                return Some((index, emoji));
            }
            trimmed
                .split_whitespace()
                .all(|word| {
                    emoji.contains(word)
                        || terms
                            .as_bytes()
                            .windows(word.len())
                            .any(|part| part.eq_ignore_ascii_case(word.as_bytes()))
                })
                .then_some((index, emoji))
        })
}

impl DesktopDocStore {
    /// Read the raw JSON `icon` field for `(kind, id)` from `db$explorerIcon`.
    pub fn explorer_icon_raw(&self, kind: ExplorerIconKind, id: &str) -> Option<JsonValue> {
        let key = kind.row_key(id);
        self.directory
            .db()
            .db_table(EXPLORER_ICON_TABLE)?
            .get_raw_row(&key)?
            .get("icon")
            .cloned()
    }

    /// Read the typed explorer icon for `(kind, id)` from `db$explorerIcon`.
    pub fn explorer_icon(&self, kind: ExplorerIconKind, id: &str) -> Option<ExplorerIconData> {
        let raw = self.explorer_icon_raw(kind, id)?;
        ExplorerIconData::from_json(&raw)
    }

    /// Convenience reader for a document's icon (`"doc:<doc_id>"`).
    pub fn doc_icon(&self, doc_id: &str) -> Option<ExplorerIconData> {
        self.explorer_icon(ExplorerIconKind::Doc, doc_id)
    }

    /// Upsert or soft-delete (`None`) an icon in `db$explorerIcon`, preserving unknown fields.
    pub fn set_explorer_icon(
        &mut self,
        kind: ExplorerIconKind,
        id: &str,
        icon: Option<&ExplorerIconData>,
    ) -> bool {
        if self.is_readonly_sqlite() || id.is_empty() {
            return false;
        }
        if kind == ExplorerIconKind::Doc && self.get_doc(id).is_none_or(|entry| entry.meta.trashed)
        {
            return false;
        }
        if self.explorer_icon(kind, id).as_ref() == icon {
            return false;
        }
        let key = kind.row_key(id);
        let now = self.writer_now();
        let session_sync = self.with_session(now, |session| {
            let diff = {
                let mut dir = session.directory().lock_directory();
                write_explorer_icon_in(dir.db_mut(), &key, icon)?
            };
            if let Some(bytes) = diff
                && !bytes.is_empty()
                && bytes != [0, 0]
            {
                let table_doc_id = EXPLORER_ICON_TABLE.local_doc_id();
                let _ = session.queue_doc_update(&table_doc_id, bytes.clone(), now);
                session.enqueue_pending_persist_updates(vec![PendingDocUpdate {
                    doc_id: table_doc_id,
                    update: bytes,
                }]);
            }
            Ok(session
                .directory()
                .lock_directory()
                .db()
                .db_table(EXPLORER_ICON_TABLE)
                .and_then(|table| table.encode_update_v1().ok()))
        });
        match session_sync {
            Some(Ok(Some(bytes))) => {
                let _ = self
                    .directory
                    .db_mut()
                    .load_db_table(EXPLORER_ICON_TABLE, &bytes);
            }
            Some(Ok(None)) => {}
            Some(Err(_)) => return false,
            None => {
                if write_explorer_icon_in(self.directory.db_mut(), &key, icon).is_err() {
                    return false;
                }
            }
        }
        self.touch_meta();
        true
    }

    /// Convenience writer for a document's icon (`"doc:<doc_id>"`).
    pub fn set_doc_icon(&mut self, doc_id: &str, icon: Option<&ExplorerIconData>) -> bool {
        self.set_explorer_icon(ExplorerIconKind::Doc, doc_id, icon)
    }
}

fn write_explorer_icon_in(
    db: &mut WorkspaceDb,
    key: &str,
    icon: Option<&ExplorerIconData>,
) -> ClientResult<Option<Vec<u8>>> {
    let Some(data) = icon else {
        return Ok(db.soft_delete_db_row(EXPLORER_ICON_TABLE, key)?);
    };
    let icon_json = data.to_json();
    let fields = [("icon", Some(icon_json.clone()))];
    if let Some(diff) = db.patch_db_row_fields(EXPLORER_ICON_TABLE, key, &fields)? {
        return Ok(Some(diff));
    }
    let row = json!({
        "id": key,
        "icon": icon_json,
    });
    Ok(Some(db.upsert_db_row(EXPLORER_ICON_TABLE, &row)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explorer_icon_roundtrips_soft_deletes_and_preserves_unknown_fields() {
        let mut store = DesktopDocStore::seed_showcase("2026-12-06");
        let key = ExplorerIconKind::Doc.row_key("doc-arch");
        assert_eq!(key, "doc:doc-arch");
        assert!(store.doc_icon("doc-arch").is_none());

        // Seed a row with an unknown 0.27.5 extension field.
        store
            .directory
            .db_mut()
            .upsert_db_row(
                EXPLORER_ICON_TABLE,
                &json!({
                    "id": key,
                    "icon": { "type": "emoji", "unicode": "📝" },
                    "customExt": "keep-me",
                }),
            )
            .expect("seed row");
        assert_eq!(
            store.doc_icon("doc-arch"),
            Some(ExplorerIconData::emoji("📝"))
        );

        // Updating icon preserves unknown field.
        assert!(store.set_doc_icon("doc-arch", Some(&ExplorerIconData::emoji("🚀"))));
        assert!(!store.set_doc_icon("doc-arch", Some(&ExplorerIconData::emoji("🚀"))));
        let raw = store
            .directory
            .db()
            .db_table(EXPLORER_ICON_TABLE)
            .expect("table")
            .get_raw_row(&key)
            .expect("row");
        assert_eq!(raw.get("customExt"), Some(&json!("keep-me")));
        assert_eq!(
            raw.get("icon"),
            Some(&json!({"type": "emoji", "unicode": "🚀"}))
        );

        // Clearing soft-deletes the row.
        assert!(store.set_doc_icon("doc-arch", None));
        assert!(store.doc_icon("doc-arch").is_none());
        assert!(
            store
                .directory
                .db()
                .db_table(EXPLORER_ICON_TABLE)
                .expect("table")
                .is_soft_deleted(&key)
                .expect("soft deleted check")
        );

        // Re-inserting restores icon and still preserves unknown field.
        assert!(store.set_doc_icon("doc-arch", Some(&ExplorerIconData::emoji("⭐"))));
        let raw_after = store
            .directory
            .db()
            .db_table(EXPLORER_ICON_TABLE)
            .expect("table")
            .get_raw_row(&key)
            .expect("row after reinsert");
        assert_eq!(raw_after.get("customExt"), Some(&json!("keep-me")));
        assert_eq!(
            store.doc_icon("doc-arch"),
            Some(ExplorerIconData::emoji("⭐"))
        );
    }

    #[test]
    fn emoji_catalog_search_matches_keywords_case_insensitively() {
        assert_eq!(
            matching_explorer_emoji("rocket").next().map(|(_, e)| e),
            Some("🚀")
        );
        assert_eq!(
            matching_explorer_emoji("JOURNAL").next().map(|(_, e)| e),
            Some("📅")
        );
        assert_eq!(
            matching_explorer_emoji("📝").next().map(|(_, e)| e),
            Some("📝")
        );
        assert!(
            matching_explorer_emoji("no-such-emoji-xyz")
                .next()
                .is_none()
        );
    }
}
