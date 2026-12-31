//! Scoped document creation, journal management, trash restore/delete with confirmation,
//! Settings rows, and Explorer vertical scroll helpers on [`MobileAppState`].

use std::collections::BTreeSet;

use affine_client::{DirectKind, NavTarget, Origin};
use affine_i18n::Key;
use affine_store::workspace_db::{FavoriteKind, FavoriteRecord, FavoriteRef, FolderRow};
use blocksuite_playground_doc::fractional_index::generate_key_between;
use ui_kit::notification::Notification;

use crate::locale_format;
use crate::{
    Locale,
    state::{
        ExperimentalFlag, MobileAppState, MobileDocRecord, MobileSheet, SettingPickerKind,
        SettingRowInteraction, SettingsGroupId, ThemePreference,
    },
};

/// A new document, folder, or folder link ID (`<prefix>-<hex>`) from a random 53-bit value of
/// the platform random source. The old IDs came from a counter that started again at each
/// launch, so a new item took the ID of an item that an earlier launch created.
pub(crate) fn random_entity_id(prefix: &str) -> blocksuite_playground_doc::DocResult<String> {
    blocksuite_playground_doc::try_random_client_id().map(|seed| format!("{prefix}-{seed:x}"))
}

/// Encode `(ws_id, doc_id)` with an unambiguous byte-length prefix (`"{ws_len}:{ws_id}{doc_id}"`)
/// so workspace or document IDs containing `.` or `:` never collide.
pub fn encode_scoped_doc_target(ws_id: &str, doc_id: &str) -> String {
    format!("{}:{ws_id}{doc_id}", ws_id.len())
}

/// Decode a length-prefixed scoped document target created by [`encode_scoped_doc_target`].
pub fn decode_scoped_doc_target(raw: &str) -> Option<(&str, &str)> {
    let (len_str, rest) = raw.split_once(':')?;
    let ws_len: usize = len_str.parse().ok()?;
    if ws_len > rest.len() || !rest.is_char_boundary(ws_len) {
        return None;
    }
    Some((&rest[..ws_len], &rest[ws_len..]))
}

impl MobileAppState {
    /// The time that a document write stores without a host clock: the start of today plus
    /// the scheduler time.
    pub(crate) fn scheduler_doc_time_ms(&self, now_ms: f64) -> i64 {
        crate::views::journal_day_start_ms(&self.today_date).saturating_add(now_ms.max(0.0) as i64)
    }

    pub fn active_workspace_id(&self) -> &str {
        &self.active_workspace().scope.workspace_id
    }

    /// Adjust `home_scroll_y` by `delta_y` and clamp to `0.0..=max_scroll`.
    pub fn scroll_home_by(&mut self, delta_y: f32, max_scroll: f32) {
        let current = crate::home_model::clamp_scroll(self.home_scroll_y, max_scroll);
        self.home_scroll_y = crate::home_model::clamp_scroll(current + delta_y, max_scroll);
    }

    /// Adjust `explorer_scroll_y` by `delta_y`, clamp to `0.0..=max_scroll`, and persist it
    /// against the current history entry `seq` for back-navigation restoration.
    pub fn scroll_explorer_by(&mut self, delta_y: f32, max_scroll: f32) {
        let ceiling = max_scroll.max(0.0);
        self.explorer_scroll_y = (self.explorer_scroll_y + delta_y).clamp(0.0, ceiling);
        if let Some(seq) = self.active_workspace().history.current().map(|e| e.seq) {
            self.explorer_scroll_by_seq
                .insert(seq, self.explorer_scroll_y);
        }
    }

    pub(crate) fn save_current_explorer_scroll(&mut self) {
        if self.route == crate::state::MobileRoute::Explorer
            && let Some(seq) = self.active_workspace().history.current().map(|e| e.seq)
        {
            self.explorer_scroll_by_seq
                .insert(seq, self.explorer_scroll_y.max(0.0));
        }
    }

