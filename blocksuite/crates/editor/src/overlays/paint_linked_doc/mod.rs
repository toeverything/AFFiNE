//! `@` / `[[` linked-document picker (`overlay.linked_doc_menu`):
//! scrollable matched documents + `More` expansion, `Journal` dynamic date group
//! (`@today`/`@tomorrow`/`@yesterday`/`YYYY-MM-DD`), `New` group (`Page` + `Edgeless`)
//! with divider, active `@query` `.input-mask` highlight, long-title `…` ellipsis, and
//! `affine:table` cell anchoring.

use ui::{AnyElement, Context};

use crate::{
    block_flow::{FlowRect, civil_from_days},
    directory::JournalDay,
    i18n::{self, Key},
    theme::Palette,
};

mod date_picker;
mod render;

pub use date_picker::{LinkedDocDatePickerAction, LinkedDocDatePickerState};

use super::{
    OverlayEvent, OverlayHost, OverlayScene, Overlays, POPOVER_EDGE_MARGIN, POPOVER_GAP, Placement,
    Presence, SLASH_MENU_RADIUS, SLASH_SCROLL_GUTTER, caret_world_rect, emit, icon, place,
    place_popover, placed_overlay_panel,
};

/// Maximum number of documents shown in the first group before folding into `N more docs`.
pub const LINKED_DOC_MAX_DISPLAY: usize = 3;
/// Cap matching JS `at-menu` (`overflowCount > 100 ? '100+' : overflowCount`).
pub const LINKED_DOC_MORE_COUNT_CAP: usize = 100;
const LINKED_DOC_MENU_WIDTH: f32 = 276.0;
const LINKED_DOC_MENU_PADDING: f32 = 8.0;
const LINKED_DOC_MAX_HEIGHT: f32 = 390.0;
/// Maximum height of the scrollable `@` linked-document list before internal scrolling kicks in.
const LINKED_DOC_LIST_MAX_HEIGHT: f32 = LINKED_DOC_MAX_HEIGHT - 2.0 * LINKED_DOC_MENU_PADDING;
const LINKED_DOC_HEADER_HEIGHT: f32 = 30.0;
const LINKED_DOC_ITEM_HEIGHT: f32 = 30.0;
const LINKED_DOC_TOUCH_ITEM_HEIGHT: f32 = 44.0;
const LINKED_DOC_ROW_GAP: f32 = 4.0;
const LINKED_DOC_DIVIDER_HEIGHT: f32 = 9.0;
const LINKED_DOC_MAX_TITLE_CHARS: usize = 26;

/// One dynamic Journal date entry in the `@` linked-doc menu.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkedDocJournalItem {
    /// Display alias (`Today`, `Tomorrow`, `Yesterday`), or `None` for non-adjacent dates.
    pub label: Option<Key>,
    /// Calendar polarity used to choose the JS journal link icon.
    pub relative: JournalDay,
    /// Canonical ISO date title (`"YYYY-MM-DD"`).
    pub date_title: String,
    pub year: i32,
    pub month: u32,
    pub day: u32,
}

impl LinkedDocJournalItem {
    /// Localized display text matching JS `i18nTime(..., { absolute: { accuracy: 'day' } })`.
    pub fn display_text(&self, locale: ui_i18n::Locale) -> String {
        let date = self.formatted_date(locale);
        match self.label {
            Some(label) => {
                let prefix = i18n::editor_linked_doc_menu_journal_alias(locale, &label.t(locale));
                format!("{prefix}{date}")
            }
            None => date,
        }
    }

    /// Formatted `MMM D, YYYY` date string in `locale`.
    pub fn formatted_date(&self, locale: ui_i18n::Locale) -> String {
        let month = crate::database::month_abbr(self.month).t(locale);
        i18n::editor_linked_doc_menu_journal_date(locale, &month, &self.day, &self.year)
    }
}

/// Selectable row inside the `@` linked-document picker.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LinkedDocRowKind {
    Doc(usize),
    More,
    Member(usize),
    InviteMembers,
    MoreMembers,
    Journal(LinkedDocJournalItem),
    DatePicker,
    CreatePage,
    CreateEdgeless,
    Import,
}

