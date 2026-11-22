//! Slash `/` menu filtering, row layout, and state.
//! Item definitions live in `slash_items.rs`; the 800 ms preview card lives in `slash_preview.rs`.

use std::collections::HashMap;

use blocksuite_playground_doc::{
    read::{
        BlockContent, ExternalEmbedKind, PageSnapshot, SurfaceElementKind, TextAlign as BlockAlign,
    },
    schema::{BlockSpec, ListType, ParagraphType},
};

use crate::block_flow::{FlowRect, civil_from_days};

use super::*;

pub use super::slash_items::{
    FORMAT_TURN_INTO_IDS, OTHER_HEADINGS_SUBMENU_ID, SLASH_ITEMS, SlashEntry, SlashItem,
    slash_item_by_id, slash_item_const, slash_submenu_items,
};
pub use super::slash_preview::SLASH_PREVIEW_DELAY_MS;

/// External embed service offered from the desktop Slash `Content & Media` group.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SlashEmbedKind {
    Iframe,
    Youtube,
    Github,
    Figma,
    Loom,
}

impl SlashEmbedKind {
    pub const fn to_external_embed_kind(self) -> ExternalEmbedKind {
        match self {
            Self::Iframe => ExternalEmbedKind::Iframe,
            Self::Youtube => ExternalEmbedKind::Youtube,
            Self::Github => ExternalEmbedKind::Github,
            Self::Figma => ExternalEmbedKind::Figma,
            Self::Loom => ExternalEmbedKind::Loom,
        }
    }

    pub const fn placeholder(self) -> &'static str {
        match self {
            Self::Iframe => "https://example.com",
            Self::Youtube => "https://youtube.com/watch?v=...",
            Self::Github => "https://github.com/owner/repo",
            Self::Figma => "https://figma.com/file/...",
            Self::Loom => "https://loom.com/share/...",
        }
    }
}

/// Editor context of the Slash menu: BlockSuite `disableWhen` flags and the document data
/// that dynamic items read.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SlashContext {
    /// True when the anchor block lives inside an `affine:edgeless-text` container.
    pub in_edgeless_text: bool,
    /// True when editing inside an Edgeless canvas container (Note or EdgelessText).
    pub in_edgeless_canvas: bool,
    /// True on touch form factors so `H4–H6` render flatly instead of collapsing into a submenu.
    pub flatten_submenus: bool,
    /// Frames and groups of the document that the `Edgeless Element` group can embed.
    pub surface_refs: Vec<SlashSurfaceRef>,
    /// Local calendar clock `(utc_epoch_ms, utc_offset_minutes)` for the `Date` subtitles.
    pub calendar_now: Option<(i64, i32)>,
    /// Host rows, listed before the built-in rows.
    pub host_actions: Vec<HostAction>,
}

/// A frame or a group of the document offered as `Frame: <title>` or `Group: <title>`
/// (`0.27.5` `surface-ref` `slash-menu.ts`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SlashSurfaceRef {
    /// Row id (`frame_<id>` or `group_<id>`).
    pub row_id: String,
    pub title: String,
    pub icon: &'static str,
    /// Id of the frame block or the group element.
    pub reference: String,
    /// `prop:refFlavour` of the inserted `affine:surface-ref` block.
    pub ref_flavour: &'static str,
}

impl SlashSurfaceRef {
    pub fn command(&self) -> SlashCommand {
        SlashCommand::SurfaceRef(surface_ref_key(&self.reference))
    }
}

/// Stable 64-bit FNV-1a key of a frame or group id, carried by [`SlashCommand::SurfaceRef`].
pub fn surface_ref_key(id: &str) -> u64 {
    id.bytes().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    })
}

#[derive(Clone, Copy)]
pub(super) enum SurfaceRefFrameOrder {
    Registration,
    Presentation,
}