    pub(crate) fn restore_current_explorer_scroll(&mut self) {
        if self.route == crate::state::MobileRoute::Explorer {
            self.explorer_scroll_y = self
                .active_workspace()
                .history
                .current()
                .and_then(|e| self.explorer_scroll_by_seq.get(&e.seq).copied())
                .unwrap_or(0.0);
        }
    }

    /// Create a new document in the active workspace, optionally placing a folder link under
    /// `folder_id`, and immediately open it.
    pub fn create_doc(&mut self, folder_id: Option<&str>, now_ms: f64) -> String {
        self.create_doc_with_placement(folder_id, false, DirectKind::AllDocs, now_ms)
    }

    pub(crate) fn create_doc_with_placement(
        &mut self,
        folder_id: Option<&str>,
        at_start: bool,
        direct: DirectKind,
        now_ms: f64,
    ) -> String {
        use affine_client::organize::{FolderDrop, LinkKind, plan_link_drop};
        if self.active_workspace_read_only() {
            return String::new();
        }
        let Ok(doc_id) = random_entity_id("doc") else {
            return String::new();
        };
        let Ok(link_id) = folder_id.map(|_| random_entity_id("l")).transpose() else {
            return String::new();
        };
        let updated_at_ms = self.scheduler_doc_time_ms(now_ms);
        let (doc_id, origin) = {
            let ws = self.active_workspace_mut();
            let plan = if at_start && let (Some(folder), Some(link)) = (folder_id, &link_id) {
                plan_link_drop(
                    &ws.folder_rows,
                    LinkKind::Doc,
                    &doc_id,
                    link,
                    FolderDrop::Inside(folder),
                )
            } else {
                None
            };
            ws.docs_mut().insert(
                0,
                MobileDocRecord {
                    id: doc_id.clone(),
                    title: String::new(),
                    body_preview: String::new(),
                    tags: Vec::new(),
                    updated_date_ms: Some(updated_at_ms),
                    updated_at_ms,
                    is_favorite: false,
                    trashed: false,
                    journal_date: None,
                    primary_mode: crate::state::DocMode::Page,
                    clock: 1,
                    outgoing_edges: Vec::new(),
                    blocks: Vec::new(),
                },
            );
            ws.link_graph.replace_edges(&doc_id, Vec::new(), 1);

            let origin = if let (Some(plan), Some(link_id)) = (plan, &link_id) {
                for change in plan.rows {
                    if let Some(row) = ws.folder_rows.iter_mut().find(|row| row.id == change.id) {
                        row.index = change.index;
                    } else {
                        ws.folder_rows.push(change);
                    }
                }
                ws.folder_revision += 1;
                Origin::Placement {
                    link_id: link_id.clone(),
                }
            } else if !at_start && let (Some(fid), Some(link_id)) = (folder_id, link_id) {
                let max_idx = ws
                    .folder_rows
                    .iter()
                    .filter(|r| r.parent_id.as_deref() == Some(fid))
                    .map(|r| r.index.as_str())
                    .max();
                let index = generate_key_between(max_idx, None)
                    .unwrap_or_else(|_| format!("{}V", max_idx.unwrap_or("a0")));
                ws.folder_rows.push(FolderRow {
                    id: link_id.clone(),
                    parent_id: Some(fid.to_string()),
                    data: doc_id.clone(),
                    folder_type: "doc".to_string(),
                    index,
                });
                ws.folder_revision += 1;
                Origin::Placement { link_id }
            } else {
                Origin::Direct(direct)
            };
            (doc_id, origin)
        };
        self.open_doc(&doc_id, origin);
        doc_id
    }

    /// Select a calendar date in the `Journals` tab.
    pub fn select_journal_date(&mut self, date: &str) {
        self.selected_journal_date = date.to_string();
    }

