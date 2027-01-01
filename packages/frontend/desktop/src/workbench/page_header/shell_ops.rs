//! `DesktopShellView` state and command helpers for `Lock page`, `Use this template`,
//! Page Header expansion, overlays, and inline document tag toggling.

use affine_i18n::Key;
use ui::{
    AppContext, Context, FontWeight, InteractiveElement, IntoElement, ParentElement, RenderOnce,
    StatefulInteractiveElement, Styled, Window, div, px, svg,
};
use ui_i18n::Locale;
use ui_tokens::icons;

use super::{
    HeaderTarget, PageHeaderOverlay, PageHeaderOverlayKind, PanePageHeader, PropertiesTableState,
    doc_icon, icon_picker::PickerSearch, journal_title, properties_table,
};
use crate::{
    DesktopPalette,
    split_view::{DocViewMode, PaneId},
    workbench::DesktopShellView,
};

impl DesktopShellView {
    /// Whether the active cloud workspace is currently write-fenced (e.g. during move/leave).
    pub fn is_workspace_write_fenced(&self) -> bool {
        use affine_client::auth::AccountAccess;
        let Some(binding) = self
            .cloud
            .active_cloud_binding(&self.state.store.active_workspace().id)
        else {
            return false;
        };
        if self
            .cloud
            .write_fenced_workspaces
            .iter()
            .any(|(scope, id)| scope == &binding.scope && id == &binding.remote_id)
        {
            return true;
        }
        if matches!(
            self.cloud.access(&binding.scope),
            AccountAccess::Sealed | AccountAccess::SignedOut
        ) {
            return true;
        }
        self.cloud
            .workspace_access
            .iter()
            .find(|((scope, id), _)| scope == &binding.scope && id == &binding.remote_id)
            .is_some_and(|(_, access)| *access == AccountAccess::Sealed)
    }

    fn is_cloud_access_blocked(&self, scope: &affine_store::AccountScope, remote_id: &str) -> bool {
        use affine_client::auth::AccountAccess;
        let workspace_access = self
            .cloud
            .workspace_access
            .iter()
            .find(|((s, id), _)| s == scope && id == remote_id)
            .map(|(_, access)| access);
        matches!(
            workspace_access,
            Some(AccountAccess::Sealed | AccountAccess::SignedOut | AccountAccess::VaultLocked)
        ) || matches!(
            self.cloud.access.get(scope),
            Some(AccountAccess::Sealed | AccountAccess::SignedOut | AccountAccess::VaultLocked)
        )
    }

    /// Whether the active cloud workspace is blocked by account or workspace access state
    /// (`Sealed`, `SignedOut`, or `VaultLocked`). Ordinary read-only SQLite files, signed-in
    /// cloud viewers, and locked panes return `false`.
    pub(crate) fn is_active_workspace_cloud_access_blocked(&self) -> bool {
        let Some(binding) = self
            .cloud
            .active_cloud_binding(&self.state.store.active_workspace().id)
        else {
            return false;
        };
        self.is_cloud_access_blocked(&binding.scope, &binding.remote_id)
    }

    /// Whether the active cloud workspace is read-only by server role or account access.
    pub fn is_cloud_workspace_readonly(&self) -> bool {
        let Some(binding) = self
            .cloud
            .active_cloud_binding(&self.state.store.active_workspace().id)
        else {
            return false;
        };
        let catalog_readonly = self
            .cloud
            .accounts
            .get(&binding.scope)
            .and_then(|acct| acct.workspaces.iter().find(|ws| ws.id == binding.remote_id))
            .is_some_and(|ws| ws.read_only);
        catalog_readonly || self.is_cloud_access_blocked(&binding.scope, &binding.remote_id)
    }

    /// Whether the active workspace blocks all writes (readonly SQLite, write-fenced, or
    /// cloud read-only role/access).
    pub fn is_workspace_readonly(&self) -> bool {
        self.state.store.is_readonly_sqlite()
            || self.is_workspace_write_fenced()
            || self.is_cloud_workspace_readonly()
    }

    /// Whether the active workspace allows writing per-user workspace preferences
    /// (`userdata$<uid>$favorite`, `userdata$<uid>$settings`).
    /// Allowed for signed-in cloud viewers (`ws.read_only`), blocked for external read-only
    /// SQLite files, write-fenced workspaces, and sealed/signed-out/vault-locked cloud accounts.
    pub fn can_edit_user_workspace_prefs(&self) -> bool {
        if self.state.store.is_readonly_sqlite() || self.is_workspace_write_fenced() {
            return false;
        }
        let Some(binding) = self
            .cloud
            .active_cloud_binding(&self.state.store.active_workspace().id)
        else {
            return true;
        };
        !self.is_cloud_access_blocked(&binding.scope, &binding.remote_id)
    }

    /// Whether the active workspace allows toggling per-user favorites (`userdata$<uid>$favorite`).
    pub fn can_favorite_in_workspace(&self) -> bool {
        self.can_edit_user_workspace_prefs()
    }

    /// Whether `doc_id` can be favorited or unfavorited (favorite-capable workspace and not trashed).
    pub fn can_favorite_doc(&self, doc_id: &str) -> bool {
        self.can_favorite_in_workspace()
            && self
                .state
                .store
                .get_doc(doc_id)
                .is_some_and(|entry| !entry.meta.trashed)
    }

    /// Whether the active workspace allows creating new documents (`New`, `Duplicate`, `Import`).
    pub fn can_create_doc_in_workspace(&self) -> bool {
        !self.is_workspace_readonly()
    }

    /// Whether the user has edit permission on `doc_id` (writable workspace, not write-fenced,
    /// not cloud read-only, and document is not in Trash).
    pub fn can_edit_doc(&self, doc_id: &str) -> bool {
        !self.is_workspace_readonly()
            && self
                .state
                .store
                .get_doc(doc_id)
                .is_some_and(|entry| !entry.meta.trashed)
    }

    fn pane_doc_key(
        &self,
        pane_id: PaneId,
        tab_id: u64,
        doc_id: &str,
    ) -> (String, PaneId, u64, String) {
        (
            self.state.store.active_workspace().id.clone(),
            pane_id,
            tab_id,
            doc_id.to_owned(),
        )
    }

    /// Pure view-session read-only lock state for a single pane/tab/doc instance (never written
    /// to CRDT).
    pub fn is_pane_locked(&self, pane_id: PaneId, tab_id: u64, doc_id: &str) -> bool {
        let ws_id = self.state.store.active_workspace().id.as_str();
        self.locked_panes
            .iter()
            .any(|(ws, p, t, d)| *p == pane_id && *t == tab_id && ws == ws_id && d == doc_id)
    }

    /// Effective fail-closed read-only state:
    /// `readonly = !can_edit || trashed || write_fenced || pane_locked`.
    pub fn is_pane_readonly(&self, pane_id: PaneId, tab_id: u64, doc_id: &str) -> bool {
        !self.can_edit_doc(doc_id) || self.is_pane_locked(pane_id, tab_id, doc_id)
    }

