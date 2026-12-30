//! Rows of the workspace properties table in the order and visibility of
//! `modules/workspace-property` and `WorkspacePropertyTypes` in JS `0.27.5`.

use std::{
    hash::{DefaultHasher, Hash, Hasher},
    rc::Rc,
};

use affine_client::WorkspaceSession;
use affine_i18n::Key;
use affine_store::directory::DocId;
use blocksuite_editor::block_flow::civil_from_days;
use ui::SharedString;
use ui_i18n::Locale;
use ui_tokens::{ThemeMode, icons::IconDef};

use crate::{
    doc_store::{CustomPropertyRowsCache, CustomRows, DesktopDocStore, SYSTEM_PROPERTIES},
    state::parse_day,
    theme_tokens_for,
    views_extra::normalize_timestamp,
    workbench::DesktopShellView,
};

use super::property_cells::LastEditor;

const DAY_MS: i64 = 86_400_000;

#[derive(Clone, Debug, Hash, PartialEq)]
pub(super) enum RowValue {
    Tags,
    DocMode,
    Journal(Option<SharedString>, bool),
    Template(bool),
    Text(SharedString),
    PageWidth,
    EdgelessTheme(SharedString),
    Author(Option<SharedString>),
    LastEditor(LastEditor),
    Checkbox(bool),
    /// A custom text, number, or date value, which the row edits in place.
    Custom(CustomKind, SharedString),
}

/// The type of a custom property that the table edits as text.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(super) enum CustomKind {
    Text,
    Number,
    Date,
}

/// Pre-snapshotted tag chip for pure-value `PageSlot` rendering.
#[derive(Clone, Hash)]
pub(super) struct TagChipSnapshot {
    pub(super) id: SharedString,
    pub(super) label: SharedString,
    pub(super) color_rgb: u32,
}

pub(super) fn snapshot_tags(
    store: &DesktopDocStore,
    doc_id: &str,
    theme: ThemeMode,
) -> Rc<[TagChipSnapshot]> {
    let Some(entry) = store.get_doc(doc_id) else {
        return Rc::from([]);
    };
    let views = store.views();
    let tokens = theme_tokens_for(theme);
    views
        .defined_doc_tags(&entry.meta.tags)
        .into_iter()
        .map(|tag| TagChipSnapshot {
            id: SharedString::from(tag.definition.id.clone()),
            label: SharedString::from(tag.definition.name.clone()),
            color_rgb: tag.color(tokens),
        })
        .collect::<Vec<_>>()
        .into()
}

pub(super) fn doc_meta_hash(store: &DesktopDocStore, doc_id: &str) -> u64 {
    let Some(entry) = store.get_doc(doc_id) else {
        return 0;
    };
    let create_date_ms = DocId::new(doc_id)
        .ok()
        .and_then(|id| store.directory.get_doc(&id).ok().flatten())
        .map(|doc| doc.create_date_ms);
    let mut hasher = DefaultHasher::new();
    entry.meta.tags.hash(&mut hasher);
    entry.meta.journal_date.hash(&mut hasher);
    entry.meta.default_mode.as_str().hash(&mut hasher);
    entry.meta.page_width.map(|w| w.as_wire()).hash(&mut hasher);
    entry.meta.updated_at_ms.hash(&mut hasher);
    entry.meta.updated_date_ms.hash(&mut hasher);
    create_date_ms.hash(&mut hasher);
    store.hash_doc_properties_meta(doc_id, &mut hasher);
    hasher.finish()
}

pub(super) struct PropertyRow {
    pub(super) id: SharedString,
    pub(super) label: SharedString,
    pub(super) icon: IconDef,
    pub(super) value: RowValue,
    pub(super) hidden: bool,
}

impl PropertyRow {
    pub(super) fn is_visible(&self, show_hidden: bool) -> bool {
        show_hidden || !self.hidden
    }
}

/// Resolve custom property definitions for `doc_id`, returning `(definitions, builds, settled)`.
pub(super) fn resolve_custom_rows(
    store: &DesktopDocStore,
    cache: &mut CustomPropertyRowsCache,
    doc_id: &str,
) -> (CustomRows, u64, bool) {
    let (definitions, settled) = cache.resolve(store, doc_id);
    (definitions, cache.builds, settled)
}