pub(super) struct RegisteredSurfaceRef<'a> {
    pub id: &'a str,
    title: &'a str,
    pub icon: &'static str,
    ref_flavour: &'static str,
}

impl RegisteredSurfaceRef<'_> {
    pub fn row_id(&self) -> String {
        let prefix = if self.ref_flavour == "affine:frame" {
            "frame"
        } else {
            "group"
        };
        format!("{prefix}_{}", self.id)
    }

    pub fn name(&self) -> String {
        let kind = if self.ref_flavour == "affine:frame" {
            "Frame"
        } else {
            "Group"
        };
        format!("{kind}: {}", self.title)
    }
}

pub(super) fn registered_surface_refs(
    snapshot: &PageSnapshot,
    frame_order: SurfaceRefFrameOrder,
) -> impl Iterator<Item = RegisteredSurfaceRef<'_>> {
    let registration = &snapshot.surface_ref_registration;
    let mut frames = HashMap::with_capacity(registration.frame_ids.len());
    let mut groups = HashMap::with_capacity(registration.group_ids.len());
    if !registration.frame_ids.is_empty() || !registration.group_ids.is_empty() {
        for node in snapshot
            .root
            .iter()
            .chain(&snapshot.detached)
            .flat_map(|node| node.walk())
        {
            match &node.content {
                BlockContent::Frame { title, .. } => {
                    let prop = |key| node.props.get(key).and_then(|value| value.as_str());
                    let presentation_key =
                        prop("prop:presentationIndex").filter(|key| !key.is_empty());
                    let key = presentation_key.unwrap_or_else(|| prop("prop:index").unwrap_or(""));
                    frames.insert(
                        node.id.as_str(),
                        ((presentation_key.is_none(), key), title.plain.as_str()),
                    );
                }
                BlockContent::Surface { elements, .. }
                    if registration.surface_id.as_ref() == Some(&node.id) =>
                {
                    groups.extend(elements.iter().filter_map(|element| match &element.kind {
                        SurfaceElementKind::Group { title, .. } => {
                            Some((element.id.as_str(), title.plain.as_str()))
                        }
                        _ => None,
                    }));
                }
                _ => {}
            }
        }
    }

    let mut ordered_frames: Vec<_> = registration
        .frame_ids
        .iter()
        .filter_map(|id| {
            let &(key, title) = frames.get(id.as_str())?;
            Some((
                key,
                RegisteredSurfaceRef {
                    id,
                    title,
                    icon: "FrameIcon",
                    ref_flavour: "affine:frame",
                },
            ))
        })
        .collect();
    if matches!(frame_order, SurfaceRefFrameOrder::Presentation) {
        ordered_frames.sort_by_key(|(key, _)| *key);
    }
    ordered_frames.into_iter().map(|(_, frame)| frame).chain(
        registration.group_ids.iter().filter_map(move |id| {
            Some(RegisteredSurfaceRef {
                id,
                title: groups.get(id.as_str())?,
                icon: "GroupingIcon",
                ref_flavour: "group",
            })
        }),
    )
}

/// The frames in presentation order, then the first surface's groups in registration order.
pub fn slash_surface_refs(snapshot: &PageSnapshot) -> Vec<SlashSurfaceRef> {
    registered_surface_refs(snapshot, SurfaceRefFrameOrder::Presentation)
        .map(|target| SlashSurfaceRef {
            row_id: target.row_id(),
            title: target.name(),
            icon: target.icon,
            reference: target.id.to_owned(),
            ref_flavour: target.ref_flavour,
        })
        .collect()
}

