mod base64;
mod document;
mod image_mime;
mod markdown_escape;
mod markdown_import;
mod markdown_inline;
#[cfg(not(target_arch = "wasm32"))]
mod native;
#[cfg(target_arch = "wasm32")]
mod web;

#[cfg(not(target_arch = "wasm32"))]
pub(crate) use native::{choose_files, deliver};
#[cfg(target_arch = "wasm32")]
pub(crate) use web::{choose_files, deliver};

use affine_client::ClientError;
use affine_store::directory::{CreateDocId, CreateDocRequest, DocId, DocMode};
use anyhow::{Context as _, Result, bail, ensure};
use blocksuite_editor::clipboard::{Slice, SliceBlock, sanitize::sanitize_slice};
use blocksuite_playground_doc::{schema::BlockSpec, session::PageDocSession, try_random_client_id};
use serde::{Deserialize, Serialize};

use crate::{
    DesktopDocMeta, DesktopDocStore,
    doc_store::{LiveDocEntry, PageWidth},
};

pub(crate) const MAX_FILE_BYTES: usize = 64 * 1024 * 1024;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ImportFormat {
    Markdown,
    Html,
    Snapshot,
}

pub(crate) struct SourceFile {
    pub name: String,
    pub bytes: Vec<u8>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ExportFormat {
    Html,
    Png,
    Markdown,
    CopyMarkdown,
    Pdf,
    Snapshot,
    Print,
}

#[derive(Serialize, Deserialize)]
struct Snapshot {
    version: u8,
    title: String,
    edgeless: bool,
    page_width: Option<PageWidth>,
    #[serde(with = "snapshot_update")]
    update_v1: Vec<u8>,
}

mod snapshot_update {
    use serde::{
        Deserializer, Serializer,
        de::{self, SeqAccess, Visitor},
    };

    pub(super) fn serialize<S: Serializer>(bytes: &[u8], serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&super::base64::encode(bytes))
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Vec<u8>, D::Error> {
        struct Update;
        impl<'de> Visitor<'de> for Update {
            type Value = Vec<u8>;

            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("a Base64 string or an array of bytes")
            }

            fn visit_str<E: de::Error>(self, encoded: &str) -> Result<Self::Value, E> {
                super::base64::decode(encoded).map_err(E::custom)
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                let mut bytes = Vec::new();
                while let Some(byte) = seq.next_element()? {
                    bytes.push(byte);
                }
                Ok(bytes)
            }
        }
        deserializer.deserialize_any(Update)
    }
}

fn serialize_snapshot(snapshot: &Snapshot, max_bytes: usize) -> Result<Vec<u8>> {
    ensure!(
        base64::encoded_length(snapshot.update_v1.len()).saturating_add(snapshot.title.len())
            <= max_bytes,
        "The snapshot exceeds the maximum import size."
    );
    let bytes = serde_json::to_vec(snapshot)?;
    ensure!(
        bytes.len() <= max_bytes,
        "The snapshot exceeds the maximum import size."
    );
    Ok(bytes)
}

pub(crate) struct ImportedDoc {
    page: PageDocSession,
    mode: DocMode,
    page_width: Option<PageWidth>,
}