    /// Open the first untrashed journal for `date`, or create and open one in a writable workspace.
    pub fn open_or_create_journal_for_date(&mut self, date: &str, now_ms: f64) -> String {
        if let Some(existing_id) = self.first_journal_on(date).map(|doc| doc.id.clone()) {
            self.open_doc(&existing_id, Origin::Journal);
            return existing_id;
        }
        if self.active_workspace_read_only() {
            return String::new();
        }
        let locale = self.locale();
        let Ok(doc_id) = random_entity_id("doc") else {
            return String::new();
        };
        let updated_at_ms = self.scheduler_doc_time_ms(now_ms);
        let doc_id = {
            let ws = self.active_workspace_mut();
            ws.docs_mut().insert(
                0,
                MobileDocRecord {
                    id: doc_id.clone(),
                    title: affine_i18n::mobile_journal_title(locale, &date),
                    body_preview: String::new(),
                    tags: vec!["daily".to_string()],
                    updated_date_ms: Some(updated_at_ms),
                    updated_at_ms,
                    is_favorite: false,
                    trashed: false,
                    journal_date: Some(date.to_string()),
                    primary_mode: crate::state::DocMode::Page,
                    clock: 1,
                    outgoing_edges: Vec::new(),
                    blocks: Vec::new(),
                },
            );
            ws.link_graph.replace_edges(&doc_id, Vec::new(), 1);
            doc_id
        };
        self.open_doc(&doc_id, Origin::Journal);
        doc_id
    }

    /// Open the two-step permanent-delete confirmation sheet for `(ws_id, doc_id)` only when
    /// `ws_id` matches the active workspace and `doc_id` is currently in Trash.
    pub fn request_delete_doc_scoped(
        &mut self,
        ws_id: &str,
        doc_id: &str,
        trigger_a11y_id: Option<&str>,
        now_ms: f64,
    ) -> bool {
        if !self.can_write_doc(ws_id, doc_id) {
            return false;
        }
        let ws = self.active_workspace();
        if ws.scope.workspace_id != ws_id {
            return false;
        }
        if !ws.doc(doc_id).is_some_and(|d| d.trashed) {
            return false;
        }
        self.pending_delete_target = Some((ws_id.to_string(), doc_id.to_string()));
        self.open_sheet_from(MobileSheet::ConfirmDeleteDoc, trigger_a11y_id, now_ms);
        true
    }

    /// Restore a trashed document scoped to `(ws_id, doc_id)`, synchronizing its `link_graph`
    /// clock so workspace backlinks stay `Ready`.
    pub fn restore_doc_scoped(&mut self, ws_id: &str, doc_id: &str) -> bool {
        if !self.can_write_doc(ws_id, doc_id) {
            return false;
        }
        let ws = self.active_workspace_mut();
        if ws.scope.workspace_id != ws_id {
            return false;
        }
        if !ws.doc(doc_id).is_some_and(|d| d.trashed) {
            return false;
        }
        let Some(doc) = ws.doc_mut(doc_id) else {
            return false;
        };
        doc.trashed = false;
        doc.clock += 1;
        let edges = doc.outgoing_edges.clone();
        let clock = doc.clock;
        ws.link_graph.replace_edges(doc_id, edges, clock);
        true
    }

    /// Permanently delete a trashed document scoped to `(ws_id, doc_id)`, purge all history
    /// entries pointing to it, close the confirmation sheet, and navigate safely.
    pub fn delete_doc_permanently_scoped(
        &mut self,
        ws_id: &str,
        doc_id: &str,
        now_ms: f64,
    ) -> bool {
        if !self.can_write_doc(ws_id, doc_id) {
            return false;
        }
        let ws = self.active_workspace();
        if ws.scope.workspace_id != ws_id || !ws.doc(doc_id).is_some_and(|d| d.trashed) {
            return false;
        }
        crate::telemetry_hub::doc_removed(self, doc_id, true);
        self.pending_delete_target = None;
        self.close_sheet(now_ms);
        self.forget_docs(&BTreeSet::from([doc_id.to_string()]), now_ms);
        true
    }