/// Active `@` linked-document menu state populated from [`crate::directory::WorkspaceDocDirectory`].
#[derive(Clone, Debug, PartialEq)]
pub struct LinkedDocMenuState {
    pub block_id: String,
    /// When triggered inside an `affine:table` cell, holds `(row_id, column_id)`.
    pub table_cell: Option<(String, String)>,
    pub utf16_offset: usize,
    pub query: String,
    pub query_in_document: bool,
    pub selected: usize,
    pub selection_explicit: bool,
    pub scroll: f32,
    pub reveal_selected: bool,
    pub expanded: bool,
    pub members_expanded: bool,
    pub member_request: u64,
    pub members_has_more: bool,
    pub members_loading: bool,
    pub members_raw_count: usize,
    pub can_invite_members: bool,
    /// Whether the active host can import files into workspace docs from `@` -> `Import`.
    pub can_import: bool,
    /// True under touch / mobile form factors to preserve `>= 44 pt` row targets.
    pub is_touch: bool,
    /// Deterministic local calendar clock `(utc_epoch_ms, utc_offset_minutes)`.
    pub calendar_now: (i64, i32),
    pub results: crate::directory::DocQueryPage,
    pub members: Vec<crate::directory::EditorMemberSummary>,
    pub presence: Presence,
    pub rect: Option<FlowRect>,
}

impl LinkedDocMenuState {
    pub fn row_identity(&self, kind: &LinkedDocRowKind) -> String {
        match kind {
            LinkedDocRowKind::Member(index) => format!("member:{}", self.members[*index].id),
            LinkedDocRowKind::Doc(index) => {
                format!("doc:{}", self.results.items[*index].doc.id.as_str())
            }
            other => format!("{other:?}"),
        }
    }

    pub fn default_selection(&self) -> usize {
        if !self.query.trim().is_empty() && self.results.items.is_empty() && self.members.is_empty()
        {
            return self
                .rows()
                .iter()
                .position(|row| *row == LinkedDocRowKind::CreatePage)
                .unwrap_or(0);
        }
        0
    }

    pub fn visible_doc_count(&self) -> usize {
        if !self.query.trim().is_empty() && self.expanded {
            self.results.items.len()
        } else {
            self.results.items.len().min(LINKED_DOC_MAX_DISPLAY)
        }
    }

    pub fn has_more_row(&self) -> bool {
        !self.query.trim().is_empty()
            && (self.results.next_cursor.is_some()
                || (!self.expanded && self.results.items.len() > LINKED_DOC_MAX_DISPLAY))
    }

    pub fn more_docs_remaining_count(&self) -> Option<u64> {
        let remaining = if self.expanded || self.query.trim().is_empty() {
            0
        } else {
            self.results
                .items
                .len()
                .saturating_sub(LINKED_DOC_MAX_DISPLAY)
        };
        if remaining > LINKED_DOC_MORE_COUNT_CAP
            || (self.results.next_cursor.is_some() && remaining >= LINKED_DOC_MORE_COUNT_CAP)
            || (self.expanded && self.results.next_cursor.is_some())
        {
            None
        } else {
            Some(remaining as u64)
        }
    }

    pub fn more_docs_count_text(&self) -> String {
        match self.more_docs_remaining_count() {
            Some(remaining) => remaining.to_string(),
            None => format!("{LINKED_DOC_MORE_COUNT_CAP}+"),
        }
    }

    pub fn visible_member_count(&self) -> usize {
        if self.members_expanded {
            self.members.len()
        } else {
            self.members.len().min(LINKED_DOC_MAX_DISPLAY)
        }
    }

    fn members_hidden(&self) -> bool {
        !self.is_touch
            && !self.query.is_empty()
            && !self.members_loading
            && self.members_raw_count == 0
    }

    pub fn shows_invite_members(&self) -> bool {
        self.can_invite_members
            && !self.members_hidden()
            && (self.members_expanded || self.members.len() < LINKED_DOC_MAX_DISPLAY)
    }

    pub fn has_more_members_row(&self) -> bool {
        self.members_has_more
            || (!self.members_expanded
                && self.members.len() + usize::from(self.can_invite_members)
                    > LINKED_DOC_MAX_DISPLAY)
    }

    pub fn more_members_remaining_count(&self) -> Option<u64> {
        let remaining = self
            .members
            .len()
            .saturating_sub(self.visible_member_count());
        if remaining > LINKED_DOC_MORE_COUNT_CAP {
            None
        } else {
            Some(remaining as u64)
        }
    }

    pub fn more_members_count_text(&self) -> String {
        match self.more_members_remaining_count() {
            Some(remaining) => remaining.to_string(),
            None => format!("{LINKED_DOC_MORE_COUNT_CAP}+"),
        }
    }