    /// Toggle view-session `Lock page` for one pane instance. Returns the new lock state.
    /// Fail-closed: never toggles when the document is not editable.
    pub fn toggle_pane_lock(&mut self, pane_id: PaneId, tab_id: u64, doc_id: &str) -> bool {
        if !self.can_edit_doc(doc_id) {
            return false;
        }
        let key = self.pane_doc_key(pane_id, tab_id, doc_id);
        let locked = if self.locked_panes.contains(&key) {
            self.locked_panes.remove(&key);
            false
        } else {
            self.locked_panes.insert(key);
            true
        };
        if locked
            && self
                .page_header_overlay
                .as_ref()
                .is_some_and(|ov| ov.pane_id == pane_id && ov.doc_id == doc_id)
        {
            self.page_header_overlay = None;
        }
        locked
    }

    /// Create a fresh ordinary document from `template_id` and open it in the active pane.
    pub fn use_template_doc(
        &mut self,
        template_id: &str,
        cx: &mut Context<Self>,
    ) -> Option<String> {
        if self.is_workspace_readonly() {
            return None;
        }
        self.sync_editors(cx);
        let now = self.state.next_timestamp_ms();
        let new_id = self
            .state
            .store
            .create_doc_from_template(template_id, now)?;
        self.state.open_doc_in_active_pane(&new_id);
        self.flush_persistence();
        cx.notify();
        Some(new_id)
    }

    /// State of the open properties table of a pane, `None` while it is closed.
    pub(super) fn properties_table(
        &self,
        pane_id: PaneId,
        tab_id: u64,
        doc_id: &str,
    ) -> Option<PropertiesTableState> {
        let ws_id = self.state.store.active_workspace().id.as_str();
        self.page_header_expanded
            .iter()
            .find(|((ws, p, t, d), _)| *p == pane_id && *t == tab_id && ws == ws_id && d == doc_id)
            .map(|(_, entry)| entry.state)
    }

    pub(super) fn set_properties_table(
        &mut self,
        pane_id: PaneId,
        tab_id: u64,
        doc_id: &str,
        state: Option<PropertiesTableState>,
    ) {
        let key = self.pane_doc_key(pane_id, tab_id, doc_id);
        match state {
            Some(state) => {
                self.page_header_expanded.entry(key).or_default().state = state;
            }
            None => {
                self.page_header_expanded.remove(&key);
            }
        }
    }

    pub(super) fn new_page_header_search(
        &self,
        cx: &mut Context<Self>,
    ) -> ui::Entity<PickerSearch> {
        let owner = cx.entity_id();
        cx.new(|_| PickerSearch::new(owner, self.page_header_focus.clone()))
    }

    pub(crate) fn open_page_header_overlay(
        &mut self,
        overlay: PageHeaderOverlay,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !overlay.is_current(self) {
            return;
        }
        self.header_overlay = None;
        self.page_header_overlay = Some(overlay);
        self.update_shell_focus(Some(self.page_header_focus.clone()), window, cx);
        cx.notify();
    }

    pub(crate) fn close_page_header_overlay(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.page_header_overlay.take().is_some() {
            self.update_shell_focus(None, window, cx);
            cx.notify();
        }
    }

    pub(crate) fn set_doc_tag(&mut self, doc_id: &str, tag_id: &str, add: bool) -> bool {
        if !self.can_edit_doc(doc_id) {
            return false;
        }
        let Some(fallback) = self
            .state
            .store
            .docs
            .get(doc_id)
            .map(|entry| entry.meta.tags.clone())
        else {
            return false;
        };
        let now = self.state.next_timestamp_ms();
        let Some(tags) = self
            .state
            .store
            .mutate_doc_tags(doc_id, now, &fallback, |tags| {
                if add {
                    if !tags.iter().any(|existing| existing == tag_id) {
                        tags.push(tag_id.to_owned());
                    }
                } else {
                    tags.retain(|existing| existing != tag_id);
                }
            })
        else {
            return false;
        };
        if let Some(entry) = self.state.store.docs.get_mut(doc_id) {
            entry.meta.tags = tags;
            self.state.store.touch_meta();
        }
        true
    }

    pub(crate) fn toggle_doc_tag(&mut self, doc_id: &str, tag_id: &str) -> bool {
        let Some(add) = self
            .state
            .store
            .docs
            .get(doc_id)
            .map(|entry| !entry.meta.tags.iter().any(|existing| existing == tag_id))
        else {
            return false;
        };
        self.set_doc_tag(doc_id, tag_id, add)
    }

    pub(crate) fn create_and_attach_doc_tag(&mut self, doc_id: &str, name: &str) -> bool {
        if !self.can_edit_doc(doc_id) {
            return false;
        }
        let folded = name.to_lowercase();
        let existing = self.state.store.views().tags.iter().find_map(|tag| {
            (tag.definition.name.to_lowercase() == folded).then(|| tag.definition.id.clone())
        });
        if let Some(id) = existing {
            return self.set_doc_tag(doc_id, &id, true);
        }
        if !self.state.store.create_tag(name) {
            return false;
        }
        let created = self
            .state
            .store
            .views()
            .tags
            .iter()
            .find_map(|tag| (tag.definition.name == name).then(|| tag.definition.id.clone()));
        created.is_some_and(|id| self.set_doc_tag(doc_id, &id, true))
    }

    /// Prune view-session lock/expansion state for closed panes and closed tabs.
    pub(in crate::workbench) fn retain_page_header_panes(&mut self, active_pane_ids: &[PaneId]) {
        let mut live_tabs: std::collections::BTreeSet<(PaneId, u64)> =
            std::collections::BTreeSet::new();
        for pane in &self.state.split.panes {
            if active_pane_ids.contains(&pane.id) {
                for tab in &pane.tabs {
                    live_tabs.insert((pane.id, tab.id));
                }
            }
        }
        self.locked_panes
            .retain(|(_, pane_id, tab_id, _)| live_tabs.contains(&(*pane_id, *tab_id)));
        self.page_header_expanded
            .retain(|(_, pane_id, tab_id, _), _| live_tabs.contains(&(*pane_id, *tab_id)));
        let live_docs: std::collections::BTreeSet<&str> = self
            .page_header_expanded
            .keys()
            .map(|(_, _, _, doc_id)| doc_id.as_str())
            .collect();
        self.page_header_property_rows
            .retain(|doc_id, _| live_docs.contains(doc_id.as_str()));
    }