    /// Remove `doc_ids` from the active workspace with their CRDT caches, folder links,
    /// collection memberships, backlinks, and history entries, then navigate safely when the
    /// open page or a pending delete confirmation referred to one of them.
    pub(crate) fn forget_docs(&mut self, doc_ids: &BTreeSet<String>, now_ms: f64) {
        if doc_ids.is_empty() {
            return;
        }
        let pending_hit = self
            .pending_delete_target
            .as_ref()
            .is_some_and(|(ws_id, id)| ws_id == self.active_workspace_id() && doc_ids.contains(id));
        let ws = self.active_workspace_mut();
        ws.docs_mut().retain(|d| !doc_ids.contains(&d.id));
        ws.recent_doc_ids.retain(|doc| !doc_ids.contains(doc));
        for doc_id in doc_ids {
            ws.previews.forget(doc_id);
            ws.doc_roles.remove(doc_id);
            ws.remove_doc_crdt_update(doc_id);
            ws.doc_created_ms.remove(doc_id);
            ws.forget_outbound_refs(doc_id);
            ws.link_graph.replace_edges(doc_id, Vec::new(), u64::MAX);
        }
        let rows_before = ws.folder_rows.len();
        ws.folder_rows
            .retain(|r| !(r.folder_type == "doc" && doc_ids.contains(&r.data)));
        if ws.folder_rows.len() != rows_before {
            ws.folder_revision += 1;
        }
        for col in &mut ws.collections {
            col.doc_ids.retain(|id| !doc_ids.contains(id));
        }
        ws.summary.doc_count = ws.active_doc_count();
        let scope = ws.scope.clone();
        for doc_id in doc_ids {
            ws.history
                .remove_target(&scope, &NavTarget::Doc(doc_id.clone()));
        }
        if ws.history.is_empty() {
            ws.history.push(
                scope,
                NavTarget::AllDocs,
                Origin::Direct(DirectKind::AllDocs),
                None,
            );
        }
        if pending_hit {
            self.pending_delete_target = None;
            if matches!(
                self.active_sheet,
                MobileSheet::ConfirmDeleteDoc | MobileSheet::ConfirmTrashDoc
            ) {
                self.close_sheet(now_ms);
            }
        }
        self.sync_route_from_history();
    }

    /// Whether `(ws_id, target)` is a valid favorite target in a writable workspace.
    pub(crate) fn can_favorite_target(&self, ws_id: &str, target: &FavoriteRef) -> bool {
        let ws = self.active_workspace();
        if ws.scope.workspace_id != ws_id || self.active_workspace_read_only() {
            return false;
        }
        match target.kind {
            FavoriteKind::Doc => {
                ws.doc(&target.id).is_some_and(|doc| !doc.trashed)
                    && ws
                        .doc_roles
                        .get(&target.id)
                        .is_none_or(|role| *role != crate::state::DocRole::Unknown)
            }
            FavoriteKind::Collection => ws.collections.iter().any(|c| c.id == target.id),
            FavoriteKind::Tag => ws.tags.iter().any(|(id, _)| id == &target.id),
            FavoriteKind::Folder => false,
        }
    }

    /// Whether `doc_id` in `ws_id` may be starred or unstarred.
    ///
    /// Permits read-only documents (`DocRole::Reader`) in a writable workspace while blocking
    /// read-only/write-fenced workspaces, trashed documents, and `DocRole::Unknown`.
    pub(crate) fn can_favorite_doc(&self, ws_id: &str, doc_id: &str) -> bool {
        self.can_favorite_target(ws_id, &FavoriteRef::new(FavoriteKind::Doc, doc_id))
    }

    /// Whether `doc_id` in `ws_id` may be duplicated into a new document in the same workspace.
    ///
    /// Duplicating creates a new document in the workspace (requiring a writable workspace) while
    /// only reading the source (`Doc_Copy = Doc_Read`, permitting `DocRole::Reader` and blocking
    /// `DocRole::Unknown`, trashed documents, and read-only/write-fenced workspaces).
    pub(crate) fn can_duplicate_doc(&self, ws_id: &str, doc_id: &str) -> bool {
        let ws = self.active_workspace();
        ws.scope.workspace_id == ws_id
            && !self.active_workspace_read_only()
            && ws.doc(doc_id).is_some_and(|doc| !doc.trashed)
            && ws
                .doc_roles
                .get(doc_id)
                .is_none_or(|role| *role != crate::state::DocRole::Unknown)
    }

