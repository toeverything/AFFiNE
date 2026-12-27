//! Project the workspace root's tag and collection definitions into the desktop store.

mod edits;

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    sync::{Arc, TryLockError, Weak},
};

use affine_client::domain::{
    CivilDate, CollectionRule, CompiledFilter, DocFacts, FilterRule, FilterScope, LocalCalendar,
    filters_match, property_table_revisions,
    tag_color::{TagDotColor, parse_tag_dot_color},
};
use affine_store::{
    StoreResult,
    workspace_db::{CollectionFilter, WorkspaceCollection, WorkspaceRootDoc, WorkspaceTag},
};
use ui_tokens::{LIGHT_THEME, ThemeTokens};

use super::{DesktopCollection, DesktopDocMeta, DesktopDocStore, PageWidth, stored_ms};

/// The workspace, writer, and table revisions of the last read of the custom properties.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct PropertiesKey {
    workspace: usize,
    connected: bool,
    revisions: (Option<u64>, Option<u64>),
}

#[derive(Default)]
pub(super) struct NavigationProjection {
    pub(super) tags: Option<Vec<WorkspaceTag>>,
    tag_sort_dates: HashMap<String, i64>,
    legacy_colors: BTreeMap<String, u32>,
    pub(super) local_tag_colors: HashMap<String, (String, String)>,
}

struct NavigationSnapshot {
    tags: StoreResult<Option<Vec<(WorkspaceTag, Option<i64>)>>>,
    collections: Option<Vec<WorkspaceCollection>>,
    /// Creation dates of the pages, read only when a collection filters by them.
    created: BTreeMap<String, i64>,
}

impl NavigationSnapshot {
    fn read(root: &WorkspaceRootDoc) -> Self {
        let collections = root.navigation_collections().ok().flatten();
        let by_created = collections.iter().flatten().any(|collection| {
            collection
                .filters
                .iter()
                .any(|filter| filter.key == "createdAt" || filter.kind == "property")
        });
        Self {
            tags: root.navigation_tags_with_sort_dates(),
            collections,
            created: if by_created {
                created_dates(root)
            } else {
                BTreeMap::new()
            },
        }
    }
}

pub(super) fn created_dates(root: &WorkspaceRootDoc) -> BTreeMap<String, i64> {
    let mut dates = BTreeMap::new();
    let _ = root.for_each_page(|page| {
        if let Some(ms) = stored_ms(page.create_date_ms) {
            dates.insert(page.id.clone(), ms);
        }
    });
    dates
}

impl DesktopDocStore {
    pub(crate) fn tag_sort_dates(&self) -> Option<&HashMap<String, i64>> {
        self.derived
            .navigation
            .get(&self.active_workspace().id)
            .map(|projection| &projection.tag_sort_dates)
    }

    /// Creation timestamps of non-trashed canonical pages in the active workspace root, cached
    /// by `(workspace_id, root_revision)`.
    pub(crate) fn visible_created_dates(&self) -> Arc<HashMap<String, i64>> {
        let workspace_id = self.active_workspace().id.as_str();
        let root = self.directory.db().root();
        let revision = root.revision();
        if let Some(((cached_ws, cached_rev), dates)) = self.derived.created_dates.borrow().as_ref()
            && *cached_rev == revision
            && cached_ws == workspace_id
        {
            return Arc::clone(dates);
        }
        let mut dates = HashMap::with_capacity(self.docs.len());
        let _ = root.for_each_page(|page| {
            if !page.trashed
                && !page.id.is_empty()
                && !page.id.starts_with("db$")
                && !page.id.starts_with("userdata$")
                && let Some(ms) = stored_ms(page.create_date_ms)
            {
                dates.insert(page.id.clone(), ms);
            }
        });
        let dates = Arc::new(dates);
        *self.derived.created_dates.borrow_mut() =
            Some(((workspace_id.to_owned(), revision), Arc::clone(&dates)));
        dates
    }
}

impl DesktopDocStore {
    pub(crate) fn load_navigation(&mut self) {
        self.derived.properties_key.set(None);
        *self.derived.created_dates.get_mut() = None;
        if self.project_navigation(NavigationSnapshot::read(self.directory.db().root())) {
            self.touch_meta();
        }
    }

    pub(crate) fn load_connected_navigation(&mut self) {
        self.derived.properties_key.set(None);
        *self.derived.created_dates.get_mut() = None;
        let now = self.writer_now();
        self.derived.session_directory = self
            .with_session(now, |session| {
                Ok(Arc::downgrade(&session.directory().shared_directory()))
            })
            .and_then(Result::ok);
        if let Some(Ok(snapshot)) = self.with_session(now, |session| {
            let dir = session.directory().lock_directory();
            Ok(NavigationSnapshot::read(dir.db().root()))
        }) && self.project_navigation(snapshot)
        {
            self.touch_meta();
        }
    }

    /// Whether a saved collection of the active workspace filters by a custom property.
    pub(super) fn saved_property_filters(&self) -> bool {
        self.collections.iter().flat_map(|c| &c.rules).any(
            |rule| matches!(rule, CollectionRule::Filter(rule) if reads_properties(&rule.params().kind, &rule.params().key)),
        )
    }

    /// The workspace, writer, and table revisions of the last read of the custom properties.
    /// A cache of collection members keys on it together with the metadata revision.
    pub(crate) fn properties_cache_key(&self) -> Option<(usize, bool, Option<u64>, Option<u64>)> {
        self.derived.properties_key.get().map(|key| {
            let (info, values) = key.revisions;
            (key.workspace, key.connected, info, values)
        })
    }

    pub(crate) fn builtin_property_snapshot(
        &self,
    ) -> affine_client::domain::BuiltinPropertySnapshot {
        self.derived.properties.builtin_snapshot()
    }

    /// Read the custom properties of the active workspace again when their tables changed.
    /// Without `force`, only a saved collection that filters by a custom property reads them,
    /// so other workspaces read no property table. While another thread holds the directory of
    /// the connected session, the current properties stay until the next read.
    pub(super) fn sync_custom_properties(&self, force: bool) {
        if !force && !self.saved_property_filters() {
            return;
        }
        let connected = self.saves_active_workspace();
        let session = self
            .derived
            .session_directory
            .as_ref()
            .filter(|_| connected)
            .and_then(Weak::upgrade);
        let guard = match session.as_ref().map(|directory| directory.try_lock()) {
            None => None,
            Some(Ok(guard)) => Some(guard),
            Some(Err(TryLockError::Poisoned(error))) => Some(error.into_inner()),
            Some(Err(TryLockError::WouldBlock)) => return,
        };
        let db = guard
            .as_ref()
            .map_or(self.directory.db(), |guard| guard.db());
        let key = PropertiesKey {
            workspace: self.active_workspace_idx,
            connected,
            revisions: property_table_revisions(db),
        };
        if self.derived.properties_key.get() != Some(key) {
            self.derived.properties.replace_workspace(db);
            self.derived.properties_key.set(Some(key));
        }
    }