/// Build the ordered property rows for `doc_id` using localized labels for `locale`.
/// `today` is the local calendar day. `offset_minutes` gives the minutes that the local time
/// zone runs ahead of UTC at a time.
pub(super) fn build_property_rows(
    store: &DesktopDocStore,
    definitions: &CustomRows,
    doc_id: &str,
    today: &str,
    locale: Locale,
    offset_minutes: &dyn Fn(i64) -> i32,
) -> Rc<[PropertyRow]> {
    let Some(entry) = store.get_doc(doc_id) else {
        return Rc::from([]);
    };
    let meta = &entry.meta;
    let created = DocId::new(doc_id)
        .ok()
        .and_then(|id| store.directory.get_doc(&id).ok().flatten())
        .and_then(|entry| normalize_timestamp(entry.create_date_ms));
    let date = |ms: Option<i64>| {
        RowValue::Text(ms.map_or_else(
            || SharedString::new_static(""),
            |ms| relative_date(ms, today, Key::DocPageHeaderToday.t(locale), offset_minutes),
        ))
    };
    let stored = definitions
        .iter()
        .filter(|(row, _)| row.is_deleted != Some(true))
        .map(|(row, value)| {
            (
                row.id.as_str(),
                row.property_type.as_str(),
                row.name.as_deref(),
                row.index.as_deref().unwrap_or_default(),
                row.show.as_deref(),
                value.as_str(),
            )
        });
    let defaults = SYSTEM_PROPERTIES
        .into_iter()
        .filter(|(id, _, _)| definitions.iter().all(|(row, _)| row.id != *id))
        .map(|(id, index, show)| (id, id, None, index, Some(show), ""));
    let last_editor = std::cell::OnceCell::new();
    let mut rows: Vec<_> = stored
        .chain(defaults)
        .filter_map(|(id, kind, name, index, show, value)| {
            let fallback = match kind {
                "tags" => Key::DocPageHeaderTags.t(locale),
                "docPrimaryMode" => Key::DocPageHeaderDocMode.t(locale),
                "journal" => Key::DocPageHeaderJournal.t(locale),
                "template" => Key::DocPageHeaderTemplate.t(locale),
                "createdAt" => Key::DocPageHeaderCreated.t(locale),
                "updatedAt" => Key::DocPageHeaderUpdated.t(locale),
                "pageWidth" => Key::DocPageHeaderPageWidth.t(locale),
                "text" => Key::DocPageHeaderPropText.t(locale),
                "number" => Key::DocPageHeaderPropNumber.t(locale),
                "checkbox" => Key::DocPageHeaderPropCheckbox.t(locale),
                "date" => Key::DocPageHeaderPropDate.t(locale),
                _ => DesktopShellView::workspace_property_name(locale, kind)?,
            };
            let value = match kind {
                "tags" => RowValue::Tags,
                "docPrimaryMode" => RowValue::DocMode,
                "journal" => RowValue::Journal(
                    meta.journal_date.clone().map(SharedString::from),
                    meta.journal_date
                        .as_deref()
                        .is_some_and(|date| super::journal::has_conflict(store, date)),
                ),
                "template" => RowValue::Template(store.doc_is_template(doc_id)),
                "createdAt" => date(created),
                "updatedAt" => date(meta.updated_date_ms.and_then(normalize_timestamp)),
                "createdBy" => RowValue::Author(
                    store
                        .doc_author_label(doc_id, locale)
                        .map(|name| SharedString::from(name.to_owned())),
                ),
                "updatedBy" => RowValue::LastEditor(
                    last_editor
                        .get_or_init(|| LastEditor::read(store, doc_id))
                        .clone(),
                ),
                "edgelessTheme" => RowValue::EdgelessTheme(
                    store
                        .doc_edgeless_color_theme(doc_id)
                        .unwrap_or_else(|| "system".into())
                        .into(),
                ),
                "pageWidth" => RowValue::PageWidth,
                "checkbox" => RowValue::Checkbox(value == "true"),
                "text" => RowValue::Custom(CustomKind::Text, value.to_owned().into()),
                "number" => RowValue::Custom(CustomKind::Number, value.to_owned().into()),
                "date" => RowValue::Custom(CustomKind::Date, value.to_owned().into()),
                _ => return None,
            };
            let empty = match &value {
                RowValue::Tags => store.views().defined_doc_tags(&meta.tags).is_empty(),
                RowValue::Text(text) | RowValue::Custom(_, text) => text.is_empty(),
                RowValue::Journal(date, _) => date.is_none(),
                RowValue::Author(author) => author.is_none(),
                RowValue::PageWidth => meta.page_width.is_none(),
                _ => false,
            };
            Some((
                index,
                PropertyRow {
                    id: id.to_owned().into(),
                    label: name.filter(|name| !name.is_empty()).map_or_else(
                        || SharedString::new_static(fallback),
                        |name| name.to_owned().into(),
                    ),
                    icon: DesktopShellView::workspace_property_icon(kind),
                    value,
                    hidden: show == Some("always-hide") || show == Some("hide-when-empty") && empty,
                },
            ))
        })
        .collect();
    affine_client::sort_slice_by(&mut rows, |(a_index, a), (b_index, b)| {
        WorkspaceSession::workspace_property_order_key(Some(a_index), &a.id).cmp(
            &WorkspaceSession::workspace_property_order_key(Some(b_index), &b.id),
        )
    });
    rows.into_iter()
        .map(|(_, row)| row)
        .collect::<Vec<_>>()
        .into()
}