    pub(crate) fn drop_stale_page_header_overlay(
        &mut self,
        force_close: bool,
        window: &Window,
        cx: &Context<Self>,
    ) {
        let journal_open = self
            .page_header_overlay
            .as_ref()
            .is_some_and(|overlay| matches!(overlay.kind, PageHeaderOverlayKind::JournalDate(_)));
        let left_journal = journal_open
            && !self.page_header_focus.is_focused(window)
            && !self.page_header_focus.contains_focused(window, cx);
        if left_journal && window.focused(cx).is_some() {
            self.modal_return_focus = None;
        }
        if force_close
            || self.header_overlay.is_some()
            || left_journal
            || journal_open && !window.is_window_active()
            || self
                .page_header_overlay
                .as_ref()
                .is_some_and(|overlay| !overlay.is_current(self))
        {
            self.page_header_overlay = None;
        }
    }

    /// Build the header elements of pane `idx`. Only a Page-mode document has some.
    pub(in crate::workbench) fn prepare_pane_page_header(
        &mut self,
        idx: usize,
        pane_width: f32,
        palette: DesktopPalette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> PanePageHeader {
        let pane = &self.state.split.panes[idx];
        let Some(doc_id) = pane.active_route().doc_id().map(str::to_owned) else {
            return PanePageHeader::default();
        };
        let (pane_id, tab_id, mode) = (pane.id, pane.active_tab().id, pane.active_mode());
        let target = HeaderTarget {
            pane_idx: idx,
            pane_id,
            tab_id,
            readonly: self.is_pane_readonly(pane_id, tab_id, &doc_id),
            doc_id,
            palette,
        };
        let mut header = PanePageHeader {
            readonly: target.readonly,
            ..PanePageHeader::default()
        };
        let Some(entry) = self
            .state
            .store
            .get_doc(&target.doc_id)
            .filter(|_| mode == DocViewMode::Page)
        else {
            return header;
        };
        let trashed = entry.meta.trashed;
        if let Some(date) = entry.meta.journal_date.as_deref() {
            let column = playground::block_flow::page_geometry_with_full_width(
                pane_width,
                self.state.store.effective_page_full_width(&target.doc_id),
            );
            header.title = journal_title::slot(
                Some(idx),
                &self.state,
                date,
                column.column_width,
                window.layout_direction(),
            );
        }
        header.above_title = doc_icon::slot(&target, self, cx);
        let mut settled = true;
        if self.state.editor_settings.display_doc_info {
            let (below_title, header_settled) =
                properties_table::slot(&target, self, window.layout_direction(), cx);
            settled &= header_settled;
            header.below_title = Some(below_title);
        }
        if !trashed {
            let (footer, footer_settled) =
                self.prepare_page_footer_slot(target.pane_idx, &target.doc_id, target.palette, cx);
            settled &= footer_settled;
            header.page_footer = footer;
        }
        if !settled {
            window.request_animation_frame();
        }
        header
    }
}

/// Topbar `Lock page` pill (when locked) or icon button (when unlocked).
pub(in crate::workbench) fn render_topbar_lock_control(
    index: usize,
    pane_locked: bool,
    icon_width: f32,
    locale: Locale,
    theme: ui_tokens::ThemeMode,
    palette: DesktopPalette,
    on_click: impl Fn(&ui::ClickEvent, &mut Window, &mut ui::App) + 'static,
) -> ui::AnyElement {
    let snapshot = if index == 0 {
        ui::snap_id!("desktop.topbar.lock_toggle")
    } else {
        ui::snap_id!("desktop.pane.{index}.topbar.lock_toggle")
    };
    if pane_locked {
        ui::ViewElement::new(TopbarLockPill {
            index,
            snapshot,
            locale,
            theme,
            palette,
            on_click: Box::new(on_click),
        })
        .into_any_element()
    } else {
        let btn = crate::peek_view::anchored_tooltip(
            div()
                .id(("lock_toggle", index))
                .snapshot(snapshot, Some(ui::snap_id!("desktop.workbench.topbar")))
                .w(px(icon_width))
                .h(px(32.0))
                .rounded(px(4.0))
                .flex_shrink(0.0)
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .hover(move |s| s.bg(palette.hover_overlay))
                .on_click(on_click)
                .child(
                    svg()
                        .data(icons::UNLOCK.svg.as_bytes())
                        .w(px(18.0))
                        .h(px(18.0))
                        .text_color(palette.text_secondary),
                ),
            Key::MobileShellReadonlyToggleEditing.t(locale),
            theme,
            ui::snap_id!("desktop.topbar.lock_toggle.tooltip"),
            Some(ui::snap_id!("desktop.shell.root")),
        );
        btn.into_any_element()
    }
}

struct TopbarLockPill {
    index: usize,
    snapshot: ui::SnapshotId,
    locale: Locale,
    theme: ui_tokens::ThemeMode,
    palette: DesktopPalette,
    on_click: Box<dyn Fn(&ui::ClickEvent, &mut Window, &mut ui::App)>,
}

impl RenderOnce for TopbarLockPill {
    fn render(self, _window: &mut Window, _cx: &mut ui::App) -> impl IntoElement {
        let label = Key::DocPageHeaderLocked.t(self.locale);
        let tooltip_label = Key::MobileShellReadonlyToggleReadOnly.t(self.locale);
        let palette = self.palette;
        let on_click = self.on_click;
        crate::peek_view::anchored_tooltip(
            div()
                .id(("lock_toggle_locked", self.index))
                .snapshot(
                    self.snapshot,
                    Some(ui::snap_id!("desktop.workbench.topbar")),
                )
                .snapshot_text(label)
                .h(px(26.0))
                .px(px(8.0))
                .gap(px(4.0))
                .rounded(px(6.0))
                .flex_shrink(0.0)
                .flex()
                .items_center()
                .justify_center()
                .bg(palette.bg_pill)
                .border_1()
                .border_color(palette.accent)
                .text_size(px(12.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(palette.accent)
                .cursor_pointer()
                .hover(move |s| s.bg(palette.bg_hover))
                .on_click(move |event, window, cx| on_click(event, window, cx))
                .child(
                    svg()
                        .data(icons::LOCK.svg.as_bytes())
                        .size(px(14.0))
                        .text_color(palette.accent),
                )
                .child(label),
            tooltip_label,
            self.theme,
            ui::snap_id!("desktop.topbar.lock_toggle.tooltip"),
            Some(ui::snap_id!("desktop.shell.root")),
        )
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use affine_client::{auth::AccountAccess, remote::RemoteWorkspace};
    use affine_store::{AccountScope, CanonicalOrigin};
    use ui::{AppContext as _, Application, HeadlessPlatform, WindowOptions};
    use ui_tokens::ThemeMode;

    use crate::{
        DesktopAppState, DesktopShellView, StoredWorkspaces, WorkspaceKind,
        doc_store::{PendingUpdates, SessionWriter},
    };

    const TODAY: &str = "2026-12-06";
    const TIME: i64 = 1_765_000_000_000;

    fn open_bound_cloud_shell(
        read_only: bool,
        write_fenced: bool,
        access: AccountAccess,
    ) -> (
        ui::ApplicationHandle,
        ui::Entity<DesktopShellView>,
        Arc<Mutex<affine_client::WorkspaceSession>>,
        AccountScope,
        String,
        String,
    ) {
        let (mut state, mut sessions) =
            DesktopAppState::open_local(&StoredWorkspaces::new(), ThemeMode::Light, TODAY, TIME)
                .expect("open local state");
        let workspace = state.store.active_workspace().id.clone();
        let doc_id = state
            .split
            .active()
            .active_route()
            .doc_id()
            .expect("active doc")
            .to_owned();
        let index = sessions
            .iter()
            .position(|(id, _)| id == &workspace)
            .expect("workspace session");
        let (_, mut session) = sessions.swap_remove(index);
        let _ = session.drain_persist_updates();
        let session = Arc::new(Mutex::new(session));
        let editor_updates = PendingUpdates::default();
        state.store.bind_writer(SessionWriter::new(
            &workspace,
            session.clone(),
            editor_updates.clone(),
            TIME,
        ));
        state.store.workspaces[state.store.active_workspace_idx].kind = WorkspaceKind::Cloud;

        let scope = AccountScope {
            origin: CanonicalOrigin::parse("https://example.com").expect("origin"),
            user_id: "reader-user".into(),
        };
        let remote_id = "remote-ws-1".to_owned();

        let app = Application::with_platform(HeadlessPlatform::new(1, 1, 1.0)).run_embedded(|_| {});
        let view = app.update(|cx| {
            let view = cx.new(|cx| DesktopShellView::new(state, cx));
            view.update(cx, |shell, _| {
                shell.cloud.active_scope = Some(scope.clone());
                shell.cloud.access.insert(scope.clone(), access);
                shell
                    .cloud
                    .accounts
                    .entry(scope.clone())
                    .or_default()
                    .workspaces
                    .push(RemoteWorkspace {
                        id: remote_id.clone(),
                        name: "Team Cloud".into(),
                        read_only,
                    });
                shell
                    .cloud
                    .mounted_keys
                    .insert((scope.clone(), remote_id.clone()), workspace.clone());
                shell.cloud.binding = Some(crate::cloud::CloudBinding {
                    scope: scope.clone(),
                    remote_id: remote_id.clone(),
                    shell_id: workspace,
                    session: session.clone(),
                    editor_updates,
                    doc_id: Some(doc_id.clone()),
                    collaborators: Vec::new(),
                    #[cfg(target_arch = "wasm32")]
                    web_root_revision: None,
                    #[cfg(target_arch = "wasm32")]
                    web_doc_revisions: Default::default(),
                });
                if write_fenced {
                    shell
                        .cloud
                        .set_workspace_write_fenced(scope.clone(), remote_id.clone(), true);
                }
            });
            view
        });
        let _ = session.lock().expect("lock").drain_persist_updates();
        (app, view, session, scope, remote_id, doc_id)
    }

    #[test]
    fn cloud_readonly_role_and_sealed_access_fail_closed_with_zero_writes() {
        let (app, view, session, scope, remote_id, doc_id) =
            open_bound_cloud_shell(true, false, AccountAccess::Active);
        app.update(|cx| {
            view.update(cx, |shell, cx| {
                let pane = shell.state.split.active().id;
                let tab = shell.state.split.active().active_tab().id;
                assert!(shell.is_cloud_workspace_readonly());
                assert!(!shell.can_edit_doc(&doc_id));
                assert!(shell.is_pane_readonly(pane, tab, &doc_id));
                assert!(!shell.toggle_pane_lock(pane, tab, &doc_id));
                assert!(!shell.toggle_doc_tag(&doc_id, "tag-ro"));
                assert!(!shell.create_and_attach_doc_tag(&doc_id, "ReadonlyTag"));
                assert!(shell.use_template_doc(&doc_id, cx).is_none());
                assert!(
                    session
                        .lock()
                        .expect("lock")
                        .drain_persist_updates()
                        .is_empty(),
                    "cloud read-only workspace must emit zero CRDT updates"
                );

                // Clearing read_only while workspace_access is Sealed still fails closed.
                if let Some(acct) = shell.cloud.accounts.get_mut(&scope) {
                    acct.workspaces[0].read_only = false;
                }
                shell
                    .cloud
                    .workspace_access
                    .insert((scope.clone(), remote_id.clone()), AccountAccess::Sealed);
                assert!(shell.is_cloud_workspace_readonly());
                assert!(!shell.can_edit_doc(&doc_id));

                // Restoring Active access + writable role re-enables editing and Lock page.
                shell
                    .cloud
                    .workspace_access
                    .insert((scope, remote_id), AccountAccess::Active);
                assert!(!shell.is_cloud_workspace_readonly());
                assert!(shell.can_edit_doc(&doc_id));
                assert!(!shell.is_pane_readonly(pane, tab, &doc_id));
                assert!(shell.toggle_pane_lock(pane, tab, &doc_id));
                assert!(shell.is_pane_readonly(pane, tab, &doc_id));
            });
        });
    }

    #[test]
    fn write_fenced_cloud_workspace_blocks_page_header_and_template_mutations() {
        let (app, view, session, _scope, _remote_id, doc_id) =
            open_bound_cloud_shell(false, true, AccountAccess::Active);
        app.update(|cx| {
            view.update(cx, |shell, cx| {
                let pane = shell.state.split.active().id;
                let tab = shell.state.split.active().active_tab().id;
                let before_docs = shell.state.store.visible_docs().len();
                assert!(shell.is_workspace_write_fenced());
                assert!(!shell.can_edit_doc(&doc_id));
                assert!(shell.is_pane_readonly(pane, tab, &doc_id));
                assert!(!shell.toggle_pane_lock(pane, tab, &doc_id));
                assert!(!shell.create_and_attach_doc_tag(&doc_id, "FenceTag"));
                assert!(shell.use_template_doc(&doc_id, cx).is_none());
                assert_eq!(shell.state.store.visible_docs().len(), before_docs);
                assert!(shell.state.store.doc_icon(&doc_id).is_none());
                assert!(
                    session
                        .lock()
                        .expect("lock")
                        .drain_persist_updates()
                        .is_empty(),
                    "write-fenced workspace must emit zero CRDT updates"
                );
            });
        });
    }

    #[test]
    fn journal_create_disabled_with_zero_writes_under_cloud_readonly_and_write_fence() {
        use ui::{Bounds, WindowBounds, WindowOptions, point, px, size};

        for (read_only, write_fenced, label) in [
            (true, false, "cloud-readonly"),
            (false, true, "write-fenced"),
        ] {
            let (mut state, mut sessions) = DesktopAppState::open_local(
                &StoredWorkspaces::new(),
                ThemeMode::Light,
                TODAY,
                TIME,
            )
            .expect("open local state");
            let workspace = state.store.active_workspace().id.clone();
            let index = sessions
                .iter()
                .position(|(id, _)| id == &workspace)
                .expect("workspace session");
            let (_, mut session) = sessions.swap_remove(index);
            let _ = session.drain_persist_updates();
            let session = Arc::new(Mutex::new(session));
            let editor_updates = PendingUpdates::default();
            state.store.bind_writer(SessionWriter::new(
                &workspace,
                session.clone(),
                editor_updates.clone(),
                TIME,
            ));
            state.store.workspaces[state.store.active_workspace_idx].kind = WorkspaceKind::Cloud;
            state.today_date = "2026-12-08".into();
            state.navigate_active_pane(crate::DesktopRoute::Journals);

            let scope = AccountScope {
                origin: CanonicalOrigin::parse("https://example.com").expect("origin"),
                user_id: "reader-user".into(),
            };
            let remote_id = "remote-journal-ws".to_owned();
            let platform = HeadlessPlatform::new(1280, 800, 1.0);
            let handle_cell = std::rc::Rc::new(std::cell::RefCell::new(None));
            let handle_out = handle_cell.clone();
            let state_cell = std::cell::RefCell::new(Some(state));
            let app = Application::with_platform(platform.clone()).run_embedded(move |cx| {
                crate::register_desktop_fonts(cx).expect("fonts");
                let initial = state_cell.borrow_mut().take().expect("state");
                let handle = cx
                    .open_window(
                        WindowOptions {
                            window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                                point(px(0.0), px(0.0)),
                                size(px(1280.0), px(800.0)),
                            ))),
                            ..WindowOptions::default()
                        },
                        |_, cx| cx.new(|cx| DesktopShellView::new(initial, cx)),
                    )
                    .expect("window");
                *handle_out.borrow_mut() = Some(handle);
            });
            let handle = handle_cell.borrow_mut().take().expect("handle");
            let window = platform.windows().into_iter().next().expect("window");

            let before_docs = app.update(|cx| {
                handle
                    .update(cx, |shell, _, cx| {
                        shell.cloud.active_scope = Some(scope.clone());
                        shell
                            .cloud
                            .access
                            .insert(scope.clone(), AccountAccess::Active);
                        shell
                            .cloud
                            .accounts
                            .entry(scope.clone())
                            .or_default()
                            .workspaces
                            .push(RemoteWorkspace {
                                id: remote_id.clone(),
                                name: "Team Cloud".into(),
                                read_only,
                            });
                        shell
                            .cloud
                            .mounted_keys
                            .insert((scope.clone(), remote_id.clone()), workspace.clone());
                        shell.cloud.binding = Some(crate::cloud::CloudBinding {
                            scope: scope.clone(),
                            remote_id: remote_id.clone(),
                            shell_id: workspace,
                            session: session.clone(),
                            editor_updates,
                            doc_id: None,
                            collaborators: Vec::new(),
                            #[cfg(target_arch = "wasm32")]
                            web_root_revision: None,
                            #[cfg(target_arch = "wasm32")]
                            web_doc_revisions: Default::default(),
                        });
                        if write_fenced {
                            shell.cloud.set_workspace_write_fenced(
                                scope.clone(),
                                remote_id.clone(),
                                true,
                            );
                        }
                        cx.notify();
                        shell.state.store.visible_docs().len()
                    })
                    .expect("setup")
            });
            let _ = session.lock().expect("lock").drain_persist_updates();

            platform.run_until_parked();
            window.request_frame();
            let snap = app.update(|cx| {
                handle
                    .update(cx, |_, window, _| window.frame_snapshot().clone())
                    .expect("snap")
            });
            let bounds = snap
                .elements
                .get("desktop.journals.create")
                .unwrap_or_else(|| panic!("{label}: missing desktop.journals.create"))
                .bounds;
            window.simulate_click(point(
                px(bounds.x + bounds.width / 2.0),
                px(bounds.y + bounds.height / 2.0),
            ));
            platform.run_until_parked();
            window.request_frame();

            app.update(|cx| {
                handle
                    .update(cx, |shell, _, _| {
                        assert_eq!(
                            shell.state.store.visible_docs().len(),
                            before_docs,
                            "{label}: clicking Create today's journal must not create any doc"
                        );
                        assert!(
                            session
                                .lock()
                                .expect("lock")
                                .drain_persist_updates()
                                .is_empty(),
                            "{label}: clicking Create today's journal must emit zero CRDT updates"
                        );
                    })
                    .expect("assert");
            });
        }
    }