    fn project_navigation(&mut self, snapshot: NavigationSnapshot) -> bool {
        let ws_id = &self.workspaces[self.active_workspace_idx].id;
        let projection = if let Some(p) = self.derived.navigation.get_mut(ws_id.as_str()) {
            p
        } else {
            self.derived.navigation.entry(ws_id.clone()).or_default()
        };
        let mut changed = false;
        if let Ok(tags) = snapshot.tags {
            let mut tag_sort_dates = HashMap::new();
            let tags = tags.map(|tags| {
                let mut seen = HashSet::with_capacity(tags.len());
                let mut ordered = Vec::with_capacity(tags.len());
                for (mut tag, date) in tags {
                    if !seen.insert(tag.id.clone()) {
                        continue;
                    }
                    if let Some(date) = date {
                        tag_sort_dates.insert(tag.id.clone(), date);
                    }
                    if let Some((original, local)) = projection.local_tag_colors.get(&tag.id) {
                        if tag.color == *original {
                            tag.color.clone_from(local);
                        } else {
                            projection.local_tag_colors.remove(&tag.id);
                        }
                    }
                    ordered.push(tag);
                }
                ordered
            });
            if let Some(tags) = &tags {
                projection
                    .local_tag_colors
                    .retain(|id, _| tags.iter().any(|tag| tag.id == *id));
            }
            if projection.tag_sort_dates != tag_sort_dates {
                projection.tag_sort_dates = tag_sort_dates;
                changed = true;
            }
            if projection.tags != tags {
                if projection.tags.is_none() {
                    projection.legacy_colors = std::mem::take(&mut self.tag_colors);
                }
                self.tag_colors = tags.as_ref().map_or_else(
                    || std::mem::take(&mut projection.legacy_colors),
                    |tags: &Vec<WorkspaceTag>| {
                        tags.iter()
                            .map(|tag| {
                                (
                                    tag.id.clone(),
                                    resolve_tag_dot_color(&tag.color, &LIGHT_THEME),
                                )
                            })
                            .collect()
                    },
                );
                projection.tags = tags;
                changed = true;
            }
        }
        if let Some(collections) = snapshot.collections {
            let scope = self.filter_scope(snapshot.created);
            self.collections = collections
                .into_iter()
                .map(|collection| edits::project_collection(collection, &scope))
                .collect();
            changed = true;
        }
        changed
    }

    /// Set the local date that relative collection date filters count from and the zone that
    /// turns document times into local dates, and project the collections of the workspace
    /// root again.
    pub(crate) fn set_calendar(&mut self, today: &str, calendar: LocalCalendar) {
        self.derived.today = CivilDate::parse(today);
        self.derived.calendar = calendar;
        self.load_navigation();
        self.touch_meta();
    }

    /// Give the current published documents to the filters of the collections in memory.
    pub(super) fn refresh_shared_filter_scopes(&mut self) {
        let shared = self.shared_doc_ids();
        let mut scopes: Vec<(*const FilterScope, Arc<FilterScope>)> = Vec::new();
        let rules = self.collections.iter_mut().flat_map(|c| c.rules.iter_mut());
        for rule in rules {
            let CollectionRule::Filter(filter) = rule else {
                continue;
            };
            let old = Arc::as_ptr(filter.scope());
            let scope = match scopes.iter().find(|(ptr, _)| *ptr == old) {
                Some((_, scope)) => Arc::clone(scope),
                None => {
                    let scope = Arc::new(FilterScope {
                        shared: shared.clone(),
                        ..FilterScope::clone(filter.scope())
                    });
                    scopes.push((old, Arc::clone(&scope)));
                    scope
                }
            };
            *filter = FilterRule::new(filter.params().clone(), scope);
        }
    }

    pub(super) fn filter_scope(&self, created: BTreeMap<String, i64>) -> Arc<FilterScope> {
        let tags = self
            .derived
            .navigation
            .get(&self.active_workspace().id)
            .and_then(|projection| projection.tags.as_ref());
        Arc::new(FilterScope {
            today: self.derived.today,
            calendar: self.derived.calendar.clone(),
            tags: tags.map(|tags| tags.iter().map(|tag| tag.id.clone()).collect()),
            created,
            properties: Some(Arc::clone(&self.derived.properties)),
            shared: self.shared_doc_ids(),
        })
    }

    /// The documents that the filters of `record` match, without its allow list, in the
    /// order of the document list.
    pub(crate) fn filtered_doc_ids(&self, record: &WorkspaceCollection) -> Vec<String> {
        if record.filters.is_empty() {
            return Vec::new();
        }
        if (record.filters.iter()).any(|filter| reads_properties(&filter.kind, &filter.key)) {
            self.sync_custom_properties(true);
        }
        let views = self.views();
        let scope = views.filter_scope(
            self,
            record
                .filters
                .iter()
                .any(|filter| filter.key == "createdAt" || filter.kind == "property"),
        );
        let filters: Vec<_> = record
            .filters
            .iter()
            .map(|filter| {
                // Keep the seeded single-tag rule, which matches the raw tag ID.
                single_tag(filter).map_or_else(
                    || {
                        CompiledFilter::new(
                            &filter.kind,
                            &filter.key,
                            &filter.method,
                            filter.value.as_deref(),
                            &scope,
                        )
                    },
                    CompiledFilter::has_tag,
                )
            })
            .collect();
        let mut scratch = String::new();
        views
            .explorer
            .iter()
            .filter_map(|id| self.get_doc(id))
            .filter(|entry| {
                let doc = entry.meta.collection_facts();
                filters_match(filters.iter().map(|rule| rule.matches(&doc, &mut scratch)))
            })
            .map(|entry| entry.meta.id.clone())
            .collect()
    }

    pub(crate) fn tag_label(&self, id: &str) -> String {
        self.views().tag_label(id).to_owned()
    }
}

impl DesktopDocStore {
    /// Dot color of a defined tag whose color string does not resolve (or a legacy local tag
    /// without a known color). Web `0.27.5` gives such a color to CSS as written and paints no
    /// dot; the shell paints the brand color (`--affine-brand-color`, the same in both themes)
    /// so that defined tags stay visible. Undefined tag IDs are filtered by `defined_doc_tags`.
    pub(crate) const FALLBACK_TAG_RGB: u32 = 0x1e96eb;

    pub(crate) fn resolve_tag_dot_color(color: &str, theme: ui_tokens::ThemeMode) -> u32 {
        resolve_tag_dot_color(color, crate::theme_tokens_for(theme))
    }
}

pub(super) fn resolve_tag_color(color: &str, theme: &ThemeTokens) -> u32 {
    let color = color.trim();
    if let Some(hex) = color.strip_prefix('#')
        && hex.len() == 6
        && let Ok(rgb) = u32::from_str_radix(hex, 16)
    {
        return rgb;
    }
    let name = color
        .strip_prefix("var(")
        .and_then(|name| name.strip_suffix(')'))
        .map_or(color, str::trim);
    theme
        .color(name)
        .map_or(DesktopDocStore::FALLBACK_TAG_RGB, |rgba| rgba.to_u32() >> 8)
}

pub(super) fn resolve_tag_dot_color(color: &str, theme: &ThemeTokens) -> u32 {
    match parse_tag_dot_color(color) {
        Some(TagDotColor::Rgb(rgb)) => rgb,
        Some(TagDotColor::Token(name)) => theme
            .color(name)
            .map_or(DesktopDocStore::FALLBACK_TAG_RGB, |rgba| rgba.to_u32() >> 8),
        None => DesktopDocStore::FALLBACK_TAG_RGB,
    }
}

impl DesktopDocMeta {
    pub(super) fn collection_facts(&self) -> DocFacts<'_> {
        DocFacts {
            id: &self.id,
            title: &self.title,
            tags: &self.tags,
            mode: self.default_mode.as_str(),
            page_width: self.page_width.map(PageWidth::as_wire),
            favorite: self.is_favorite,
            journal: self.journal_date.is_some(),
            trashed: self.trashed,
            created: None,
            updated: self.updated_date_ms.and_then(stored_ms),
        }
    }
}

/// Whether a filter reads the property tables: a custom property, `createdBy`, or `updatedBy`.
fn reads_properties(kind: &str, key: &str) -> bool {
    kind == "property" || (kind == "system" && matches!(key, "createdBy" | "updatedBy"))
}

fn single_tag(filter: &CollectionFilter) -> Option<&str> {
    let tag = filter.value.as_deref()?;
    (filter.kind == "system"
        && filter.key == "tags"
        && filter.method == "include-all"
        && !tag.contains(','))
    .then_some(tag)
}

#[cfg(test)]
pub(super) mod tests {
    use std::{cell::RefCell, rc::Rc};

    use affine_store::{
        directory::{DocMode, WorkspaceDirectory},
        workspace_db::{NavigationEdit, WorkspaceDb},
    };
    use ui::{AppContext, Application, HeadlessPlatform};
    use ui_tokens::ThemeMode;
    use y_octo::{
        DocOptions, DocSession, SessionConfig, SessionTxOrigin, SessionUndoConfig, SessionValue,
        TypeTarget, YTypeKind,
    };

    use affine_client::WorkspaceSession;

