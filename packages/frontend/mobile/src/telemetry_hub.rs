//! Product and audit facts of the mobile shell.
//!
//! The shell emits its facts only at its state transitions: a route change, a tab switch, a
//! sheet that opens or closes, a shell link, a block search that goes out or comes back, a move
//! of the app between the foreground and the background, and a removed document. No view emits
//! a fact while it renders, and no timer emits one.
//!
//! `attention.edge` marks each change of what the user looks at. A query finds the time on a
//! surface from one edge to the next. The shell reads no clock: the pipeline stamps each fact
//! with the time of its host clock.
//!
//! The scope of a fact names the workspace by its full navigation scope (the account, the
//! server, and the workspace ID), so two accounts with the same workspace ID never share facts.
//! A fact holds no text that the user typed.
//!
//! Without an installed pipeline each call costs one relaxed atomic load.

use affine_client::{DirectKind, NavTarget, Origin, Scope};
use telemetry::{FactClass, ScopeId, ScopeKey, ScopeValue};

use crate::state::{MobileAppState, MobileRoute, MobileSheet, WorkspaceData};

telemetry::define_fact! {
    /// The shell shows another route. `target` is the kind of the navigation target and
    /// `entry` the control or link that opened it.
    pub struct RouteEntered = "mobile.route" (Product, BestEffort) {
        1 => target: str,
        2 => entry: str,
    }
}

telemetry::define_fact! {
    /// A sheet opened or closed.
    pub struct SheetToggled = "mobile.sheet" (Product, BestEffort) {
        1 => sheet: str,
        2 => open: bool,
    }
}

telemetry::define_fact! {
    /// The host gave the shell a link. The IDs of the link are in the fact scope.
    pub struct DeepLinkOpened = "mobile.deep_link" (Product, BestEffort) {
        1 => kind: str,
        2 => has_origin: bool,
    }
}

telemetry::define_fact! {
    /// A block search query went to the search source of the shown workspace. `query_chars` is
    /// the number of characters of the trimmed query; the query text stays out.
    pub struct SearchSent = "mobile.search.query" (Product, BestEffort) {
        1 => query_chars: u64,
        2 => generation: u64,
    }
}

telemetry::define_fact! {
    /// The answer to a block search query came back. `outcome` is `ok`, `canceled`, `failed`,
    /// or `stale` (a later query replaced it).
    pub struct SearchAnswered = "mobile.search.answer" (Product, BestEffort) {
        1 => generation: u64,
        2 => outcome: str,
        3 => hits: u64,
    }
}

telemetry::define_fact! {
    /// A search result opened. `block` is empty for a document, a collection, or a tag.
    pub struct SearchResultOpened<'a> = "mobile.search.open" (Product, BestEffort) {
        1 => target: str,
        2 => block: str,
    }
}

telemetry::define_fact! {
    /// The surface that the user looks at changed, or the app moved between the foreground
    /// (`active`) and the background.
    pub struct AttentionEdge = "attention.edge" (Product, BestEffort) {
        1 => active: bool,
        2 => surface: str,
        3 => cause: str,
    }
}

telemetry::define_fact! {
    /// A document went to the trash (`permanent == false`) or was deleted for good.
    pub struct DocRemoved = "mobile.audit.doc_remove" (Audit, Durable) {
        1 => permanent: bool,
    }
}

/// What the shell last reported.
#[derive(Debug)]
pub(crate) struct TelemetryHub {
    /// The workspace and the target of the last route fact. It is empty while no pipeline
    /// collects product facts, so the first route after an install always emits.
    route: Option<(Scope, NavTarget)>,
    /// The sheet of the last `open` fact that no `close` fact followed.
    sheet: MobileSheet,
    pub(crate) foreground: bool,
}

impl Default for TelemetryHub {
    fn default() -> Self {
        Self {
            route: None,
            sheet: MobileSheet::None,
            foreground: true,
        }
    }
}

/// The workspace that a fact belongs to: its navigation scope, and whether it is a cloud
/// workspace, whose server and account the scope then names.
#[derive(Clone, Debug)]
pub(crate) struct FactWorkspace {
    scope: Scope,
    cloud: bool,
}