    /// Whether the Explorer document card exposes the `⋯` / swipe actions sheet.
    pub(crate) fn can_open_explorer_doc_actions(&self, ws_id: &str, doc_id: &str) -> bool {
        self.can_favorite_doc(ws_id, doc_id)
            || self.can_duplicate_doc(ws_id, doc_id)
            || (self.can_write_doc(ws_id, doc_id)
                && self.doc_by_id(doc_id).is_some_and(|doc| !doc.trashed))
    }

    /// Toggle favorite membership for a document, collection, or tag scoped to `ws_id`.
    pub fn toggle_favorite_target_scoped(&mut self, ws_id: &str, target: &FavoriteRef) -> bool {
        if !self.can_favorite_target(ws_id, target) {
            return false;
        }
        let ws = self.active_workspace_mut();
        let mut records = ws.materialize_favorites();
        let next = if let Some(pos) = records.iter().position(|record| &record.target == target) {
            records.remove(pos);
            false
        } else {
            let index = generate_key_between(None, records.first().map(|r| r.index.as_str()))
                .unwrap_or_else(|_| "a0".to_string());
            records.insert(
                0,
                FavoriteRecord {
                    target: target.clone(),
                    index,
                },
            );
            true
        };
        ws.set_favorite_records(records);
        if target.kind == FavoriteKind::Doc
            && let Some(doc) = ws.doc_mut(&target.id)
        {
            doc.is_favorite = next;
            doc.clock += 1;
        }
        true
    }

    /// Toggle `is_favorite` on a non-trashed document scoped to `(ws_id, doc_id)`.
    pub fn toggle_favorite_scoped(&mut self, ws_id: &str, doc_id: &str) -> bool {
        self.toggle_favorite_target_scoped(ws_id, &FavoriteRef::new(FavoriteKind::Doc, doc_id))
    }

    /// Move an active document into Trash scoped to `(ws_id, doc_id)`, updating `link_graph`,
    /// closing any open sheet, and navigating back to Home if currently viewing that document.
    pub fn move_doc_to_trash_scoped(&mut self, ws_id: &str, doc_id: &str, now_ms: f64) -> bool {
        if !self.can_write_doc(ws_id, doc_id) {
            return false;
        }
        {
            let ws = self.active_workspace_mut();
            if ws.scope.workspace_id != ws_id {
                return false;
            }
            if !ws.doc(doc_id).is_some_and(|d| !d.trashed) {
                return false;
            }
            let Some(doc) = ws.doc_mut(doc_id) else {
                return false;
            };
            doc.trashed = true;
            doc.is_favorite = false;
            doc.clock += 1;
            let clock = doc.clock;
            ws.link_graph.replace_edges(doc_id, Vec::new(), clock);
            if let Some(mut records) = ws.favorite_records.take() {
                let target = FavoriteRef::new(FavoriteKind::Doc, doc_id);
                records.retain(|record| record.target != target);
                ws.set_favorite_records(records);
            }
            ws.summary.doc_count = ws.active_doc_count();
        }
        crate::telemetry_hub::doc_removed(self, doc_id, false);
        self.close_sheet(now_ms);
        if self.route == crate::state::MobileRoute::Page(doc_id.to_string()) {
            self.switch_tab(crate::state::MobileTab::Home, now_ms);
        }
        self.show_line_toast(Key::ShellToastMovedToTrash.t(self.locale()), now_ms);
        true
    }