    use super::*;
    use crate::{DesktopAppState, DesktopShellView, LocalDocStore, StoredWorkspaces};

    const SCRATCH_WORKSPACE_ID: &str = "ws-local-scratch";

    fn legacy_root_update_v1() -> Vec<u8> {
        let mut root = DocSession::<()>::with_config(
            DocOptions::from_identity(1, SCRATCH_WORKSPACE_ID.to_owned()),
            SessionConfig {
                undo: SessionUndoConfig::Disabled,
            },
        );
        let meta = TypeTarget::from(root.ensure_root("meta", YTypeKind::Map).unwrap());
        root.ensure_root("spaces", YTypeKind::Map).unwrap();
        root.begin_tx(SessionTxOrigin::Untracked).unwrap();
        root.map_set(&meta, "pages".into(), SessionValue::Array(Vec::new()))
            .unwrap();
        root.commit_tx().unwrap().unwrap().update
    }

    #[derive(Default)]
    pub(crate) struct LocalUpdates(pub(crate) RefCell<StoredWorkspaces>);

    impl LocalDocStore for LocalUpdates {
        fn push_update(&self, workspace: &str, doc: &str, update: Vec<u8>) {
            self.0
                .borrow_mut()
                .entry(workspace.into())
                .or_default()
                .entry(doc.into())
                .or_default()
                .push(update);
        }

        fn delete_doc(&self, workspace: &str, doc: &str) {
            if let Some(documents) = self.0.borrow_mut().get_mut(workspace) {
                documents.remove(doc);
            }
        }

        fn set_route(&self, _: &str, _: Option<&str>) {}
    }

    fn open_with_local_writes<T>(
        storage: &Rc<LocalUpdates>,
        workspace: usize,
        edit: impl FnOnce(&mut DesktopDocStore) -> T,
    ) -> T {
        let (state, sessions) =
            DesktopAppState::open_local(&storage.0.borrow(), ThemeMode::Light, "2026-12-02", 123)
                .expect("open persisted workspace");
        let app = Application::with_platform(HeadlessPlatform::new(1, 1, 1.0)).run_embedded(|_| {});
        app.update(|cx| {
            let view = cx.new(|cx| DesktopShellView::new(state, cx));
            view.update(cx, |view, cx| {
                view.bind_local_workspaces(sessions, storage.clone(), 123, cx);
                view.state_mut().switch_workspace(workspace);
                view.save_local_workspaces();
                let output = edit(&mut view.state_mut().store);
                view.save_local_workspaces();
                output
            })
        })
    }

    #[test]
    fn unbind_writer_releases_the_session_directory() {
        use std::sync::Mutex;

        use affine_client::HostKind;

        use crate::doc_store::SessionWriter;

        let mut store = DesktopDocStore::seed_showcase("2026-12-02");
        let workspace = store.active_workspace().id.clone();
        let session =
            WorkspaceSession::new(&workspace, "user", 1, HostKind::Native, "", "", 123).unwrap();
        let session = Arc::new(Mutex::new(session));
        store.bind_writer(SessionWriter::new(
            workspace,
            Arc::clone(&session),
            Default::default(),
            123,
        ));
        store.views();
        assert!(store.derived.session_directory.is_some());
        let probe = Arc::downgrade(&session.lock().unwrap().directory().shared_directory());
        assert!(probe.strong_count() > 0);

        store.unbind_writer();
        drop(session);
        assert_eq!(probe.strong_count(), 0);
    }

    #[test]
    fn tag_route_uses_live_label_in_tab_topbar_and_explorer() {
        use crate::{editor_host::tests::open_test_shell, split_view::DesktopRoute};

        let id = "tag-9f8a-internal";
        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-03");
        assert!(
            state
                .store
                .edit_navigation(NavigationEdit::CreateTag(WorkspaceTag {
                    id: id.into(),
                    name: "Design System".into(),
                    color: "#0b79d0".into(),
                }))
        );
        state
            .store
            .docs
            .get_mut("doc-arch")
            .unwrap()
            .meta
            .tags
            .push(id.into());
        state.store.touch_meta();
        state.navigate_active_pane(DesktopRoute::Tag(id.into()));
        let (platform, app, handle, window) = open_test_shell(state, 1280, 800);
        for label in ["Design System", "Core UI"] {
            window.request_frame();
            platform.run_until_parked();
            app.update(|cx| {
                handle
                    .update(cx, |shell, window, cx| {
                        let elements = &window.frame_snapshot().elements;
                        for surface in [
                            "desktop.app_tabs.tab.0",
                            "desktop.workbench.topbar",
                            "desktop.explorer.heading",
                        ] {
                            assert_eq!(elements[surface].text.as_deref(), Some(label), "{surface}");
                        }
                        assert!(elements.contains_key("desktop.list.doc.doc-arch"));
                        assert!(
                            !elements
                                .values()
                                .any(|element| element.text.as_deref() == Some(id))
                        );
                        if label == "Design System" {
                            assert!(shell.state.store.rename_tag(id, "Core UI"));
                            cx.notify();
                        }
                    })
                    .unwrap();
            });
        }
    }

    #[test]
    fn creation_filter_cache_follows_root_changes_and_workspace_switches() {
        let mut store = DesktopDocStore::seed_showcase("2026-12-02");
        store.set_calendar("2026-12-02", LocalCalendar::default());
        let old_ms = 946_684_800_000;
        let doc = store.create_doc("First", DocMode::Page, None, old_ms);
        let record = WorkspaceCollection {
            id: "test".into(),
            name: "Test".into(),
            allow_list: Vec::new(),
            filters: vec![CollectionFilter {
                kind: "system".into(),
                key: "createdAt".into(),
                method: "before".into(),
                value: Some("2000-01-01".into()),
            }],
        };
        assert!(store.filtered_doc_ids(&record).contains(&doc));
        let views = store.views();
        let scope = views.filter_scope(&store, true);
        assert!(Arc::ptr_eq(&scope, &views.filter_scope(&store, true)));

        store.directory.db_mut().delete_page(&doc).unwrap();
        assert!(Arc::ptr_eq(&views, &store.views()));
        assert!(!store.filtered_doc_ids(&record).contains(&doc));

        let next = store.create_doc("Second", DocMode::Page, None, old_ms);
        assert!(store.filtered_doc_ids(&record).contains(&next));
        store.switch_workspace(1);
        assert!(!store.filtered_doc_ids(&record).contains(&next));
        store.switch_workspace(0);
        assert!(store.filtered_doc_ids(&record).contains(&next));
    }

