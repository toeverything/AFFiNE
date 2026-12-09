//! Accessibility rows of the scrolled `Doc Info` and `Today's activity` sheets.
//!
//! One layout cursor walks the sections in the order and the sizes that the views lay them out,
//! so each row gets the content offset of its view row, spacers of the clipped lists included.

use std::collections::BTreeMap;

use affine_client::{
    AccessibilityBounds, AccessibilityNode, AccessibilityRole, AccessibilityState,
    BacklinkCompleteness, domain::PropertyKind,
};
use affine_i18n::Key;

use crate::locale_format;
use crate::{
    state::MobileAppState,
    views::{
        DOC_INFO_BACKLINKS_ID, OUTGOING_LINKS_ID, doc_info_crumb_label, doc_info_outgoing_id,
        doc_info_properties::{
            BORDER, DOC_INFO_PROPERTIES_TOGGLE, DOC_INFO_PROPERTY_PREFIX, GAP, HEADING_H,
            property_name, property_value,
        },
        doc_info_tag_id, doc_info_times,
        journal_activity_sheet::{
            self as activity, journal_activity_docs, journal_activity_row_id,
        },
    },
};

const ROW_H: f32 = MobileAppState::BACKLINK_ROW_HEIGHT;

struct ScrollRow {
    id: String,
    role: AccessibilityRole,
    name: String,
    state: AccessibilityState,
    top: f32,
    height: f32,
}

/// Rows of a scrolled sheet at their content offsets. `top` is the layout cursor, and at the
/// end the content height.
#[derive(Default)]
pub(super) struct ScrollRows {
    rows: Vec<ScrollRow>,
    top: f32,
}

impl ScrollRows {
    pub(super) fn content_height(&self) -> f32 {
        self.top
    }

    fn skip(&mut self, height: f32) {
        self.top += height;
    }

    fn push(
        &mut self,
        id: String,
        role: AccessibilityRole,
        name: String,
        state: AccessibilityState,
    ) {
        self.push_sized(id, role, name, state, ROW_H);
    }

    fn push_sized(
        &mut self,
        id: String,
        role: AccessibilityRole,
        name: String,
        state: AccessibilityState,
        height: f32,
    ) {
        let top = self.top;
        self.rows.push(ScrollRow {
            id,
            role,
            name,
            state,
            top,
            height,
        });
        self.top += height;
    }

    fn button(&mut self, id: String, name: String, selected: bool, disabled: bool) {
        let state = AccessibilityState {
            selected,
            disabled,
            ..AccessibilityState::default()
        };
        self.push(id, AccessibilityRole::Button, name, state);
    }

    fn switch(&mut self, id: String, name: String, checked: bool, disabled: bool) {
        let state = AccessibilityState {
            checked: Some(checked),
            disabled,
            ..AccessibilityState::default()
        };
        self.push(id, AccessibilityRole::Button, name, state);
    }

    fn region(&mut self, id: String, name: String) {
        let state = AccessibilityState::default();
        self.push(id, AccessibilityRole::Region, name, state);
    }

    /// The `Backlinks` or `Outgoing links` row: a button that expands and collapses its links,
    /// or a plain region without links.
    fn links_header(&mut self, id: &str, label: &str, count: usize, expanded: bool) {
        let name = format!("{label}: {count}");
        if count > 0 {
            self.button(id.to_string(), name, expanded, false);
        } else {
            self.region(id.to_string(), name);
        }
    }
}

/// Screen geometry of the scroll viewport of the sheet.
pub(super) struct ScrollFrame {
    /// Start edge and width of a row inside the border of its group.
    pub(super) x: f32,
    pub(super) width: f32,
    /// Screen offset and height of the viewport.
    pub(super) top: f32,
    pub(super) height: f32,
    pub(super) scroll_y: f32,
}