/// The `Date` item text: `YYYY-MM-DD`, or `YYYY-MM-DD HH:MM` for `Now`, in local time
/// (`0.27.5` `formatDate` / `formatTime`).
pub fn format_slash_date(
    utc_epoch_ms: i64,
    utc_offset_minutes: i32,
    kind: KeyboardToolbarDateKind,
) -> String {
    let local_ms = utc_epoch_ms.saturating_add(i64::from(utc_offset_minutes) * 60_000);
    let total_secs = local_ms.div_euclid(1_000);
    let days = total_secs.div_euclid(86_400)
        + match kind {
            KeyboardToolbarDateKind::Tomorrow => 1,
            KeyboardToolbarDateKind::Yesterday => -1,
            KeyboardToolbarDateKind::Today | KeyboardToolbarDateKind::Now => 0,
        };
    let (y, m, d) = civil_from_days(days);
    let date = format!("{y:04}-{m:02}-{d:02}");
    if kind != KeyboardToolbarDateKind::Now {
        return date;
    }
    let sec_of_day = total_secs.rem_euclid(86_400);
    format!(
        "{date} {:02}:{:02}",
        sec_of_day / 3_600,
        (sec_of_day % 3_600) / 60
    )
}

/// What a slash menu item turns the anchor block into, inserts, or executes on the block.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SlashCommand {
    Paragraph(ParagraphType),
    List(ListType),
    Divider,
    Code,
    /// Inserts an inline LaTeX equation at the caret and opens the equation editor.
    InlineEquation,
    /// Inserts an `affine:callout` container with an initial editable paragraph.
    Callout,
    /// Sets `prop:textAlign` on the anchor block.
    Align(BlockAlign),
    /// Toggles an inline text mark (`bold`, `italic`, `underline`, `strike`).
    Style(&'static str),
    /// Creates a new empty document and inserts an inline `LinkedPage` reference chip at the caret.
    NewDoc,
    /// Replaces `/query` with `@` and opens the `@` linked-document picker at the caret.
    LinkedDoc,
    /// Inserts a default 2x2 `affine:table` block and focuses its first cell.
    Table,
    /// Inserts a block-level `affine:latex` equation and opens the equation editor.
    Equation,
    /// Inserts a default Table-view `affine:database` block with one initial row.
    Database,
    /// Inserts a Kanban-view `affine:database` block with one initial row.
    DatabaseKanban,
    /// Inserts a Calendar-view `affine:database` block with one initial row.
    DatabaseCalendar,
    /// Opens the host image file picker and inserts an `affine:image` block.
    Image,
    /// Opens the URL prompt and inserts an `affine:bookmark` card block.
    Bookmark,
    /// Opens the host attachment file picker and inserts an `affine:attachment` block.
    Attachment,
    /// Opens the host attachment file picker for PDF upload.
    Pdf,
    /// Opens the URL prompt to insert an external embed block (`iframe`/`youtube`/`github`/`figma`/`loom`).
    Embed(SlashEmbedKind),
    /// Creates a Frame on the Edgeless surface and inserts an `affine:surface-ref` block.
    EdgelessFrame,
    /// Creates a Mind Map on the Edgeless surface and inserts an `affine:surface-ref` block.
    EdgelessMindMap,
    /// Inserts an `affine:surface-ref` block for the existing frame or group whose
    /// [`surface_ref_key`] this is.
    SurfaceRef(u64),
    /// Inserts a formatted local date or timestamp (`Today`, `Tomorrow`, `Yesterday`, `Now`).
    Date(KeyboardToolbarDateKind),
    /// Moves the anchor block one slot up.
    MoveUp,
    /// Moves the anchor block one slot down.
    MoveDown,
    /// Copies the anchor block to the clipboard.
    Copy,
    /// Duplicates the anchor block immediately below it.
    Duplicate,
    /// Deletes the anchor block.
    Delete,
    /// Removes the typed `/filter` and reports the host action whose [`HostAction::key`] this is.
    Host(u64),
}