    #[test]
    fn custom_property_collections_match_in_every_entry_point_and_rule_order() {
        let storage = Rc::new(LocalUpdates::default());
        for connected in [false, true] {
            let check = |store: &mut DesktopDocStore| {
                // A workspace without custom property filters reads no property table.
                store.touch_meta();
                store.views();
                assert!(store.derived.properties_key.get().is_none());
                let now = 1_900_000_000_000;
                let a = store.create_doc("Cross memo A", DocMode::Page, None, now);
                let b = store.create_doc("Cross memo B", DocMode::Page, None, now + 1);
                let state = store
                    .create_custom_property(&a, "Review state", "text")
                    .unwrap();
                assert!(store.set_custom_property_value(&a, &state, "ready"));
                assert!(store.set_custom_property_value(&b, &state, "draft"));
                store.views();
                assert!(store.derived.properties_key.get().is_none());
                let filter = |kind: &str, key: &str, method: &str, value: &str| CollectionFilter {
                    kind: kind.into(),
                    key: key.into(),
                    method: method.into(),
                    value: Some(value.into()),
                };
                let property = filter("property", &state, "is", "ready");
                let title = filter("system", "title", "match", "Cross memo");
                let records = [
                    ("only", vec![property.clone()]),
                    ("property-first", vec![property.clone(), title.clone()]),
                    ("title-first", vec![title, property]),
                ]
                .map(|(id, filters)| WorkspaceCollection {
                    id: id.into(),
                    name: id.into(),
                    allow_list: Vec::new(),
                    filters,
                });
                // The preview of a collection that is not saved reads the properties too.
                for record in &records {
                    assert_eq!(
                        store.filtered_doc_ids(record),
                        std::slice::from_ref(&a),
                        "draft {}",
                        record.id
                    );
                }
                for record in &records {
                    assert!(
                        store.edit_navigation(NavigationEdit::CreateCollection(record.clone()))
                    );
                }
                let assert_members =
                    |store: &DesktopDocStore, expected: [&[&String]; 3], step: &str| {
                        let views = store.views();
                        for (record, expected) in records.iter().zip(expected) {
                            let mut expected: Vec<_> =
                                expected.iter().map(|id| (*id).clone()).collect();
                            expected.sort();
                            let mut preview = store.filtered_doc_ids(record);
                            preview.sort();
                            let mut saved: Vec<_> = store
                                .docs_for_collection(&record.id)
                                .into_iter()
                                .map(|doc| doc.id.clone())
                                .collect();
                            saved.sort();
                            let index = store
                                .collections
                                .iter()
                                .position(|collection| collection.id == record.id)
                                .unwrap();
                            let context = format!("connected={connected} {step} {}", record.id);
                            assert_eq!(preview, expected, "preview {context}");
                            assert_eq!(saved, expected, "saved {context}");
                            assert_eq!(
                                views.collection_count(store, index),
                                expected.len(),
                                "{context}"
                            );
                            assert_eq!(
                                views.collection_ids(store, index).len(),
                                expected.len(),
                                "ids {context}"
                            );
                        }
                    };
                assert_members(store, [&[&a], &[&a], &[&a]], "initial");
                assert!(store.set_custom_property_value(&b, &state, "ready"));
                assert_members(store, [&[&a, &b], &[&a, &b], &[&a, &b]], "edit");
                assert!(store.set_custom_property_value(&a, &state, ""));
                assert_members(store, [&[&b], &[&b], &[&b]], "clear");

                // The expanded collection in the sidebar lists its members.
                let mut sidebar = crate::sidebar::SidebarState::default();
                sidebar
                    .expanded_groups
                    .insert(crate::sidebar_tree::TreeGroup::Collection("only".into()));
                let index = crate::sidebar_tree::SidebarRowIndex::default();
                let sidebar_rows = |store: &DesktopDocStore| {
                    index.sync(&sidebar, store, &store.views());
                    index.row_count()
                };
                let rows = sidebar_rows(store);
                // A table change that the store did not make shows in every entry point at once.
                let written = match store.with_session(now, |session| {
                    session.set_custom_property_value(&a, &state, "ready", now)
                }) {
                    Some(result) => result.unwrap(),
                    None => WorkspaceSession::set_custom_property_value_in(
                        store.directory.db_mut(),
                        &a,
                        &state,
                        "ready",
                    )
                    .unwrap()
                    .is_some(),
                };
                assert!(written);
                assert_members(store, [&[&a, &b], &[&a, &b], &[&a, &b]], "unseen write");
                assert_eq!(sidebar_rows(store), rows + 1, "connected={connected}");

                assert!(store.trash_doc(&b, now + 2));
                assert_members(store, [&[&a], &[&a], &[&a]], "trash");
                store.switch_workspace(1);
                store.switch_workspace(0);
                assert_members(store, [&[&a], &[&a], &[&a]], "workspace switch");

                // A deleted property is an error: as the first filter it matches nothing, and
                // after another filter the collection skips it.
                assert!(store.edit_custom_property(&a, &state, None, None, true));
                assert_members(store, [&[], &[], &[&a]], "deleted property");
            };
            if connected {
                open_with_local_writes(&storage, 0, check);
            } else {
                check(&mut DesktopDocStore::seed_showcase("2026-12-04"));
            }
        }
    }

    #[test]
    fn people_and_shared_collections_read_doc_properties_and_published_docs() {
        use affine_store::workspace_db::WorkspaceDbTableName;
        use serde_json::json;

        use crate::WorkspaceKind;

        const NOW: i64 = 1_900_000_000_000;
        let mut store = DesktopDocStore::seed_showcase("2026-12-02");
        let a = store.create_doc("Facts memo A", DocMode::Page, None, NOW);
        let b = store.create_doc("Facts memo B", DocMode::Page, None, NOW + 1);
        for (doc, creator, updater) in [(&a, "lin", "mei"), (&b, "mei", "lin")] {
            let row = json!({"id": doc, "createdBy": creator, "updatedBy": updater});
            store
                .directory
                .db_mut()
                .upsert_db_row(WorkspaceDbTableName::DocProperties, &row)
                .unwrap();
        }
        let record = |id: &str, key: &str, method: &str, value: &str| WorkspaceCollection {
            id: id.into(),
            name: id.into(),
            allow_list: Vec::new(),
            filters: vec![
                CollectionFilter {
                    kind: "system".into(),
                    key: key.into(),
                    method: method.into(),
                    value: Some(value.into()),
                },
                CollectionFilter {
                    kind: "system".into(),
                    key: "title".into(),
                    method: "match".into(),
                    value: Some("Facts memo".into()),
                },
            ],
        };
        let shared = record("shared", "shared", "is", "true");
        let unshared = record("unshared", "shared", "is", "false");
        assert!(store.edit_navigation(NavigationEdit::CreateCollection(shared.clone())));
        let preview = |store: &DesktopDocStore, record: &WorkspaceCollection| {
            let mut ids = store.filtered_doc_ids(record);
            ids.sort();
            ids
        };
        let members = |store: &DesktopDocStore, record: &WorkspaceCollection| {
            let preview = preview(store, record);
            let mut saved: Vec<_> = (store.docs_for_collection(&record.id).into_iter())
                .map(|doc| doc.id.clone())
                .collect();
            saved.sort();
            (preview, saved)
        };
        // (key, value, members)
        for (key, value, expected) in [
            ("createdBy", "lin", vec![&a]),
            ("createdBy", "mei,lin", vec![&a, &b]),
            ("updatedBy", "lin", vec![&b]),
            ("updatedBy", "nobody", vec![]),
        ] {
            let mut ids: Vec<String> = expected.into_iter().cloned().collect();
            ids.sort();
            let record = record(key, key, "include", value);
            assert_eq!(preview(&store, &record), ids, "{key} {value}");
        }
        // A local workspace publishes nothing.
        assert_eq!(members(&store, &shared), (vec![], vec![]));
        let mut both = vec![a.clone(), b.clone()];
        both.sort();
        assert_eq!(preview(&store, &unshared), both);

        // A cloud workspace answers only after the server listed its published documents.
        let index = store.active_workspace_idx;
        store.workspaces[index].kind = WorkspaceKind::Cloud;
        store.load_navigation();
        store.touch_meta();
        let workspace = store.active_workspace().id.clone();
        assert_eq!(store.shared_doc_ids(), None);
        assert_eq!(members(&store, &shared), (vec![], vec![]));
        assert!(preview(&store, &unshared).is_empty());
        assert!(store.set_shared_docs(&workspace, [a.clone()].into()));
        assert!(!store.set_shared_docs(&workspace, [a.clone()].into()));
        assert_eq!(members(&store, &shared), (vec![a.clone()], vec![a.clone()]));
        assert_eq!(preview(&store, &unshared), std::slice::from_ref(&b));
        // A confirmed publication change applies to the known list only.
        assert!(store.set_doc_shared(&workspace, &b, true));
        assert!(!store.set_doc_shared(&workspace, &b, true));
        assert!(!store.set_doc_shared("other", &a, false));
        assert_eq!(members(&store, &shared), (both.clone(), both));
        // Another workspace drops the list, so the next visit reads it again.
        store.switch_workspace(1);
        store.switch_workspace(index);
        assert_eq!(store.shared_doc_ids(), None);
        assert!(!store.set_doc_shared(&workspace, &a, false));
    }