/// The created or updated date of a document as `CreateAtValue` and `UpdatedAtValue` show it in
/// every properties table: the page header, the `Info` tab, and the `Page information` dialog.
pub(crate) fn doc_date_label(shell: &super::DesktopShellView, ms: Option<i64>) -> SharedString {
    let locale = shell.state.locale();
    ms.map_or(
        SharedString::new_static(Key::DocPageHeaderEmpty.t(locale)),
        |ms| {
            relative_date(
                ms,
                &shell.state.today_date,
                Key::DocPageHeaderToday.t(locale),
                &|at| shell.local_zone.offset_minutes(at),
            )
        },
    )
}

/// `i18nTime` with `relative: { max: [1, 'day'], accuracy: 'day' }` and `absolute: { accuracy:
/// 'day' }`: localized `today` on the local calendar day of `today`, else `Nov 24, 2026`.
fn relative_date(
    ms: i64,
    today: &str,
    today_label: &'static str,
    offset_minutes: &dyn Fn(i64) -> i32,
) -> SharedString {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let day = (ms + i64::from(offset_minutes(ms)) * 60_000).div_euclid(DAY_MS);
    if parse_day(today) == Some(day) {
        return SharedString::new_static(today_label);
    }
    let (year, month, day) = civil_from_days(day);
    let month = MONTHS[(month.clamp(1, 12) - 1) as usize];
    SharedString::from(format!("{month} {day}, {year}"))
}

#[cfg(test)]
mod tests {
    use ui_tokens::ThemeMode;

    use super::*;
    use crate::DesktopAppState;

    const DOC: &str = "doc-arch";

    fn property_rows(
        store: &DesktopDocStore,
        cache: &mut CustomPropertyRowsCache,
        doc_id: &str,
        today: &str,
        offset_minutes: &dyn Fn(i64) -> i32,
    ) -> (Rc<[PropertyRow]>, bool) {
        let (definitions, _, settled) = resolve_custom_rows(store, cache, doc_id);
        let rows = build_property_rows(
            store,
            &definitions,
            doc_id,
            today,
            Locale::En,
            offset_minutes,
        );
        (rows, settled)
    }

    fn rows(store: &DesktopDocStore) -> Vec<(String, bool)> {
        let mut cache = CustomPropertyRowsCache::default();
        property_rows(store, &mut cache, DOC, "2026-12-07", &|_| 0)
            .0
            .iter()
            .map(|row| (row.id.to_string(), row.hidden))
            .collect()
    }

    #[test]
    fn builtin_rows_follow_the_web_order_and_visibility_and_custom_rows_follow_them() {
        let mut store = DesktopDocStore::seed_showcase("2026-12-07");
        let defaults = [
            ("tags", false),
            ("docPrimaryMode", true),
            ("journal", true),
            ("template", true),
            ("createdAt", false),
            ("updatedAt", false),
            ("createdBy", true),
            ("edgelessTheme", true),
            ("pageWidth", true),
        ]
        .map(|(id, hidden)| (id.to_owned(), hidden));
        let custom = store.workspace_custom_properties().len();
        let before = rows(&mut store);
        assert_eq!(before.len(), defaults.len() + custom);
        let builtin: Vec<_> = before
            .iter()
            .filter(|(id, _)| defaults.iter().any(|(known, _)| known == id))
            .cloned()
            .collect();
        assert_eq!(builtin, defaults);

        let id = store
            .create_custom_property(DOC, "Reviewed", "checkbox")
            .expect("create property");
        assert_eq!(rows(&mut store).last(), Some(&(id.clone(), false)));
        assert!(store.edit_custom_property(DOC, &id, None, Some("always-hide"), false));
        assert_eq!(rows(&mut store).last(), Some(&(id, true)));
    }