impl SlashCommand {
    /// Whether this command is handled by the extended executor in `view_slash_extended.rs`
    /// rather than the core block-conversion path in `view_edits.rs`.
    pub const fn is_extended(self) -> bool {
        matches!(
            self,
            Self::InlineEquation
                | Self::Callout
                | Self::Align(_)
                | Self::Style(_)
                | Self::Pdf
                | Self::Embed(_)
                | Self::EdgelessFrame
                | Self::EdgelessMindMap
                | Self::SurfaceRef(_)
                | Self::Date(_)
                | Self::DatabaseKanban
                | Self::DatabaseCalendar
                | Self::MoveUp
                | Self::MoveDown
                | Self::Copy
                | Self::Duplicate
                | Self::Delete
                | Self::Host(_)
        )
    }

    /// BlockSuite `disableWhen` context predicate.
    pub const fn disabled_in(self, ctx: &SlashContext) -> bool {
        ctx.in_edgeless_text
            && matches!(
                self,
                Self::Paragraph(ParagraphType::Quote)
                    | Self::Divider
                    | Self::Callout
                    | Self::Table
                    | Self::Database
                    | Self::DatabaseKanban
                    | Self::DatabaseCalendar
            )
    }

    pub fn block_spec(self) -> BlockSpec {
        match self {
            Self::Paragraph(paragraph_type) => BlockSpec::Paragraph {
                paragraph_type,
                text: String::new(),
            },
            Self::List(list_type) => BlockSpec::List {
                list_type,
                text: String::new(),
                checked: false,
                order: None,
            },
            Self::Divider => BlockSpec::Divider,
            Self::Code => BlockSpec::Code {
                text: String::new(),
                language: None,
                caption: String::new(),
            },
            Self::Callout => BlockSpec::Callout {
                icon: "\u{1F4A1}".to_string(),
                background_color: None,
            },
            Self::Table => BlockSpec::Table {
                rows: vec![
                    vec![String::new(), String::new()],
                    vec![String::new(), String::new()],
                ],
            },
            Self::Equation => BlockSpec::Latex {
                latex: String::new(),
            },
            Self::InlineEquation
            | Self::Align(_)
            | Self::Style(_)
            | Self::NewDoc
            | Self::LinkedDoc
            | Self::Database
            | Self::DatabaseKanban
            | Self::DatabaseCalendar
            | Self::Image
            | Self::Bookmark
            | Self::Attachment
            | Self::Pdf
            | Self::Embed(_)
            | Self::EdgelessFrame
            | Self::EdgelessMindMap
            | Self::SurfaceRef(_)
            | Self::Date(_)
            | Self::MoveUp
            | Self::MoveDown
            | Self::Copy
            | Self::Duplicate
            | Self::Delete
            | Self::Host(_) => BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: String::new(),
            },
        }
    }
}

/// Visible top-level entries for the desktop Slash menu.
/// When `query` is empty, `H4–H6` collapse into a single `Other Headings ▸` submenu row;
/// when filtering (`!query.trim().is_empty()`), all matching items (including `H4–H6`) are
/// returned flatly so every heading is one filter away.
pub fn slash_entries_for(query: &str, allow_database: bool) -> Vec<SlashEntry> {
    slash_entries_with_caps(query, allow_database, true, true)
}

/// Like [`slash_entries_for`], additionally gating [`SlashCommand::Image`] and
/// [`SlashCommand::Attachment`] / [`SlashCommand::Pdf`] on host file-picker capabilities.
pub fn slash_entries_with_caps(
    query: &str,
    allow_database: bool,
    can_pick_images: bool,
    can_pick_attachments: bool,
) -> Vec<SlashEntry> {
    slash_entries_in_context(
        query,
        allow_database,
        can_pick_images,
        can_pick_attachments,
        SlashContext::default(),
    )
}