impl FactWorkspace {
    pub(crate) fn of(workspace: &WorkspaceData) -> Self {
        Self {
            scope: workspace.scope.clone(),
            cloud: workspace.summary.is_cloud,
        }
    }

    /// A workspace that the shell does not list, named by a link: its server, if the link
    /// names one, and its ID.
    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn unlisted(origin: Option<&str>, workspace_id: &str) -> Self {
        Self {
            scope: Scope::new("", origin.unwrap_or_default(), workspace_id),
            cloud: origin.is_some(),
        }
    }

    /// The workspace of a request whose answer comes later, while product facts have
    /// interest.
    pub(crate) fn for_request(workspace: &WorkspaceData) -> Option<Self> {
        telemetry::is_class_enabled(FactClass::Product).then(|| Self::of(workspace))
    }

    /// The interned scope of the facts of this workspace and an optional document, with the
    /// plan that the shell shows.
    fn intern(&self, state: &MobileAppState, doc_id: Option<&str>) -> ScopeId {
        let mut attrs = vec![
            (
                ScopeKey::Workspace,
                ScopeValue::from(self.scope.workspace_id.as_str()),
            ),
            (
                ScopeKey::ShownPlan,
                ScopeValue::from(state.settings.account_plan.as_str()),
            ),
        ];
        if self.cloud {
            attrs.push((
                ScopeKey::Tenant,
                ScopeValue::from(self.scope.server_endpoint.as_str()),
            ));
            if !self.scope.account_id.is_empty() {
                attrs.push((
                    ScopeKey::Actor,
                    ScopeValue::from(self.scope.account_id.as_str()),
                ));
            }
        }
        if let Some(doc_id) = doc_id {
            attrs.push((ScopeKey::Doc, ScopeValue::from(doc_id)));
        }
        telemetry::scopes().intern(ScopeId::ROOT, attrs)
    }
}

fn product_enabled(state: &mut MobileAppState) -> bool {
    let enabled = telemetry::is_class_enabled(FactClass::Product);
    if !enabled && state.telemetry.route.is_some() {
        state.telemetry.route = None;
    }
    enabled
}

const fn target_label(target: &NavTarget) -> &'static str {
    match target {
        NavTarget::Home => "home",
        NavTarget::AllDocs => "all_docs",
        NavTarget::Folder(_) => "folder",
        NavTarget::Collection(_) => "collection",
        NavTarget::Tag(_) => "tag",
        NavTarget::Trash => "trash",
        NavTarget::Journals => "journals",
        NavTarget::Search => "search",
        NavTarget::Doc(_) => "doc",
        NavTarget::Settings => "settings",
    }
}

fn route_target(route: &MobileRoute) -> NavTarget {
    match route {
        MobileRoute::Home => NavTarget::Home,
        MobileRoute::Explorer => NavTarget::AllDocs,
        MobileRoute::Journals => NavTarget::Journals,
        MobileRoute::Search => NavTarget::Search,
        MobileRoute::Page(doc_id) => NavTarget::Doc(doc_id.clone()),
        MobileRoute::Settings => NavTarget::Settings,
    }
}

const fn route_label(route: &MobileRoute) -> &'static str {
    match route {
        MobileRoute::Home => "home",
        MobileRoute::Explorer => "all_docs",
        MobileRoute::Journals => "journals",
        MobileRoute::Search => "search",
        MobileRoute::Page(_) => "doc",
        MobileRoute::Settings => "settings",
    }
}

const fn entry_label(origin: &Origin) -> &'static str {
    match origin {
        Origin::DocLink { .. } => "doc_link",
        Origin::Placement { .. } => "placement",
        Origin::Collection(_) => "collection",
        Origin::Tag(_) => "tag",
        Origin::Journal => "journal",
        Origin::Backlink { .. } => "backlink",
        Origin::Direct(DirectKind::Home) => "home",
        Origin::Direct(DirectKind::AllDocs) => "all_docs",
        Origin::Direct(DirectKind::Search) => "search",
        Origin::Direct(DirectKind::Link) => "link",
        Origin::Direct(DirectKind::Breadcrumb) => "breadcrumb",
        Origin::Direct(DirectKind::External) => "external",
    }
}

