//! `WorkspacePropertiesTable` below the title (`components/properties/table.tsx`). The sizes are
//! those of `table.css.ts`, `property.css.ts`, and `tag.css.ts`.

use std::{
    hash::{DefaultHasher, Hash, Hasher},
    rc::Rc,
    sync::LazyLock,
};

use affine_store::directory::DocMode;
use ui::Context;
use ui_i18n::Locale;
use ui_tokens::{ThemeMode, icons};

use super::{
    HeaderTarget, KeyedPageSlot, PropertiesTableEntry, PropertiesTableState, PropertyReorderList,
    property_rows::{
        PropertyRow, TagChipSnapshot, build_property_rows, doc_meta_hash, resolve_custom_rows,
        snapshot_tags,
    },
};
use crate::{
    doc_store::{CustomRows, DesktopDocStore},
    views_extra::{LocalZone, PageHeaderBacklinks},
    workbench::DesktopShellView,
};

mod table;

pub(super) use table::Table;

pub(super) const ROW_HEIGHT: f32 = 30.0;
pub(super) const ROW_GAP: f32 = 8.0;
pub(super) const NAME_WIDTH: f32 = 160.0;
pub(super) const CELL_PADDING: f32 = 4.0;
/// Space of the 0.5 px web line, on the pixel grid.
pub(super) const DIVIDER_HEIGHT: f32 = 1.0;
/// `Info` label row, gap, divider, and gap.
const HEADER_HEIGHT: f32 = ROW_HEIGHT + ROW_GAP + DIVIDER_HEIGHT + ROW_GAP;
pub(super) const BOTTOM_PADDING: f32 = 18.0;

/// `ToggleDownIcon` with the 90 degree turn that the web table gives a closed section.
pub(super) static TOGGLE_CLOSED: LazyLock<String> = LazyLock::new(|| {
    icons::TOGGLE_DOWN
        .svg
        .replacen("<path ", "<path transform=\"rotate(90 12 12)\" ", 1)
});

/// Pre-snapshotted render inputs for `WorkspacePropertiesTable`.
pub(super) struct TableSnapshot {
    pub(super) workspace: String,
    pub(super) theme: ThemeMode,
    pub(super) locale: Locale,
    pub(super) default_mode: Option<DocMode>,
    pub(super) effective_full_width: bool,
    pub(super) tags: Rc<[TagChipSnapshot]>,
    pub(super) backlinks: Option<PageHeaderBacklinks>,
    pub(super) reorder: Option<PropertyReorderList>,
}

/// Cached expanded/collapsed property rows, measured height, and content key for one open table.
pub(in crate::workbench) struct CachedPropertyRows {
    pane_idx: usize,
    meta_rev: u64,
    rows_builds: u64,
    today_date: String,
    display_language: String,
    theme: ThemeMode,
    readonly: bool,
    collapsed: bool,
    show_hidden: bool,
    effective_full_width: bool,
    doc_meta_hash: u64,
    rows: Rc<[PropertyRow]>,
    tags: Rc<[TagChipSnapshot]>,
    height: f32,
    content_key: u64,
    pub(super) builds: u64,
}

impl CachedPropertyRows {
    #[allow(clippy::too_many_arguments)]
    fn matches(
        &self,
        pane_idx: usize,
        meta_rev: u64,
        rows_builds: u64,
        today_date: &str,
        display_language: &str,
        theme: ThemeMode,
        readonly: bool,
        collapsed: bool,
        show_hidden: bool,
        effective_full_width: bool,
        doc_meta_hash: u64,
    ) -> bool {
        self.pane_idx == pane_idx
            && self.meta_rev == meta_rev
            && self.rows_builds == rows_builds
            && self.today_date == today_date
            && self.display_language == display_language
            && self.theme == theme
            && self.readonly == readonly
            && self.collapsed == collapsed
            && self.show_hidden == show_hidden
            && self.effective_full_width == effective_full_width
            && self.doc_meta_hash == doc_meta_hash
    }
}

