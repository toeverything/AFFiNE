//! Page chrome of the open document, as the `0.27.5` mobile detail page shows it: the header
//! title that follows the page scroll, the immersive chrome of a landscape Edgeless page, the
//! outgoing links and properties of `Doc Info`, and the documents of a journal day for
//! `Today's activity`.

use affine_client::{DirectKind, Origin, domain::PropertyKind};
use affine_store::directory::DocMode;

use super::workspace::{next_revision, stored_doc_time};
use super::{MobileAppState, MobileDocProperty, MobileDocRecord, MobileRoute, MobileSheet};

/// Page scroll offset from which the header shows the document title
/// (`shouldShowMobileDetailPageTitle`).
pub const PAGE_TITLE_SCROLL_Y: f32 = 158.0;
/// Time after which the shown immersive chrome hides again.
pub const IMMERSIVE_CHROME_HIDE_MS: u64 = 3000;
/// Largest pointer travel on each axis of a tap that toggles the immersive chrome
/// (`EDGELESS_IMMERSIVE_TAP_SLOP`).
pub const IMMERSIVE_TAP_SLOP: f32 = 8.0;

const DAY_MS: i64 = 86_400_000;

/// Header and tab bar visibility of an Edgeless page while it is immersive (in landscape). A
/// new document, or a page that leaves Edgeless mode, starts with the chrome hidden.
#[derive(Clone, Debug, Default)]
pub(crate) struct ImmersiveChrome {
    doc_id: String,
    visible: bool,
    /// Advances on each toggle, so a scheduled hide of an earlier show does nothing.
    generation: u64,
    press: Option<(f32, f32)>,
}

/// What a release on the canvas of an immersive page did.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ImmersiveTap {
    /// No tap, or a tap that the canvas used.
    Ignored,
    /// The chrome shows; the show of this generation hides it after the delay.
    Shown(u64),
    Hidden,
}

/// Documents of the journal day of `Today's activity`, oldest first.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct JournalActivity {
    pub created: Vec<String>,
    pub updated: Vec<String>,
}

impl MobileAppState {
    /// Whether the header shows the title of `doc_id` at page scroll `scroll_y`: a document
    /// that is no journal, in Page mode, scrolled past the title of the page.
    pub fn page_header_shows_title(&self, doc_id: &str, scroll_y: f32) -> bool {
        self.page_view_mode(doc_id) == DocMode::Page
            && self
                .doc_by_id(doc_id)
                .is_some_and(|doc| doc.journal_date.is_none())
            && scroll_y >= PAGE_TITLE_SCROLL_Y
    }

    /// Whether the page of `doc_id` is immersive in a `width` × `height` viewport: Edgeless
    /// mode in landscape.
    pub fn page_immersive(&self, doc_id: &str, width: f32, height: f32) -> bool {
        width > height && self.page_view_mode(doc_id) == DocMode::Edgeless
    }

    /// Whether an immersive page hides the header and the tab bar.
    pub fn page_chrome_hidden(&self, width: f32, height: f32) -> bool {
        let MobileRoute::Page(doc_id) = &self.route else {
            return false;
        };
        self.page_immersive(doc_id, width, height)
            && !self
                .page_session
                .immersive
                .as_ref()
                .is_some_and(|chrome| chrome.doc_id == *doc_id && chrome.visible)
    }

    /// Keep the immersive chrome of the shown Edgeless page, or drop it for any other route.
    pub(crate) fn sync_immersive_chrome(&mut self) {
        let edgeless = match &self.route {
            MobileRoute::Page(doc_id) if self.page_view_mode(doc_id) == DocMode::Edgeless => {
                Some(doc_id.clone())
            }
            _ => None,
        };
        let session = &mut self.page_session;
        match edgeless {
            Some(doc_id)
                if session
                    .immersive
                    .as_ref()
                    .is_none_or(|c| c.doc_id != doc_id) =>
            {
                session.immersive = Some(ImmersiveChrome {
                    doc_id,
                    ..ImmersiveChrome::default()
                });
            }
            Some(_) => {}
            None => session.immersive = None,
        }
    }

    /// Whether the header of `doc_id` shows `Share`: a writable, untrashed document of a cloud
    /// workspace, as `DocActions` offers it.
    pub fn page_shows_share(&self, doc_id: &str) -> bool {
        self.active_workspace_is_cloud()
            && self.can_write_doc(self.active_workspace_id(), doc_id)
            && self.doc_by_id(doc_id).is_some_and(|doc| !doc.trashed)
    }