    /// Create a new folder under `parent_id` (or root) and bump `folder_revision`.
    pub fn create_folder(&mut self, parent_id: Option<&str>, name: &str) -> String {
        if self.active_workspace_read_only() {
            return String::new();
        }
        let Ok(fid) = random_entity_id("f") else {
            return String::new();
        };
        let ws = self.active_workspace_mut();
        let max_idx = ws
            .folder_rows
            .iter()
            .filter(|r| r.parent_id.as_deref() == parent_id)
            .map(|r| r.index.as_str())
            .max();
        let index = generate_key_between(max_idx, None)
            .unwrap_or_else(|_| format!("{}V", max_idx.unwrap_or("a0")));
        ws.folder_rows.push(FolderRow {
            id: fid.clone(),
            parent_id: parent_id.map(str::to_string),
            data: name.trim().to_string(),
            folder_type: "folder".to_string(),
            index,
        });
        ws.folder_revision += 1;
        fid
    }

    /// Rename an existing folder by ID.
    pub fn rename_folder(&mut self, folder_id: &str, new_name: &str) -> bool {
        if self.active_workspace_read_only() {
            return false;
        }
        let ws = self.active_workspace_mut();
        let Some(row) = ws
            .folder_rows
            .iter_mut()
            .find(|r| r.id == folder_id && r.folder_type == "folder")
        else {
            return false;
        };
        row.data = new_name.trim().to_string();
        ws.folder_revision += 1;
        true
    }

    /// Recursively delete a folder, all descendant subfolders, and all doc links under them.
    pub fn delete_folder(&mut self, folder_id: &str) -> bool {
        if self.active_workspace_read_only() {
            return false;
        }
        let ws = self.active_workspace_mut();
        let name = ws
            .folder_rows
            .iter()
            .find(|r| r.id == folder_id && r.folder_type == "folder")
            .map(|r| r.data.clone());
        let before = ws.folder_rows.len();
        let mut folders = std::collections::BTreeSet::new();
        folders.insert(folder_id.to_string());
        loop {
            let mut added = false;
            for row in &ws.folder_rows {
                if row.folder_type == "folder"
                    && row
                        .parent_id
                        .as_deref()
                        .is_some_and(|pid| folders.contains(pid))
                    && folders.insert(row.id.clone())
                {
                    added = true;
                }
            }
            if !added {
                break;
            }
        }
        ws.folder_rows.retain(|r| {
            !folders.contains(&r.id)
                && !r
                    .parent_id
                    .as_deref()
                    .is_some_and(|pid| folders.contains(pid))
        });
        if ws.folder_rows.len() == before {
            return false;
        }
        ws.folder_revision += 1;
        let locale = self.locale();
        let title =
            affine_i18n::mobile_shell_folder_deleted_title(locale, &name.unwrap_or_default());
        let message = Key::MobileShellFolderDeletedMessage.t(locale);
        self.notify(
            Notification::success(title).message(message),
            self.last_now_ms,
        );
        true
    }

    /// Activate a Settings row: open its picker or sub-sheet with the row as the trigger.
    /// Read-only rows do nothing.
    pub fn activate_setting(&mut self, group: SettingsGroupId, now_ms: f64) -> bool {
        match group {
            SettingsGroupId::Account => {
                let trigger = group.a11y_id();
                if let Some(info) = self.cloud.active_account_info().cloned()
                    && self.cloud.effective_access(&info.scope)
                        != affine_client::AccountAccess::Sealed
                {
                    self.open_sheet_from(MobileSheet::Account, Some(&trigger), now_ms);
                } else {
                    self.open_sign_in_sheet(None, None, Some(&trigger), now_ms);
                }
                true
            }
            _ => match group.interaction() {
                SettingRowInteraction::Picker(sheet) | SettingRowInteraction::Sheet(sheet) => {
                    self.open_sheet_from(sheet, Some(&group.a11y_id()), now_ms);
                    true
                }
                SettingRowInteraction::Info => false,
            },
        }
    }