    #[test]
    fn toggle_doc_tag_removes_duplicate_tag_ids_in_one_click() {
        const DOC: &str = "doc-sync";
        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-10");
        state.store.docs.get_mut(DOC).expect("doc").meta.tags =
            vec!["rust".into(), "rust".into(), "release".into()];
        state.store.touch_meta();
        let platform = HeadlessPlatform::new(1280, 800, 1.0);
        let app = Application::with_platform(platform).run_embedded(|_| {});
        let handle = app.update(|cx| {
            crate::register_desktop_fonts(cx).expect("fonts");
            cx.open_window(WindowOptions::default(), |_, cx| {
                cx.new(|cx| DesktopShellView::new(state, cx))
            })
            .expect("window")
        });
        app.update(|cx| {
            handle
                .update(cx, |shell, _, _| {
                    assert!(shell.toggle_doc_tag(DOC, "rust"));
                    assert_eq!(
                        shell.state.store.get_doc(DOC).expect("doc").meta.tags,
                        ["release"]
                    );
                })
                .expect("toggle")
        });
    }

    #[tokio::test]
    async fn connected_header_toggle_then_sidebar_remove_clears_both_roots() {
        use std::sync::{Arc, Mutex};

        use affine_client::{HostKind, SqliteWorkspaceStore};
        use affine_store::directory::DocMode;

        use crate::doc_store::{PendingUpdates, SessionWriter};

        const T_INIT: i64 = 1_796_472_000_000;
        const T_CREATE: i64 = 1_796_472_001_000;
        for (local_client_id, auth_client_id) in [(10_u64, 20_u64), (20_u64, 10_u64)] {
            let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
            let space_id = state.store.active_workspace().id.clone();
            let sqlite = SqliteWorkspaceStore::open_in_memory(&space_id)
                .await
                .expect("sqlite");
            let session = sqlite
                .load_workspace_session(
                    "desktop",
                    auth_client_id,
                    HostKind::Native,
                    "test-server",
                    "https://example.com",
                    T_INIT,
                )
                .await
                .expect("session");
            let root_seed = session
                .directory()
                .lock_directory()
                .db()
                .root()
                .encode_update_v1()
                .expect("root seed");
            let shared = Arc::new(Mutex::new(session));
            let mut local_db =
                affine_store::workspace_db::WorkspaceDb::new(&space_id, "local", local_client_id);
            local_db
                .apply_remote_root_update(&root_seed)
                .expect("apply root seed");
            local_db.drain_pending_updates();
            state.store.directory = affine_store::directory::WorkspaceDirectory::new(local_db);
            state.store.bind_writer(SessionWriter::new(
                space_id,
                Arc::clone(&shared),
                PendingUpdates::default(),
                T_INIT,
            ));
            let doc_id = state
                .store
                .create_doc("Tagged", DocMode::Page, None, T_CREATE);
            let platform = HeadlessPlatform::new(1280, 800, 1.0);
            let app = Application::with_platform(platform).run_embedded(|_| {});
            let handle = app.update(|cx| {
                crate::register_desktop_fonts(cx).expect("fonts");
                cx.open_window(WindowOptions::default(), |_, cx| {
                    cx.new(|cx| DesktopShellView::new(state, cx))
                })
                .expect("window")
            });
            app.update(|cx| {
                handle
                    .update(cx, |shell, _, _| {
                        assert!(shell.toggle_doc_tag(&doc_id, "alpha"));
                        assert!(crate::views_extra::update_tag(
                            &mut shell.state,
                            &doc_id,
                            "alpha",
                            false
                        ));
                        assert!(
                            shell
                                .state
                                .store
                                .get_doc(&doc_id)
                                .expect("doc")
                                .meta
                                .tags
                                .is_empty(),
                            "entry tags must be empty ({local_client_id} vs {auth_client_id})"
                        );
                        assert!(
                            shell
                                .state
                                .store
                                .directory
                                .db()
                                .root()
                                .get_page(&doc_id)
                                .expect("local page")
                                .expect("local page some")
                                .tags
                                .is_empty(),
                            "local root tags must be empty ({local_client_id} vs {auth_client_id})"
                        );
                    })
                    .expect("update")
            });
            let guard = shared.lock().unwrap();
            let auth_root = guard.directory().lock_directory();
            assert!(
                auth_root
                    .db()
                    .root()
                    .get_page(&doc_id)
                    .expect("auth page")
                    .expect("auth page some")
                    .tags
                    .is_empty(),
                "auth root tags must be empty ({local_client_id} vs {auth_client_id})"
            );
            drop(auth_root);
            drop(guard);

            // 1. Header chip `×` (`set_doc_tag(..., false)`): remote root changed [alpha] -> [gamma]
            //    while stale entry still shows [alpha]; must converge to [gamma] with 0 extra writes.
            {
                let mut guard = shared.lock().unwrap();
                guard
                    .set_document_tags(&doc_id, &["gamma".to_string()], T_CREATE + 1_000)
                    .expect("remote set gamma");
                guard
                    .directory()
                    .lock_directory()
                    .db_mut()
                    .drain_pending_updates();
            }
            app.update(|cx| {
                handle
                    .update(cx, |shell, _, _| {
                        shell
                            .state
                            .store
                            .docs
                            .get_mut(&doc_id)
                            .expect("doc")
                            .meta
                            .tags = vec!["alpha".to_string()];
                        assert!(shell.set_doc_tag(&doc_id, "alpha", false));
                        let expected = vec!["gamma".to_string()];
                        assert_eq!(
                            shell.state.store.get_doc(&doc_id).unwrap().meta.tags,
                            expected
                        );
                        assert_eq!(
                            shell
                                .state
                                .store
                                .directory
                                .db()
                                .root()
                                .get_page(&doc_id)
                                .unwrap()
                                .unwrap()
                                .tags,
                            expected
                        );
                    })
                    .expect("update remove");
            });
            {
                let guard = shared.lock().unwrap();
                let mut auth_root = guard.directory().lock_directory();
                assert_eq!(
                    auth_root
                        .db()
                        .root()
                        .get_page(&doc_id)
                        .unwrap()
                        .unwrap()
                        .tags,
                    vec!["gamma".to_string()]
                );
                assert!(
                    auth_root.db_mut().drain_pending_updates().is_empty(),
                    "idempotent remove must not issue an extra authoritative write"
                );
            }

            // 2. Directional attach (`set_doc_tag(..., true)` & `create_and_attach_doc_tag`):
            //    remote root already has the tag; stale entry [] must not remove it.
            app.update(|cx| {
                handle
                    .update(cx, |shell, _, _| {
                        assert!(shell.state.store.create_tag("Alpha"));
                    })
                    .expect("create Alpha");
            });
            let alpha_id = app.update(|cx| {
                handle
                    .read_with(cx, |shell, _| {
                        shell
                            .state
                            .store
                            .views()
                            .tags
                            .iter()
                            .find(|t| t.definition.name == "Alpha")
                            .map(|t| t.definition.id.clone())
                            .expect("Alpha tag")
                    })
                    .expect("read alpha_id")
            });
            {
                let mut guard = shared.lock().unwrap();
                guard
                    .set_document_tags(
                        &doc_id,
                        &["gamma".to_string(), alpha_id.clone()],
                        T_CREATE + 2_000,
                    )
                    .expect("remote set gamma+Alpha");
            }
            app.update(|cx| {
                handle
                    .update(cx, |shell, _, _| {
                        shell
                            .state
                            .store
                            .docs
                            .get_mut(&doc_id)
                            .expect("doc")
                            .meta
                            .tags
                            .clear();
                        assert!(shell.set_doc_tag(&doc_id, &alpha_id, true));
                        assert!(shell.create_and_attach_doc_tag(&doc_id, "Alpha"));
                        let expected = vec!["gamma".to_string(), alpha_id.clone()];
                        assert_eq!(
                            shell.state.store.get_doc(&doc_id).unwrap().meta.tags,
                            expected
                        );
                        assert_eq!(
                            shell
                                .state
                                .store
                                .directory
                                .db()
                                .root()
                                .get_page(&doc_id)
                                .unwrap()
                                .unwrap()
                                .tags,
                            expected
                        );

                        // 3. Keyboard `toggle_doc_tag` derives direction from displayed entry.meta.tags
                        //    and preserves remote concurrent `gamma`.
                        shell
                            .state
                            .store
                            .docs
                            .get_mut(&doc_id)
                            .expect("doc")
                            .meta
                            .tags = vec!["stale-only".to_string()];
                        assert!(shell.toggle_doc_tag(&doc_id, "stale-only"));
                        assert_eq!(
                            shell.state.store.get_doc(&doc_id).unwrap().meta.tags,
                            expected
                        );

                        shell
                            .state
                            .store
                            .docs
                            .get_mut(&doc_id)
                            .expect("doc")
                            .meta
                            .tags
                            .clear();
                        assert!(shell.toggle_doc_tag(&doc_id, "beta"));
                        let expected_beta =
                            vec!["gamma".to_string(), alpha_id.clone(), "beta".to_string()];
                        assert_eq!(
                            shell.state.store.get_doc(&doc_id).unwrap().meta.tags,
                            expected_beta
                        );
                        assert_eq!(
                            shell
                                .state
                                .store
                                .directory
                                .db()
                                .root()
                                .get_page(&doc_id)
                                .unwrap()
                                .unwrap()
                                .tags,
                            expected_beta
                        );
                    })
                    .expect("update attach & toggle");
            });
            {
                let guard = shared.lock().unwrap();
                let auth_root = guard.directory().lock_directory();
                assert_eq!(
                    auth_root
                        .db()
                        .root()
                        .get_page(&doc_id)
                        .unwrap()
                        .unwrap()
                        .tags,
                    vec!["gamma".to_string(), alpha_id, "beta".to_string()]
                );
            }
        }
    }