/// The name of a sheet in facts.
pub(crate) const fn sheet_label(sheet: MobileSheet) -> &'static str {
    match sheet {
        MobileSheet::None => "none",
        MobileSheet::WorkspaceSelector => "workspace_selector",
        MobileSheet::DocActions => "doc_actions",
        MobileSheet::ExplorerDocActions => "explorer_doc_actions",
        MobileSheet::ExplorerMenu => "explorer_menu",
        MobileSheet::LocationAndTrail => "location_and_trail",
        MobileSheet::ConfirmDeleteDoc => "confirm_delete_doc",
        MobileSheet::ConfirmTrashDoc => "confirm_trash_doc",
        MobileSheet::Toc => "toc",
        MobileSheet::JournalConflicts => "journal_conflicts",
        MobileSheet::JournalConflictOps => "journal_conflict_ops",
        MobileSheet::AppearancePicker => "appearance_picker",
        MobileSheet::FontStylePicker => "font_style_picker",
        MobileSheet::LanguagePicker => "language_picker",
        MobileSheet::Experimental => "experimental",
        MobileSheet::DocInfo => "doc_info",
        MobileSheet::SignIn => "sign_in",
        MobileSheet::AddServer => "add_server",
        MobileSheet::Account => "account",
        MobileSheet::ConfirmSignOut => "confirm_sign_out",
        MobileSheet::EnableCloud => "enable_cloud",
        MobileSheet::Members => "members",
        MobileSheet::InviteAccept => "invite_accept",
        MobileSheet::Share => "share",
        MobileSheet::History => "history",
        MobileSheet::Export => "export",
        MobileSheet::Comments => "comments",
        MobileSheet::Notifications => "notifications",
        MobileSheet::JournalActivity => "journal_activity",
        MobileSheet::Contributed => "contributed",
    }
}

/// The scope of the shown workspace and page.
fn shown_scope(state: &MobileAppState) -> ScopeId {
    FactWorkspace::of(state.active_workspace()).intern(state, state.page_doc_id())
}

/// The surface that the user looks at: the open sheet, else the route.
fn surface(state: &MobileAppState) -> &'static str {
    match state.active_sheet {
        MobileSheet::None => route_label(&state.route),
        sheet => sheet_label(sheet),
    }
}

fn emit_edge(state: &MobileAppState, scope: ScopeId, cause: &'static str) {
    telemetry::emit_in(
        scope,
        &AttentionEdge {
            active: state.telemetry.foreground,
            surface: surface(state),
            cause,
        },
    );
}

/// The shell settled on its route. `tab` is `true` for a switch of the bottom tab bar, else
/// the entry comes from the current history entry. Nothing emits when the workspace and the
/// target (with its folder, collection, tag, or document) did not change.
pub(crate) fn route_entered(state: &mut MobileAppState, tab: bool) {
    if !product_enabled(state) {
        return;
    }
    let ws = state.active_workspace();
    let (target, entry) = match ws.history.current() {
        Some(current) if !tab => (current.target.clone(), entry_label(&current.origin)),
        _ => (route_target(&state.route), "tab"),
    };
    let key = (ws.scope.clone(), target);
    if state.telemetry.route.as_ref() == Some(&key) {
        return;
    }
    let target = target_label(&key.1);
    state.telemetry.route = Some(key);
    let scope = shown_scope(state);
    telemetry::emit_in(scope, &RouteEntered { target, entry });
    if entry == "search" && target != "search" {
        let block = state
            .page_session
            .pending_reveal_block()
            .unwrap_or_default();
        telemetry::emit_in(scope, &SearchResultOpened { target, block });
    }
    emit_edge(state, scope, "route");
}