    /// Show the immersive chrome when it is hidden, else hide it. Returns the generation of a
    /// show, which [`Self::hide_immersive_chrome`] takes after [`IMMERSIVE_CHROME_HIDE_MS`].
    pub fn toggle_immersive_chrome(&mut self) -> Option<u64> {
        let chrome = self.page_session.immersive.as_mut()?;
        chrome.visible = !chrome.visible;
        chrome.generation += 1;
        chrome.visible.then_some(chrome.generation)
    }

    /// Hide the immersive chrome that the show of `generation` made visible.
    pub fn hide_immersive_chrome(&mut self, generation: u64) -> bool {
        match self.page_session.immersive.as_mut() {
            Some(chrome) if chrome.visible && chrome.generation == generation => {
                chrome.visible = false;
                true
            }
            _ => false,
        }
    }

    /// A press on the canvas of an immersive page.
    pub fn press_immersive_canvas(&mut self, x: f32, y: f32) {
        if let Some(chrome) = self.page_session.immersive.as_mut() {
            chrome.press = Some((x, y));
        }
    }

    /// The release of a canvas press: a tap within [`IMMERSIVE_TAP_SLOP`] that leaves no
    /// canvas selection toggles the chrome.
    pub fn release_immersive_canvas(&mut self, x: f32, y: f32, selection: bool) -> ImmersiveTap {
        let Some((px, py)) = self
            .page_session
            .immersive
            .as_mut()
            .and_then(|chrome| chrome.press.take())
        else {
            return ImmersiveTap::Ignored;
        };
        let tap = (x - px).abs() <= IMMERSIVE_TAP_SLOP && (y - py).abs() <= IMMERSIVE_TAP_SLOP;
        if !tap || selection {
            return ImmersiveTap::Ignored;
        }
        match self.toggle_immersive_chrome() {
            Some(generation) => ImmersiveTap::Shown(generation),
            None => ImmersiveTap::Hidden,
        }
    }

    /// Distinct untrashed documents that `doc_id` links to, in link order.
    pub fn outgoing_link_targets(&self, doc_id: &str) -> Vec<&MobileDocRecord> {
        let Some(doc) = self.doc_by_id(doc_id) else {
            return Vec::new();
        };
        let mut targets: Vec<&MobileDocRecord> = Vec::new();
        for edge in &doc.outgoing_edges {
            let id = edge.target_doc_id.as_str();
            if id != doc_id
                && !targets.iter().any(|target| target.id == id)
                && let Some(target) = self.doc_by_id(id).filter(|target| !target.trashed)
            {
                targets.push(target);
            }
        }
        targets
    }

    /// Distinct untrashed documents that `doc_id` links to.
    pub fn outgoing_link_count(&self, doc_id: &str) -> usize {
        self.outgoing_link_targets(doc_id).len()
    }

    /// Collapse or expand the `Outgoing links` of `Doc Info`, when it lists any.
    pub fn toggle_doc_info_outgoing(&mut self) -> bool {
        let Some(doc_id) = self
            .page_session
            .doc_info
            .as_ref()
            .map(|i| i.doc_id.clone())
        else {
            return false;
        };
        if self.outgoing_link_count(&doc_id) == 0 {
            return false;
        }
        let Some(info) = self.page_session.doc_info.as_mut() else {
            return false;
        };
        info.outgoing_collapsed = !info.outgoing_collapsed;
        true
    }

    /// Collapse or expand the `Backlinks` of `Doc Info`, when it lists any.
    pub fn toggle_doc_info_backlinks(&mut self) -> bool {
        match self.page_session.doc_info.as_mut() {
            Some(info) if !info.backlinks.items.is_empty() => {
                info.backlinks_collapsed = !info.backlinks_collapsed;
                true
            }
            _ => false,
        }
    }

    /// Close `Doc Info` and open outgoing link `index` of the document, as a link from it.
    pub fn activate_doc_info_outgoing(&mut self, index: usize, now_ms: f64) -> bool {
        let Some(info) = self.page_session.doc_info.as_ref() else {
            return false;
        };
        let Some(target) = self
            .outgoing_link_targets(&info.doc_id)
            .get(index)
            .map(|doc| doc.id.clone())
        else {
            return false;
        };
        let parent_seq = self
            .active_workspace()
            .history
            .current()
            .map_or(0, |entry| entry.seq);
        self.close_sheet(now_ms);
        self.open_doc(
            &target,
            Origin::DocLink {
                parent_seq,
                block_id: None,
            },
        );
        true
    }