/// Insert `rows` as nodes clipped to the viewport, as the clipped bounds probes measure them.
pub(super) fn insert_scroll_rows(
    rows: ScrollRows,
    frame: &ScrollFrame,
    nodes: &mut BTreeMap<String, AccessibilityNode>,
    children: &mut Vec<String>,
) {
    for row in rows.rows {
        let start = row.top - frame.scroll_y;
        let clipped_start = start.clamp(0.0, frame.height);
        let clipped_end = (start + row.height).clamp(0.0, frame.height);
        nodes.insert(
            row.id.clone(),
            AccessibilityNode {
                id: row.id.clone(),
                role: row.role,
                name: row.name,
                value: None,
                state: row.state,
                focused: false,
                bounds: AccessibilityBounds {
                    x: frame.x,
                    y: frame.top + clipped_start,
                    width: frame.width,
                    height: clipped_end - clipped_start,
                },
                children: Vec::new(),
            },
        );
        children.push(row.id);
    }
}

/// Rows of `Doc Info`, as `render_doc_info_content` lays them out.
pub(super) fn doc_info_rows(state: &MobileAppState, viewport_h: f32) -> ScrollRows {
    let locale = state.locale();
    let doc_id = state.page_doc_id().unwrap_or_default();
    let writable = state.can_write_doc(state.active_workspace_id(), doc_id);
    let info = state.page_session.doc_info.as_ref();
    let mut rows = ScrollRows::default();
    if let Some(info) = info {
        rows.skip(HEADING_H + GAP + BORDER);
        for crumb in &info.breadcrumb.crumbs {
            rows.button(
                format!("mobile.sheet.doc_info.crumb.{}", crumb.id),
                doc_info_crumb_label(state, crumb),
                crumb.is_current,
                crumb.action == affine_client::BreadcrumbAction::None,
            );
        }
        if !info.breadcrumb.crumbs.iter().any(|crumb| crumb.is_switcher) {
            rows.button(
                "mobile.sheet.doc_info.location_trail".to_string(),
                Key::MobileShellLocationTrailTitle.t(locale).to_string(),
                false,
                false,
            );
        }
        rows.skip(BORDER + GAP);
    }

    let times = doc_info_times(state, doc_id);
    if !times.is_empty() {
        rows.skip(BORDER);
        for (id, _, label, value) in times {
            rows.region(id.to_string(), format!("{label}: {value}"));
        }
        rows.skip(BORDER + GAP);
    }

    rows.skip(HEADING_H + GAP + BORDER);
    let doc_tags = state
        .doc_by_id(doc_id)
        .map(|doc| doc.tags.as_slice())
        .unwrap_or_default();
    let tags = &state.active_workspace().tags;
    let (properties, hidden) = state.doc_info_properties(doc_id);
    for (tag_id, name) in tags {
        let checked = doc_tags.contains(tag_id);
        rows.switch(doc_info_tag_id(tag_id), name.clone(), checked, !writable);
    }
    for (property, value) in &properties {
        let id = format!("{DOC_INFO_PROPERTY_PREFIX}{}", property.id);
        let name = property_name(property, locale);
        if property.kind == PropertyKind::Checkbox {
            rows.switch(id, name, *value == "true", !writable);
        } else {
            rows.region(id, format!("{name}: {}", property_value(value, locale)));
        }
    }
    if hidden > 0 {
        let shown = info.is_some_and(|info| info.properties_expanded);
        let label = locale_format::property_toggle_label(state.locale(), hidden, shown);
        rows.button(DOC_INFO_PROPERTIES_TOGGLE.to_string(), label, false, false);
    }
    if tags.is_empty() && properties.is_empty() && hidden == 0 {
        rows.skip(ROW_H);
    }
    rows.skip(BORDER);

    let targets = state.outgoing_link_targets(doc_id);
    let has_backlinks = info.is_some_and(|info| !info.backlinks.items.is_empty());
    let has_outgoing = !targets.is_empty();
    if has_backlinks || has_outgoing {
        rows.skip(GAP);
    }

    if let Some(info) = info
        && !info.backlinks.items.is_empty()
    {
        let backlinks = &info.backlinks.items;
        rows.skip(BORDER);
        rows.links_header(
            DOC_INFO_BACKLINKS_ID,
            Key::MobileShellBacklinksLabel.t(locale),
            backlinks.len(),
            !info.backlinks_collapsed,
        );
        let window = state.doc_info_backlink_window_at(rows.top, viewport_h);
        rows.skip(window.leading_spacer);
        for index in window.visible_range {
            let item = &backlinks[index];
            let title = state.doc_by_id(&item.source_doc_id).map_or_else(
                || item.source_doc_id.clone(),
                |doc| doc.display_title(state.locale()),
            );
            rows.button(
                format!("mobile.sheet.backlink.{index}"),
                title,
                false,
                false,
            );
        }
        rows.skip(window.trailing_spacer);
        if info.backlinks.completeness != BacklinkCompleteness::Ready {
            rows.skip(ROW_H);
        }
        rows.skip(BORDER);
        if has_outgoing {
            rows.skip(GAP);
        }
    }

    if !targets.is_empty() {
        let expanded = info.is_some_and(|info| !info.outgoing_collapsed);
        rows.skip(BORDER);
        rows.links_header(
            OUTGOING_LINKS_ID,
            Key::MobileShellOutgoingLinks.t(locale),
            targets.len(),
            expanded,
        );
        let shown = if expanded { targets.len() } else { 0 };
        let window = state.sheet_list_window(rows.top, shown, ROW_H, viewport_h);
        rows.skip(window.leading_spacer);
        for index in window.visible_range {
            let title = targets[index].display_title(state.locale());
            rows.button(doc_info_outgoing_id(index), title, false, false);
        }
        rows.skip(window.trailing_spacer);
        rows.skip(BORDER);
    }
    rows
}