/// Like [`slash_entries_with_caps`], additionally applying BlockSuite `disableWhen` filtering
/// for `context` (e.g. omitting `Quote`/`Divider`/`Callout`/`Table`/`Database` inside
/// `affine:edgeless-text`) and listing the `context` frames and groups after `Mind Map`.
pub fn slash_entries_in_context(
    query: &str,
    allow_database: bool,
    can_pick_images: bool,
    can_pick_attachments: bool,
    context: SlashContext,
) -> Vec<SlashEntry> {
    let needle = slash_needle(query);
    let mut entries = Vec::with_capacity(
        context.host_actions.len() + SLASH_ITEMS.len() + context.surface_refs.len(),
    );
    entries.extend(context.host_actions.iter().copied().map(SlashEntry::Host));
    for item in SLASH_ITEMS.iter().filter(|item| {
        slash_item_enabled(
            item,
            allow_database,
            can_pick_images,
            can_pick_attachments,
            &context,
        )
    }) {
        entries.push(SlashEntry::Item(item));
        if item.command == SlashCommand::EdgelessMindMap {
            entries.extend(
                context
                    .surface_refs
                    .iter()
                    .cloned()
                    .map(SlashEntry::SurfaceRef),
            );
        }
    }
    if !needle.is_empty() {
        entries.retain(|entry| entry.matches(&needle));
        let search_str = query.trim_start();
        entries.sort_by(|a, b| {
            substring_match_score(b.title(), search_str)
                .total_cmp(&substring_match_score(a.title(), search_str))
        });
        return entries;
    }
    if context.flatten_submenus {
        return entries;
    }
    let mut emitted_other_headings = false;
    entries
        .into_iter()
        .filter_map(|entry| match entry {
            SlashEntry::Item(item) if item.submenu == Some(OTHER_HEADINGS_SUBMENU_ID) => {
                (!std::mem::replace(&mut emitted_other_headings, true)).then_some(
                    SlashEntry::Submenu {
                        id: OTHER_HEADINGS_SUBMENU_ID,
                        title: "Other Headings",
                        description: "Heading 4, 5, 6.",
                        group: item.group,
                        icon: "Heading4Icon",
                    },
                )
            }
            entry => Some(entry),
        })
        .collect()
}

/// The filter without whitespace, lowercased, as `isFuzzyMatch` compares it.
fn slash_needle(query: &str) -> String {
    query
        .chars()
        .filter(|ch| !ch.is_whitespace())
        .flat_map(char::to_lowercase)
        .collect()
}

fn slash_item_enabled(
    item: &SlashItem,
    allow_database: bool,
    can_pick_images: bool,
    can_pick_attachments: bool,
    context: &SlashContext,
) -> bool {
    !item.command.disabled_in(context)
        && match item.command {
            SlashCommand::Database
            | SlashCommand::DatabaseKanban
            | SlashCommand::DatabaseCalendar => allow_database,
            SlashCommand::Image => can_pick_images,
            SlashCommand::Attachment | SlashCommand::Pdf => can_pick_attachments,
            _ => true,
        }
}

impl SlashItem {
    /// Whether the title or a keyword fuzzily matches `needle` (see [`slash_needle`]).
    fn matches(&self, needle: &str) -> bool {
        is_fuzzy_match(self.title, needle)
            || self
                .keywords
                .iter()
                .any(|keyword| is_fuzzy_match(keyword, needle))
    }
}

impl SlashEntry {
    fn matches(&self, needle: &str) -> bool {
        match self {
            Self::Item(item) => item.matches(needle),
            Self::Submenu { .. } => false,
            Self::SurfaceRef(target) => is_fuzzy_match(&target.title, needle),
            Self::Host(action) => action.matches(needle, is_fuzzy_match),
        }
    }
}

fn is_fuzzy_match(haystack: &str, needle: &str) -> bool {
    let mut chars = needle.chars();
    let Some(mut target) = chars.next() else {
        return true;
    };
    for ch in haystack
        .chars()
        .filter(|ch| !ch.is_whitespace())
        .flat_map(char::to_lowercase)
    {
        if ch == target {
            match chars.next() {
                Some(next) => target = next,
                None => return true,
            }
        }
    }
    false
}