    /// Properties of `doc_id` that `Doc Info` lists, with their values, and the number of
    /// properties that the collapsed list hides (`always-hide`, or `hide-when-empty` without a
    /// value).
    pub fn doc_info_properties(&self, doc_id: &str) -> (Vec<(&MobileDocProperty, &str)>, usize) {
        let shown = self
            .page_session
            .doc_info
            .as_ref()
            .is_some_and(|info| info.properties_expanded);
        let mut rows = Vec::new();
        let mut hidden = 0;
        let definition = self.doc_property_definition_open().map(|(id, _)| id);
        for property in &self.active_workspace().doc_properties {
            if property.id == "tags" {
                continue;
            }
            let value = property.values.get(doc_id).map_or("", String::as_str);
            let hides = match property.show.as_str() {
                "always-hide" => true,
                "hide-when-empty" => !self.is_doc_property_populated(doc_id, property, value),
                _ => false,
            };
            hidden += usize::from(hides);
            if shown || !hides || definition == Some(property.id.as_str()) {
                rows.push((property, value));
            }
        }
        (rows, hidden)
    }

    /// Show or hide the hidden properties of `Doc Info`.
    pub fn toggle_doc_info_properties(&mut self) -> bool {
        let Some(info) = self.page_session.doc_info.as_mut() else {
            return false;
        };
        info.properties_expanded = !info.properties_expanded;
        true
    }

    /// The value that a tap on checkbox property `property_id` of `doc_id` writes.
    pub fn toggled_doc_property(&self, doc_id: &str, property_id: &str) -> Option<String> {
        let property = self
            .active_workspace()
            .doc_properties
            .iter()
            .find(|property| {
                property.id == property_id && property.kind == PropertyKind::Checkbox
            })?;
        let checked = property.values.get(doc_id).is_some_and(|v| v == "true");
        Some((!checked).to_string())
    }

    /// Set the value of property `property_id` of an untrashed document of the active
    /// workspace.
    pub fn set_doc_property_scoped(
        &mut self,
        ws_id: &str,
        doc_id: &str,
        property_id: &str,
        value: &str,
    ) -> bool {
        if !self.can_write_doc(ws_id, doc_id) || self.doc_by_id(doc_id).is_none_or(|d| d.trashed) {
            return false;
        }
        let ws = self.active_workspace_mut();
        let Some(property) = ws
            .doc_properties
            .iter_mut()
            .find(|property| property.id == property_id)
        else {
            return false;
        };
        if property.values.get(doc_id).map(String::as_str) == Some(value) {
            return false;
        }
        property
            .values
            .insert(doc_id.to_string(), value.to_string());
        ws.navigation_revision = next_revision();
        true
    }

    /// Open `Today's activity` of the open journal with the documents of its day.
    pub fn open_journal_activity(&mut self, now_ms: f64) -> bool {
        let Some(activity) = self.page_doc_id().and_then(|id| self.journal_activity(id)) else {
            return false;
        };
        self.page_session.journal_activity = Some(activity);
        self.open_sheet_from(
            MobileSheet::JournalActivity,
            Some("mobile.page.more_btn"),
            now_ms,
        );
        true
    }

    /// The documents that the open `Today's activity` lists, as it read them when it opened.
    pub fn listed_journal_activity(&self) -> Option<&JournalActivity> {
        self.page_session.journal_activity.as_ref()
    }

    /// Untrashed documents created and updated on the journal date of `doc_id`, oldest first
    /// and then by ID (`sortPagesByDate`), or `None` when the document is no journal. The day
    /// is the local calendar day of the host's UTC offset (`utc_offset_minutes`).
    pub fn journal_activity(&self, doc_id: &str) -> Option<JournalActivity> {
        let date = self.doc_by_id(doc_id)?.journal_date.as_deref()?;
        // The UTC instant at which the local day starts.
        let start = crate::views::journal_day_start_ms(date)
            .saturating_sub(i64::from(self.utc_offset_minutes).saturating_mul(60_000));
        let ws = self.active_workspace();
        let on_day =
            |ms: Option<i64>| ms.filter(|ms| (start..start.saturating_add(DAY_MS)).contains(ms));
        let mut created = Vec::new();
        let mut updated = Vec::new();
        for doc in ws.docs().iter().filter(|doc| !doc.trashed) {
            let created_ms = ws.doc_created_ms.get(&doc.id).copied();
            if let Some(ms) = on_day(created_ms.and_then(stored_doc_time)) {
                created.push((ms, doc.id.clone()));
            }
            if let Some(ms) = on_day(doc.updated_date_ms.and_then(stored_doc_time)) {
                updated.push((ms, doc.id.clone()));
            }
        }
        let oldest_first = |mut rows: Vec<(i64, String)>| {
            rows.sort();
            rows.into_iter().map(|(_, id)| id).collect()
        };
        Some(JournalActivity {
            created: oldest_first(created),
            updated: oldest_first(updated),
        })
    }

