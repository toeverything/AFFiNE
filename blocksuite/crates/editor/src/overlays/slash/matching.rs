//! Slash `/` menu filtering, single-pass UTF-16 substring scoring, and row layout.

use crate::i18n::{Key, Locale};

use super::{
    OTHER_HEADINGS_SUBMENU_ID, SLASH_GROUP_GAP, SLASH_HEADER_HEIGHT, SLASH_ITEM_HEIGHT,
    SLASH_ITEMS, SlashCommand, SlashContext, SlashEntry, SlashItem, SlashRow,
};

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
    mut context: SlashContext,
) -> Vec<SlashEntry> {
    let needle = slash_needle(query);
    let locale = context.locale;
    let mut surface_refs = std::mem::take(&mut context.surface_refs);
    if !needle.is_empty() {
        let search_str = query.trim_start();
        let mut scorer = SubstringScorer::new(search_str);
        let mut scored = Vec::with_capacity(16);
        for action in &context.host_actions {
            let entry = SlashEntry::Host(*action);
            if entry.matches(&needle, locale) {
                let score = scorer.score(entry.title(locale));
                scored.push((entry, score));
            }
        }
        for item in enabled_slash_items(
            allow_database,
            can_pick_images,
            can_pick_attachments,
            &context,
        ) {
            if item.matches(&needle, locale) {
                let score = scorer.score(item.title.t(locale));
                scored.push((SlashEntry::Item(item), score));
            }
            if item.command == SlashCommand::EdgelessMindMap {
                for target in std::mem::take(&mut surface_refs) {
                    if is_fuzzy_match(&target.title, &needle) {
                        let score = scorer.score(&target.title);
                        scored.push((SlashEntry::SurfaceRef(target), score));
                    }
                }
            }
        }
        blocksuite_playground_doc::wasm_sort::sort_by(&mut scored, |a, b| b.1.total_cmp(&a.1));
        return scored.into_iter().map(|(entry, _)| entry).collect();
    }

    let mut entries =
        Vec::with_capacity(context.host_actions.len() + SLASH_ITEMS.len() + surface_refs.len());
    entries.extend(context.host_actions.iter().copied().map(SlashEntry::Host));
    for item in enabled_slash_items(
        allow_database,
        can_pick_images,
        can_pick_attachments,
        &context,
    ) {
        entries.push(SlashEntry::Item(item));
        if item.command == SlashCommand::EdgelessMindMap {
            entries.extend(
                std::mem::take(&mut surface_refs)
                    .into_iter()
                    .map(SlashEntry::SurfaceRef),
            );
        }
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
                        title: Key::EditorSlashMenuOtherHeadings,
                        description: Key::EditorSlashMenuOtherHeadingsDescription,
                        group: item.group,
                        icon: "HeadingsIcon",
                    },
                )
            }
            entry => Some(entry),
        })
        .collect()
}

/// The filter without ASCII spaces, lowercased, matching `0.27.5` `isFuzzyMatch`
/// (`string.ts:26-28`: only `' '` is removed, never tabs/newlines/non-ASCII whitespace).
fn slash_needle(query: &str) -> String {
    query
        .chars()
        .filter(|&ch| ch != ' ')
        .flat_map(char::to_lowercase)
        .collect()
}

fn enabled_slash_items<'a>(
    allow_database: bool,
    can_pick_images: bool,
    can_pick_attachments: bool,
    context: &'a SlashContext,
) -> impl Iterator<Item = &'static SlashItem> + 'a {
    SLASH_ITEMS.iter().filter(move |item| {
        !item.command.disabled_in(context)
            && match item.command {
                SlashCommand::Database
                | SlashCommand::DatabaseKanban
                | SlashCommand::DatabaseCalendar => allow_database,
                SlashCommand::Image => can_pick_images,
                SlashCommand::Attachment | SlashCommand::Pdf => can_pick_attachments,
                _ => true,
            }
    })
}