    #[test]
    fn permission_and_properties_table_truth_table_across_cloud_states() {
        let cases = [
            (
                false,
                false,
                AccountAccess::Active,
                None,
                false,
                false,
                false,
                false,
            ),
            (
                true,
                false,
                AccountAccess::Active,
                None,
                false,
                true,
                true,
                false,
            ),
            (
                false,
                true,
                AccountAccess::Active,
                None,
                true,
                false,
                true,
                false,
            ),
            (
                false,
                false,
                AccountAccess::Sealed,
                None,
                true,
                true,
                true,
                false,
            ),
            (
                false,
                false,
                AccountAccess::SignedOut,
                None,
                true,
                true,
                true,
                false,
            ),
            (
                false,
                false,
                AccountAccess::VaultLocked,
                None,
                false,
                true,
                true,
                false,
            ),
            (
                false,
                false,
                AccountAccess::Active,
                Some(AccountAccess::Sealed),
                true,
                true,
                true,
                false,
            ),
            (
                false,
                false,
                AccountAccess::Active,
                Some(AccountAccess::VaultLocked),
                false,
                true,
                true,
                false,
            ),
            (
                false,
                false,
                AccountAccess::Active,
                None,
                false,
                false,
                false,
                true,
            ),
        ];

        for (
            read_only,
            write_fenced,
            access,
            ws_access,
            exp_fenced,
            exp_cloud_ro,
            exp_ws_ro,
            trash_doc,
        ) in cases
        {
            let (app, view, _session, scope, remote_id, doc_id) =
                open_bound_cloud_shell(read_only, write_fenced, access);
            app.update(|cx| {
                view.update(cx, |shell, _| {
                    if let Some(ws_acc) = ws_access {
                        shell
                            .cloud
                            .workspace_access
                            .insert((scope.clone(), remote_id.clone()), ws_acc);
                    }
                    if trash_doc && let Some(entry) = shell.state.store.docs.get_mut(&doc_id) {
                        entry.meta.trashed = true;
                    }
                    let pane = shell.state.split.active().id;
                    let tab = shell.state.split.active().active_tab().id;
                    assert_eq!(shell.is_workspace_write_fenced(), exp_fenced);
                    assert_eq!(shell.is_cloud_workspace_readonly(), exp_cloud_ro);
                    assert_eq!(shell.is_workspace_readonly(), exp_ws_ro);
                    let exp_can_edit = !exp_ws_ro && !trash_doc;
                    assert_eq!(shell.can_edit_doc(&doc_id), exp_can_edit);
                    assert!(!shell.is_pane_locked(pane, tab, &doc_id));
                    assert_eq!(shell.is_pane_readonly(pane, tab, &doc_id), !exp_can_edit);
                    assert!(shell.properties_table(pane, tab, &doc_id).is_none());
                    let table_state = crate::workbench::page_header::PropertiesTableState {
                        section_collapsed: false,
                        show_hidden: false,
                    };
                    shell.set_properties_table(pane, tab, &doc_id, Some(table_state));
                    assert!(matches!(
                        shell.properties_table(pane, tab, &doc_id),
                        Some(s) if !s.section_collapsed && !s.show_hidden
                    ));
                });
            });
        }
    }