/// Subsequence score matching BlockSuite's `substringMatchScore` (`string.ts:44-75`):
/// `[0.5, 1.0]` when `query` is a contiguous substring of `name`, `(0.0, 0.5)` for the
/// longest common contiguous substring, and `0.0` when empty or longer than `name`.
pub fn substring_match_score(name: &str, query: &str) -> f64 {
    let query_units: Vec<u16> = query.to_lowercase().encode_utf16().collect();
    let name_units: Vec<u16> = name.to_lowercase().encode_utf16().collect();
    if query_units.is_empty() || name_units.is_empty() || query_units.len() > name_units.len() {
        return 0.0;
    }
    let score = if name_units
        .windows(query_units.len())
        .any(|window| window == query_units.as_slice())
    {
        1.0 + query_units.len() as f64 / name_units.len() as f64
    } else {
        let mut max_match = 0usize;
        for i in 0..query_units.len() {
            for j in 0..name_units.len() {
                let mut len = 0usize;
                while i + len < query_units.len()
                    && j + len < name_units.len()
                    && query_units[i + len] == name_units[j + len]
                {
                    len += 1;
                }
                if len > max_match {
                    max_match = len;
                }
            }
        }
        max_match as f64 / name_units.len() as f64
    };
    0.5 * score
}

/// Items matching `query`: case- and whitespace-insensitive subsequence match
/// (`isFuzzyMatch`) against the item's title or any keyword, stably sorted by
/// descending [`substring_match_score`] against the title when `query` is non-empty.
/// An empty query returns every item in menu order.
pub fn filter_slash_items(query: &str) -> Vec<&'static SlashItem> {
    filter_slash_items_for(query, true)
}

/// Like [`filter_slash_items`], omitting Database items when `allow_database` is false.
pub fn filter_slash_items_for(query: &str, allow_database: bool) -> Vec<&'static SlashItem> {
    filter_slash_items_with_caps(query, allow_database, true, true)
}

/// Like [`filter_slash_items_for`], omitting `Image` / `Attachment` / `Pdf` when the host has no picker.
pub fn filter_slash_items_with_caps(
    query: &str,
    allow_database: bool,
    can_pick_images: bool,
    can_pick_attachments: bool,
) -> Vec<&'static SlashItem> {
    filter_slash_items_in_context(
        query,
        allow_database,
        can_pick_images,
        can_pick_attachments,
        SlashContext::default(),
    )
}