    #[test]
    fn shared_docs_reach_collections_that_only_the_connected_session_holds() {
        use std::sync::Mutex;

        use affine_client::HostKind;

        use crate::{WorkspaceKind, doc_store::SessionWriter};

        const NOW: i64 = 1_900_000_000_000;
        let mut store = DesktopDocStore::seed_showcase("2026-12-02");
        let index = store.active_workspace_idx;
        store.workspaces[index].kind = WorkspaceKind::Cloud;
        let workspace = store.active_workspace().id.clone();
        let session = WorkspaceSession::new(&workspace, "user", 1, HostKind::Native, "", "", NOW);
        let session = Arc::new(Mutex::new(session.unwrap()));
        store.bind_writer(SessionWriter::new(
            workspace.clone(),
            Arc::clone(&session),
            Default::default(),
            NOW,
        ));
        let doc = store.create_doc("Session memo", DocMode::Page, None, NOW);
        let filter = |key: &str, method: &str, value: &str| CollectionFilter {
            kind: "system".into(),
            key: key.into(),
            method: method.into(),
            value: Some(value.into()),
        };
        let record = WorkspaceCollection {
            id: "published".into(),
            name: "Published".into(),
            allow_list: Vec::new(),
            filters: vec![
                filter("shared", "is", "true"),
                filter("title", "match", "Session memo"),
            ],
        };
        assert!(store.edit_navigation(NavigationEdit::CreateCollection(record)));
        let members = |store: &DesktopDocStore| -> Vec<String> {
            (store.docs_for_collection("published").into_iter())
                .map(|doc| doc.id.clone())
                .collect()
        };
        assert!(members(&store).is_empty());
        assert!(!store.set_shared_docs("another-workspace", [doc.clone()].into()));
        assert!(store.set_shared_docs(&workspace, [doc.clone()].into()));
        assert_eq!(members(&store), std::slice::from_ref(&doc));
        assert!(store.set_doc_shared(&workspace, &doc, false));
        assert!(members(&store).is_empty());
        assert!(store.collections.iter().any(|c| c.id == "published"));
    }

    #[test]
    fn tag_colors_use_current_theme_keep_custom_rgb_and_fall_back_to_the_brand_color() {
        let fallback = DesktopDocStore::FALLBACK_TAG_RGB;
        for (color, light, dark) in [
            ("var(--affine-tag-red)", 0xed3f3f, 0xed3f3f),
            ("var(--affine-tag-orange)", 0xffaf38, 0xffaf38),
            ("var(--affine-tag-yellow)", 0xffd338, 0xffd338),
            ("var(--affine-tag-green)", 0x7cc270, 0x7cc270),
            ("var(--affine-tag-teal)", 0x7ae2d5, 0x7ae2d5),
            ("var(--affine-tag-blue)", 0x4f90ff, 0x4f90ff),
            ("--affine-tag-blue", 0x4f90ff, 0x4f90ff),
            ("var(--affine-tag-purple)", 0x6e52df, 0x6e52df),
            ("var(--affine-tag-pink)", 0xe660a4, 0xe660a4),
            ("var(--affine-tag-magenta)", 0xe660a4, 0xe660a4),
            ("var(--affine-tag-gray)", 0xbfc0bf, 0xbfc0bf),
            ("var(--affine-tag-grey)", 0xbfc0bf, 0xbfc0bf),
            ("var(--affine-tag-white)", 0xffffff, 0xffffff),
            ("var(--affine-v2-chip-label-purple)", 0x6e52df, 0x6e52df),
            ("var(--affine-v2-chip-label-blue)", 0x4f90ff, 0x4f90ff),
            ("var(--affine-palette-line-blue)", 0x4f90ff, 0x4f90ff),
            ("#17aC09", 0x17ac09, 0x17ac09),
            ("#abc", 0xaabbcc, 0xaabbcc),
            ("var(--affine-brand-color)", fallback, fallback),
            ("var(--unknown-color)", fallback, fallback),
            ("", fallback, fallback),
        ] {
            assert_eq!(resolve_tag_dot_color(color, &LIGHT_THEME), light, "{color}");
            assert_eq!(
                resolve_tag_dot_color(color, &ui_tokens::DARK_THEME),
                dark,
                "{color}"
            );
        }
        assert_eq!(
            resolve_tag_color("var(--affine-tag-blue)", &LIGHT_THEME),
            0xe1eeff
        );
        assert_eq!(
            resolve_tag_color("var(--affine-tag-blue)", &ui_tokens::DARK_THEME),
            0x084388
        );
    }

    #[test]
    fn legacy_tag_color_only_edit_keeps_the_theme_token_through_the_first_tag_table() {
        let storage = Rc::new(LocalUpdates::default());
        storage.push_update(
            SCRATCH_WORKSPACE_ID,
            SCRATCH_WORKSPACE_ID,
            legacy_root_update_v1(),
        );
        open_with_local_writes(&storage, 1, |store| {
            let id = "legacy";
            let doc = store.create_doc(id, DocMode::Page, None, 1_000);
            let tags = vec![id.to_owned()];
            store
                .with_session(1_000, |session| {
                    session.set_document_tags(&doc, &tags, 1_000)
                })
                .expect("bound writer")
                .expect("write tags");
            store.docs.get_mut(&doc).expect("document").meta.tags = tags;
            store.touch_meta();

            let token = "var(--affine-tag-blue)";
            assert!(store.edit_tag(id, id, Some(token)));
            let check = |store: &DesktopDocStore| {
                let views = store.views();
                let tag = views.tag(id).expect("legacy tag");
                assert_eq!(tag.definition.name, id);
                assert_eq!(tag.definition.color, token);
                assert_eq!(tag.color(&LIGHT_THEME), 0x4f90ff);
                assert_eq!(tag.color(&ui_tokens::DARK_THEME), 0x4f90ff);
            };
            assert!(
                store.derived.navigation[SCRATCH_WORKSPACE_ID]
                    .tags
                    .is_none()
            );
            check(store);
            store.load_connected_navigation();
            check(store);
            assert!(store.create_tag("Fresh"));
            assert!(
                store.derived.navigation[SCRATCH_WORKSPACE_ID]
                    .tags
                    .is_some()
            );
            check(store);
        });
    }

    #[test]
    fn tag_projection_distinguishes_read_failure_empty_and_missing_table() {
        let mut store = DesktopDocStore::seed_showcase("2026-12-02");
        store.switch_workspace(1);
        let db = WorkspaceDb::from_root_update_v1(
            SCRATCH_WORKSPACE_ID,
            "local-user",
            2,
            &legacy_root_update_v1(),
            &[],
        )
        .unwrap();
        store.directory = WorkspaceDirectory::new(db);
        assert!(store.directory.db().root().is_meta_initialized());
        store.tag_colors.insert("legacy".into(), 0x7c5cfa);
        let doc = store.create_doc("Legacy", DocMode::Page, None, 1);
        store.docs.get_mut(&doc).unwrap().meta.tags = vec!["legacy".into()];
        store.touch_meta();
        let legacy = vec![("legacy".to_owned(), 0x7c5cfa, 1)];
        assert_eq!(store.all_tags_with_counts(), legacy);
        let definition = WorkspaceTag {
            id: "defined".into(),
            name: "Defined".into(),
            color: "--affine-tag-blue".into(),
        };
        let apply = |store: &mut DesktopDocStore, tags| {
            if store.project_navigation(NavigationSnapshot {
                tags,
                collections: None,
                created: BTreeMap::new(),
            }) {
                store.touch_meta();
            }
        };
        apply(&mut store, Ok(Some(vec![(definition, None)])));
        let expected = vec![("defined".to_owned(), 0x4f90ff, 0)];
        assert_eq!(store.all_tags_with_counts(), expected);
        assert!(store.docs_for_tag("legacy").is_empty());
        apply(
            &mut store,
            Err(affine_store::StoreError::InvalidBinary("test".into())),
        );
        assert_eq!(store.all_tags_with_counts(), expected);

        store.switch_workspace(0);
        assert_ne!(store.all_tags_with_counts(), expected);
        store.switch_workspace(1);
        assert_eq!(store.all_tags_with_counts(), expected);

        apply(&mut store, Ok(Some(Vec::new())));
        assert!(store.all_tags_with_counts().is_empty());
        assert!(store.docs_for_tag("legacy").is_empty());
        store.load_navigation();
        store.touch_meta();
        assert_eq!(store.all_tags_with_counts(), legacy);
    }