    /// Ordered selectable rows: up to 3 docs (expandable on non-empty queries via `More`),
    /// `Mention Members` (up to 3, expandable via `MoreMembers`), dynamic `Journal` entries,
    /// `DatePicker`, and the `New` group (`Page`, `Edgeless`, `Import`).
    pub fn rows(&self) -> Vec<LinkedDocRowKind> {
        let visible_docs = self.visible_doc_count();
        let visible_members = self.visible_member_count();
        let mut out = Vec::with_capacity(visible_docs + visible_members + 10);
        for i in 0..visible_docs {
            out.push(LinkedDocRowKind::Doc(i));
        }
        if self.has_more_row() {
            out.push(LinkedDocRowKind::More);
        }
        for i in 0..visible_members {
            out.push(LinkedDocRowKind::Member(i));
        }
        if self.shows_invite_members() {
            out.push(LinkedDocRowKind::InviteMembers);
        }
        if self.has_more_members_row() {
            out.push(LinkedDocRowKind::MoreMembers);
        }
        for j in linked_doc_journal_entries(&self.query, self.calendar_now.0, self.calendar_now.1) {
            out.push(LinkedDocRowKind::Journal(j));
        }
        out.push(LinkedDocRowKind::DatePicker);
        out.push(LinkedDocRowKind::CreatePage);
        out.push(LinkedDocRowKind::CreateEdgeless);
        if self.can_import {
            out.push(LinkedDocRowKind::Import);
        }
        out
    }

    /// Total selectable rows without heap allocation.
    pub fn row_count(&self) -> usize {
        self.visible_doc_count()
            + usize::from(self.has_more_row())
            + self.visible_member_count()
            + usize::from(self.shows_invite_members())
            + usize::from(self.has_more_members_row())
            + linked_doc_journal_count(&self.query, self.calendar_now.0, self.calendar_now.1)
            + 1
            + 2
            + usize::from(self.can_import)
    }
}

pub(super) fn local_today_days(utc_epoch_ms: i64, utc_offset_minutes: i32) -> i64 {
    let local_ms = utc_epoch_ms.saturating_add(i64::from(utc_offset_minutes) * 60_000);
    local_ms.div_euclid(1_000).div_euclid(86_400)
}

fn format_iso_date(days: i64) -> String {
    let (y, m, d) = civil_from_days(days);
    format!("{y:04}-{m:02}-{d:02}")
}

fn format_iso_date_stack(days: i64) -> Option<[u8; 10]> {
    let (y, m, d) = civil_from_days(days);
    if !(0..=9999).contains(&y) || !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    let y = y as u32;
    Some([
        b'0' + (y / 1000) as u8,
        b'0' + ((y / 100) % 10) as u8,
        b'0' + ((y / 10) % 10) as u8,
        b'0' + (y % 10) as u8,
        b'-',
        b'0' + (m / 10) as u8,
        b'0' + (m % 10) as u8,
        b'-',
        b'0' + (d / 10) as u8,
        b'0' + (d % 10) as u8,
    ])
}

struct StackDateBuf {
    bytes: [u8; 24],
    len: usize,
}

impl StackDateBuf {
    fn as_bytes(&self) -> &[u8] {
        self.bytes.get(..self.len).unwrap_or(&[])
    }
}

impl core::fmt::Write for StackDateBuf {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        let src = s.as_bytes();
        let avail = self.bytes.len().saturating_sub(self.len);
        let n = src.len().min(avail);
        if let Some(dst) = self.bytes.get_mut(self.len..self.len + n)
            && let Some(part) = src.get(..n)
        {
            dst.copy_from_slice(part);
            self.len += n;
        }
        Ok(())
    }
}

fn starts_with_ignore_ascii_case(haystack: &[u8], prefix: &[u8]) -> bool {
    haystack
        .get(..prefix.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
}

fn iso_date_starts_with(days: i64, query_ascii: &[u8]) -> bool {
    if let Some(buf) = format_iso_date_stack(days) {
        return starts_with_ignore_ascii_case(&buf, query_ascii);
    }
    let (y, m, d) = civil_from_days(days);
    let mut buf = StackDateBuf {
        bytes: [0; 24],
        len: 0,
    };
    let _ = core::fmt::Write::write_fmt(&mut buf, format_args!("{y:04}-{m:02}-{d:02}"));
    starts_with_ignore_ascii_case(buf.as_bytes(), query_ascii)
}

fn days_in_month(year: i32, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if (year % 4 == 0 && year % 100 != 0) || year % 400 == 0 => 29,
        2 => 28,
        _ => 0,
    }
}

fn parse_explicit_iso_date_ymd(raw: &str) -> Option<(i32, u32, u32)> {
    let mut parts = raw.split('-');
    let y: i32 = parts.next()?.parse().ok()?;
    let m: u32 = parts.next()?.parse().ok()?;
    let d: u32 = parts.next()?.parse().ok()?;
    if parts.next().is_some()
        || !(1900..=2999).contains(&y)
        || !(1..=12).contains(&m)
        || d < 1
        || d > days_in_month(y, m)
    {
        return None;
    }
    Some((y, m, d))
}