    #[test]
    fn an_empty_journal_follows_its_workspace_visibility() {
        let mut store = DesktopDocStore::seed_showcase("2026-12-07");
        for (mode, hidden) in [("always-show", false), ("hide-when-empty", true)] {
            assert!(store.edit_workspace_custom_property("journal", None, Some(mode), false));
            let (rows, _) = property_rows(
                &store,
                &mut CustomPropertyRowsCache::default(),
                DOC,
                "2026-12-07",
                &|_| 0,
            );
            let row = rows
                .iter()
                .find(|row| row.id.as_ref() == "journal")
                .expect("journal");
            assert_eq!(row.value, RowValue::Journal(None, false));
            assert_eq!(row.hidden, hidden);
        }
    }

    const TOKYO: i32 = 9 * 60;

    /// UTC milliseconds of the local `YYYY-MM-DDTHH:MM` in a zone `zone` minutes ahead of UTC.
    fn local_ms(local: &str, zone: i32) -> i64 {
        let (date, time) = local.split_once('T').expect("date and time");
        let (hour, minute) = time.split_once(':').expect("hour and minute");
        let minutes =
            hour.parse::<i64>().expect("hour") * 60 + minute.parse::<i64>().expect("minute");
        parse_day(date).expect("valid day") * DAY_MS + (minutes - i64::from(zone)) * 60_000
    }

    #[test]
    fn dates_split_on_the_local_day_and_only_today_is_relative() {
        const NEW_YORK: i32 = -5 * 60;
        // `dayjs` in the zone of the row, with now at 2026-12-07 12:00 local time.
        for (zone, local, expected) in [
            (TOKYO, "2026-12-07T00:30", "today"),
            (TOKYO, "2026-12-07T14:00", "today"),
            (TOKYO, "2026-12-06T12:00", "Dec 6, 2026"),
            (TOKYO, "2026-12-06T23:59", "Dec 6, 2026"),
            (TOKYO, "2026-12-08T12:00", "Dec 8, 2026"),
            (TOKYO, "2026-11-24T00:30", "Nov 24, 2026"),
            (NEW_YORK, "2026-12-07T23:30", "today"),
            (NEW_YORK, "2026-12-06T23:30", "Dec 6, 2026"),
            (0, "2026-12-07T00:00", "today"),
            (0, "2026-12-06T23:59", "Dec 6, 2026"),
        ] {
            assert_eq!(
                relative_date(local_ms(local, zone), "2026-12-07", "today", &|_| zone).as_ref(),
                expected,
                "{local} at {zone}"
            );
        }
        assert_eq!(
            relative_date(0, "invalid", "today", &|_| 0).as_ref(),
            "Jan 1, 1970"
        );
    }

    #[test]
    fn a_clock_past_local_midnight_moves_today_for_the_dates() {
        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-07");
        let tokyo: &dyn Fn(i64) -> i32 = &|_| TOKYO;
        assert!(!state.follow_local_date(local_ms("2026-12-07T23:50", TOKYO), tokyo));
        assert!(state.follow_local_date(local_ms("2026-12-08T00:10", TOKYO), tokyo));
        assert_eq!(state.today_date, "2026-12-08");
        for (local, expected) in [
            ("2026-12-08T00:05", "today"),
            ("2026-12-07T20:00", "Dec 7, 2026"),
        ] {
            let ms = local_ms(local, TOKYO);
            assert_eq!(
                relative_date(ms, &state.today_date, "today", tokyo).as_ref(),
                expected,
                "{local}"
            );
        }
    }