    #[test]
    fn first_tag_table_keeps_legacy_tags_of_visible_and_trashed_docs_across_cold_reopen() {
        let storage = Rc::new(LocalUpdates::default());
        storage.push_update(
            SCRATCH_WORKSPACE_ID,
            SCRATCH_WORKSPACE_ID,
            legacy_root_update_v1(),
        );
        let (visible, trashed, fresh) = open_with_local_writes(&storage, 1, |store| {
            let tagged = ["legacy-visible", "legacy-trashed"].map(|tag| {
                let doc = store.create_doc(tag, DocMode::Page, None, 1_000);
                let tags = vec![tag.to_owned()];
                store
                    .with_session(1_000, |session| {
                        session.set_document_tags(&doc, &tags, 1_000)
                    })
                    .expect("bound writer")
                    .expect("write tags");
                store.docs.get_mut(&doc).unwrap().meta.tags = tags;
                doc
            });
            assert!(store.trash_doc(&tagged[1], 1_001));
            store.tag_colors.insert("legacy-visible".into(), 0x7c5cfa);
            assert_eq!(
                store.all_tags_with_counts(),
                [("legacy-visible".to_owned(), 0x7c5cfa, 1)]
            );
            assert!(store.create_tag("Fresh"));
            let fresh = store
                .views()
                .tags
                .iter()
                .find(|tag| tag.definition.name == "Fresh")
                .expect("new tag definition")
                .definition
                .id
                .clone();
            let [visible, trashed] = tagged;
            (visible, trashed, fresh)
        });
        let expected = |restored: usize| {
            vec![
                (
                    "legacy-trashed".to_owned(),
                    DesktopDocStore::FALLBACK_TAG_RGB,
                    restored,
                ),
                ("legacy-visible".to_owned(), 0x7c5cfa, 1),
                (fresh.clone(), 0xe660a4, 0),
            ]
        };
        open_with_local_writes(&storage, 1, |store| {
            assert_eq!(store.all_tags_with_counts(), expected(0));
            assert!(store.restore_doc(&trashed, 1_002));
            assert_eq!(store.all_tags_with_counts(), expected(1));
            assert_eq!(store.docs_for_tag("legacy-visible")[0].id, visible);
        });
        open_with_local_writes(&storage, 1, |store| {
            assert_eq!(store.all_tags_with_counts(), expected(1));
        });
    }

    #[test]
    fn first_tag_edit_uses_remote_root_state_before_projection_refresh() {
        const NOW: i64 = 1_000;
        let tags = ["peer-member".to_owned()];
        for operation in ["add-member", "delete-definition"] {
            let storage = Rc::new(LocalUpdates::default());
            storage.push_update(
                SCRATCH_WORKSPACE_ID,
                SCRATCH_WORKSPACE_ID,
                legacy_root_update_v1(),
            );
            let add_member = operation == "add-member";
            open_with_local_writes(&storage, 1, |store| {
                let page = store.create_doc("Peer tags", DocMode::Page, None, NOW);
                let peer_update = store
                    .with_session(NOW, |session| {
                        if !add_member {
                            assert!(session.set_document_tags(&page, &tags, NOW)?);
                        }
                        let mut dir = session.directory().lock_directory();
                        let db = dir.db_mut();
                        assert_eq!(db.root().navigation_tags()?, None);
                        let mut peer = WorkspaceDb::from_root_update_v1(
                            SCRATCH_WORKSPACE_ID,
                            "u-peer",
                            2,
                            &db.root().encode_update_v1()?,
                            &[],
                        )?;
                        if add_member {
                            assert!(peer.set_page_tags(&page, &tags)?.is_some());
                            assert_eq!(peer.root().navigation_tags()?, None);
                        } else {
                            assert!(
                                peer.edit_navigation(
                                    &NavigationEdit::CreateTag(WorkspaceTag {
                                        id: tags[0].clone(),
                                        name: tags[0].clone(),
                                        color: "#336699".into(),
                                    }),
                                    NOW
                                )?
                                .is_some()
                            );
                            assert!(
                                peer.edit_navigation(
                                    &NavigationEdit::DeleteTag(tags[0].clone()),
                                    NOW
                                )?
                                .is_some()
                            );
                            assert_eq!(peer.root().navigation_tags()?, Some(Vec::new()));
                        }
                        let update = peer.root().encode_update_v1()?;
                        db.apply_remote_root_update(&update)?;
                        Ok(update)
                    })
                    .expect("bound writer")
                    .expect("apply remote root update");
                storage.push_update(SCRATCH_WORKSPACE_ID, SCRATCH_WORKSPACE_ID, peer_update);

                if !add_member {
                    store.docs.get_mut(&page).unwrap().meta.tags = tags.to_vec();
                    store.touch_meta();
                }
                assert_eq!(
                    store.docs_for_tag("peer-member").len(),
                    usize::from(!add_member)
                );
                assert!(store.create_tag("unrelated"), "{operation}");
            });
            open_with_local_writes(&storage, 1, |store| {
                let defs = store
                    .directory
                    .db()
                    .root()
                    .navigation_tags()
                    .unwrap()
                    .unwrap();
                assert_eq!(
                    defs.iter().any(|tag| tag.id == "peer-member"),
                    add_member,
                    "{operation}"
                );
                assert_eq!(
                    store.docs_for_tag("peer-member").len(),
                    usize::from(add_member),
                    "{operation}"
                );
                assert!(
                    defs.iter().any(|tag| tag.name == "unrelated"),
                    "{operation}"
                );
            });
        }
    }

    #[test]
    fn same_name_tag_rename_keeps_large_collections_and_metadata_revision() {
        let collection = WorkspaceCollection {
            id: "large".into(),
            name: "Large".into(),
            allow_list: (0..8_192).map(|id| format!("page-{id}")).collect(),
            filters: Vec::new(),
        };
        let storage = Rc::new(LocalUpdates::default());
        for connected in [false, true] {
            let check = |store: &mut DesktopDocStore| {
                let edit = NavigationEdit::CreateCollection(collection.clone());
                if connected {
                    assert!(
                        store
                            .with_session(123, |session| session
                                .edit_workspace_navigation(&edit, 123))
                            .unwrap()
                            .unwrap()
                    );
                    store.load_connected_navigation();
                } else {
                    assert!(
                        store
                            .directory
                            .db_mut()
                            .edit_navigation(&edit, 123)
                            .unwrap()
                            .is_some()
                    );
                    store.load_navigation();
                }
                let layout = store.collections.as_ptr();
                let revision = store.derived.meta_rev;
                let name = store.tag_label("architecture");
                assert!(
                    !store.rename_tag("architecture", &name),
                    "connected={connected}"
                );
                assert_eq!(store.derived.meta_rev, revision);
                assert_eq!(store.collections.as_ptr(), layout);
                assert_eq!(
                    store
                        .collections
                        .iter()
                        .find(|slot| slot.id == "large")
                        .unwrap()
                        .rules,
                    [CollectionRule::IncludeDocIds(collection.allow_list.clone())]
                );
            };
            if connected {
                open_with_local_writes(&storage, 0, check);
            } else {
                check(&mut DesktopDocStore::seed_showcase("2026-12-02"));
            }
        }
    }

    #[test]
    fn same_name_collection_rename_keeps_collection_allocations_and_metadata_revision()
    -> StoreResult<()> {
        for connected in [false, true] {
            with_collection_rename_fixture(connected, 8_192, |store| {
                let layout = store.collections.as_slice();
                let collections = (layout.as_ptr(), layout.len());
                let members = large_collection_members(layout);
                assert_eq!(members.len(), 8_192);
                let members = (members.as_ptr(), members.len());
                let revision = store.derived.meta_rev;

                let calls_before = WorkspaceRootDoc::navigation_collections_calls();
                assert!(!store.rename_collection("empty", "Empty"));
                assert_eq!(
                    WorkspaceRootDoc::navigation_collections_calls().wrapping_sub(calls_before),
                    0,
                    "connected={connected}"
                );

                let layout = store.collections.as_slice();
                assert_eq!((layout.as_ptr(), layout.len()), collections);
                let current_members = large_collection_members(layout);
                assert_eq!((current_members.as_ptr(), current_members.len()), members);
                assert_eq!(store.derived.meta_rev, revision);
            })?;
        }
        Ok(())
    }