impl ImportedDoc {
    pub(crate) fn read(format: ImportFormat, file: SourceFile, now_ms: i64) -> Result<Self> {
        ensure!(file.bytes.len() <= MAX_FILE_BYTES, "The file is too large.");
        let client_id = try_random_client_id()?;
        let mut page = PageDocSession::new(format!("doc-{client_id:x}"), client_id)?;
        let mut mode = DocMode::Page;
        let mut page_width = None;
        let time = now_ms.max(0) as u64;
        match format {
            ImportFormat::Snapshot => {
                let update = if file.name.to_ascii_lowercase().ends_with(".json") {
                    let snapshot: Snapshot = serde_json::from_slice(&file.bytes)
                        .context("Cannot read the snapshot file.")?;
                    ensure!(
                        snapshot.version == 1,
                        "This snapshot version is unsupported."
                    );
                    if snapshot.edgeless {
                        mode = DocMode::Edgeless;
                    }
                    page_width = snapshot.page_width;
                    snapshot.update_v1
                } else {
                    file.bytes
                };
                page.apply_remote_update_v1(&update)
                    .context("Cannot read the Yjs update.")?;
                ensure!(
                    page.read_page_snapshot()?.root.is_some(),
                    "The snapshot has no page."
                );
            }
            ImportFormat::Markdown | ImportFormat::Html => {
                let source = std::str::from_utf8(&file.bytes)
                    .context("The file must use UTF-8 text.")?
                    .trim_start_matches('\u{feff}');
                let mut body = match format {
                    ImportFormat::Markdown => Some(markdown_import::parse(source)?),
                    _ => {
                        let body = source
                            .to_ascii_lowercase()
                            .find("</head>")
                            .and_then(|end| source.get(end + "</head>".len()..))
                            .unwrap_or(source);
                        Slice::from_html(body)
                    }
                }
                .map_or_else(Vec::new, |mut body| {
                    sanitize_slice(&mut body);
                    body.unwrap_for_note_paste();
                    body.content
                });
                let title = if body.first().is_some_and(|block| {
                    block.flavour == "affine:paragraph"
                        && block.props.get("type").and_then(serde_json::Value::as_str) == Some("h1")
                        && !block.plain().trim().is_empty()
                }) {
                    let heading = body.remove(0);
                    let title = heading.plain();
                    body.splice(0..0, heading.children);
                    title
                } else {
                    let stem = file
                        .name
                        .rsplit_once('.')
                        .map_or(file.name.as_str(), |(stem, _)| stem);
                    if stem.trim().is_empty() {
                        "Untitled".into()
                    } else {
                        stem.into()
                    }
                };
                page.add_block("root", BlockSpec::Page { title }, None, None, time)?;
                page.add_block("surface", BlockSpec::Surface, Some("root"), None, time)?;
                page.add_block(
                    "note",
                    BlockSpec::Note { xywh: None },
                    Some("root"),
                    None,
                    time,
                )?;
                if body.is_empty() {
                    body.push(SliceBlock::plain_block("", 0));
                }
                let mut ids = std::collections::HashMap::new();
                assign_block_ids(&mut body, &mut ids, &mut 0, 0)?;
                for block in &body {
                    insert_block(&mut page, block, &ids, "note", time)?;
                }
            }
        }
        Ok(Self {
            page,
            mode,
            page_width,
        })
    }

    pub(crate) fn install(self, store: &mut DesktopDocStore, now_ms: i64) -> Result<String> {
        ensure!(!store.is_readonly_sqlite(), "This workspace is read-only.");
        let Self {
            page,
            mode,
            page_width,
        } = self;
        let id = page.guid().to_owned();
        let snapshot = page.read_page_snapshot()?;
        let root = snapshot
            .root
            .as_ref()
            .context("The document has no page.")?;
        let title = snapshot.title().to_owned();
        let note = root
            .children
            .iter()
            .find(|node| node.is_page_visible_note())
            .or_else(|| {
                root.children
                    .iter()
                    .find(|node| node.flavour == "affine:note")
            })
            .map_or_else(String::new, |node| node.id.clone());
        let surface = root
            .children
            .iter()
            .find(|node| node.flavour == "affine:surface")
            .map_or_else(String::new, |node| node.id.clone());
        let update = page.encode_update_v1()?;
        let request = CreateDocRequest {
            id: CreateDocId::explicit(DocId::new(id.clone())?),
            title: title.clone(),
            mode,
            now_ms,
        };

        if let Some(result) = store.with_session(now_ms, |session| {
            let empty = PageDocSession::new(&id, page.client_id())
                .map_err(|error| ClientError::Store(error.to_string()))?;
            session
                .directory()
                .lock_directory()
                .create_doc(request)
                .map_err(|error| ClientError::Store(error.to_string()))?;
            let updates = session.directory_mut().drain_pending_updates();
            session.enqueue_pending_persist_updates(updates.clone());
            for update in updates {
                session.queue_doc_update(&update.doc_id, update.update, now_ms)?;
            }
            session.register_loaded_doc(id.clone(), empty);
            session.merge_local_doc_update(&id, &update, now_ms)
        }) {
            ensure!(result?, "Cannot save the imported document.");
            store.mark_writer_started(&id);
        }

        store.register_seeded(
            DesktopDocMeta {
                id: id.clone(),
                title,
                summary: root
                    .children
                    .iter()
                    .flat_map(|node| node.walk())
                    .find_map(|node| match &node.content {
                        blocksuite_playground_doc::read::BlockContent::Paragraph {
                            text, ..
                        } if !text.plain.trim().is_empty() => Some(text.plain.clone()),
                        _ => None,
                    })
                    .unwrap_or_default(),
                default_mode: mode,
                page_width: None,
                tags: Vec::new(),
                is_favorite: false,
                trashed: false,
                journal_date: None,
                updated_at_ms: now_ms,
                outgoing_refs: Vec::new(),
            },
            page,
            note,
            surface,
        );
        if let Some(page_width) = page_width {
            store.set_doc_page_width(&id, page_width);
        }
        Ok(id)
    }
}