impl SlashItem {
    /// Whether the title in `locale` or a keyword fuzzily matches `needle` (see
    /// [`slash_needle`]).
    fn matches(&self, needle: &str, locale: Locale) -> bool {
        is_fuzzy_match(self.title.t(locale), needle)
            || self
                .keywords
                .iter()
                .any(|keyword| is_fuzzy_match(keyword, needle))
    }
}

impl SlashEntry {
    fn matches(&self, needle: &str, locale: Locale) -> bool {
        match self {
            Self::Item(item) => item.matches(needle, locale),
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
        .trim()
        .chars()
        .filter(|&ch| ch != ' ')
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

/// Encodes `s.to_lowercase()` into UTF-16 code units inside `out`.
/// ASCII strings take a zero-allocation fast path; non-ASCII strings fall back to
/// `str::to_lowercase()` so context-sensitive Unicode casing (such as Greek final sigma)
/// matches bit for bit.
fn encode_lowercased_utf16(s: &str, out: &mut Vec<u16>) {
    out.clear();
    if s.is_ascii() {
        out.extend(s.bytes().map(|b| u16::from(b.to_ascii_lowercase())));
    } else {
        out.extend(s.to_lowercase().encode_utf16());
    }
}

/// Reusable scorer that encodes the query once and reuses UTF-16 and DP buffers across items.
struct SubstringScorer {
    query_units: Vec<u16>,
    name_units: Vec<u16>,
    dp_prev: Vec<usize>,
    dp_curr: Vec<usize>,
}

impl SubstringScorer {
    fn new(query: &str) -> Self {
        let mut query_units = Vec::with_capacity(query.len());
        encode_lowercased_utf16(query, &mut query_units);
        Self {
            query_units,
            name_units: Vec::new(),
            dp_prev: Vec::new(),
            dp_curr: Vec::new(),
        }
    }

    fn score(&mut self, name: &str) -> f64 {
        let q_len = self.query_units.len();
        if q_len == 0 {
            return 0.0;
        }
        encode_lowercased_utf16(name, &mut self.name_units);
        let n_len = self.name_units.len();
        if n_len == 0 || q_len > n_len {
            return 0.0;
        }
        let score = if self
            .name_units
            .windows(q_len)
            .any(|window| window == self.query_units.as_slice())
        {
            1.0 + q_len as f64 / n_len as f64
        } else {
            self.dp_prev.clear();
            self.dp_prev.resize(n_len, 0);
            self.dp_curr.clear();
            self.dp_curr.resize(n_len, 0);
            let mut max_match = 0usize;
            for &q in &self.query_units {
                for (j, &n) in self.name_units.iter().enumerate() {
                    let len = if q == n {
                        let next = if j == 0 { 1 } else { self.dp_prev[j - 1] + 1 };
                        max_match = max_match.max(next);
                        next
                    } else {
                        0
                    };
                    self.dp_curr[j] = len;
                }
                std::mem::swap(&mut self.dp_prev, &mut self.dp_curr);
            }
            max_match as f64 / n_len as f64
        };
        0.5 * score
    }
}

/// Subsequence score matching BlockSuite's `substringMatchScore` (`string.ts:44-75`):
/// `[0.5, 1.0]` when `query` is a contiguous substring of `name`, `(0.0, 0.5)` for the
/// longest common contiguous substring, and `0.0` when empty or longer than `name`.
#[allow(dead_code)]
pub fn substring_match_score(name: &str, query: &str) -> f64 {
    SubstringScorer::new(query).score(name)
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
    if needle.is_empty() {
        return enabled_slash_items(
            allow_database,
            can_pick_images,
            can_pick_attachments,
            &context,
        )
        .collect();
    }
    let search_str = query.trim_start();
    let locale = context.locale;
    let mut scorer = SubstringScorer::new(search_str);
    let mut scored: Vec<(&'static SlashItem, f64)> = enabled_slash_items(
        allow_database,
        can_pick_images,
        can_pick_attachments,
        &context,
    )
    .filter(|item| item.matches(&needle, locale))
    .map(|item| (item, scorer.score(item.title.t(locale))))
    .collect();
    blocksuite_playground_doc::wasm_sort::sort_by(&mut scored, |a, b| b.1.total_cmp(&a.1));
    scored.into_iter().map(|(item, _)| item).collect()
}

fn flat_slash_rows(count: usize) -> (Vec<(SlashRow, f32, f32)>, f32) {
    let mut rows = Vec::with_capacity(count);
    let mut y = 0.0;
    for index in 0..count {
        rows.push((SlashRow::Item(index), y, SLASH_ITEM_HEIGHT));
        y += SLASH_ITEM_HEIGHT;
    }
    (rows, y)
}

fn grouped_slash_rows(
    groups: impl Iterator<Item = &'static str>,
) -> (Vec<(SlashRow, f32, f32)>, f32) {
    let mut rows = Vec::new();
    let mut y = 0.0;
    let mut group = "";
    for (index, item_group) in groups.enumerate() {
        if item_group != group {
            group = item_group;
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

/// Rows of the slash menu list as `(row, y, height)`, and the list's total height.
pub fn slash_rows(items: &[&'static SlashItem]) -> (Vec<(SlashRow, f32, f32)>, f32) {
    if items.is_empty() {
        return (Vec::new(), 0.0);
    }
    grouped_slash_rows(items.iter().map(|item| item.group))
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
    flat_slash_rows(items.len())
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
        return flat_slash_rows(entries.len());
    }
    grouped_slash_rows(entries.iter().map(SlashEntry::group))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::overlays::{HostAction, SlashSurfaceRef};

    /// Reference implementation mirroring the original unoptimized `substring_match_score`.
    fn reference_substring_match_score(name: &str, query: &str) -> f64 {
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

    fn reference_slash_entries_in_context(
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
        for item in enabled_slash_items(
            allow_database,
            can_pick_images,
            can_pick_attachments,
            &context,
        ) {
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
            entries.retain(|entry| entry.matches(&needle, Locale::En));
            let search_str = query.trim_start();
            entries.sort_by(|a, b| {
                reference_substring_match_score(b.title(Locale::En), search_str).total_cmp(
                    &reference_substring_match_score(a.title(Locale::En), search_str),
                )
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
                            title: Key::EditorSlashMenuOtherHeadings,
                            description: Key::EditorSlashMenuOtherHeadingsDescription,
                            group: item.group,
                            icon: "HeadingsIcon",
                        },
                    )
                }
                entry => Some(entry),
            })
            .collect()
    }

    fn reference_filter_slash_items_in_context(
        query: &str,
        allow_database: bool,
        can_pick_images: bool,
        can_pick_attachments: bool,
        context: SlashContext,
    ) -> Vec<&'static SlashItem> {
        let needle = slash_needle(query);
        let mut matched: Vec<&'static SlashItem> = enabled_slash_items(
            allow_database,
            can_pick_images,
            can_pick_attachments,
            &context,
        )
        .filter(|item| needle.is_empty() || item.matches(&needle, Locale::En))
        .collect();
        if !needle.is_empty() {
            let search_str = query.trim_start();
            matched.sort_by(|a, b| {
                reference_substring_match_score(b.title.t(Locale::En), search_str).total_cmp(
                    &reference_substring_match_score(a.title.t(Locale::En), search_str),
                )
            });
        }
        matched
    }

    #[test]
    fn js_0275_slash_queries_keep_approved_native_aliases() {
        let cases: [(&str, &[&str]); 59] = [
            ("h1", &["h1"]),
            ("head", &["h1", "h2", "h3", "h4", "h5", "h6"]),
            ("todo", &["todo"]),
            ("num", &["numbered"]),
            ("bul", &["bulleted", "equation"]),
            ("code", &["code"]),
            ("quote", &["quote"]),
            ("div", &["divider"]),
            ("table", &["table", "database"]),
            ("img", &["image"]),
            ("image", &["image"]),
            ("file", &["attachment", "pdf"]),
            ("pdf", &["pdf"]),
            (
                "date",
                &[
                    "date_today",
                    "action_duplicate",
                    "date_yesterday",
                    "database_calendar",
                    "date_tomorrow",
                    "database",
                    "database_kanban",
                    "date_now",
                ],
            ),
            ("now", &["date_now"]),
            ("today", &["date_today"]),
            ("tomorrow", &["date_tomorrow"]),
            ("yesterday", &["date_yesterday"]),
            ("link", &["link", "linked_doc", "equation"]),
            (
                "embed",
                &[
                    "embed_iframe",
                    "embed_youtube",
                    "embed_figma",
                    "embed_github",
                    "link",
                    "embed_loom",
                ],
            ),
            ("youtube", &["embed_youtube"]),
            ("github", &["embed_github"]),
            ("figma", &["embed_figma"]),
            ("loom", &["embed_loom"]),
            ("math", &["equation", "inline_equation"]),
            ("latex", &["equation", "inline_equation"]),
            ("equation", &["equation", "inline_equation"]),
            ("callout", &["callout"]),
            ("toggle", &[]),
            ("kanban", &["database_kanban"]),
            (
                "database",
                &["database", "database_kanban", "database_calendar"],
            ),
            (
                "db",
                &["code", "database", "database_kanban", "database_calendar"],
            ),
            ("linked", &["linked_doc"]),
            ("sync", &[]),
            ("frame", &["edgeless_frame", "embed_iframe"]),
            ("group", &[]),
            ("mind", &["edgeless_mindmap"]),
            ("copy", &["action_copy"]),
            ("dup", &["action_duplicate"]),
            ("delete", &["action_delete"]),
            (
                "move",
                &["action_move_up", "action_move_down", "action_delete"],
            ),
            ("color", &[]),
            ("align", &["align_left", "align_right", "align_center"]),
            ("text", &["text"]),
            ("bold", &["style_bold"]),
            ("italic", &["style_italic"]),
            ("strike", &["style_strike"]),
            ("under", &["style_underline"]),
            (
                "ai",
                &[
                    "style_italic",
                    "equation",
                    "h1",
                    "h2",
                    "h3",
                    "h4",
                    "h5",
                    "h6",
                    "align_left",
                    "linked_doc",
                    "database",
                    "align_right",
                    "database_kanban",
                    "align_center",
                    "database_calendar",
                    "inline_equation",
                ],
            ),
            ("new", &["new_doc", "database_kanban", "database_calendar"]),
            ("page", &["new_doc", "linked_doc"]),
            ("edgeless", &["edgeless_mindmap", "edgeless_frame"]),
            ("template", &[]),
            ("attach", &["attachment"]),
            ("book", &["link", "equation"]),
            ("inline", &["inline_equation"]),
            ("foot", &[]),
            ("emoji", &[]),
            ("zzz", &[]),
        ];
        let mut mismatches = Vec::new();
        for (query, expected) in cases {
            let entries = slash_entries_for(query, true);
            let actual: Vec<_> = entries.iter().map(SlashEntry::id).collect();
            if actual != expected {
                mismatches.push(format!("{query:?}: got {actual:?}, expected {expected:?}"));
            }
        }
        assert!(mismatches.is_empty(), "{}", mismatches.join("\n"));
    }

    #[test]
    fn js_0275_slash_alignment_labels_match_the_format_toolbar_and_keep_default_order() {
        use crate::overlays::toolbar::FormatAction;

        let entries = slash_entries_for("", true);
        let ids: Vec<_> = entries.iter().map(SlashEntry::id).collect();
        assert_eq!(
            ids,
            [
                "text",
                "h1",
                "h2",
                "h3",
                "other_headings",
                "code",
                "quote",
                "divider",
                "inline_equation",
                "callout",
                "bulleted",
                "numbered",
                "todo",
                "align_left",
                "align_center",
                "align_right",
                "style_bold",
                "style_italic",
                "style_underline",
                "style_strike",
                "new_doc",
                "linked_doc",
                "table",
                "image",
                "link",
                "attachment",
                "pdf",
                "embed_iframe",
                "embed_youtube",
                "embed_github",
                "embed_figma",
                "embed_loom",
                "equation",
                "edgeless_frame",
                "edgeless_mindmap",
                "date_today",
                "date_tomorrow",
                "date_yesterday",
                "date_now",
                "database",
                "database_calendar",
                "database_kanban",
                "action_move_up",
                "action_move_down",
                "action_copy",
                "action_duplicate",
                "action_delete"
            ]
        );
        let mut groups: Vec<_> = entries.iter().map(SlashEntry::group).collect();
        groups.dedup();
        assert_eq!(
            groups,
            [
                "Basic",
                "List",
                "Align",
                "Style",
                "Page",
                "Content & Media",
                "Edgeless Element",
                "Date",
                "Database",
                "Actions",
            ],
        );
        let alignment: Vec<_> = entries
            .iter()
            .filter(|item| item.group() == "Align")
            .map(|item| item.title(Locale::En))
            .collect();
        assert_eq!(alignment, ["Align left", "Align center", "Align right"]);
        assert_eq!(
            alignment,
            [
                FormatAction::AlignLeft,
                FormatAction::AlignCenter,
                FormatAction::AlignRight
            ]
            .map(|action| action.label(Locale::En))
        );
    }

    #[test]
    fn substring_match_score_matches_reference_bitwise() {
        let cases = [
            ("", ""),
            ("Heading 1", ""),
            ("", "h"),
            ("Text", "Text"),
            ("Text", "TEXT"),
            ("Heading 1", "head"),
            ("Heading 1", "h1"),
            ("Heading 1", "Heading 123"),
            ("Bulleted List", "blist"),
            ("Kanban View", "kbv"),
            ("Inline Equation", "ieq"),
            ("ΟΣ", "ος"),
            ("ΚΟΣΜΟΣ", "ος"),
            ("ΟΔΟΣ", "ΟΣ"),
            ("Straße", "strasse"),
            ("İstanbul", "i\u{0307}stanbul"),
            ("标题 1", "标题"),
            ("文档 标题", "文标"),
            ("🚀 Launch", "🚀"),
            ("Alpha 🚀 Beta", "a🚀b"),
        ];
        for (name, query) in cases {
            let actual = substring_match_score(name, query);
            let expected = reference_substring_match_score(name, query);
            assert_eq!(
                actual.to_bits(),
                expected.to_bits(),
                "score mismatch for name={name:?}, query={query:?}: actual={actual}, expected={expected}"
            );
        }
        // Greek final sigma must fold identically to `str::to_lowercase()` (exact match = 1.0).
        assert_eq!(substring_match_score("ΟΣ", "ος"), 1.0);
        assert_eq!(substring_match_score("ος", "ΟΣ"), 1.0);
    }

    #[test]
    fn slash_filtering_and_sorting_match_reference_across_queries() {
        let context = SlashContext {
            in_edgeless_text: false,
            in_edgeless_canvas: false,
            flatten_submenus: false,
            surface_refs: vec![
                SlashSurfaceRef {
                    row_id: "frame_a".into(),
                    title: "Frame: Alpha".into(),
                    icon: "FrameIcon",
                    reference: "a".into(),
                    ref_flavour: "affine:frame",
                },
                SlashSurfaceRef {
                    row_id: "frame_b".into(),
                    title: "Frame: Beta".into(),
                    icon: "FrameIcon",
                    reference: "b".into(),
                    ref_flavour: "affine:frame",
                },
                SlashSurfaceRef {
                    row_id: "frame_greek".into(),
                    title: "Frame: ΟΣ".into(),
                    icon: "FrameIcon",
                    reference: "g".into(),
                    ref_flavour: "affine:frame",
                },
                SlashSurfaceRef {
                    row_id: "group_cjk".into(),
                    title: "Group: 标题 🚀".into(),
                    icon: "GroupingIcon",
                    reference: "c".into(),
                    ref_flavour: "group",
                },
            ],
            calendar_now: None,
            host_actions: vec![
                HostAction {
                    id: "host_alpha",
                    label: "Same Tie",
                    description: "First tied host action.",
                    group: "Host",
                    icon: "TextIcon",
                    keywords: &["tie", "first"],
                    ..HostAction::default()
                },
                HostAction {
                    id: "host_beta",
                    label: "Same Tie",
                    description: "Second tied host action.",
                    group: "Host",
                    icon: "TextIcon",
                    keywords: &["tie", "second"],
                    ..HostAction::default()
                },
            ],
            locale: Locale::En,
        };

        let queries = [
            "",
            "   ",
            "h",
            "h1",
            "h4",
            "head",
            "Heading",
            "  Heading",
            "list",
            "bl",
            "code",
            "table",
            "tie",
            "frame",
            "ος",
            "ΟΣ",
            "标题",
            "🚀",
            "zzznomatch",
        ];

        for query in queries {
            let actual_entries = slash_entries_in_context(query, true, true, true, context.clone());
            let expected_entries =
                reference_slash_entries_in_context(query, true, true, true, context.clone());
            assert_eq!(
                actual_entries, expected_entries,
                "slash_entries_in_context mismatch for query={query:?}"
            );

            let actual_items =
                filter_slash_items_in_context(query, true, true, true, context.clone());
            let expected_items =
                reference_filter_slash_items_in_context(query, true, true, true, context.clone());
            assert_eq!(
                actual_items, expected_items,
                "filter_slash_items_in_context mismatch for query={query:?}"
            );
        }

        // Verify equal-score tie stability preserves insertion order.
        let tied = slash_entries_in_context("Same Tie", true, true, true, context);
        let tied_ids: Vec<&str> = tied
            .iter()
            .filter_map(|entry| match entry {
                SlashEntry::Host(action) => Some(action.id),
                _ => None,
            })
            .collect();
        assert_eq!(tied_ids, vec!["host_alpha", "host_beta"]);
    }

    #[test]
    fn other_headings_submenu_uses_official_headings_icon() {
        let context = SlashContext::default();
        let actual = slash_entries_in_context("", true, true, true, context.clone());
        let reference = reference_slash_entries_in_context("", true, true, true, context);
        for entries in [&actual, &reference] {
            let submenu_icon = entries.iter().find_map(|entry| match entry {
                SlashEntry::Submenu { id, icon, .. } if *id == OTHER_HEADINGS_SUBMENU_ID => {
                    Some(*icon)
                }
                _ => None,
            });
            assert_eq!(submenu_icon, Some("HeadingsIcon"));
        }
        assert_eq!(
            ui_tokens::icons::icon_by_name("HeadingsIcon"),
            Some(&ui_tokens::icons::HEADINGS)
        );
    }

    #[test]
    fn slash_needle_strips_only_ascii_space_not_tabs_or_unicode_whitespace() {
        assert_eq!(slash_needle("Heading 1"), "heading1");
        assert!(!filter_slash_items("heading 1").is_empty());
        for non_space_ws in ["\t", "\n", "\u{3000}", "\u{00A0}", "h\t1", "h\u{3000}1"] {
            assert!(
                !slash_needle(non_space_ws).is_empty(),
                "non-ASCII-space {non_space_ws:?} must not collapse to empty needle"
            );
            assert!(
                filter_slash_items(non_space_ws).is_empty(),
                "non-ASCII-space query {non_space_ws:?} must return 0 slash items"
            );
        }
    }
}