    /// Close `Today's activity` and open document `doc_id` of it.
    pub fn activate_journal_activity(&mut self, doc_id: &str, now_ms: f64) -> bool {
        let listed = self.active_sheet == MobileSheet::JournalActivity
            && self
                .listed_journal_activity()
                .is_some_and(|a| a.created.iter().chain(&a.updated).any(|id| id == doc_id))
            && self.doc_by_id(doc_id).is_some_and(|doc| !doc.trashed);
        if !listed {
            return false;
        }
        self.close_sheet(now_ms);
        self.open_doc(doc_id, Origin::Direct(DirectKind::Link));
        true
    }
}

#[cfg(test)]
mod tests {
    use affine_client::{DirectKind, NavTarget, Origin, domain::PropertyKind};
    use ui_tokens::ThemeMode;

    use super::*;
    use crate::{
        Locale,
        showcase::seed_showcase_state,
        state::{DocAction, MobileDocProperty},
    };

    fn state_on(date: &str) -> MobileAppState {
        seed_showcase_state(Locale::En, ThemeMode::Light, date)
    }

    #[test]
    fn header_title_shows_from_158px_for_page_mode_documents_that_are_no_journal() {
        let mut state = state_on("2026-11-25");
        state.open_doc("doc-sync", Origin::Direct(DirectKind::Home));
        state.set_page_view_mode("doc-arch", DocMode::Edgeless, 0.0);
        for (doc, scroll, shows) in [
            ("doc-sync", 0.0, false),
            ("doc-sync", 157.9, false),
            ("doc-sync", PAGE_TITLE_SCROLL_Y, true),
            ("doc-sync", 900.0, true),
            ("doc-journal", 900.0, false),
            ("doc-arch", 900.0, false),
        ] {
            assert_eq!(
                state.page_header_shows_title(doc, scroll),
                shows,
                "{doc} at {scroll}"
            );
        }
    }

    #[test]
    fn immersive_chrome_toggles_on_taps_hides_by_generation_and_resets_per_document() {
        let mut state = state_on("2026-11-25");
        state.open_doc("doc-arch", Origin::Direct(DirectKind::Home));
        state.sync_immersive_chrome();
        assert!(
            !state.page_chrome_hidden(844.0, 390.0),
            "Page mode is never immersive"
        );
        state.set_page_view_mode("doc-arch", DocMode::Edgeless, 0.0);
        state.sync_immersive_chrome();
        assert!(
            !state.page_chrome_hidden(390.0, 844.0),
            "portrait keeps the chrome"
        );
        assert!(
            state.page_chrome_hidden(844.0, 390.0),
            "landscape starts hidden"
        );
        assert!(!state.shows_tabbar(844.0, 390.0, false));

        // (press, release, canvas selection, shown chrome after the release)
        for (press, release, selection, shown) in [
            ((100.0, 100.0), (108.0, 92.0), false, true),
            ((100.0, 100.0), (100.0, 100.0), false, false),
            ((100.0, 100.0), (109.0, 100.0), false, false),
            ((100.0, 100.0), (100.0, 100.0), true, false),
        ] {
            state.press_immersive_canvas(press.0, press.1);
            let _ = state.release_immersive_canvas(release.0, release.1, selection);
            assert_eq!(
                !state.page_chrome_hidden(844.0, 390.0),
                shown,
                "{press:?} -> {release:?} with selection {selection}"
            );
        }
        assert_eq!(
            state.release_immersive_canvas(100.0, 100.0, false),
            ImmersiveTap::Ignored,
            "a release without a press is no tap"
        );

        let first = state.toggle_immersive_chrome().expect("shows the chrome");
        assert!(state.shows_tabbar(844.0, 390.0, false));
        assert_eq!(state.toggle_immersive_chrome(), None);
        let second = state
            .toggle_immersive_chrome()
            .expect("shows the chrome again");
        assert!(
            !state.hide_immersive_chrome(first),
            "a stale hide changes nothing"
        );
        assert!(!state.page_chrome_hidden(844.0, 390.0));
        assert!(state.hide_immersive_chrome(second));
        assert!(state.page_chrome_hidden(844.0, 390.0));

        state.toggle_immersive_chrome();
        state.open_doc("doc-sync", Origin::Direct(DirectKind::Home));
        state.set_page_view_mode("doc-sync", DocMode::Edgeless, 0.0);
        state.sync_immersive_chrome();
        assert!(
            state.page_chrome_hidden(844.0, 390.0),
            "another document starts hidden"
        );
    }