fn linked_doc_journal_count(query: &str, utc_epoch_ms: i64, utc_offset_minutes: i32) -> usize {
    let q = query.trim();
    if q.is_empty() {
        return 1;
    }
    if !q.is_ascii() {
        return 0;
    }
    if parse_explicit_iso_date_ymd(q).is_some() {
        return 1;
    }
    let qb = q.as_bytes();
    let today_days = local_today_days(utc_epoch_ms, utc_offset_minutes);
    let journal_prefix = starts_with_ignore_ascii_case(b"journal", qb);
    let mut count = 0;
    if journal_prefix
        || starts_with_ignore_ascii_case(b"today", qb)
        || iso_date_starts_with(today_days, qb)
    {
        count += 1;
    }
    if journal_prefix
        || starts_with_ignore_ascii_case(b"tomorrow", qb)
        || iso_date_starts_with(today_days + 1, qb)
    {
        count += 1;
    }
    if journal_prefix
        || starts_with_ignore_ascii_case(b"yesterday", qb)
        || iso_date_starts_with(today_days - 1, qb)
    {
        count += 1;
    }
    count
}

fn make_journal_item(days: i64, today_days: i64) -> LinkedDocJournalItem {
    let (y, m, d) = civil_from_days(days);
    let (label, relative) = if days == today_days {
        (Some(Key::EditorCommonToday), JournalDay::Today)
    } else if days == today_days + 1 {
        (Some(Key::EditorCommonTomorrow), JournalDay::Future)
    } else if days == today_days - 1 {
        (Some(Key::EditorCommonYesterday), JournalDay::Past)
    } else {
        let relative = if days < today_days {
            JournalDay::Past
        } else {
            JournalDay::Future
        };
        (None, relative)
    };
    LinkedDocJournalItem {
        label,
        relative,
        date_title: format!("{y:04}-{m:02}-{d:02}"),
        year: y as i32,
        month: m,
        day: d,
    }
}

/// Compute dynamic `Journal` date entries for `query` using the deterministic local calendar clock.
pub fn linked_doc_journal_entries(
    query: &str,
    utc_epoch_ms: i64,
    utc_offset_minutes: i32,
) -> Vec<LinkedDocJournalItem> {
    let trimmed = query.trim();
    let today_days = local_today_days(utc_epoch_ms, utc_offset_minutes);
    if trimmed.is_empty() {
        return vec![make_journal_item(today_days, today_days)];
    }
    if !trimmed.is_ascii() {
        return Vec::new();
    }
    let today_str = format_iso_date(today_days);
    let tomorrow_str = format_iso_date(today_days + 1);
    let yesterday_str = format_iso_date(today_days - 1);

    let q = trimmed.to_ascii_lowercase();
    let mut out = Vec::new();
    if let Some((y, m, d)) = parse_explicit_iso_date_ymd(&q) {
        let explicit_days = crate::database::days_from_civil(y, m, d);
        out.push(make_journal_item(explicit_days, today_days));
        return out;
    }
    if "today".starts_with(&q) || "journal".starts_with(&q) || today_str.starts_with(&q) {
        out.push(make_journal_item(today_days, today_days));
    }
    if "tomorrow".starts_with(&q) || "journal".starts_with(&q) || tomorrow_str.starts_with(&q) {
        out.push(make_journal_item(today_days + 1, today_days));
    }
    if "yesterday".starts_with(&q) || "journal".starts_with(&q) || yesterday_str.starts_with(&q) {
        out.push(make_journal_item(today_days - 1, today_days));
    }
    out
}

fn truncate_with_ellipsis(text: &str, max_chars: usize) -> (String, bool) {
    let mut chars = text.chars();
    let mut out = String::new();
    for _ in 0..max_chars {
        match chars.next() {
            Some(ch) => out.push(ch),
            None => return (out, false),
        }
    }
    if chars.next().is_some() {
        out.pop();
        out.push('\u{2026}');
        (out, true)
    } else {
        (out, false)
    }
}