/// Rows of `Today's activity`, as `render_journal_activity_content` lays them out. Every
/// untrashed document of the lists gets a row, because no action scrolls this sheet.
pub(super) fn journal_activity_rows(state: &MobileAppState) -> ScrollRows {
    let mut rows = ScrollRows::default();
    let Some(listed) = state.listed_journal_activity() else {
        return rows;
    };
    for (updated, ids) in [(false, &listed.created), (true, &listed.updated)] {
        if updated {
            rows.skip(activity::GAP);
        }
        rows.skip(activity::TITLE_H + activity::GAP + activity::BORDER);
        let docs = journal_activity_docs(state, ids);
        for doc in &docs {
            let id = journal_activity_row_id(updated, &doc.id);
            let name = doc.display_title(state.locale());
            let state = AccessibilityState::default();
            rows.push_sized(id, AccessibilityRole::Button, name, state, activity::ROW_H);
        }
        if docs.is_empty() {
            rows.skip(activity::ROW_H);
        }
        rows.skip(activity::BORDER);
    }
    rows
}

#[cfg(test)]
mod tests {
    use affine_client::{DirectKind, Origin};
    use ui_tokens::ThemeMode;

    use super::{ROW_H, ScrollRows, doc_info_rows, journal_activity_rows};
    use crate::{
        Locale,
        a11y::build_accessibility_tree,
        showcase::seed_showcase_state,
        state::{JournalActivity, MobileAppState, MobileSheet, SheetScrollExtent},
        views::{
            OUTGOING_LINKS_ID,
            doc_info_properties::{BORDER, GAP},
            journal_activity_sheet::{self as activity, journal_activity_docs},
        },
    };

    const VIEWPORT: f32 = 400.0;

    fn top_of(rows: &ScrollRows, id: &str) -> f32 {
        rows.rows
            .iter()
            .find(|row| row.id == id)
            .map(|row| row.top)
            .unwrap()
    }