    fn with_collection_rename_fixture(
        connected: bool,
        member_count: usize,
        run: impl FnOnce(&mut DesktopDocStore),
    ) -> StoreResult<()> {
        let check = |store: &mut DesktopDocStore| {
            for (id, name, count) in [("large", "Large", member_count), ("empty", "Empty", 0)] {
                let edit = NavigationEdit::CreateCollection(WorkspaceCollection {
                    id: id.into(),
                    name: name.into(),
                    allow_list: (0..count).map(|id| format!("page-{id}")).collect(),
                    filters: Vec::new(),
                });
                if connected {
                    let result = store
                        .with_session(123, |session| session.edit_workspace_navigation(&edit, 123));
                    assert!(matches!(result, Some(Ok(true))), "{result:?}");
                } else {
                    assert!(
                        store
                            .directory
                            .db_mut()
                            .edit_navigation(&edit, 123)?
                            .is_some()
                    );
                }
            }
            if connected {
                store.load_connected_navigation();
            } else {
                store.load_navigation();
            }
            assert!(store.collections.iter().any(|slot| {
                slot.id == "empty" && slot.name == "Empty" && slot.rules.is_empty()
            }));
            run(store);
            Ok(())
        };
        if connected {
            open_with_local_writes(&Rc::new(LocalUpdates::default()), 0, check)
        } else {
            check(&mut DesktopDocStore::seed_showcase("2026-12-02"))
        }
    }

    fn large_collection_members(collections: &[DesktopCollection]) -> &[String] {
        collections
            .iter()
            .find(|slot| slot.id == "large")
            .and_then(|slot| match slot.rules.as_slice() {
                [CollectionRule::IncludeDocIds(members)] => Some(members.as_slice()),
                _ => None,
            })
            .unwrap_or_default()
    }

    #[test]
    fn sidebar_tag_and_collection_crud_survives_cold_reopen() {
        let storage = Rc::new(LocalUpdates::default());
        let (tag, collection) = open_with_local_writes(&storage, 0, |store| {
            assert!(store.create_tag("To review"));
            assert!(store.create_collection("Work to review"));
            let tag = store
                .views()
                .tags
                .iter()
                .find(|tag| tag.definition.name == "To review")
                .expect("tag definition")
                .definition
                .id
                .clone();
            let collection = store
                .collections
                .iter()
                .find(|c| c.name == "Work to review")
                .expect("collection definition")
                .id
                .clone();
            assert!(store.rename_tag(&tag, "Reviewed"));
            assert!(store.rename_collection(&collection, "Reviewed work"));
            (tag, collection)
        });
        open_with_local_writes(&storage, 0, |store| {
            assert_eq!(store.tag_label(&tag), "Reviewed");
            assert!(store.tag_colors.contains_key(&tag));
            assert!(store.tag_colors.contains_key("architecture"));
            assert!(
                store
                    .collections
                    .iter()
                    .any(|c| c.id == collection && c.name == "Reviewed work")
            );
            assert!(store.collections.iter().any(|c| c.id == "col-rust-core"));
            assert!(
                store.docs.values().any(|doc| doc
                    .meta
                    .tags
                    .iter()
                    .any(|tag| tag == "architecture"))
            );
            assert!(store.delete_tag("architecture"));
            assert!(store.delete_tag(&tag));
            assert!(store.delete_collection(&collection));
        });
        open_with_local_writes(&storage, 0, |store| {
            assert!(!store.tag_colors.contains_key(&tag));
            assert!(!store.tag_colors.contains_key("architecture"));
            assert!(
                store.docs.values().all(|doc| doc
                    .meta
                    .tags
                    .iter()
                    .all(|tag| tag != "architecture"))
            );
            assert!(!store.collections.iter().any(|c| c.id == collection));
            assert!(store.collections.iter().any(|c| c.id == "col-rust-core"));
        });
    }

    #[test]
    fn created_dates_and_visible_created_dates_match_list_pages_and_refresh_cache() {
        use affine_store::workspace_db::PageIdSource;

        let mut store = DesktopDocStore::seed_showcase("2026-12-03");
        {
            let db = store.directory.db_mut();
            db.create_page(PageIdSource::Explicit("doc-ok"), "OK", 1_700_000_001_000)
                .unwrap();
            db.create_page(PageIdSource::Explicit("doc-sec"), "Sec", 1_700_000_002)
                .unwrap();
            db.create_page(PageIdSource::Explicit("doc-zero"), "Zero", 0)
                .unwrap();
            db.create_page(
                PageIdSource::Explicit("doc-trashed"),
                "Trashed",
                1_700_000_003_000,
            )
            .unwrap();
            db.trash_page("doc-trashed", 1_700_000_004_000).unwrap();
            let base = db.root().encode_update_v1().unwrap();
            let mut remote = DocSession::<()>::with_config(
                DocOptions::from_identity(909, db.space_id().to_owned()),
                SessionConfig {
                    undo: SessionUndoConfig::Disabled,
                },
            );
            remote.apply_update_v1(&base).unwrap();
            let pages_target = TypeTarget::Path(y_octo::TypePath::root("meta").key("pages"));
            remote.begin_tx(SessionTxOrigin::Untracked).unwrap();
            for (sys_id, ts) in [
                ("db$docProperties", 1_700_000_005_000_f64),
                ("userdata$u1$favorite", 1_700_000_006_000_f64),
            ] {
                let page_map = SessionValue::Map(vec![
                    (
                        "id".to_owned(),
                        SessionValue::Any(y_octo::Any::String(sys_id.to_owned())),
                    ),
                    (
                        "title".to_owned(),
                        SessionValue::Any(y_octo::Any::String("System".to_owned())),
                    ),
                    (
                        "createDate".to_owned(),
                        SessionValue::Any(y_octo::Any::Float64(ts.into())),
                    ),
                    ("tags".to_owned(), SessionValue::Array(Vec::new())),
                ]);
                remote.array_push(&pages_target, vec![page_map]).unwrap();
            }
            let sys_update = remote.commit_tx().unwrap().unwrap().update;
            db.apply_remote_root_update(&sys_update).unwrap();
        }

        let root = store.directory.db().root();
        let expected_all: BTreeMap<String, i64> = root
            .list_pages()
            .unwrap()
            .into_iter()
            .filter_map(|page| Some((page.id, stored_ms(page.create_date_ms)?)))
            .collect();
        let expected_visible: HashMap<String, i64> = root
            .list_pages()
            .unwrap()
            .into_iter()
            .filter(|page| {
                !page.trashed
                    && !page.id.is_empty()
                    && !page.id.starts_with("db$")
                    && !page.id.starts_with("userdata$")
            })
            .filter_map(|page| Some((page.id, stored_ms(page.create_date_ms)?)))
            .collect();

        assert_eq!(created_dates(root), expected_all);
        let first = store.visible_created_dates();
        assert_eq!(*first, expected_visible);
        assert_eq!(first.get("doc-sec"), Some(&1_700_000_002_000));
        assert!(!first.contains_key("doc-zero"));
        assert!(!first.contains_key("doc-trashed"));
        assert!(!first.contains_key("db$docProperties"));
        assert!(!first.contains_key("userdata$u1$favorite"));

        // Second call at the same revision hits the RefCell cache.
        let second = store.visible_created_dates();
        assert!(Arc::ptr_eq(&first, &second));

        // Mutating the root bumps revision and replaces the cached map cleanly.
        store
            .directory
            .db_mut()
            .create_page(PageIdSource::Explicit("doc-new"), "New", 1_700_000_009_000)
            .unwrap();
        let refreshed = store.visible_created_dates();
        assert!(!Arc::ptr_eq(&first, &refreshed));
        assert_eq!(refreshed.get("doc-new"), Some(&1_700_000_009_000));
    }