    #[test]
    fn outgoing_links_expand_and_open_their_target_as_a_link_from_the_document() {
        let mut state = state_on("2026-11-25");
        state.open_doc("doc-journal", Origin::Journal);
        let journal_seq = state.active_workspace().history.current().map(|e| e.seq);
        assert_eq!(
            state
                .outgoing_link_targets("doc-journal")
                .iter()
                .map(|doc| doc.id.as_str())
                .collect::<Vec<_>>(),
            ["doc-arch"]
        );
        assert_eq!(state.outgoing_link_count("doc-journal"), 1);
        assert!(!state.toggle_doc_info_outgoing(), "needs the open sheet");
        state.open_sheet(MobileSheet::DocInfo, 0.0);
        assert!(state.toggle_doc_info_outgoing());
        assert!(!state.activate_doc_info_outgoing(1, 10.0));
        assert!(state.activate_doc_info_outgoing(0, 10.0));
        assert_eq!(state.active_sheet, MobileSheet::None);
        assert_eq!(state.route, MobileRoute::Page("doc-arch".into()));
        let current = state.active_workspace().history.current().cloned();
        assert_eq!(
            current.as_ref().map(|e| &e.target),
            Some(&NavTarget::Doc("doc-arch".into()))
        );
        assert_eq!(
            current.map(|e| e.origin),
            Some(Origin::DocLink {
                parent_seq: journal_seq.unwrap_or_default(),
                block_id: None,
            })
        );
    }

    fn property(
        id: &str,
        kind: PropertyKind,
        show: &str,
        value: Option<&str>,
    ) -> MobileDocProperty {
        MobileDocProperty {
            id: id.into(),
            name: String::new(),
            kind,
            property_type: String::new(),
            show: show.into(),
            values: value
                .map(|v| [("doc-arch".to_string(), v.to_string())].into())
                .unwrap_or_default(),
        }
    }

    #[test]
    fn doc_info_properties_hide_by_show_mode_and_toggle_checkboxes_of_writable_documents() {
        let mut state = state_on("2026-11-25");
        state.active_workspace_mut().doc_properties = vec![
            property("p-text", PropertyKind::Text, "always-show", Some("Draft")),
            property("p-check", PropertyKind::Checkbox, "always-show", None),
            property("p-empty", PropertyKind::Number, "hide-when-empty", None),
            property(
                "p-date",
                PropertyKind::Date,
                "hide-when-empty",
                Some("2026-11-25"),
            ),
            property("p-hidden", PropertyKind::Text, "always-hide", Some("x")),
        ];
        state.open_doc("doc-arch", Origin::Direct(DirectKind::Home));
        state.open_sheet(MobileSheet::DocInfo, 0.0);
        let ids = |state: &MobileAppState| {
            let (rows, hidden) = state.doc_info_properties("doc-arch");
            let ids: Vec<String> = rows.iter().map(|(p, _)| p.id.clone()).collect();
            (ids, hidden)
        };
        assert_eq!(
            ids(&state),
            (vec!["p-text".into(), "p-check".into(), "p-date".into()], 2)
        );
        assert!(state.toggle_doc_info_properties());
        assert_eq!(ids(&state).0.len(), 5);

        assert_eq!(state.toggled_doc_property("doc-arch", "p-text"), None);
        let value = state.toggled_doc_property("doc-arch", "p-check");
        assert_eq!(value.as_deref(), Some("true"));
        let ws = state.active_workspace_id().to_string();
        assert!(state.set_doc_property_scoped(&ws, "doc-arch", "p-check", "true"));
        assert!(!state.set_doc_property_scoped(&ws, "doc-arch", "p-check", "true"));
        assert_eq!(
            state.toggled_doc_property("doc-arch", "p-check").as_deref(),
            Some("false")
        );
        assert!(!state.set_doc_property_scoped(&ws, "doc-trash", "p-check", "true"));
        state.active_workspace_mut().catalog_read_only = true;
        assert!(!state.set_doc_property_scoped(&ws, "doc-arch", "p-check", "false"));
    }