fn assign_block_ids(
    blocks: &mut [SliceBlock],
    ids: &mut std::collections::HashMap<String, String>,
    next: &mut usize,
    depth: usize,
) -> Result<()> {
    ensure!(
        blocks.is_empty() || depth + 2 < blocksuite_playground_doc::read::MAX_BLOCK_DEPTH,
        "The blocks are nested too deeply."
    );
    for block in blocks {
        let id = format!("import-{next}");
        *next += 1;
        let old = std::mem::replace(&mut block.id, id.clone());
        ids.entry(old).or_insert(id);
        assign_block_ids(&mut block.children, ids, next, depth + 1)?;
    }
    Ok(())
}

fn insert_block(
    page: &mut PageDocSession,
    block: &SliceBlock,
    ids: &std::collections::HashMap<String, String>,
    parent: &str,
    now_ms: u64,
) -> Result<()> {
    page.add_raw_block(
        &block.id,
        &block.flavour,
        block
            .version
            .and_then(|v| i32::try_from(v).ok())
            .unwrap_or(1),
        block.properties_with_id_map(ids)?,
        Some(parent),
        None,
        now_ms,
    )?;
    for child in &block.children {
        insert_block(page, child, ids, &block.id, now_ms)?;
    }
    Ok(())
}

pub(crate) struct ExportFile {
    pub name: String,
    #[cfg(target_arch = "wasm32")]
    pub mime: &'static str,
    pub bytes: Vec<u8>,
}

pub(crate) fn export(
    entry: &LiveDocEntry,
    format: ExportFormat,
    store: &DesktopDocStore,
    origin: &str,
    workspace: &str,
    images: Option<&playground::room_client::BlobMap>,
) -> Result<ExportFile> {
    ensure!(
        store.active_workspace().id == workspace
            && store
                .get_doc(&entry.meta.id)
                .is_some_and(|active| std::ptr::eq(active, entry)),
        "This document is no longer open in an accessible workspace."
    );
    let (suffix, _mime, bytes) = match format {
        ExportFormat::Snapshot => (
            ".affine-snapshot.json",
            "application/json",
            serialize_snapshot(
                &Snapshot {
                    version: 1,
                    title: entry.meta.title.clone(),
                    edgeless: entry.meta.default_mode == DocMode::Edgeless,
                    page_width: entry.meta.page_width,
                    update_v1: entry.session.encode_update_v1()?,
                },
                MAX_FILE_BYTES,
            )?,
        ),
        ExportFormat::Markdown | ExportFormat::CopyMarkdown => (
            ".md",
            "text/markdown;charset=utf-8",
            document::markdown(entry, store, origin, workspace)?.into_bytes(),
        ),
        ExportFormat::Html | ExportFormat::Pdf | ExportFormat::Print | ExportFormat::Png => (
            ".html",
            "text/html;charset=utf-8",
            document::html(entry, store, origin, workspace, images)?.into_bytes(),
        ),
    };
    let stem: String = entry
        .meta
        .title
        .chars()
        .take(96)
        .map(|ch| {
            if ch.is_control() || "/\\:*?\"<>|".contains(ch) {
                '_'
            } else {
                ch
            }
        })
        .collect();
    let stem = stem.trim_matches(|ch: char| ch == '.' || ch.is_whitespace());
    let stem = if stem.is_empty() { "Untitled" } else { stem };
    Ok(ExportFile {
        name: format!("{stem}{suffix}"),
        #[cfg(target_arch = "wasm32")]
        mime: _mime,
        bytes,
    })
}

pub(crate) fn show_error(
    title: &str,
    error: anyhow::Error,
    window: &mut ui::Window,
    cx: &mut ui::App,
) {
    let _ = window.prompt(
        ui::PromptLevel::Warning,
        title,
        Some(&format!("{error:#}")),
        &["OK"],
        cx,
    );
}

fn check_file_count(count: usize) -> Result<()> {
    if count > 128 {
        bail!("Select up to 128 files.");
    }
    Ok(())
}

#[cfg(test)]
mod markdown_tests;
#[cfg(test)]
mod tests;