    #[cfg(not(target_family = "wasm"))]
    #[test]
    fn property_rows_does_not_block_when_writer_locks_the_session_directory() {
        use std::{
            sync::{Arc, Mutex, mpsc},
            thread,
        };

        use affine_client::WorkspaceSession;

        use crate::doc_store::SessionWriter;

        const NOW: i64 = 1_764_301_000;
        let (mut state, sessions) =
            DesktopAppState::open_local(&Default::default(), ThemeMode::Light, "2026-12-07", NOW)
                .expect("workspace");
        let store = &mut state.store;
        let workspace = store.active_workspace().id.clone();
        let (_, session) = sessions
            .into_iter()
            .find(|(id, _)| id == &workspace)
            .expect("active session");
        let directory = session.directory().shared_directory();
        store.bind_writer(SessionWriter::new(
            workspace,
            Arc::new(Mutex::new(session)),
            Default::default(),
            NOW,
        ));
        let id = store
            .create_custom_property(DOC, "Estimate", "number")
            .expect("property");
        assert!(store.set_custom_property_value(DOC, &id, "7"));

        let mut cache = CustomPropertyRowsCache::default();
        let (initial, settled) = property_rows(store, &mut cache, DOC, "2026-12-07", &|_| 0);
        assert!(settled);
        assert!(initial.iter().any(|row| row.id.as_ref() == id
            && row.value == RowValue::Custom(CustomKind::Number, "7".into())));

        let (locked_tx, locked_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let writer_id = id.clone();
        let writer = thread::spawn(move || {
            let mut guard = directory.lock().expect("directory");
            locked_tx.send(()).expect("locked");
            release_rx.recv().expect("release");
            WorkspaceSession::set_custom_property_value_in(guard.db_mut(), DOC, &writer_id, "42")
                .expect("update")
                .expect("changed");
        });

        locked_rx.recv().expect("writer locked");
        let (cached, settled) = property_rows(store, &mut cache, DOC, "2026-12-07", &|_| 0);
        release_tx.send(()).expect("release");
        writer.join().expect("writer join");

        assert!(!settled);
        assert!(cached.iter().any(|row| row.id.as_ref() == id
            && row.value == RowValue::Custom(CustomKind::Number, "7".into())));

        let (updated, settled) = property_rows(store, &mut cache, DOC, "2026-12-07", &|_| 0);
        assert!(settled);
        assert!(updated.iter().any(|row| row.id.as_ref() == id
            && row.value == RowValue::Custom(CustomKind::Number, "42".into())));
    }

    #[test]
    fn hide_when_empty_tags_property_treats_only_undefined_tag_ids_as_empty() {
        let mut store = DesktopDocStore::seed_showcase("2026-12-10");
        assert!(store.edit_workspace_custom_property("tags", None, Some("hide-when-empty"), false));
        store.docs.get_mut(DOC).expect("doc").meta.tags = vec!["ZMUt3P1UEZ".into()];
        store.touch_meta();
        let tags_row = rows(&store)
            .into_iter()
            .find(|(id, _)| id == "tags")
            .expect("tags row");
        assert!(
            tags_row.1,
            "dangling-only tags must hide when hide-when-empty"
        );

        store.docs.get_mut(DOC).expect("doc").meta.tags = vec!["ZMUt3P1UEZ".into(), "rust".into()];
        store.touch_meta();
        let tags_row = rows(&store)
            .into_iter()
            .find(|(id, _)| id == "tags")
            .expect("tags row");
        assert!(!tags_row.1, "defined tag must show tags row");
    }

    #[test]
    fn updated_at_property_row_is_empty_until_real_edit() {
        const T0: i64 = 1_796_300_000_000; // 2026-12-03
        const T1: i64 = 1_796_472_800_000; // 2026-12-05

        let mut store = DesktopDocStore::seed_showcase("2026-12-05");
        assert!(store.edit_workspace_custom_property(
            "updatedAt",
            None,
            Some("hide-when-empty"),
            false
        ));
        let meta = &mut store.docs.get_mut(DOC).expect("doc").meta;
        meta.updated_date_ms = None;
        meta.updated_at_ms = T0;
        store.touch_meta();

        let mut cache = CustomPropertyRowsCache::default();
        let (before, _) = property_rows(&store, &mut cache, DOC, "2026-12-05", &|_| 0);
        let updated_before = before
            .iter()
            .find(|row| row.id.as_ref() == "updatedAt")
            .expect("updatedAt row");
        assert!(updated_before.hidden);
        assert_eq!(updated_before.value, RowValue::Text("".into()));

        assert!(store.rename_doc(DOC, "Edited Title", T1));
        let (after, _) = property_rows(&store, &mut cache, DOC, "2026-12-05", &|_| 0);
        let updated_after = after
            .iter()
            .find(|row| row.id.as_ref() == "updatedAt")
            .expect("updatedAt row");
        assert!(!updated_after.hidden);
        assert_ne!(updated_after.value, RowValue::Text("".into()));
    }
}