/// Height of a table whose values all fit on one line.
fn expected_height(state: Option<PropertiesTableState>, rows: &[PropertyRow]) -> f32 {
    let Some(state) = state else {
        return HEADER_HEIGHT + BOTTOM_PADDING;
    };
    let mut section = ROW_HEIGHT;
    if !state.section_collapsed {
        let hidden = rows.iter().filter(|row| row.hidden).count();
        let show_all = state.show_hidden || hidden == 0;
        let shown = if show_all {
            rows.len()
        } else {
            rows.len() - hidden
        };
        section += (shown + usize::from(hidden > 0)) as f32 * (ROW_HEIGHT + ROW_GAP);
        if show_all {
            section += 2.0 + ROW_HEIGHT + ROW_GAP;
        }
    }
    HEADER_HEIGHT + section + 2.0 * ROW_GAP + DIVIDER_HEIGHT + BOTTOM_PADDING
}

pub(super) fn slot(
    target: &HeaderTarget,
    shell: &mut DesktopShellView,
    direction: ui::Direction,
    cx: &Context<DesktopShellView>,
) -> (KeyedPageSlot, bool) {
    let state = shell.properties_table(target.pane_id, target.tab_id, &target.doc_id);
    let theme = shell.state.theme;
    let locale = shell.state.locale();
    let rtl = direction.is_rtl();
    let Some(state) = state else {
        let height = expected_height(None, &[]);
        let content = ui::hash(&(closed_content_key(target, theme, locale), rtl));
        let slot = target.slot_with_direction(height, content, cx, move |target, shell, dir| {
            let snapshot = TableSnapshot {
                workspace: String::new(),
                theme,
                locale,
                default_mode: None,
                effective_full_width: false,
                tags: Rc::from([]),
                backlinks: None,
                reorder: None,
            };
            Table::new(target, &snapshot, shell, dir).render(None, &[])
        });
        return (slot, true);
    };

    let (definitions, rows_builds, settled) = if !state.section_collapsed {
        let custom_cache =
            if let Some(cache) = shell.page_header_property_rows.get_mut(&target.doc_id) {
                cache
            } else {
                shell
                    .page_header_property_rows
                    .entry(target.doc_id.clone())
                    .or_default()
            };
        resolve_custom_rows(&shell.state.store, custom_cache, &target.doc_id)
    } else {
        (Rc::from([]), 0, true)
    };

    let default_mode = shell
        .state
        .store
        .get_doc(&target.doc_id)
        .map(|entry| entry.meta.default_mode);
    let effective_full_width = shell.state.store.effective_page_full_width(&target.doc_id);
    let ws_id = shell.state.store.active_workspace().id.as_str();
    let entry = if let Some((_, entry)) =
        shell
            .page_header_expanded
            .iter_mut()
            .find(|((ws, p, t, d), _)| {
                *p == target.pane_id && *t == target.tab_id && ws == ws_id && d == &target.doc_id
            }) {
        entry
    } else {
        let key = (
            ws_id.to_owned(),
            target.pane_id,
            target.tab_id,
            target.doc_id.clone(),
        );
        shell.page_header_expanded.entry(key).or_default()
    };
    let store = &shell.state.store;
    let (backlinks, db_settled) =
        store.database_backlink_rows(&target.doc_id, &mut entry.database_backlinks.borrow_mut());
    let mut backlink_key = DefaultHasher::new();
    for row in backlinks.iter() {
        let revision = store.docs.get(&row.doc_id).map(|source| source.revision);
        (&row.key, &row.database_name, &row.doc_title, revision).hash(&mut backlink_key);
    }
    let backlink_key = backlink_key.finish();
    let doc_meta_hash = ui::hash(&(doc_meta_hash(store, &target.doc_id), backlink_key));
    let settled = settled && db_settled;
    let (rows, tags, height, content) = resolve_table_rows(
        entry,
        store,
        &shell.local_zone,
        &definitions,
        rows_builds,
        settled,
        &shell.state.today_date,
        &shell.state.display_language,
        theme,
        locale,
        default_mode,
        effective_full_width,
        target,
        state,
        doc_meta_hash,
        backlink_key,
    );

    let reorder = (!target.readonly).then(|| {
        entry
            .reorder
            .get_or_insert_with(|| PropertyReorderList::new(cx))
            .clone()
    });
    let snapshot = TableSnapshot {
        workspace: store.active_workspace().id.clone(),
        theme,
        locale,
        default_mode,
        effective_full_width,
        tags,
        backlinks: (!backlinks.is_empty()).then(|| PageHeaderBacklinks {
            rows: backlinks,
            cache: entry.database_backlinks.clone(),
        }),
        reorder,
    };
    let content = ui::hash(&(content, rtl));
    let slot = target.slot_with_direction(height, content, cx, move |target, shell, dir| {
        Table::new(target, &snapshot, shell, dir).render(Some(state), &rows)
    });
    (slot, settled)
}