    #[test]
    fn tags_preserve_definition_array_order_dedupe_first_and_cycle_default_colors() {
        let mut store = DesktopDocStore::seed_showcase("2026-12-10");
        store.switch_workspace(1);
        store.docs.clear();

        assert!(
            store.project_navigation(NavigationSnapshot {
                tags: Ok(Some(
                    [
                        WorkspaceTag {
                            id: "z-id".into(),
                            name: "First".into(),
                            color: "var(--affine-tag-purple)".into(),
                        },
                        WorkspaceTag {
                            id: "a-id".into(),
                            name: "Second".into(),
                            color: "var(--affine-tag-blue)".into(),
                        },
                        WorkspaceTag {
                            id: "z-id".into(),
                            name: "Duplicate First".into(),
                            color: "var(--affine-tag-red)".into(),
                        },
                        WorkspaceTag {
                            id: "m-id".into(),
                            name: "Third".into(),
                            color: "var(--affine-tag-green)".into(),
                        },
                    ]
                    .into_iter()
                    .map(|tag| (tag, None))
                    .collect()
                )),
                collections: None,
                created: BTreeMap::new(),
            })
        );
        store.touch_meta();

        let views = store.views();
        let ordered: Vec<(&str, &str)> = views
            .tags
            .iter()
            .map(|t| (t.definition.id.as_str(), t.definition.name.as_str()))
            .collect();
        assert_eq!(
            ordered,
            [("z-id", "First"), ("a-id", "Second"), ("m-id", "Third")]
        );
        assert_eq!(views.tag("z-id").unwrap().color(&LIGHT_THEME), 0x6e52df);
        assert_eq!(views.tag("a-id").unwrap().color(&LIGHT_THEME), 0x4f90ff);
        assert_eq!(views.tag("m-id").unwrap().color(&LIGHT_THEME), 0x7cc270);

        let mut fresh_store = DesktopDocStore::seed_showcase("2026-12-10");
        fresh_store.switch_workspace(1);
        let initial_len = fresh_store.views().tags.len();
        for idx in 0..9 {
            assert!(fresh_store.create_tag(&format!("Auto {idx}")));
        }
        let created_colors: std::collections::BTreeSet<u32> = fresh_store
            .views()
            .tags
            .iter()
            .skip(initial_len)
            .map(|tag| tag.color(&LIGHT_THEME))
            .collect();
        assert_eq!(created_colors.len(), 9);
    }

    #[test]
    fn collection_updated_at_uses_updated_date_ms_and_flips_after_real_edit_and_reload() {
        use affine_client::domain::{FilterParams, FilterRule, FilterScope};
        use affine_store::directory::{CreateDocId, CreateDocRequest, DocId};

        const T0: i64 = 1_796_300_000_000; // 2026-12-03T12:13:20Z
        const T1: i64 = 1_796_472_800_000; // 2026-12-05T12:13:20Z

        let mut store = DesktopDocStore::seed_showcase("2026-12-05");
        let created = store
            .directory
            .create_doc(CreateDocRequest {
                id: CreateDocId::explicit(DocId::new("doc-never-updated").unwrap()),
                title: "Never Updated Note".into(),
                mode: DocMode::Page,
                now_ms: T0,
            })
            .expect("create doc without updatedDate");
        let root_update = store
            .directory
            .db()
            .root()
            .encode_update_v1()
            .expect("encode root");
        let ws_id = store.active_workspace().id.clone();
        let stored = BTreeMap::from([(ws_id.clone(), vec![root_update])]);
        let mut loaded = DesktopDocStore::seed_showcase("2026-12-05");
        let _session = loaded
            .open_local_session(Some(&stored), T0, |frames| Ok(frames[0].clone()))
            .expect("load workspace");
        let doc_id = created.doc_id.as_str();
        let meta = &loaded.get_doc(doc_id).expect("loaded doc").meta;
        assert_eq!(meta.journal_date, None);
        assert_eq!(meta.updated_date_ms, None);
        assert_eq!(meta.updated_at_ms, T0);

        let filter = |method: &str, value: Option<&str>| WorkspaceCollection {
            id: "col-updated".into(),
            name: "Updated".into(),
            allow_list: Vec::new(),
            filters: vec![CollectionFilter {
                kind: "system".into(),
                key: "updatedAt".into(),
                method: method.into(),
                value: value.map(str::to_owned),
            }],
        };
        let scope = std::sync::Arc::new(FilterScope::default());
        let rule = |method: &str, value: Option<&str>| DesktopCollection {
            id: "col-updated".into(),
            name: "Updated".into(),
            rules: vec![CollectionRule::Filter(FilterRule::new(
                FilterParams {
                    kind: "system".into(),
                    key: "updatedAt".into(),
                    method: method.into(),
                    value: value.map(str::to_owned),
                },
                std::sync::Arc::clone(&scope),
            ))],
        };

        // Before any real edit: create_date_ms = Some(T0), updated_date_ms = None.
        let before_cases: [(&str, Option<&str>, bool); 5] = [
            ("is-empty", None, true),
            ("is-not-empty", None, false),
            ("after", Some("2026-12-01"), false),
            ("before", Some("2026-12-10"), false),
            ("between", Some("2026-12-01,2026-12-10"), false),
        ];
        for (method, value, expected) in before_cases {
            let record = filter(method, value);
            assert_eq!(
                loaded
                    .filtered_doc_ids(&record)
                    .iter()
                    .any(|id| id == doc_id),
                expected,
                "filtered_doc_ids before edit for {method}({value:?})"
            );
            let meta = &loaded.get_doc(doc_id).expect("doc").meta;
            assert_eq!(
                rule(method, value).matches(meta),
                expected,
                "DesktopCollection::matches before edit for {method}({value:?})"
            );
        }

        // Real edit writes updated_date_ms = Some(T1) and flips filter membership.
        assert!(loaded.rename_doc(doc_id, "Edited Note", T1));
        let edited_meta = &loaded.get_doc(doc_id).expect("edited doc").meta;
        assert_eq!(edited_meta.updated_date_ms, Some(T1));
        assert_eq!(edited_meta.updated_at_ms, T1);

        let after_cases: [(&str, Option<&str>, bool); 5] = [
            ("is-empty", None, false),
            ("is-not-empty", None, true),
            ("after", Some("2026-12-04"), true),
            ("before", Some("2026-12-04"), false),
            ("between", Some("2026-12-04,2026-12-06"), true),
        ];
        for (method, value, expected) in after_cases {
            let record = filter(method, value);
            assert_eq!(
                loaded
                    .filtered_doc_ids(&record)
                    .iter()
                    .any(|id| id == doc_id),
                expected,
                "filtered_doc_ids after edit for {method}({value:?})"
            );
            let meta = &loaded.get_doc(doc_id).expect("doc").meta;
            assert_eq!(
                rule(method, value).matches(meta),
                expected,
                "DesktopCollection::matches after edit for {method}({value:?})"
            );
        }

        // Cold-restart reload preserves updated_date_ms = Some(T1) and filter parity.
        let reloaded_root = loaded
            .directory
            .db()
            .root()
            .encode_update_v1()
            .expect("encode edited root");
        let reloaded_stored = BTreeMap::from([(ws_id, vec![reloaded_root])]);
        let mut reloaded = DesktopDocStore::seed_showcase("2026-12-05");
        let _reloaded_session = reloaded
            .open_local_session(Some(&reloaded_stored), T1, |frames| Ok(frames[0].clone()))
            .expect("cold reload workspace");
        let reloaded_meta = &reloaded.get_doc(doc_id).expect("reloaded doc").meta;
        assert_eq!(reloaded_meta.updated_date_ms, Some(T1));
        assert_eq!(reloaded_meta.updated_at_ms, T1);
        for (method, value, expected) in after_cases {
            let record = filter(method, value);
            assert_eq!(
                reloaded
                    .filtered_doc_ids(&record)
                    .iter()
                    .any(|id| id == doc_id),
                expected,
                "cold reload filtered_doc_ids for {method}({value:?})"
            );
        }
    }
}