    /// Apply one option chosen from a Settings picker sheet and close the sheet.
    pub fn select_setting_picker_option(
        &mut self,
        kind: SettingPickerKind,
        a11y_id: &str,
        now_ms: f64,
    ) -> bool {
        match kind {
            SettingPickerKind::Appearance => {
                let pref = match a11y_id {
                    "mobile.sheet.setting.appearance.system" => ThemePreference::System,
                    "mobile.sheet.setting.appearance.light" => ThemePreference::Light,
                    "mobile.sheet.setting.appearance.dark" => ThemePreference::Dark,
                    _ => return false,
                };
                self.settings.theme_preference = pref;
            }
            SettingPickerKind::FontStyle => {
                use playground::EditorFontStyle::{Mono, Sans, Serif};
                let style = match a11y_id {
                    "mobile.sheet.setting.font_style.sans" => Sans,
                    "mobile.sheet.setting.font_style.serif" => Serif,
                    "mobile.sheet.setting.font_style.mono" => Mono,
                    _ => return false,
                };
                self.settings.editor_font_style = style;
            }
            SettingPickerKind::Language => {
                let Some(code) = a11y_id.strip_prefix("mobile.sheet.setting.language.") else {
                    return false;
                };
                let Some(locale) = Locale::from_code(code) else {
                    return false;
                };
                if self.settings.locale != locale {
                    self.settings.locale = locale;
                    self.search_query.clear();
                    self.search_selection = 0..0;
                    self.search_preedit = None;
                }
            }
        }
        self.close_sheet(now_ms);
        true
    }

    /// Value that the Settings row of `group` shows. Rows without a backing service state what
    /// the device does instead of a switch that changes nothing.
    pub fn setting_value(&self, group: SettingsGroupId) -> String {
        let locale = self.locale();
        let ws = self.active_workspace();
        match group {
            SettingsGroupId::Account => {
                if let Some(info) = self.cloud.active_account_info() {
                    let access = self.cloud.effective_access(&info.scope);
                    if access == affine_client::AccountAccess::VaultLocked {
                        return format!(
                            "{} ({})",
                            info.email,
                            Key::MobileShellVaultLockedShort.t(locale)
                        );
                    }
                    if access == affine_client::AccountAccess::ReauthRequired {
                        return format!(
                            "{} ({})",
                            info.email,
                            Key::MobileShellReauthRequiredShort.t(locale)
                        );
                    }
                    if access != affine_client::AccountAccess::Sealed {
                        return info.email.clone();
                    }
                }
                if !self.settings.account_email.trim().is_empty() {
                    self.settings.account_email.clone()
                } else {
                    Key::MobileShellSignInLabel.t(locale).to_string()
                }
            }
            SettingsGroupId::Workspace => ws.summary.name.clone(),
            SettingsGroupId::Appearance => match self.settings.theme_preference {
                ThemePreference::Light => Key::MobileShellThemeLight.t(locale),
                ThemePreference::Dark => Key::MobileShellThemeDark.t(locale),
                ThemePreference::System => Key::MobileShellThemeSystem.t(locale),
            }
            .to_string(),
            SettingsGroupId::FontStyle => {
                use playground::EditorFontStyle::{Custom, Mono, Sans, Serif};
                match self.settings.editor_font_style {
                    Sans | Custom => Key::MobileAuthFontStyleSans.t(locale),
                    Serif => Key::MobileAuthFontStyleSerif.t(locale),
                    Mono => Key::MobileAuthFontStyleMono.t(locale),
                }
                .to_string()
            }
            SettingsGroupId::Language => self.settings.locale.original_name().to_string(),
            SettingsGroupId::SyncOffline => {
                let status = if ws.summary.is_cloud {
                    ws.sync_status
                } else {
                    affine_client::WorkspaceSyncStatus::Offline
                };
                locale_format::sync_status_label(locale, status)
            }
            SettingsGroupId::Storage if ws.summary.is_cloud => {
                Key::MobileShellStorageCloud.t(locale).to_string()
            }
            SettingsGroupId::Storage => Key::MobileShellStorageLocal.t(locale).to_string(),
            SettingsGroupId::Experimental => {
                let enabled = ExperimentalFlag::ALL
                    .iter()
                    .filter(|flag| self.settings.flag(**flag))
                    .count();
                affine_i18n::mobile_settings_flags_enabled(
                    locale,
                    &enabled,
                    &ExperimentalFlag::ALL.len(),
                )
            }
            SettingsGroupId::About => Key::MobileShellAboutVersionLabel.t(locale).to_string(),
        }
    }