#[allow(clippy::too_many_arguments)]
fn resolve_table_rows(
    entry: &mut PropertiesTableEntry,
    store: &DesktopDocStore,
    local_zone: &LocalZone,
    definitions: &CustomRows,
    rows_builds: u64,
    settled: bool,
    today_date: &str,
    display_language: &str,
    theme: ThemeMode,
    locale: Locale,
    default_mode: Option<DocMode>,
    effective_full_width: bool,
    target: &HeaderTarget,
    state: PropertiesTableState,
    doc_meta_hash: u64,
    backlink_key: u64,
) -> (Rc<[PropertyRow]>, Rc<[TagChipSnapshot]>, f32, u64) {
    let meta_rev = store.derived.meta_rev;
    if settled
        && let Some(cached) = entry.cached.as_ref()
        && cached.matches(
            target.pane_idx,
            meta_rev,
            rows_builds,
            today_date,
            display_language,
            theme,
            target.readonly,
            state.section_collapsed,
            state.show_hidden,
            effective_full_width,
            doc_meta_hash,
        )
    {
        return (
            Rc::clone(&cached.rows),
            Rc::clone(&cached.tags),
            cached.height,
            cached.content_key,
        );
    }

    let rows = if state.section_collapsed {
        Rc::from([])
    } else {
        build_property_rows(
            store,
            definitions,
            &target.doc_id,
            today_date,
            locale,
            &|ms| local_zone.offset_minutes(ms),
        )
    };
    let tags = if state.section_collapsed {
        Rc::from([])
    } else {
        snapshot_tags(store, &target.doc_id, theme)
    };
    let height = expected_height(Some(state), &rows);
    let content = content_key(
        target,
        state,
        theme,
        locale,
        default_mode,
        effective_full_width,
        &rows,
        &tags,
        backlink_key,
    );
    if settled {
        if let Some(cached) = entry.cached.as_mut() {
            cached.pane_idx = target.pane_idx;
            cached.meta_rev = meta_rev;
            cached.rows_builds = rows_builds;
            cached.today_date.clear();
            cached.today_date.push_str(today_date);
            cached.display_language.clear();
            cached.display_language.push_str(display_language);
            cached.theme = theme;
            cached.readonly = target.readonly;
            cached.collapsed = state.section_collapsed;
            cached.show_hidden = state.show_hidden;
            cached.effective_full_width = effective_full_width;
            cached.doc_meta_hash = doc_meta_hash;
            cached.rows = Rc::clone(&rows);
            cached.tags = Rc::clone(&tags);
            cached.height = height;
            cached.content_key = content;
            cached.builds += 1;
        } else {
            entry.cached = Some(CachedPropertyRows {
                pane_idx: target.pane_idx,
                meta_rev,
                rows_builds,
                today_date: today_date.to_owned(),
                display_language: display_language.to_owned(),
                theme,
                readonly: target.readonly,
                collapsed: state.section_collapsed,
                show_hidden: state.show_hidden,
                effective_full_width,
                doc_meta_hash,
                rows: Rc::clone(&rows),
                tags: Rc::clone(&tags),
                height,
                content_key: content,
                builds: 1,
            });
        }
    }
    (rows, tags, height, content)
}