enum VisualRow {
    /// A group header: its snapshot id segment and its localized title.
    Header(&'static str, String),
    Divider,
    Selectable {
        index: usize,
        kind: LinkedDocRowKind,
    },
}

fn build_visual_rows(
    rows: &[LinkedDocRowKind],
    query: &str,
    locale: ui_i18n::Locale,
    is_touch: bool,
) -> (Vec<(VisualRow, f32, f32)>, f32) {
    let mut out = Vec::with_capacity(rows.len() + 6);
    let mut y = 0.0_f32;
    let mut emitted_docs_header = false;
    let mut emitted_members_header = false;
    let mut emitted_journal_header = false;
    let mut emitted_new_header = false;
    let item_h = if is_touch {
        LINKED_DOC_TOUCH_ITEM_HEIGHT
    } else {
        LINKED_DOC_ITEM_HEIGHT
    };
    let trimmed = query.trim();
    let docs_header_title = if trimmed.is_empty() {
        Key::EditorLinkedDocMenuRecent.t(locale).to_string()
    } else {
        i18n::editor_linked_doc_menu_search_for(locale, &trimmed)
    };
    let docs_header_id = if trimmed.is_empty() {
        "recent"
    } else {
        "link_to_doc"
    };

    for (index, kind) in rows.iter().enumerate() {
        match kind {
            LinkedDocRowKind::Doc(_) | LinkedDocRowKind::More => {
                if !emitted_docs_header {
                    emitted_docs_header = true;
                    out.push((
                        VisualRow::Header(docs_header_id, docs_header_title.clone()),
                        y,
                        LINKED_DOC_HEADER_HEIGHT,
                    ));
                    y += LINKED_DOC_HEADER_HEIGHT + LINKED_DOC_ROW_GAP;
                } else {
                    y += LINKED_DOC_ROW_GAP;
                }
            }
            LinkedDocRowKind::Member(_)
            | LinkedDocRowKind::InviteMembers
            | LinkedDocRowKind::MoreMembers => {
                if !emitted_members_header {
                    emitted_members_header = true;
                    if y > 0.0 {
                        out.push((VisualRow::Divider, y, LINKED_DOC_DIVIDER_HEIGHT));
                        y += LINKED_DOC_DIVIDER_HEIGHT;
                    }
                    out.push((
                        VisualRow::Header(
                            "mention_members",
                            Key::EditorLinkedDocMenuMentionMembers.t(locale).to_string(),
                        ),
                        y,
                        LINKED_DOC_HEADER_HEIGHT,
                    ));
                    y += LINKED_DOC_HEADER_HEIGHT + LINKED_DOC_ROW_GAP;
                } else {
                    y += LINKED_DOC_ROW_GAP;
                }
            }
            LinkedDocRowKind::Journal(_) | LinkedDocRowKind::DatePicker => {
                if !emitted_journal_header {
                    emitted_journal_header = true;
                    if y > 0.0 {
                        out.push((VisualRow::Divider, y, LINKED_DOC_DIVIDER_HEIGHT));
                        y += LINKED_DOC_DIVIDER_HEIGHT;
                    }
                    out.push((
                        VisualRow::Header(
                            "journal",
                            Key::EditorLinkedDocMenuJournal.t(locale).to_string(),
                        ),
                        y,
                        LINKED_DOC_HEADER_HEIGHT,
                    ));
                    y += LINKED_DOC_HEADER_HEIGHT + LINKED_DOC_ROW_GAP;
                } else {
                    y += LINKED_DOC_ROW_GAP;
                }
            }
            LinkedDocRowKind::CreatePage
            | LinkedDocRowKind::CreateEdgeless
            | LinkedDocRowKind::Import => {
                if !emitted_new_header {
                    emitted_new_header = true;
                    if y > 0.0 {
                        out.push((VisualRow::Divider, y, LINKED_DOC_DIVIDER_HEIGHT));
                        y += LINKED_DOC_DIVIDER_HEIGHT;
                    }
                    out.push((
                        VisualRow::Header("new", Key::EditorLinkedDocMenuNew.t(locale).to_string()),
                        y,
                        LINKED_DOC_HEADER_HEIGHT,
                    ));
                    y += LINKED_DOC_HEADER_HEIGHT + LINKED_DOC_ROW_GAP;
                } else {
                    y += LINKED_DOC_ROW_GAP;
                }
            }
        }
        out.push((
            VisualRow::Selectable {
                index,
                kind: kind.clone(),
            },
            y,
            item_h,
        ));
        y += item_h;
    }
    (out, y)
}

/// Screen-space anchor rect for the `@` trigger in `block_id` (or its table cell).
pub fn linked_doc_anchor(
    overlays: &Overlays,
    scene: &OverlayScene<'_>,
    block_id: &str,
    table_cell: Option<&(String, String)>,
    utf16_offset: usize,
) -> Option<FlowRect> {
    let world = overlays
        .linked_doc_anchor_world(scene, block_id, table_cell, utf16_offset)
        .filter(|r| scene.anchor_visible(r))?;
    Some(scene.world_to_screen(&world))
}

impl Overlays {
    fn linked_doc_anchor_world(
        &self,
        scene: &OverlayScene<'_>,
        block_id: &str,
        table_cell: Option<&(String, String)>,
        utf16_offset: usize,
    ) -> Option<FlowRect> {
        if let Some((row_id, col_id)) = table_cell {
            let block = scene.layout.block(block_id)?;
            let hit = block.body.table_cells.find(row_id, col_id)?;
            let scroll_x = self.code_scroll_x(block_id);
            let (cx, line) = hit.text.caret(utf16_offset);
            let lh = hit.text.line_height();
            return Some(FlowRect::new(
                block.x + hit.text_origin.0 - scroll_x + cx,
                block.y + hit.text_origin.1 + line as f32 * lh,
                1.5,
                lh,
            ));
        }
        caret_world_rect(scene.layout, block_id, utf16_offset)
    }