/// A sheet opened (`open`) or closed. A sheet that replaces another closes that one first, and
/// the same sheet opened again emits nothing.
pub(crate) fn sheet_toggled(state: &mut MobileAppState, sheet: MobileSheet, open: bool) {
    let last = std::mem::replace(
        &mut state.telemetry.sheet,
        if open { sheet } else { MobileSheet::None },
    );
    if (open && last == sheet) || !product_enabled(state) {
        return;
    }
    let scope = shown_scope(state);
    if open && last != MobileSheet::None {
        let sheet = sheet_label(last);
        telemetry::emit_in(scope, &SheetToggled { sheet, open: false });
    }
    let sheet = sheet_label(sheet);
    telemetry::emit_in(scope, &SheetToggled { sheet, open });
    emit_edge(state, scope, "sheet");
}

/// A block search query of `query_chars` characters went out for `workspace`.
pub(crate) fn search_sent(
    state: &MobileAppState,
    workspace: Option<&FactWorkspace>,
    query_chars: usize,
    generation: u64,
) {
    if let Some(workspace) = workspace {
        let query_chars = query_chars as u64;
        let fact = SearchSent {
            query_chars,
            generation,
        };
        telemetry::emit_in(workspace.intern(state, None), &fact);
    }
}

/// The answer to the block search query `generation` for `workspace` came back.
pub(crate) fn search_answered(
    state: &MobileAppState,
    workspace: Option<&FactWorkspace>,
    generation: u64,
    outcome: &'static str,
    hits: usize,
) {
    if let Some(workspace) = workspace {
        let hits = hits as u64;
        let fact = SearchAnswered {
            generation,
            outcome,
            hits,
        };
        telemetry::emit_in(workspace.intern(state, None), &fact);
    }
}

/// The host gave the shell a link of `kind`. `target` is the workspace that the link names
/// (a listed workspace, else the bare IDs of the link) and its document.
#[cfg(not(target_family = "wasm"))]
pub(crate) fn deep_link_opened(
    state: &MobileAppState,
    kind: &'static str,
    has_origin: bool,
    target: Option<(FactWorkspace, &str)>,
) {
    if telemetry::is_class_enabled(FactClass::Product) {
        let scope = target.map_or(ScopeId::ROOT, |(ws, doc)| ws.intern(state, Some(doc)));
        telemetry::emit_in(scope, &DeepLinkOpened { kind, has_origin });
    }
}

/// A document of the shown workspace went to the trash or was deleted for good.
pub(crate) fn doc_removed(state: &MobileAppState, doc_id: &str, permanent: bool) {
    if telemetry::is_class_enabled(FactClass::Audit) {
        let scope = FactWorkspace::of(state.active_workspace()).intern(state, Some(doc_id));
        telemetry::emit_in(scope, &DocRemoved { permanent });
    }
}