fn closed_content_key(target: &HeaderTarget, theme: ThemeMode, locale: Locale) -> u64 {
    let mut hasher = DefaultHasher::new();
    (
        target.pane_idx,
        target.pane_id,
        target.tab_id,
        target.doc_id.as_str(),
        target.readonly,
        theme == ThemeMode::Dark,
        locale,
    )
        .hash(&mut hasher);
    hasher.finish()
}

/// What the rows show, as far as it can wrap: values, tag names, theme, and the edit controls.
#[allow(clippy::too_many_arguments)]
fn content_key(
    target: &HeaderTarget,
    state: PropertiesTableState,
    theme: ThemeMode,
    locale: Locale,
    default_mode: Option<DocMode>,
    effective_full_width: bool,
    rows: &[PropertyRow],
    tags: &[TagChipSnapshot],
    backlink_key: u64,
) -> u64 {
    let mut hasher = DefaultHasher::new();
    (
        target.pane_idx,
        target.pane_id,
        target.tab_id,
        target.doc_id.as_str(),
        target.readonly,
        state.section_collapsed,
        state.show_hidden,
        theme == ThemeMode::Dark,
        locale,
        default_mode.map(DocMode::as_str),
        effective_full_width,
    )
        .hash(&mut hasher);
    for row in rows {
        (&row.id, &row.label, &row.value, row.hidden).hash(&mut hasher);
    }
    tags.hash(&mut hasher);
    backlink_key.hash(&mut hasher);
    hasher.finish()
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use ui::{
        AppContext as _, Application, Bounds, ElementId, HeadlessPlatform, SharedString,
        WindowBounds, WindowOptions, point, px, size,
    };
    use ui_tokens::ThemeMode;

    use super::*;
    use crate::{DesktopAppState, palette_for};

    #[test]
    fn header_target_element_ids_stay_unique_across_panes_and_parts() {
        let make = |pane_idx| HeaderTarget {
            pane_idx,
            pane_id: pane_idx as u64 + 1,
            tab_id: 1,
            doc_id: "doc-arch".into(),
            readonly: false,
            palette: palette_for(ThemeMode::Light),
        };
        let mut seen = BTreeSet::new();
        for pane_idx in [0, 1] {
            let t = make(pane_idx);
            let static_ids = [
                "page_header.icon",
                "page_header.add_icon",
                "page_header.properties",
                "properties_toggle",
                "properties.section",
                "properties.more",
                "properties.add",
                "properties.config",
                "prop.doc_mode.page",
                "prop.doc_mode.edgeless",
                "prop.width.standard",
                "prop.width.full",
                "add_tag",
            ];
            for part in static_ids {
                let id = t.element_id(part);
                assert_ne!(id, ElementId::Name(SharedString::new_static("")));
                assert!(
                    seen.insert(id.to_string()),
                    "duplicate element id for {part} pane {pane_idx}"
                );
            }
            for prop in ["tags", "journal", "template", "custom-1"] {
                let id = t.keyed_element_id("page_header.prop_value", prop);
                assert!(
                    seen.insert(id.to_string()),
                    "duplicate prop_value id {prop}"
                );
            }
            for tag in ["rust", "ui"] {
                let tag_id = t.keyed_element_id("page_header.tag", tag);
                let rm_id = t.keyed_element_id("page_header.tag_remove", tag);
                assert!(seen.insert(tag_id.to_string()), "duplicate tag id {tag}");
                assert!(
                    seen.insert(rm_id.to_string()),
                    "duplicate tag_remove id {tag}"
                );
            }
        }
    }

    #[test]
    fn expanded_property_rows_cache_hits_on_steady_frames_and_invalidates_on_any_input_change() {
        let state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-07");
        let doc_id = state
            .split
            .active()
            .active_route()
            .doc_id()
            .expect("active doc")
            .to_owned();
        let platform = HeadlessPlatform::new(1280, 800, 1.0);
        let handle_cell = std::rc::Rc::new(std::cell::RefCell::new(None));
        let handle_out = handle_cell.clone();
        let state_cell = std::cell::RefCell::new(Some(state));
        let app = Application::with_platform(platform.clone()).run_embedded(move |cx| {
            crate::register_desktop_fonts(cx).expect("fonts");
            let initial = state_cell.borrow_mut().take().expect("state");
            *handle_out.borrow_mut() = Some(
                cx.open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            point(px(0.0), px(0.0)),
                            size(px(1280.0), px(800.0)),
                        ))),
                        ..WindowOptions::default()
                    },
                    |_, cx| cx.new(|cx| DesktopShellView::new(initial, cx)),
                )
                .expect("window"),
            );
        });
        let handle = handle_cell.borrow_mut().take().expect("handle");
        let window = platform.windows().into_iter().next().expect("window");

        app.update(|cx| {
            handle
                .update(cx, |shell, _, _| {
                    let pane = shell.state.split.active();
                    let (pane_id, tab_id) = (pane.id, pane.active_tab().id);
                    shell.set_properties_table(
                        pane_id,
                        tab_id,
                        &doc_id,
                        Some(PropertiesTableState::default()),
                    );
                })
                .expect("open table");
        });
        platform.run_until_parked();
        window.request_frame();

        let counts = || {
            app.update(|cx| {
                handle
                    .update(cx, |shell, _, _| {
                        let ws = shell.state.store.active_workspace().id.clone();
                        let pane = shell.state.split.active();
                        let key = (ws, pane.id, pane.active_tab().id, doc_id.clone());
                        let table_builds = shell
                            .page_header_expanded
                            .get(&key)
                            .and_then(|e| e.cached.as_ref())
                            .map_or(0, |c| c.builds);
                        let custom_builds = shell
                            .page_header_property_rows
                            .get(&doc_id)
                            .map_or(0, |c| c.builds);
                        (table_builds, custom_builds)
                    })
                    .expect("read counts")
            })
        };

        let (b0, c0) = counts();
        assert_eq!((b0, c0), (1, 1), "initial expanded render builds once");

        // Steady-state frames must hit both caches with zero rebuilds.
        for _ in 0..5 {
            window.request_frame();
        }
        assert_eq!(
            counts(),
            (1, 1),
            "steady-state frames must reuse cached rows"
        );

        // 1. Invalidate on today_date change.
        app.update(|cx| {
            handle
                .update(cx, |shell, _, cx| {
                    shell.state.today_date = "2026-12-08".into();
                    cx.notify();
                })
                .expect("today");
        });
        platform.run_until_parked();
        window.request_frame();
        assert_eq!(counts(), (2, 1), "today_date change invalidates row cache");

        // 2. Invalidate on display_language change.
        app.update(|cx| {
            handle
                .update(cx, |shell, _, cx| {
                    shell.state.display_language = "zh-Hans".into();
                    cx.notify();
                })
                .expect("lang");
        });
        platform.run_until_parked();
        window.request_frame();
        assert_eq!(
            counts(),
            (3, 1),
            "display_language change invalidates row cache"
        );

        // 3. Invalidate on readonly change.
        app.update(|cx| {
            handle
                .update(cx, |shell, _, cx| {
                    let pane = shell.state.split.active();
                    let (pane_id, tab_id) = (pane.id, pane.active_tab().id);
                    assert!(shell.toggle_pane_lock(pane_id, tab_id, &doc_id));
                    cx.notify();
                })
                .expect("readonly");
        });
        platform.run_until_parked();
        window.request_frame();
        assert_eq!(counts(), (4, 1), "readonly change invalidates cache");

        // 4. Invalidate on show_hidden change.
        app.update(|cx| {
            handle
                .update(cx, |shell, _, cx| {
                    let pane = shell.state.split.active();
                    let (pane_id, tab_id) = (pane.id, pane.active_tab().id);
                    shell.set_properties_table(
                        pane_id,
                        tab_id,
                        &doc_id,
                        Some(PropertiesTableState {
                            section_collapsed: false,
                            show_hidden: true,
                        }),
                    );
                    cx.notify();
                })
                .expect("show_hidden");
        });
        platform.run_until_parked();
        window.request_frame();
        assert_eq!(counts(), (5, 1), "show_hidden change invalidates cache");

        // 5. Invalidate on is_template change (both rendered table and direct doc_meta_hash).
        let hash_before_template = app.update(|cx| {
            handle
                .update(cx, |shell, _, _| doc_meta_hash(&shell.state.store, &doc_id))
                .expect("hash before template")
        });
        app.update(|cx| {
            handle
                .update(cx, |shell, _, cx| {
                    assert!(shell.state.store.set_doc_is_template(&doc_id, true));
                    cx.notify();
                })
                .expect("meta");
        });
        let hash_after_template = app.update(|cx| {
            handle
                .update(cx, |shell, _, _| doc_meta_hash(&shell.state.store, &doc_id))
                .expect("hash after template")
        });
        assert_ne!(
            hash_before_template, hash_after_template,
            "doc_meta_hash must reflect is_template changes"
        );
        platform.run_until_parked();
        window.request_frame();
        assert_eq!(
            counts(),
            (6, 2),
            "is_template change invalidates both caches"
        );

        // 6. Invalidate on section_collapsed change.
        app.update(|cx| {
            handle
                .update(cx, |shell, _, cx| {
                    let pane = shell.state.split.active();
                    let (pane_id, tab_id) = (pane.id, pane.active_tab().id);
                    shell.set_properties_table(
                        pane_id,
                        tab_id,
                        &doc_id,
                        Some(PropertiesTableState {
                            section_collapsed: true,
                            show_hidden: true,
                        }),
                    );
                    cx.notify();
                })
                .expect("collapsed");
        });
        platform.run_until_parked();
        window.request_frame();
        assert_eq!(counts(), (7, 2), "collapsed change invalidates row cache");

        // 7. Unsettled frames must rebuild fresh rows instead of returning stale cache,
        // and must not overwrite the clean cached entry.
        app.update(|cx| {
            handle
                .update(cx, |shell, _, _| {
                    let ws = shell.state.store.active_workspace().id.clone();
                    let pane = shell.state.split.active();
                    let target = HeaderTarget {
                        pane_idx: 0,
                        pane_id: pane.id,
                        tab_id: pane.active_tab().id,
                        doc_id: doc_id.clone(),
                        readonly: false,
                        palette: palette_for(ThemeMode::Light),
                    };
                    let key = (ws, target.pane_id, target.tab_id, doc_id.clone());
                    let defs = Rc::from([]);
                    let mut entry = shell
                        .page_header_expanded
                        .remove(&key)
                        .expect("cached entry");
                    let prev_builds = entry.cached.as_ref().expect("cached").builds;
                    let unsettled_hash = doc_meta_hash(&shell.state.store, &doc_id);
                    let (rows, _, height, _) = resolve_table_rows(
                        &mut entry,
                        &shell.state.store,
                        &shell.local_zone,
                        &defs,
                        2,
                        false,
                        "2026-12-08",
                        "en",
                        ThemeMode::Light,
                        Locale::En,
                        Some(DocMode::Page),
                        false,
                        &target,
                        PropertiesTableState {
                            section_collapsed: false,
                            show_hidden: true,
                        },
                        unsettled_hash,
                        0,
                    );
                    assert!(
                        !rows.is_empty(),
                        "unsettled expand must rebuild instead of returning collapsed cache"
                    );
                    assert_eq!(
                        rows.iter()
                            .find(|r| r.id.as_ref() == "tags")
                            .map(|r| r.label.as_ref()),
                        Some("Tags"),
                        "unsettled frame must use latest locale instead of cached zh-Hans"
                    );
                    assert!(
                        height > HEADER_HEIGHT + ROW_HEIGHT,
                        "unsettled frame must measure expanded height"
                    );
                    let cached_after = entry.cached.as_ref().expect("clean cache kept");
                    assert!(
                        cached_after.collapsed,
                        "unsettled rebuild must not overwrite settled collapsed cache"
                    );
                    assert_eq!(cached_after.builds, prev_builds);
                    shell.page_header_expanded.insert(key, entry);
                })
                .expect("unsettled check");
        });
    }

    #[test]
    fn doc_properties_meta_hash_borrows_one_row_and_matches_per_field_reads() {
        use affine_store::workspace_db::WorkspaceDbTableName;
        use serde_json::json;

        const DOC: &str = "doc-meta";
        let table = WorkspaceDbTableName::DocProperties;
        let finish = |hash: &dyn Fn(&mut DefaultHasher)| {
            let mut hasher = DefaultHasher::new();
            hash(&mut hasher);
            hasher.finish()
        };
        let merged = |store: &DesktopDocStore, doc: &str| {
            finish(&|hasher| store.hash_doc_properties_meta(doc, hasher))
        };
        let per_field = |store: &DesktopDocStore, doc: &str| {
            finish(&|hasher| {
                store.doc_is_template(doc).hash(hasher);
                store.doc_created_by(doc).hash(hasher);
                store.doc_updated_by(doc).hash(hasher);
                store.doc_edgeless_color_theme(doc).hash(hasher);
            })
        };
        let empty =
            finish(&|hasher| (false, None::<&str>, None::<&str>, None::<&str>).hash(hasher));

        let mut store = DesktopDocStore::seed_showcase("2026-12-02");
        let db = store.directory.db_mut();
        for doc in [DOC, "doc-empty"] {
            db.upsert_db_row(table, &json!({ "id": doc })).unwrap();
        }
        db.upsert_db_row(
            table,
            &json!({"id": "doc-odd", "isTemplate": "true", "createdBy": 5, "updatedBy": 7, "edgelessColorTheme": null}),
        )
        .unwrap();
        for doc in ["doc-missing", "doc-empty", "doc-odd"] {
            assert_eq!(merged(&store, doc), empty, "{doc}");
            assert_eq!(per_field(&store, doc), empty, "{doc}");
        }

        let mut previous = merged(&store, DOC);
        assert_eq!(previous, per_field(&store, DOC));
        for (field, value) in [
            ("isTemplate", json!(true)),
            ("createdBy", json!("u-alice")),
            ("updatedBy", json!("u-bob")),
            ("edgelessColorTheme", json!("dark")),
            ("createdBy", json!("u-bob")),
            ("updatedBy", json!("u-alice")),
            ("edgelessColorTheme", json!("light")),
            ("isTemplate", json!(false)),
        ] {
            store
                .directory
                .db_mut()
                .patch_db_row_fields(table, DOC, &[(field, Some(value.clone()))])
                .unwrap();
            let hash = merged(&store, DOC);
            assert_eq!(hash, per_field(&store, DOC), "{field} = {value}");
            assert_ne!(hash, previous, "{field} = {value} must change the hash");
            previous = hash;
        }

        let row = json!({"isTemplate": true, "createdBy": "u-alice", "updatedBy": "u-bob", "edgelessColorTheme": "dark"});
        let (is_template, created_by, updated_by, theme) =
            DesktopDocStore::doc_properties_meta(Some(&row));
        assert!(is_template);
        for (read, field) in [
            (created_by, "createdBy"),
            (updated_by, "updatedBy"),
            (theme, "edgelessColorTheme"),
        ] {
            let stored = row[field].as_str().unwrap();
            assert!(
                std::ptr::eq(read.unwrap(), stored),
                "{field} must borrow the row"
            );
        }
        assert_eq!(
            DesktopDocStore::doc_properties_meta(None),
            (false, None, None, None)
        );
    }

    #[test]
    fn page_header_tags_filter_undefined_ids_and_follow_definition_order() {
        const DOC: &str = "doc-sync";
        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-10");
        state.store.docs.get_mut(DOC).unwrap().meta.tags = vec![
            "architecture".into(),
            "ZMUt3P1UEZ".into(),
            "rust".into(),
            "rust".into(),
        ];
        state.store.touch_meta();
        let chips = snapshot_tags(&state.store, DOC, ThemeMode::Light);
        let pairs: Vec<(&str, &str)> = chips
            .iter()
            .map(|c| (c.id.as_ref(), c.label.as_ref()))
            .collect();
        assert_eq!(pairs, [("rust", "rust"), ("architecture", "architecture")]);
    }
}