    pub(super) fn render_linked_doc<V: OverlayHost>(
        &mut self,
        scene: &OverlayScene<'_>,
        palette: &Palette,
        now_ms: f64,
        cx: &mut Context<V>,
    ) -> Vec<AnyElement> {
        render::render_linked_doc(self, scene, palette, now_ms, cx)
    }

    pub(super) fn render_linked_doc_date_picker<V: OverlayHost>(
        &mut self,
        scene: &OverlayScene<'_>,
        palette: &Palette,
        now_ms: f64,
        cx: &mut Context<V>,
    ) -> Vec<AnyElement> {
        date_picker::render_linked_doc_date_picker(self, scene, palette, now_ms, cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::directory::{
        DocQueryPage, EditorDocId, EditorDocMode, EditorDocSummary, MatchedDocSummary,
    };

    fn make_doc(index: usize) -> MatchedDocSummary {
        MatchedDocSummary {
            doc: EditorDocSummary {
                id: EditorDocId::new(format!("doc-{index}")),
                title: format!("Document {index}"),
                mode: if index.is_multiple_of(2) {
                    EditorDocMode::Page
                } else {
                    EditorDocMode::Edgeless
                },
                updated_at_ms: 0,
            },
            score: 0.0,
            title_highlights: Vec::new(),
        }
    }

    fn make_menu(
        query: &str,
        doc_count: usize,
        has_more: bool,
        expanded: bool,
        can_import: bool,
        calendar_now: (i64, i32),
    ) -> LinkedDocMenuState {
        LinkedDocMenuState {
            block_id: "p1".to_string(),
            table_cell: None,
            utf16_offset: 0,
            query: query.to_string(),
            query_in_document: true,
            selected: 0,
            selection_explicit: false,
            scroll: 0.0,
            reveal_selected: false,
            expanded,
            members_expanded: false,
            member_request: 1,
            members_has_more: false,
            members_loading: false,
            members_raw_count: 0,
            can_invite_members: false,
            can_import,
            is_touch: false,
            calendar_now,
            results: DocQueryPage {
                items: (0..doc_count).map(make_doc).collect(),
                next_cursor: has_more.then(|| "cursor-next".to_string()),
                cancelled: false,
            },
            members: Vec::new(),
            presence: Presence::opening(0.0),
            rect: None,
        }
    }

    #[test]
    fn invite_members_obeys_permission_query_visibility_and_fold() {
        for (query, touch, loading, allowed, visible) in [
            ("", false, false, false, false),
            ("", false, false, true, true),
            ("xy", false, false, true, false),
            ("xy", false, true, true, true),
            ("xy", true, false, true, true),
            ("xy", true, false, false, false),
        ] {
            let mut menu = make_menu(query, 0, false, false, false, (0, 0));
            menu.is_touch = touch;
            menu.members_loading = loading;
            menu.can_invite_members = allowed;
            let rows = menu.rows();
            assert_eq!(rows.contains(&LinkedDocRowKind::InviteMembers), visible);
            menu.members_has_more = true;
            assert!(menu.has_more_members_row());
            menu.members_has_more = false;
            assert_eq!(menu.row_count(), rows.len());
            if !query.is_empty() {
                assert_eq!(rows[menu.default_selection()], LinkedDocRowKind::CreatePage);
            }
        }
        let mut menu = make_menu("", 0, false, false, false, (0, 0));
        menu.can_invite_members = true;
        menu.members = (0..3)
            .map(|id| crate::directory::EditorMemberSummary {
                id: id.to_string(),
                name: id.to_string(),
                avatar_url: None,
            })
            .collect();
        assert!(menu.has_more_members_row());
        assert!(!menu.shows_invite_members());
        menu.members_expanded = true;
        assert!(!menu.has_more_members_row());
        assert!(menu.shows_invite_members());
    }

    #[test]
    fn row_count_matches_rows_len_across_queries_clocks_and_pagination() {
        // 2026-12-09 12:00:00 UTC, 2026-12-31 23:30:00 UTC (year rollover under +480),
        // 2024-02-29 12:00:00 UTC (leap day), and extreme out-of-range timestamps.
        let clocks: [(i64, i32); 7] = [
            (1_796_817_600_000, 0),
            (1_796_817_600_000, 480),
            (1_798_759_800_000, 0),
            (1_798_759_800_000, 480),
            (1_798_759_800_000, -300),
            (1_709_208_000_000, 0),
            (i64::MIN / 4, 0),
        ];
        let queries = [
            "",
            "   ",
            "\t\n",
            "\u{3000}",
            "2",
            "20",
            "2026",
            "2026-",
            "2026-12",
            "2026-12-0",
            "2026-12-08",
            "2026-12-09",
            "2026-12-10",
            "2026-12-11",
            "2026-12-31",
            "2027",
            "2027-01-01",
            "2024-02-29",
            "2026-02-29",
            "2026-02-31",
            "2026-04-31",
            "2026-13-01",
            "2026-00-01",
            "2026-01-00",
            "1899-12-31",
            "1900-01-01",
            "2999-12-31",
            "3000-01-01",
            "2026-1-5",
            "+2026-12-09",
            "  2026-12-09  ",
            "2026-12-09-01",
            "2026--09",
            "t",
            "T",
            "to",
            "ToD",
            "today",
            "TODAY",
            "tom",
            "tomorrow",
            "y",
            "YESTERDAY",
            "j",
            "Jour",
            "journal",
            "  ToM  ",
            "todays",
            "nomatch",
            "文档",
            "今天",
            "📝",
            "🚀",
            "2026年",
            "today中文",
            "café",
            "-",
            "-1",
        ];

        for clock in clocks {
            for query in queries {
                let expected_journals = linked_doc_journal_entries(query, clock.0, clock.1).len();
                assert_eq!(
                    linked_doc_journal_count(query, clock.0, clock.1),
                    expected_journals,
                    "journal count mismatch for query={query:?} clock={clock:?}"
                );
            }
        }

        // Cross-product with doc counts, More pagination, and expanded toggle.
        let sample_queries = [
            "",
            "2026",
            "2026-12",
            "2026-12-09",
            "2026-02-31",
            "journal",
            "文档",
            "📝",
            "nomatch",
        ];
        for doc_count in [0, 1, 3, 4, 5, 103, 104] {
            for has_more in [false, true] {
                for expanded in [false, true] {
                    for can_import in [false, true] {
                        for query in sample_queries {
                            let menu = make_menu(
                                query,
                                doc_count,
                                has_more,
                                expanded,
                                can_import,
                                (1_796_817_600_000, 0),
                            );
                            assert_eq!(
                                menu.row_count(),
                                menu.rows().len(),
                                "row_count mismatch: docs={doc_count} more={has_more} expanded={expanded} import={can_import} query={query:?}"
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn linked_doc_parity_layout_headers_more_count_and_journal_format() {
        let locale = ui_i18n::Locale::default();
        // 2026-12-09 12:00 UTC -> local 2026-12-09.
        let now_ms = 1_796_817_600_000_i64;
        let menu = make_menu("", 5, false, false, true, (now_ms, 0));
        let rows = menu.rows();
        assert_eq!(
            rows.iter()
                .filter(|r| matches!(r, LinkedDocRowKind::Doc(_)))
                .count(),
            3
        );
        assert!(
            !rows.iter().any(|r| matches!(r, LinkedDocRowKind::More)),
            "empty query Recent must not render N more docs"
        );
        assert_eq!(menu.more_docs_count_text(), "0");
        let search5 = make_menu("sync", 5, false, false, true, (now_ms, 0));
        assert!(
            search5
                .rows()
                .iter()
                .any(|r| matches!(r, LinkedDocRowKind::More))
        );
        assert_eq!(search5.more_docs_count_text(), "2");
        assert!(
            rows.iter()
                .any(|r| matches!(r, LinkedDocRowKind::DatePicker))
        );
        assert!(rows.iter().any(|r| matches!(r, LinkedDocRowKind::Import)));
        let (visual, _) = build_visual_rows(&rows, "", locale, false);
        assert!(matches!(
            &visual[0].0,
            VisualRow::Header("recent", title) if title == "Recent"
        ));
        let item_ys: Vec<(f32, f32)> = visual
            .iter()
            .filter_map(|(r, y, h)| matches!(r, VisualRow::Selectable { .. }).then_some((*y, *h)))
            .collect();
        assert_eq!(item_ys[0].1, 30.0);
        assert_eq!(item_ys[1].0 - item_ys[0].0, 34.0);

        // Touch keeps >= 44pt item height.
        let (touch_visual, _) = build_visual_rows(&rows, "", locale, true);
        let touch_h = touch_visual
            .iter()
            .find_map(|(r, _, h)| matches!(r, VisualRow::Selectable { .. }).then_some(*h))
            .unwrap();
        assert!(touch_h >= 44.0);

        // 104 docs -> 101 hidden -> "100+".
        let over_100 = make_menu("sync", 104, false, false, false, (now_ms, 0));
        assert_eq!(over_100.more_docs_count_text(), "100+");
        assert_eq!(over_100.more_docs_remaining_count(), None);
        assert_eq!(
            crate::i18n::editor_linked_doc_menu_more_docs_hint(locale, 1),
            "1 more doc"
        );
        assert_eq!(
            crate::i18n::editor_linked_doc_menu_more_docs_hint(locale, 2),
            "2 more docs"
        );
        assert_eq!(
            crate::i18n::editor_linked_doc_menu_more_docs_hint_capped(
                locale,
                &LINKED_DOC_MORE_COUNT_CAP
            ),
            "100+ more docs"
        );
        assert_eq!(
            crate::i18n::editor_linked_doc_menu_more_members_hint(locale, 1),
            "1 more member"
        );
        assert_eq!(
            crate::i18n::editor_linked_doc_menu_more_members_hint(locale, 3),
            "3 more members"
        );
        assert_eq!(
            crate::i18n::editor_linked_doc_menu_more_members_hint_capped(
                locale,
                &LINKED_DOC_MORE_COUNT_CAP
            ),
            "100+ more members"
        );
        let (search_visual, _) = build_visual_rows(&over_100.rows(), "sync", locale, false);
        assert!(matches!(
            &search_visual[0].0,
            VisualRow::Header("link_to_doc", title) if title == "Search for \"sync\""
        ));

        // Journal date format: alias + month day, year vs plain date for arbitrary day.
        let today_items = linked_doc_journal_entries("today", now_ms, 0);
        assert_eq!(today_items.len(), 1);
        assert_eq!(today_items[0].display_text(locale), "Today, Dec 9, 2026");
        assert_eq!(today_items[0].relative, JournalDay::Today);

        let specific_items = linked_doc_journal_entries("2026-12-02", now_ms, 0);
        assert_eq!(specific_items.len(), 1);
        assert_eq!(specific_items[0].display_text(locale), "Dec 2, 2026");
        assert_eq!(specific_items[0].label, None);
        assert_eq!(specific_items[0].relative, JournalDay::Past);
    }

    #[test]
    fn stack_iso_date_matches_heap_format_across_calendar_boundaries() {
        // Test epoch day 0 (1970-01-01), year 0000, year 9999, leap days, and negative/5-digit years.
        for days in [
            -719_528, -1, 0, 19_782, 20_796, 2_932_896, -1_000_000, 4_000_000,
        ] {
            let formatted = format_iso_date(days);
            if let Some(stack) = format_iso_date_stack(days) {
                assert_eq!(stack.as_slice(), formatted.as_bytes());
            }
            for prefix_len in 1..=formatted.len() {
                let prefix = &formatted.as_bytes()[..prefix_len];
                assert!(iso_date_starts_with(days, prefix));
            }
            assert!(!iso_date_starts_with(days, b"zzzz"));
        }
    }

    #[test]
    fn editor_toolbar_and_picker_en_copy_matches_web() {
        let locale = ui_i18n::Locale::default();
        assert_eq!(
            crate::i18n::Key::EditorElementToolbarSwitchShape.t(locale),
            "Switch shape type"
        );
        assert_eq!(
            crate::i18n::Key::EditorElementToolbarOpenDoc.t(locale),
            "Open doc"
        );
        assert_eq!(
            crate::i18n::Key::EditorElementToolbarAlignment.t(locale),
            "Alignment"
        );
        assert_eq!(
            crate::i18n::Key::EditorElementToolbarShapeRectangle.t(locale),
            "Square"
        );
        assert_eq!(
            crate::i18n::Key::EditorFormatToolbarInlineCode.t(locale),
            "Code"
        );
        assert_eq!(
            crate::i18n::Key::EditorCalloutIconPickerSearchEmoji.t(locale),
            "Filter..."
        );
        assert_eq!(
            crate::i18n::Key::EditorCalloutIconPickerSearchIcons.t(locale),
            "Filter..."
        );
    }
}