    fn ids_with<'a>(rows: &'a ScrollRows, prefix: &str) -> Vec<&'a str> {
        rows.rows
            .iter()
            .map(|row| row.id.as_str())
            .filter(|id| id.starts_with(prefix))
            .collect()
    }

    /// `doc-arch` with `backlinks` backlinks and outgoing links to `outgoing` new documents,
    /// in an open `Doc Info` with a measured viewport.
    fn doc_info_state(backlinks: usize, outgoing: usize) -> MobileAppState {
        let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-25");
        let template = state.doc_by_id("doc-sync").unwrap().clone();
        let edge = template.outgoing_edges[0].clone();
        let workspace = state.active_workspace_mut();
        let mut edges = Vec::new();
        for index in 0..outgoing {
            let mut doc = template.clone();
            doc.id = format!("target-{index:04}");
            doc.title = format!("Target {index:04}");
            doc.outgoing_edges.clear();
            let mut edge = edge.clone();
            edge.source_doc_id = "doc-arch".into();
            edge.target_doc_id.clone_from(&doc.id);
            edges.push(edge);
            workspace.docs_mut().push(doc);
        }
        workspace.doc_mut("doc-arch").unwrap().outgoing_edges = edges;
        workspace
            .doc_created_ms
            .insert("doc-arch".into(), 1_763_712_000_000);
        state.open_doc("doc-arch", Origin::Direct(DirectKind::Home));
        state.open_sheet(MobileSheet::DocInfo, 0.0);
        state.sheet_extent = SheetScrollExtent {
            viewport: VIEWPORT,
            content: 1.0e6,
        };
        let info = state.page_session.doc_info.as_mut().unwrap();
        let item = info.backlinks.items[0].clone();
        info.backlinks.items = vec![item; backlinks];
        state
    }

    #[test]
    fn doc_info_rows_scroll_with_the_sheet_and_count_the_backlink_spacers() {
        const CREATED: &str = "mobile.sheet.doc_info.created";
        let backlinks = 40;
        let mut state = doc_info_state(backlinks, 3);
        let rows = doc_info_rows(&state, 844.0);
        let header = top_of(&rows, crate::views::DOC_INFO_BACKLINKS_ID);
        let pill = if state
            .page_session
            .doc_info
            .as_ref()
            .unwrap()
            .backlinks
            .completeness
            == affine_client::BacklinkCompleteness::Ready
        {
            0.0
        } else {
            ROW_H
        };
        let outgoing = header + ROW_H + backlinks as f32 * ROW_H + pill + BORDER + GAP + BORDER;
        let created = top_of(&rows, CREATED);

        let mut created_y = Vec::new();
        for scroll in [
            0.0,
            60.0,
            header + 7.0 * ROW_H,
            header + 30.0 * ROW_H - 13.0,
        ] {
            state.sheet_scroll_y = scroll;
            let rows = doc_info_rows(&state, 844.0);
            assert_eq!(
                top_of(&rows, OUTGOING_LINKS_ID),
                outgoing,
                "scroll {scroll}"
            );
            assert_eq!(top_of(&rows, CREATED), created, "scroll {scroll}");
            let shown = ids_with(&rows, "mobile.sheet.backlink.");
            // The backlink rows that meet the viewport, and no other row.
            let rows_top = header + ROW_H;
            let first = ((scroll - rows_top) / ROW_H)
                .floor()
                .clamp(0.0, backlinks as f32);
            let end = ((scroll + VIEWPORT - rows_top) / ROW_H)
                .ceil()
                .clamp(0.0, backlinks as f32);
            let expected: Vec<String> = (first as usize..end as usize)
                .map(|index| format!("mobile.sheet.backlink.{index}"))
                .collect();
            assert_eq!(shown, expected, "scroll {scroll}");
            for id in shown {
                let index: f32 = id.rsplit('.').next().unwrap().parse().unwrap();
                assert_eq!(top_of(&rows, id), header + ROW_H + index * ROW_H, "{id}");
            }
            let tree = build_accessibility_tree(&mut state, 390.0, 844.0);
            let bounds = tree.nodes[CREATED].bounds;
            assert!(bounds.height >= 0.0 && bounds.height <= ROW_H);
            created_y.push((scroll, bounds));
        }
        // `Created` is fully inside the viewport at 0 and 60: it moves up by the scroll.
        let (at_0, at_60) = (created_y[0].1, created_y[1].1);
        assert_eq!(at_0.height, ROW_H);
        assert_eq!(at_60.height, ROW_H);
        assert_eq!(at_0.y - at_60.y, 60.0);
        // Far down the sheet, `Created` is above the viewport: no height at its top edge.
        assert_eq!(created_y[3].1.height, 0.0);
    }

    #[test]
    fn outgoing_links_drop_repeats_in_link_order_and_clip_a_long_list_to_the_viewport() {
        let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-25");
        let edge = state.doc_by_id("doc-sync").unwrap().outgoing_edges[0].clone();
        let workspace = state.active_workspace_mut();
        workspace.doc_mut("doc-trash").unwrap().trashed = true;
        // (linked documents in edge order, expected targets)
        let cases: [(&[&str], &[&str]); 3] = [
            (
                &[
                    "doc-sync",
                    "doc-journal",
                    "doc-sync",
                    "doc-arch",
                    "doc-journal",
                ],
                &["doc-sync", "doc-journal"],
            ),
            (&["doc-trash", "missing", "doc-trash"], &[]),
            (
                &["doc-journal", "doc-trash", "doc-sync", "doc-journal"],
                &["doc-journal", "doc-sync"],
            ),
        ];
        for (linked, expected) in cases {
            let edges = linked
                .iter()
                .map(|target| {
                    let mut edge = edge.clone();
                    edge.target_doc_id = (*target).into();
                    edge
                })
                .collect();
            let workspace = state.active_workspace_mut();
            workspace.doc_mut("doc-arch").unwrap().outgoing_edges = edges;
            let targets: Vec<&str> = state
                .outgoing_link_targets("doc-arch")
                .iter()
                .map(|doc| doc.id.as_str())
                .collect();
            assert_eq!(targets, expected, "{linked:?}");
        }

        let count = 600;
        let mut state = doc_info_state(0, count);
        assert_eq!(state.outgoing_link_targets("doc-arch").len(), count);
        let header = top_of(&doc_info_rows(&state, 844.0), OUTGOING_LINKS_ID);
        for first in [0usize, 250, count - 3] {
            state.sheet_scroll_y = header + ROW_H + first as f32 * ROW_H;
            let rows = doc_info_rows(&state, 844.0);
            let shown = ids_with(&rows, "mobile.sheet.doc_info.outgoing.");
            let last = (first + (VIEWPORT / ROW_H).ceil() as usize).min(count);
            let expected: Vec<String> = (first..last)
                .map(crate::views::doc_info_outgoing_id)
                .collect();
            assert_eq!(shown, expected, "first {first}");
            assert_eq!(top_of(&rows, &expected[0]), state.sheet_scroll_y);
            // The trailing spacer keeps the content height of the whole list.
            let height = header + ROW_H + count as f32 * ROW_H + BORDER;
            assert_eq!(rows.content_height(), height, "first {first}");
        }
    }

    #[test]
    fn journal_activity_rows_leave_out_trashed_documents_and_keep_the_empty_rows() {
        const LIST: f32 = activity::TITLE_H + activity::GAP + activity::BORDER;
        // (trashed documents, published created rows, published updated rows)
        let cases: [(&[&str], &[&str], &[&str]); 3] = [
            (&[], &["doc-arch", "doc-sync"], &["doc-sync"]),
            (&["doc-sync"], &["doc-arch"], &[]),
            (&["doc-arch", "doc-sync"], &[], &[]),
        ];
        for (trashed, created, updated) in cases {
            let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-25");
            let workspace = state.active_workspace_mut();
            for id in trashed {
                workspace.doc_mut(id).unwrap().trashed = true;
            }
            let listed = JournalActivity {
                created: vec!["doc-arch".into(), "doc-sync".into()],
                updated: vec!["doc-sync".into()],
            };
            let docs = |ids: &[String]| -> Vec<String> {
                journal_activity_docs(&state, ids)
                    .iter()
                    .map(|doc| doc.id.clone())
                    .collect()
            };
            assert_eq!(docs(&listed.created), created, "{trashed:?}");
            assert_eq!(docs(&listed.updated), updated, "{trashed:?}");
            state.page_session.journal_activity = Some(listed);
            let rows = journal_activity_rows(&state);
            let ids: Vec<String> = created
                .iter()
                .map(|id| format!("mobile.sheet.journal_activity.created.{id}"))
                .chain(
                    updated
                        .iter()
                        .map(|id| format!("mobile.sheet.journal_activity.updated.{id}")),
                )
                .collect();
            assert_eq!(ids_with(&rows, "mobile.sheet.journal_activity."), ids);
            // An empty list keeps one row for its empty text.
            let list_h = |n: usize| LIST + n.max(1) as f32 * activity::ROW_H + activity::BORDER;
            let height = list_h(created.len()) + activity::GAP + list_h(updated.len());
            assert_eq!(rows.content_height(), height, "{trashed:?}");
            if let Some(id) = ids.iter().find(|id| id.contains(".updated.")) {
                let expected = list_h(created.len()) + activity::GAP + LIST;
                assert_eq!(top_of(&rows, id), expected);
            }
        }
    }
}