impl MobileAppState {
    /// The host moved the app to the foreground (`true`) or the background. The shell reports
    /// the change as an `attention.edge`.
    pub fn set_app_foreground(&mut self, foreground: bool) {
        if self.telemetry.foreground == foreground {
            return;
        }
        self.telemetry.foreground = foreground;
        if product_enabled(self) {
            let scope = shown_scope(self);
            emit_edge(self, scope, "app");
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex, MutexGuard};

    use affine_client::{DirectKind, NavTarget, Origin, Scope};
    use telemetry::{
        Batch, DrainMode, DurableError, DurableSink, FactRecord, Interest, ManualClock, OwnedValue,
        Pipeline, ScopeId, ScopeKey, ScopeValue, Sink,
    };
    use ui_i18n::Locale;
    use ui_tokens::ThemeMode;

    use super::*;
    use crate::state::{MobileBackCoordinator, MobileTab};
    use crate::{MobileAppState, seed_showcase_state};

    /// The pipeline is process-wide: the tests of this module hold it in turn.
    static SERIAL: Mutex<()> = Mutex::new(());
    /// A workspace ID that no other test uses, so facts of other test threads drop out.
    const WS: &str = "ws-telemetry-hub";
    const SELF_HOSTED: &str = "https://self.example.com";

    type Captured = Arc<Mutex<Vec<(ScopeId, &'static str, Vec<(u16, OwnedValue)>)>>>;

    fn capture(captured: &Captured, record: &FactRecord<'_>) {
        let fields = record
            .fields
            .iter()
            .map(|field| (field.tag, field.value.as_value().to_owned_value()))
            .collect();
        captured
            .lock()
            .unwrap()
            .push((record.envelope.scope, record.schema.name, fields));
    }

    struct CaptureSink(Captured);

    impl Sink for CaptureSink {
        fn accept(&mut self, batch: &Batch<'_>) {
            for record in &batch.facts {
                capture(&self.0, record);
            }
        }
    }

    struct CaptureDurable(Captured);

    impl DurableSink for CaptureDurable {
        fn write_durable(&self, fact: &FactRecord<'_>) -> Result<(), DurableError> {
            capture(&self.0, fact);
            Ok(())
        }
    }

    fn capture_pipeline(captured: &Captured, interest: Interest) -> Pipeline {
        let clock = Arc::new(ManualClock::new(1_000, 1_700_000_000_000_000));
        let mut pipeline = Pipeline::new(clock, CaptureSink(captured.clone()));
        pipeline.durable = Box::new(CaptureDurable(captured.clone()));
        pipeline.drain = DrainMode::Manual;
        pipeline.interest = interest;
        pipeline
    }

    fn serial() -> MutexGuard<'static, ()> {
        let guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        telemetry::shutdown();
        guard
    }

    fn hub_state() -> MobileAppState {
        let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-25");
        state.active_workspace_mut().scope.workspace_id = WS.to_string();
        state.switch_tab(MobileTab::Home, 0.0);
        state
    }

    fn attr(scope: ScopeId, key: ScopeKey) -> Option<String> {
        let entry = telemetry::scopes().get(scope)?;
        entry
            .attrs
            .iter()
            .find(|(k, _)| *k == key)
            .map(|(_, v)| match v {
                ScopeValue::Str(text) => text.to_string(),
                ScopeValue::U64(n) => n.to_string(),
            })
    }

    fn text(value: &OwnedValue) -> String {
        match value {
            OwnedValue::Str(text) => text.to_string(),
            OwnedValue::Bool(flag) => flag.to_string(),
            OwnedValue::U64(n) => n.to_string(),
            other => format!("{other:?}"),
        }
    }

    /// `(doc, actor, fact, fields)` of each captured fact of the test workspace, in order.
    fn facts_of(
        captured: &Captured,
    ) -> Vec<(Option<String>, Option<String>, &'static str, String)> {
        captured
            .lock()
            .unwrap()
            .iter()
            .filter(|(scope, ..)| attr(*scope, ScopeKey::Workspace).as_deref() == Some(WS))
            .map(|(scope, name, fields)| {
                let fields: Vec<_> = fields.iter().map(|(_, v)| text(v)).collect();
                (
                    attr(*scope, ScopeKey::Doc),
                    attr(*scope, ScopeKey::Actor),
                    *name,
                    fields.join(","),
                )
            })
            .collect()
    }

    #[test]
    fn hubs_emit_typed_facts_paired_sheets_and_sparse_attention_edges_in_their_scopes() {
        let _serial = serial();
        let mut state = hub_state();
        let captured = Captured::default();
        telemetry::install(capture_pipeline(&captured, Interest::ALL));

        state.switch_tab(MobileTab::Explorer, 10.0);
        let all_docs = Origin::Direct(DirectKind::AllDocs);
        state.navigate_target(NavTarget::Folder("f-1".into()), all_docs.clone());
        state.navigate_target(NavTarget::Folder("f-2".into()), all_docs.clone());
        state.open_doc("doc-arch", all_docs.clone());
        // The same document again is no new route and no new edge.
        state.open_doc("doc-arch", all_docs);
        state.open_sheet(MobileSheet::DocInfo, 20.0);
        // A sheet that replaces another closes it first; the same sheet again emits nothing.
        state.open_sheet(MobileSheet::Toc, 21.0);
        state.open_sheet(MobileSheet::Toc, 22.0);
        state.close_sheet(30.0);
        MobileBackCoordinator::handle_back(&mut state, 40.0);
        state.switch_tab(MobileTab::Search, 50.0);
        let ws = FactWorkspace::for_request(state.active_workspace());
        search_sent(&state, ws.as_ref(), 4, 7);
        search_answered(&state, ws.as_ref(), 7, "ok", 3);
        state.open_doc_block("doc-arch", "block-1", Origin::Direct(DirectKind::Search));
        state.set_app_foreground(false);
        state.set_app_foreground(false);
        state.set_app_foreground(true);
        crate::host_sync_bridge::parse_deep_link(&format!("affine://workspace/{WS}/doc-arch"))
            .unwrap()
            .report_opened(&state);
        assert!(state.move_doc_to_trash_scoped(WS, "doc-arch", 60.0));
        assert!(state.delete_doc_permanently_scoped(WS, "doc-arch", 70.0));
        telemetry::flush();
        telemetry::shutdown();

        let doc = || Some("doc-arch".to_string());
        let expected = [
            (None, "mobile.route", "all_docs,tab"),
            (None, "attention.edge", "true,all_docs,route"),
            (None, "mobile.route", "folder,all_docs"),
            (None, "attention.edge", "true,all_docs,route"),
            (None, "mobile.route", "folder,all_docs"),
            (None, "attention.edge", "true,all_docs,route"),
            (doc(), "mobile.route", "doc,all_docs"),
            (doc(), "attention.edge", "true,doc,route"),
            (doc(), "mobile.sheet", "doc_info,true"),
            (doc(), "attention.edge", "true,doc_info,sheet"),
            (doc(), "mobile.sheet", "doc_info,false"),
            (doc(), "mobile.sheet", "toc,true"),
            (doc(), "attention.edge", "true,toc,sheet"),
            (doc(), "mobile.sheet", "toc,false"),
            (doc(), "attention.edge", "true,doc,sheet"),
            (None, "mobile.route", "folder,all_docs"),
            (None, "attention.edge", "true,all_docs,route"),
            (None, "mobile.route", "search,tab"),
            (None, "attention.edge", "true,search,route"),
            (None, "mobile.search.query", "4,7"),
            (None, "mobile.search.answer", "7,ok,3"),
            (doc(), "mobile.route", "doc,search"),
            (doc(), "mobile.search.open", "doc,block-1"),
            (doc(), "attention.edge", "true,doc,route"),
            (doc(), "attention.edge", "false,doc,app"),
            (doc(), "attention.edge", "true,doc,app"),
            (doc(), "mobile.deep_link", "workspace,false"),
            (None, "mobile.route", "home,tab"),
            (None, "attention.edge", "true,home,route"),
        ];
        // Audit facts go synchronously to the durable sink, before the ring drains.
        let (audit, product): (Vec<_>, Vec<_>) = facts_of(&captured)
            .into_iter()
            .map(|(doc, _, name, fields)| (doc, name, fields))
            .partition(|(_, name, _)| *name == "mobile.audit.doc_remove");
        let expected: Vec<_> = expected
            .into_iter()
            .map(|(doc, name, fields)| (doc, name, fields.to_string()))
            .collect();
        assert_eq!(product, expected);
        assert_eq!(
            audit,
            [
                (doc(), "mobile.audit.doc_remove", "false".to_string()),
                (doc(), "mobile.audit.doc_remove", "true".to_string()),
            ]
        );
        let route_scope = captured
            .lock()
            .unwrap()
            .iter()
            .find(|(scope, name, _)| {
                *name == "mobile.route" && attr(*scope, ScopeKey::Doc).is_some()
            })
            .map(|(scope, ..)| *scope)
            .unwrap();
        assert_eq!(
            attr(route_scope, ScopeKey::ShownPlan).as_deref(),
            Some("Free")
        );
        assert_eq!(attr(route_scope, ScopeKey::Actor), None);
    }

    #[test]
    fn facts_of_two_accounts_with_one_workspace_id_go_to_the_shown_account() {
        let _serial = serial();
        let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-25");
        let official = state.cloud.official_cloud_url().to_string();
        for (idx, account, server) in [(0, "alice", official.as_str()), (1, "bob", SELF_HOSTED)] {
            let ws = &mut state.workspace_store[idx];
            ws.scope = Scope::new(account, server, WS);
            ws.summary.is_cloud = true;
        }
        state.select_workspace(1, 0.0);
        state.cloud.active_account = Some(affine_store::AccountScope {
            origin: affine_store::CanonicalOrigin::parse(SELF_HOSTED).unwrap(),
            user_id: "bob".to_string(),
        });
        let captured = Captured::default();
        telemetry::install(capture_pipeline(&captured, Interest::ALL));

        let ws = FactWorkspace::for_request(state.active_workspace());
        search_answered(&state, ws.as_ref(), 1, "ok", 0);
        crate::host_sync_bridge::parse_deep_link(&format!(
            "{SELF_HOSTED}/workspace/{WS}/doc-personal-1"
        ))
        .unwrap()
        .report_opened(&state);
        assert!(state.move_doc_to_trash_scoped(WS, "doc-personal-1", 10.0));
        // A share link of the official server names no listed workspace of bob.
        crate::host_sync_bridge::parse_deep_link(&format!("{official}/share/{WS}/doc-x"))
            .unwrap()
            .report_opened(&state);
        telemetry::flush();
        telemetry::shutdown();

        let bob = || Some("bob".to_string());
        let facts: Vec<_> = facts_of(&captured)
            .into_iter()
            .map(|(_, actor, name, fields)| (actor, name, fields))
            .collect();
        for (actor, name, fields) in [
            (bob(), "mobile.audit.doc_remove", "false"),
            (bob(), "mobile.search.answer", "1,ok,0"),
            (bob(), "mobile.deep_link", "workspace,true"),
            (None, "mobile.deep_link", "share,true"),
        ] {
            assert!(
                facts.contains(&(actor.clone(), name, fields.to_string())),
                "{name} {fields} for {actor:?} in {facts:?}"
            );
        }
        assert!(
            facts
                .iter()
                .all(|(actor, ..)| actor.as_deref() != Some("alice"))
        );
        let tenants: Vec<_> = captured
            .lock()
            .unwrap()
            .iter()
            .filter(|(scope, ..)| attr(*scope, ScopeKey::Actor).as_deref() == Some("bob"))
            .map(|(scope, ..)| attr(*scope, ScopeKey::Tenant))
            .collect();
        assert!(!tenants.is_empty());
        assert!(tenants.iter().all(|t| t.as_deref() == Some(SELF_HOSTED)));
    }

    #[test]
    fn hubs_without_interest_emit_nothing_and_keep_no_route() {
        let _serial = serial();
        let captured = Captured::default();
        // No pipeline (the null sink), then a pipeline that collects nothing.
        for pipeline in [None, Some(capture_pipeline(&captured, Interest::NONE))] {
            if let Some(pipeline) = pipeline {
                telemetry::install(pipeline);
            }
            let mut state = hub_state();
            state.switch_tab(MobileTab::Explorer, 10.0);
            state.open_doc("doc-arch", Origin::Direct(DirectKind::AllDocs));
            state.open_sheet(MobileSheet::Toc, 20.0);
            state.close_sheet(30.0);
            state.set_app_foreground(false);
            let ws = FactWorkspace::for_request(state.active_workspace());
            assert!(ws.is_none());
            search_sent(&state, ws.as_ref(), 4, 1);
            search_answered(&state, ws.as_ref(), 1, "failed", 0);
            crate::host_sync_bridge::parse_deep_link("affine://invite/token")
                .unwrap()
                .report_opened(&state);
            assert!(state.move_doc_to_trash_scoped(WS, "doc-arch", 40.0));
            telemetry::flush();
            assert!(state.telemetry.route.is_none());
            assert!(!state.telemetry.foreground);
        }
        telemetry::shutdown();
        assert!(facts_of(&captured).is_empty());
    }
}
