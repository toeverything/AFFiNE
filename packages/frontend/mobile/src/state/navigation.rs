//! Navigation of the active workspace: the history stack, the route that it shows, the
//! breadcrumb, and the backlinks of a document.

use affine_client::{
    BacklinksResult, BreadcrumbAction, BreadcrumbDerivation, DirectKind, DocMetaSnapshot,
    LocationChoice, NavTarget, Origin, WorkspaceBreadcrumbSnapshot, nav::breadcrumb,
};

use super::{MobileAppState, MobileRoute, MobileSheet, MobileTab};

impl MobileAppState {
    /// Navigate backward to `parent_target` by popping the stack when `parent_target` is
    /// immediately behind the current entry (or replacing in-place when entered deeply),
    /// never pushing a duplicate entry onto `history`.
    pub fn navigate_back_or_replace(&mut self, parent_target: NavTarget, now_ms: f64) {
        if self.active_sheet != MobileSheet::None {
            self.close_sheet(now_ms);
            return;
        }
        let ws = self.active_workspace_mut();
        if ws
            .history
            .peek_back()
            .is_some_and(|prev| prev.target == parent_target && prev.scope == ws.scope)
        {
            ws.history.pop_back();
            self.sync_route_from_history();
        } else {
            let scope = ws.scope.clone();
            ws.history.replace_current(
                scope,
                parent_target,
                Origin::Direct(DirectKind::AllDocs),
                None,
            );
            self.sync_route_from_history();
        }
    }

    /// Push `target` onto `history` unless it already sits at the top of the active scope.
    pub fn navigate_target(&mut self, target: NavTarget, origin: Origin) {
        let already_current = {
            let ws = self.active_workspace();
            ws.history
                .current()
                .is_some_and(|cur| cur.target == target && cur.scope == ws.scope)
        };
        if already_current {
            self.sync_route_from_history();
            return;
        }
        self.save_current_explorer_scroll();
        let ws = self.active_workspace_mut();
        let scope = ws.scope.clone();
        ws.history.push(scope, target, origin, None);
        self.explorer_scroll_y = 0.0;
        self.sync_route_from_history();
    }

    pub fn open_doc(&mut self, doc_id: &str, origin: Origin) {
        self.page_scroll_y = 0.0;
        self.navigate_target(NavTarget::Doc(doc_id.to_string()), origin);
    }

    /// Open a document from All Docs.
    pub fn open_document(&mut self, doc_id: &str, _now_ms: f64) {
        self.open_doc(doc_id, Origin::Direct(DirectKind::AllDocs));
    }

    pub fn pick_location(&mut self, seq: u64, choice: Option<LocationChoice>, now_ms: f64) {
        self.active_workspace_mut()
            .history
            .pick_location(seq, choice);
        self.close_sheet(now_ms);
    }

    pub fn click_breadcrumb(&mut self, action: &BreadcrumbAction, now_ms: f64) {
        self.click_breadcrumb_from(action, None, now_ms);
    }

    pub fn click_breadcrumb_from(
        &mut self,
        action: &BreadcrumbAction,
        trigger_a11y_id: Option<&str>,
        now_ms: f64,
    ) {
        match action {
            BreadcrumbAction::OpenLocationSheet { owner_seq } => {
                let fallback = format!("breadcrumb.slot.switcher:{owner_seq}");
                let trigger = trigger_a11y_id.unwrap_or(&fallback);
                self.open_sheet_from(MobileSheet::LocationAndTrail, Some(trigger), now_ms);
            }
            _ => {
                let clicked = {
                    let ws = self.active_workspace_mut();
                    let scope = ws.scope.clone();
                    ws.history
                        .click_breadcrumb_ancestor(action, scope)
                        .is_some()
                };
                if clicked {
                    self.sync_route_from_history();
                }
            }
        }
    }

    pub fn sync_route_from_history(&mut self) {
        let Some((target, origin)) = self
            .active_workspace()
            .history
            .current()
            .map(|e| (e.target.clone(), &e.origin))
        else {
            return;
        };
        let journal = *origin == Origin::Journal;
        match target {
            NavTarget::Home => {
                self.active_tab = MobileTab::Home;
                self.route = MobileRoute::Home;
            }
            NavTarget::AllDocs
            | NavTarget::Folder(_)
            | NavTarget::Collection(_)
            | NavTarget::Tag(_)
            | NavTarget::Trash => {
                self.active_tab = MobileTab::Explorer;
                self.route = MobileRoute::Explorer;
            }
            NavTarget::Journals => {
                self.active_tab = MobileTab::Journals;
                self.route = MobileRoute::Journals;
            }
            NavTarget::Search => {
                self.active_tab = MobileTab::Search;
                self.route = MobileRoute::Search;
            }
            NavTarget::Doc(id) => {
                if journal {
                    self.active_tab = MobileTab::Journals;
                }
                let ws = self.active_workspace_mut();
                if ws.doc(&id).is_some_and(|doc| !doc.trashed)
                    && ws.recent_doc_ids.first() != Some(&id)
                {
                    ws.recent_doc_ids.retain(|recent| recent != &id);
                    ws.recent_doc_ids.insert(0, id.clone());
                    ws.recent_doc_ids.truncate(3);
                }
                self.route = MobileRoute::Page(id);
            }
            NavTarget::Settings => {
                self.route = MobileRoute::Settings;
            }
        }
        let now_ms = self.last_now_ms;
        self.settle_route_change(now_ms);
        self.restore_current_explorer_scroll();
        crate::telemetry_hub::route_entered(self, false);
    }

    pub fn breadcrumb_snapshot(&mut self) -> WorkspaceBreadcrumbSnapshot {
        let locale = self.locale();
        let ws = self.active_workspace_mut();
        let forest =
            ws.folder_cache
                .resolve(ws.folders_resolved, ws.folder_revision, &ws.folder_rows);
        let docs = ws
            .docs()
            .iter()
            .map(|d| {
                (
                    d.id.clone(),
                    DocMetaSnapshot {
                        title: d.display_title(locale),
                        trashed: d.trashed,
                        journal_date: d.journal_date.clone(),
                        revoked_or_deleted: false,
                    },
                )
            })
            .collect();
        WorkspaceBreadcrumbSnapshot {
            folders_resolved: ws.folders_resolved,
            forest,
            docs,
            collections: ws
                .collections
                .iter()
                .map(|c| (c.id.clone(), c.name.clone()))
                .collect(),
            tags: ws.tags.iter().cloned().collect(),
        }
    }

    pub fn derive_breadcrumb(&mut self) -> BreadcrumbDerivation {
        let snapshot = self.cached_breadcrumb_snapshot();
        breadcrumb::derive(&self.active_workspace().history, &snapshot)
    }

    pub fn backlinks_for(&self, doc_id: &str) -> BacklinksResult {
        let ws = self.active_workspace();
        ws.derived
            .backlinks_builds
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let live_clocks = self.live_doc_clocks();
        ws.link_graph
            .backlinks(doc_id, &live_clocks, ws.workspace_index_seeded, None)
    }
}