    #[test]
    fn readonly_sqlite_cloud_viewer_doc_locked_and_trashed_permission_matrix() {
        use affine_client::auth::AccountAccess;
        use affine_store::directory::DocMode;

        use crate::{
            DocViewMode,
            quick_search::{DocCommand, QuickCommandId, QuickSearchItem},
            sqlite_loader::SqliteLazyBacking,
        };

        #[derive(Clone, Copy, Debug)]
        enum Mode {
            ReadonlySqlite,
            CloudViewer,
            WritableDocLocked,
            Trashed,
        }

        let cases = [
            (
                Mode::ReadonlySqlite,
                false, // can_favorite_ws
                false, // can_favorite_doc
                false, // can_create_doc
                false, // can_edit_doc
                false, // qs_has_favorite
                false, // qs_has_convert
                false, // qs_has_duplicate
                true,  // qs_has_switch_mode
            ),
            (
                Mode::CloudViewer,
                true,
                true,
                false,
                false,
                true,
                false,
                false,
                true,
            ),
            (
                Mode::WritableDocLocked,
                true,
                true,
                true,
                true,
                true,
                true,
                true,
                true,
            ),
            (
                Mode::Trashed,
                true,
                false,
                true,
                false,
                false,
                false,
                false,
                false,
            ),
        ];

        for (
            mode,
            exp_fav_ws,
            exp_fav_doc,
            exp_create,
            exp_edit,
            exp_qs_fav,
            exp_qs_convert,
            exp_qs_dup,
            exp_qs_switch,
        ) in cases
        {
            let read_only_cloud = matches!(mode, Mode::CloudViewer);
            let (app, view, _session, _scope, _remote_id, doc_id) =
                open_bound_cloud_shell(read_only_cloud, false, AccountAccess::Active);
            app.update(|cx| {
                crate::register_desktop_fonts(cx).expect("desktop fonts");
                let handle = cx
                    .open_window(ui::WindowOptions::default(), |_, _| view.clone())
                    .expect("test window");
                handle
                    .update(cx, |shell, window, cx| {
                        match mode {
                            Mode::ReadonlySqlite => {
                                shell.state.store.sqlite_backing = Some(SqliteLazyBacking::new(
                                    "readonly-preview.affine",
                                    "preview",
                                    0,
                                ));
                            }
                            Mode::CloudViewer => {}
                            Mode::WritableDocLocked => {
                                let pane = shell.state.split.active().id;
                                let tab = shell.state.split.active().active_tab().id;
                                assert!(shell.toggle_pane_lock(pane, tab, &doc_id));
                            }
                            Mode::Trashed => {
                                if let Some(entry) = shell.state.store.docs.get_mut(&doc_id) {
                                    entry.meta.trashed = true;
                                }
                            }
                        }

                        assert_eq!(shell.can_favorite_in_workspace(), exp_fav_ws, "{mode:?}");
                        assert_eq!(shell.can_favorite_doc(&doc_id), exp_fav_doc, "{mode:?}");
                        assert_eq!(shell.can_create_doc_in_workspace(), exp_create, "{mode:?}");
                        assert_eq!(shell.can_edit_doc(&doc_id), exp_edit, "{mode:?}");

                        // Quick Search command visibility + execution guards.
                        shell.open_search(window, cx);
                        let items = shell
                            .state
                            .quick_search
                            .items_with_split(&shell.state.store, &shell.state.split);
                        let has_doc_cmd = |pred: &dyn Fn(DocCommand) -> bool| {
                            items.iter().any(|item| {
                                matches!(
                                    item,
                                    QuickSearchItem::Command(QuickCommandId::Doc(cmd, _))
                                        if pred(*cmd)
                                )
                            })
                        };
                        assert_eq!(
                            has_doc_cmd(&|c| matches!(c, DocCommand::Favorite(_))),
                            exp_qs_fav,
                            "{mode:?}: Favorite visibility"
                        );
                        assert_eq!(
                            has_doc_cmd(&|c| matches!(c, DocCommand::Convert)),
                            exp_qs_convert,
                            "{mode:?}: Convert visibility"
                        );
                        assert_eq!(
                            has_doc_cmd(&|c| matches!(c, DocCommand::Duplicate)),
                            exp_qs_dup,
                            "{mode:?}: Duplicate visibility"
                        );
                        assert_eq!(
                            has_doc_cmd(&|c| matches!(c, DocCommand::SwitchMode)),
                            exp_qs_switch,
                            "{mode:?}: SwitchMode visibility"
                        );
                        let has_set_width = items.iter().any(|item| {
                            matches!(
                                item,
                                QuickSearchItem::Command(QuickCommandId::SetPageWidth(_))
                            )
                        });
                        assert_eq!(has_set_width, exp_edit, "{mode:?}: SetPageWidth visibility");

                        // Direct SetPageWidth execution honors can_edit_doc (db$docProperties).
                        let width_before =
                            shell.state.store.get_doc(&doc_id).unwrap().meta.page_width;
                        shell.run_search_command(
                            QuickCommandId::SetPageWidth(crate::doc_store::PageWidth::Full),
                            window,
                            cx,
                        );
                        let width_after =
                            shell.state.store.get_doc(&doc_id).unwrap().meta.page_width;
                        assert_eq!(
                            width_after == Some(crate::doc_store::PageWidth::Full),
                            exp_edit,
                            "{mode:?}: SetPageWidth run"
                        );
                        if !exp_edit {
                            assert_eq!(width_after, width_before, "{mode:?}: SetPageWidth blocked");
                        }

                        // Direct Favorite execution honors can_favorite_doc.
                        let fav_before =
                            shell.state.store.get_doc(&doc_id).unwrap().meta.is_favorite;
                        shell.run_search_command(
                            QuickCommandId::Doc(
                                DocCommand::Favorite(!fav_before),
                                DocViewMode::Page,
                            ),
                            window,
                            cx,
                        );
                        let fav_after =
                            shell.state.store.get_doc(&doc_id).unwrap().meta.is_favorite;
                        assert_eq!(
                            fav_after != fav_before,
                            exp_fav_doc,
                            "{mode:?}: Favorite run"
                        );

                        // Direct Convert execution persists default_mode only when can_edit_doc.
                        let default_before = shell
                            .state
                            .store
                            .get_doc(&doc_id)
                            .unwrap()
                            .meta
                            .default_mode;
                        shell.run_search_command(
                            QuickCommandId::Doc(DocCommand::Convert, DocViewMode::Page),
                            window,
                            cx,
                        );
                        let default_after = shell
                            .state
                            .store
                            .get_doc(&doc_id)
                            .unwrap()
                            .meta
                            .default_mode;
                        if exp_edit {
                            assert_eq!(
                                default_after,
                                DocMode::Edgeless,
                                "{mode:?}: Convert persists"
                            );
                            assert_ne!(default_after, default_before);
                            // Reopening the doc preserves the newly persisted default mode.
                            shell
                                .state
                                .navigate_active_pane(crate::DesktopRoute::AllDocs);
                            shell.state.open_doc_in_active_pane(&doc_id);
                            assert_eq!(
                                shell.state.split.active().active_mode(),
                                DocViewMode::Edgeless,
                                "{mode:?}: reopened doc keeps persisted Edgeless default mode"
                            );
                        } else {
                            assert_eq!(default_after, default_before, "{mode:?}: Convert blocked");
                        }
                    })
                    .expect("window update");
            });
        }
    }