    #[test]
    fn journal_activity_lists_untrashed_documents_of_the_journal_day_oldest_first() {
        // Showcase times are Unix seconds on 2025-11-24 UTC.
        let mut state = state_on("2025-11-24");
        let ws = state.active_workspace_mut();
        for (doc, created) in [
            ("doc-sync", 1_763_942_400_000),
            ("doc-arch", 1_764_028_799_000),
            ("doc-journal", 1_764_028_800_000),
            ("doc-trash", 1_763_990_000_000),
        ] {
            ws.doc_created_ms.insert(doc.into(), created);
        }
        state.open_doc("doc-journal", Origin::Journal);
        assert_eq!(
            state.doc_actions("doc-journal").first(),
            Some(&DocAction::JournalActivity)
        );
        assert!(
            !state
                .doc_actions("doc-arch")
                .contains(&DocAction::JournalActivity)
        );
        assert_eq!(state.journal_activity("doc-arch"), None);
        assert_eq!(
            state.journal_activity("doc-journal"),
            Some(JournalActivity {
                created: vec!["doc-sync".into(), "doc-arch".into()],
                updated: vec!["doc-sync".into(), "doc-journal".into(), "doc-arch".into()],
            })
        );
        assert!(state.open_journal_activity(0.0));
        assert_eq!(state.active_sheet, MobileSheet::JournalActivity);
        assert!(!state.activate_journal_activity("doc-trash", 5.0));
        assert!(state.activate_journal_activity("doc-sync", 5.0));
        assert_eq!(state.active_sheet, MobileSheet::None);
        assert_eq!(state.route, MobileRoute::Page("doc-sync".into()));
    }

    #[test]
    fn journal_activity_buckets_times_by_the_local_day_of_the_host_offset() {
        const DAY_START_UTC: i64 = 1_763_942_400_000; // 2025-11-24 00:00 UTC
        const MIN: i64 = 60_000;
        // `(UTC offset in minutes, creation time, listed on the journal day 2025-11-24)`
        for (offset, created, listed) in [
            (0, DAY_START_UTC - 30 * MIN, false),
            // 07:30 on 2025-11-24 in UTC+8 is still 2025-11-23 in UTC.
            (480, DAY_START_UTC - 30 * MIN, true),
            (480, DAY_START_UTC + 23 * 60 * MIN + 30 * MIN, false),
            // 22:00 on 2025-11-24 in UTC-5 is already 2025-11-25 in UTC.
            (-300, DAY_START_UTC + 27 * 60 * MIN, true),
            (-300, DAY_START_UTC + 30 * MIN, false),
            // UTC+5:30 starts the day 5.5 hours before UTC does.
            (330, DAY_START_UTC - 330 * MIN, true),
            (330, DAY_START_UTC - 330 * MIN - 1, false),
            (330, DAY_START_UTC + 24 * 60 * MIN - 330 * MIN - 1, true),
        ] {
            let mut state = state_on("2025-11-24");
            state.utc_offset_minutes = offset;
            state
                .active_workspace_mut()
                .doc_created_ms
                .insert("doc-sync".into(), created);
            let activity = state.journal_activity("doc-journal").expect("journal");
            assert_eq!(
                activity.created.iter().any(|id| id == "doc-sync"),
                listed,
                "offset {offset}, created {created}"
            );
        }
    }

    #[test]
    fn journal_activity_keeps_creation_out_of_updated_when_the_update_time_is_absent() {
        let mut state = state_on("2025-11-24");
        let ws = state.active_workspace_mut();
        let doc = ws.doc_mut("doc-sync").expect("doc");
        let created = doc.updated_at_ms;
        doc.updated_date_ms = None;
        ws.doc_created_ms.insert("doc-sync".into(), created);

        let activity = state.journal_activity("doc-journal").expect("journal");
        assert!(activity.created.iter().any(|id| id == "doc-sync"));
        assert!(!activity.updated.iter().any(|id| id == "doc-sync"));
    }

    #[test]
    fn header_share_hides_in_a_local_workspace() {
        let state = state_on("2026-11-25");
        assert!(
            !state.page_shows_share("doc-arch"),
            "the showcase workspace is local"
        );
    }
}
