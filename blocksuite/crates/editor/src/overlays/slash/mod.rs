//! Slash `/` menu types, dynamic item builders, and menu state.
//! Filtering, scoring, and row layout live in `slash/matching.rs`;
//! item definitions live in `slash_items.rs`; the 800 ms preview card lives in `slash_preview.rs`.

mod matching;

use std::collections::HashMap;

use blocksuite_playground_doc::{
    read::{
        BlockContent, ExternalEmbedKind, PageSnapshot, SurfaceElementKind, TextAlign as BlockAlign,
    },
    schema::{BlockSpec, ListType, ParagraphType},
};

use crate::{
    block_flow::{FlowRect, civil_from_days},
    i18n::{self, Locale},
};

use super::*;

pub use super::slash_items::{
    FORMAT_TURN_INTO_IDS, OTHER_HEADINGS_SUBMENU_ID, SLASH_ITEMS, SlashEntry, SlashItem,
    slash_group_title, slash_item_by_id, slash_item_const, slash_submenu_items,
};
pub use super::slash_preview::SLASH_PREVIEW_DELAY_MS;
pub use matching::{
    filter_slash_items, filter_slash_items_for, filter_slash_items_in_context,
    filter_slash_items_with_caps, slash_entries_for, slash_entries_in_context,
    slash_entries_with_caps, slash_rows, slash_rows_for_entries, slash_rows_for_query,
};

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
    /// Language of the shown titles and descriptions. The filter matches the titles in it.
    pub locale: Locale,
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

    /// The shown `Frame: <title>` or `Group: <title>` row name in `locale`.
    pub fn name(&self, locale: Locale) -> String {
        if self.ref_flavour == "affine:frame" {
            i18n::editor_slash_menu_frame_row(locale, &self.title)
        } else {
            i18n::editor_slash_menu_group_row(locale, &self.title)
        }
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
        blocksuite_playground_doc::wasm_sort::sort_by_key(&mut ordered_frames, |(key, _)| *key);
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

/// The frames in presentation order, then the first surface's groups in registration order,
/// with their row names in `locale`.
pub fn slash_surface_refs(snapshot: &PageSnapshot, locale: Locale) -> Vec<SlashSurfaceRef> {
    registered_surface_refs(snapshot, SurfaceRefFrameOrder::Presentation)
        .map(|target| SlashSurfaceRef {
            row_id: target.row_id(),
            title: target.name(locale),
            icon: target.icon,
            reference: target.id.to_owned(),
            ref_flavour: target.ref_flavour,
        })
        .collect()
}

/// Build the live [`SlashContext`] for `block_id` against `snapshot`, shared between
/// typed-slash opening (`require_match` validation) and overlay rendering.
pub fn slash_context_for_block(
    snapshot: &PageSnapshot,
    block_id: &str,
    in_edgeless_canvas: bool,
    flatten_submenus: bool,
    calendar_now: Option<(i64, i32)>,
    host_actions: &[HostAction],
    locale: Locale,
) -> SlashContext {
    let mut in_edgeless_text = false;
    if let Some(root) = snapshot.root.as_ref() {
        let mut cur: &str = block_id;
        loop {
            if let Some(node) = snapshot.block(cur)
                && node.flavour == "affine:edgeless-text"
            {
                in_edgeless_text = true;
                break;
            }
            let Some((parent, _)) = super::find_parent(root, cur) else {
                break;
            };
            cur = parent.id.as_str();
        }
    }
    SlashContext {
        in_edgeless_text,
        in_edgeless_canvas,
        flatten_submenus,
        surface_refs: slash_surface_refs(snapshot, locale),
        calendar_now,
        host_actions: host_actions.to_vec(),
        locale,
    }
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

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SlashRow {
    Header(&'static str),
    Item(usize),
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