    /// Flip an experimental feature of the `Settings -> Experimental` sheet.
    pub fn toggle_experimental_flag(&mut self, flag: ExperimentalFlag) {
        let enabled = !self.settings.flag(flag);
        self.settings.set_flag(flag, enabled);
    }
}

#[cfg(test)]
mod tests {
    use affine_i18n::Key;
    use playground::EditorFontStyle::{Custom, Mono, Sans, Serif};
    use ui_tokens::ThemeMode;

    use crate::{Locale, MobileAppState, seed_showcase_state, state::SettingsGroupId};

    #[test]
    fn font_style_displays_custom_as_sans_and_selects_the_three_mobile_styles() {
        let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-11");
        let group = SettingsGroupId::FontStyle;
        for (style, label, option_id, selected) in [
            (
                Custom,
                Key::MobileAuthFontStyleSans,
                "mobile.sheet.setting.font_style.serif",
                Serif,
            ),
            (
                Sans,
                Key::MobileAuthFontStyleSans,
                "mobile.sheet.setting.font_style.serif",
                Serif,
            ),
            (
                Serif,
                Key::MobileAuthFontStyleSerif,
                "mobile.sheet.setting.font_style.mono",
                Mono,
            ),
            (
                Mono,
                Key::MobileAuthFontStyleMono,
                "mobile.sheet.setting.font_style.sans",
                Sans,
            ),
        ] {
            state.settings.editor_font_style = style;
            assert_eq!(state.setting_value(group), label.t(Locale::En), "{style:?}");
            assert!(state.activate_setting(group, 0.0));
            assert_eq!(state.active_sheet, crate::MobileSheet::FontStylePicker);
            assert!(state.select_setting_picker_option(
                crate::state::SettingPickerKind::FontStyle,
                option_id,
                10.0,
            ));
            assert_eq!(state.settings.editor_font_style, selected);
            assert_eq!(state.active_sheet, crate::MobileSheet::None);
        }
    }

    #[test]
    fn created_docs_folders_and_links_get_new_ids_on_each_launch_and_dated_times() {
        let launch = || seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-11");
        let today_ms = crate::views::journal_day_start_ms("2026-12-11");
        let link_of = |state: &MobileAppState, doc_id: &str| {
            state
                .active_workspace()
                .folder_rows
                .iter()
                .find(|row| row.folder_type == "doc" && row.data == doc_id)
                .map(|row| row.id.clone())
        };
        type Create = fn(&mut MobileAppState) -> String;
        let creators: [(&str, Create, bool); 3] = [
            (
                "doc in a folder",
                |s| s.create_doc(Some("f-eng"), 2_500.0),
                true,
            ),
            (
                "journal",
                |s| s.open_or_create_journal_for_date("2026-12-20", 2_500.0),
                true,
            ),
            ("folder", |s| s.create_folder(None, "New"), false),
        ];
        for (case, create, is_doc) in creators {
            // Two launches start from the same state, as a restarted app does.
            let (mut first, mut second) = (launch(), launch());
            let ids = [create(&mut first), create(&mut first), create(&mut second)];
            assert!(ids.iter().all(|id| !id.is_empty()), "{case}: {ids:?}");
            assert!(
                ids[0] != ids[2] && (case == "journal" || ids[0] != ids[1]),
                "{case}: {ids:?}"
            );
            if !is_doc {
                continue;
            }
            assert_eq!(
                first.doc_by_id(&ids[0]).unwrap().updated_at_ms,
                today_ms + 2_500,
                "{case}"
            );
            if case == "doc in a folder" {
                let links = [link_of(&first, &ids[0]), link_of(&second, &ids[2])];
                assert!(links.iter().all(Option::is_some), "{case}: {links:?}");
                assert_ne!(links[0], links[1], "{case}");
            }
        }
    }
}