/// Full capability + `disableWhen` context filtering for Slash items.
pub fn filter_slash_items_in_context(
    query: &str,
    allow_database: bool,
    can_pick_images: bool,
    can_pick_attachments: bool,
    context: SlashContext,
) -> Vec<&'static SlashItem> {
    let needle = slash_needle(query);
    let mut matched: Vec<&'static SlashItem> = SLASH_ITEMS
        .iter()
        .filter(|item| {
            slash_item_enabled(
                item,
                allow_database,
                can_pick_images,
                can_pick_attachments,
                &context,
            )
        })
        .filter(|item| needle.is_empty() || item.matches(&needle))
        .collect();
    if !needle.is_empty() {
        let search_str = query.trim_start();
        matched.sort_by(|a, b| {
            substring_match_score(b.title, search_str)
                .total_cmp(&substring_match_score(a.title, search_str))
        });
    }
    matched
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SlashRow {
    Header(&'static str),
    Item(usize),
}

/// Rows of the slash menu list as `(row, y, height)`, and the list's total height.
pub fn slash_rows(items: &[&'static SlashItem]) -> (Vec<(SlashRow, f32, f32)>, f32) {
    if items.is_empty() {
        return (Vec::new(), 0.0);
    }
    let mut rows = Vec::new();
    let mut y = 0.0;
    let mut group = "";
    for (index, item) in items.iter().enumerate() {
        if item.group != group {
            group = item.group;
            if index > 0 {
                y += SLASH_GROUP_GAP;
            }
            rows.push((SlashRow::Header(group), y, SLASH_HEADER_HEIGHT));
            y += SLASH_HEADER_HEIGHT;
        }
        rows.push((SlashRow::Item(index), y, SLASH_ITEM_HEIGHT));
        y += SLASH_ITEM_HEIGHT;
    }
    (rows, y)
}

/// Rows of the slash menu list for `query`: hides group headers while filtering.
pub fn slash_rows_for_query(
    items: &[&'static SlashItem],
    query: &str,
) -> (Vec<(SlashRow, f32, f32)>, f32) {
    if query.trim().is_empty() {
        return slash_rows(items);
    }
    if items.is_empty() {
        return (Vec::new(), 0.0);
    }
    let mut rows = Vec::with_capacity(items.len());
    let mut y = 0.0;
    for index in 0..items.len() {
        rows.push((SlashRow::Item(index), y, SLASH_ITEM_HEIGHT));
        y += SLASH_ITEM_HEIGHT;
    }
    (rows, y)
}

/// Rows of the slash menu list for top-level `entries`: hides group headers while filtering.
pub fn slash_rows_for_entries(
    entries: &[SlashEntry],
    query: &str,
) -> (Vec<(SlashRow, f32, f32)>, f32) {
    if entries.is_empty() {
        return (Vec::new(), 0.0);
    }
    if !query.trim().is_empty() {
        let mut rows = Vec::with_capacity(entries.len());
        let mut y = 0.0;
        for index in 0..entries.len() {
            rows.push((SlashRow::Item(index), y, SLASH_ITEM_HEIGHT));
            y += SLASH_ITEM_HEIGHT;
        }
        return (rows, y);
    }
    let mut rows = Vec::new();
    let mut y = 0.0;
    let mut group = "";
    for (index, entry) in entries.iter().enumerate() {
        if entry.group() != group {
            group = entry.group();
            if index > 0 {
                y += SLASH_GROUP_GAP;
            }
            rows.push((SlashRow::Header(group), y, SLASH_HEADER_HEIGHT));
            y += SLASH_HEADER_HEIGHT;
        }
        rows.push((SlashRow::Item(index), y, SLASH_ITEM_HEIGHT));
        y += SLASH_ITEM_HEIGHT;
    }
    (rows, y)
}

/// The open slash menu.
#[derive(Clone, Debug, PartialEq)]
pub struct SlashMenu {
    /// Block the menu acts on.
    pub block_id: String,
    /// UTF-16 offset in the block's text the menu was opened at.
    pub utf16_offset: usize,
    /// Live filter.
    pub query: String,
    /// Index of the active row among the visible entries.
    pub selected: usize,
    /// Whether the `Other Headings ▸` submenu is expanded (unfiltered desktop menu only).
    pub submenu_open: bool,
    /// Index of the active row inside the open submenu.
    pub submenu_selected: usize,
    /// Whether an editor typed the query into the document itself; the menu then shows no
    /// query row of its own.
    pub query_in_document: bool,
    /// Active container context for `disableWhen` filtering.
    pub context: SlashContext,
    /// Scheduler timestamp (ms) when the current `selected` row became active (for 800 ms preview).
    pub hover_since_ms: f64,
    /// Explicit world-space anchor; the caret of `utf16_offset` when absent.
    pub(super) anchor_world: Option<FlowRect>,
    pub(super) scroll: f32,
    pub(super) reveal_selected: bool,
    pub(super) presence: Presence,
    /// Screen-space box of the menu as last laid out.
    pub(super) rect: Option<FlowRect>,
    /// Screen-space box of the floating submenu as last laid out.
    pub(super) submenu_rect: Option<FlowRect>,
    /// Screen-space box of the 800 ms preview card as last laid out.
    pub(super) preview_rect: Option<FlowRect>,
}