    #[test]
    fn workspace_readonly_propagates_to_catalog_and_user_prefs_honor_four_states() {
        #[derive(Clone, Copy, Debug)]
        enum State {
            Writable,
            CloudViewer,
            WriteFenced,
            SignedOut,
            VaultLocked,
            ReadonlySqlite,
        }

        let cases = [
            (State::Writable, false, true),
            (State::CloudViewer, true, true),
            (State::WriteFenced, true, false),
            (State::SignedOut, true, false),
            (State::VaultLocked, true, false),
            (State::ReadonlySqlite, true, false),
        ];

        for (state, exp_catalog_ro, exp_user_prefs) in cases {
            let read_only = matches!(state, State::CloudViewer);
            let write_fenced = matches!(state, State::WriteFenced);
            let access = match state {
                State::SignedOut => AccountAccess::SignedOut,
                State::VaultLocked => AccountAccess::VaultLocked,
                _ => AccountAccess::Active,
            };
            let (app, view, _session, _scope, _remote_id, doc_id) =
                open_bound_cloud_shell(read_only, write_fenced, access);
            app.update(|cx| {
                crate::register_desktop_fonts(cx).expect("desktop fonts");
                let handle = cx
                    .open_window(ui::WindowOptions::default(), |_, _| view.clone())
                    .expect("test window");
                handle
                    .update(cx, |shell, _window, cx| {
                        if matches!(state, State::ReadonlySqlite) {
                            shell.state.store.sqlite_backing =
                                Some(crate::sqlite_loader::SqliteLazyBacking::new(
                                    "readonly-preview.affine",
                                    "preview",
                                    0,
                                ));
                        }
                        let ws_id = shell.state.store.active_workspace().id.clone();
                        let pane = shell.state.split.active().id;
                        let tab = shell.state.split.active().active_tab().id;
                        shell.sync_editors(cx);
                        assert_eq!(
                            shell.editor_host().directory_is_readonly(&ws_id),
                            Some(exp_catalog_ro),
                            "{state:?}: catalog readonly"
                        );
                        assert_eq!(
                            shell.can_edit_user_workspace_prefs(),
                            exp_user_prefs,
                            "{state:?}: can_edit_user_workspace_prefs"
                        );
                        assert_eq!(
                            shell.is_pane_readonly(pane, tab, &doc_id),
                            exp_catalog_ro,
                            "{state:?}: is_pane_readonly"
                        );
                        assert_eq!(
                            shell.check_import_workspace().is_ok(),
                            !exp_catalog_ro,
                            "{state:?}: check_import_workspace"
                        );
                    })
                    .expect("window update");
            });
        }
    }
}
