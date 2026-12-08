//! Rows of the workspace properties table in the order and visibility of
//! `modules/workspace-property` and `WorkspacePropertyTypes` in JS `0.27.5`.

use std::rc::Rc;

use affine_store::{directory::DocId, workspace_db::DocCustomPropertyInfoRow};
use blocksuite_editor::block_flow::civil_from_days;
use ui::SharedString;
use ui_tokens::icons::{self, IconDef};

use crate::{
    doc_store::{CustomPropertyRowsCache, CustomRows, DesktopDocStore},
    i18n::{Locale, page_header_for},
    state::parse_day,
    views_extra::normalize_timestamp,
};

const DAY_MS: i64 = 86_400_000;

#[derive(Clone, Debug, Hash, PartialEq)]
pub(super) enum RowValue {
    Tags,
    DocMode,
    Journal(Option<SharedString>),
    Template(bool),
    Text(SharedString),
    PageWidth,
    Checkbox(bool),
    /// A custom text, number, or date value, which the properties sidebar edits.
    Custom(SharedString),
}

pub(super) struct PropertyRow {
    pub(super) id: SharedString,
    pub(super) label: SharedString,
    pub(super) icon: IconDef,
    pub(super) value: RowValue,
    pub(super) hidden: bool,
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
    let copy = page_header_for(locale);
    let builtins: [(&str, &str, IconDef, &str, bool); 7] = [
        ("tags", copy.tags, icons::TAG, "a0000001", false),
        (
            "docPrimaryMode",
            copy.doc_mode,
            icons::FILE,
            "a0000002",
            true,
        ),
        ("journal", copy.journal, icons::TODAY, "a0000003", true),
        (
            "template",
            copy.template,
            icons::TEMPLATE,
            "a00000031",
            true,
        ),
        ("createdAt", copy.created, icons::HISTORY, "a0000004", false),
        (
            "updatedAt",
            copy.updated,
            icons::DATE_TIME,
            "a0000005",
            false,
        ),
        (
            "pageWidth",
            copy.page_width,
            icons::PAGE_WIDTH,
            "a0000008",
            true,
        ),
    ];
    let meta = &entry.meta;
    let created = DocId::new(doc_id)
        .ok()
        .and_then(|id| store.directory.get_doc(&id).ok().flatten())
        .and_then(|entry| normalize_timestamp(entry.create_date_ms));
    let date = |ms: Option<i64>| {
        RowValue::Text(ms.map_or_else(
            || SharedString::new_static(""),
            |ms| relative_date(ms, today, copy.today, offset_minutes),
        ))
    };
    let mut rows: Vec<(String, PropertyRow)> = builtins
        .into_iter()
        .filter_map(|(id, label, icon, index, hidden)| {
            let stored = definitions
                .iter()
                .map(|(row, _)| row)
                .find(|row| row.id == id);
            if stored.is_some_and(|row| row.is_deleted == Some(true)) {
                return None;
            }
            let value = match id {
                "tags" => RowValue::Tags,
                "docPrimaryMode" => RowValue::DocMode,
                "journal" => RowValue::Journal(meta.journal_date.clone().map(SharedString::from)),
                "template" => RowValue::Template(store.doc_is_template(doc_id)),
                "createdAt" => date(created),
                "updatedAt" => date(normalize_timestamp(meta.updated_at_ms)),
                _ => RowValue::PageWidth,
            };
            let empty = match &value {
                RowValue::Tags => meta.tags.is_empty(),
                RowValue::Text(text) => text.is_empty(),
                RowValue::Journal(date) => date.is_none(),
                _ => false,
            };
            Some((
                stored.map_or_else(
                    || index.to_owned(),
                    |row| row.index.clone().unwrap_or_default(),
                ),
                PropertyRow {
                    id: SharedString::new_static(id),
                    label: label_or_static(stored, label),
                    icon,
                    value,
                    hidden: stored.map_or(hidden, |row| is_hidden(row, empty)),
                },
            ))
        })
        .collect();
    rows.extend(definitions.iter().filter_map(|(row, value)| {
        if row.is_deleted == Some(true) {
            return None;
        }
        let (label, icon) = match row.property_type.as_str() {
            "text" => (copy.prop_text, icons::TEXT),
            "number" => (copy.prop_number, icons::NUMBER),
            "checkbox" => (copy.prop_checkbox, icons::CHECKBOX_CHECKED_LINEAR),
            "date" => (copy.prop_date, icons::DATE_TIME),
            _ => return None,
        };
        let checkbox = row.property_type == "checkbox";
        Some((
            row.index.clone().unwrap_or_default(),
            PropertyRow {
                id: SharedString::from(row.id.clone()),
                label: label_or_static(Some(row), label),
                icon,
                value: if checkbox {
                    RowValue::Checkbox(value == "true")
                } else {
                    RowValue::Custom(SharedString::from(value.clone()))
                },
                hidden: is_hidden(row, !checkbox && value.is_empty()),
            },
        ))
    }));
    rows.sort_by(|(a_index, a), (b_index, b)| (a_index, &a.id).cmp(&(b_index, &b.id)));
    rows.into_iter()
        .map(|(_, row)| row)
        .collect::<Vec<_>>()
        .into()
}

fn label_or_static(row: Option<&DocCustomPropertyInfoRow>, fallback: &'static str) -> SharedString {
    row.and_then(|row| row.name.as_deref())
        .filter(|name| !name.is_empty())
        .map_or_else(
            || SharedString::new_static(fallback),
            |name| SharedString::from(name.to_owned()),
        )
}

fn is_hidden(row: &DocCustomPropertyInfoRow, empty: bool) -> bool {
    match row.show.as_deref() {
        Some("always-hide") => true,
        Some("hide-when-empty") => empty,
        _ => false,
    }
}

/// The created or updated date of a document as `CreateAtValue` and `UpdatedAtValue` show it in
/// every properties table: the page header, the `Info` tab, and the `Page information` dialog.
pub(crate) fn doc_date_label(shell: &super::DesktopShellView, ms: Option<i64>) -> SharedString {
    let copy = crate::i18n::page_header(&shell.state.display_language);
    ms.map_or(SharedString::new_static(copy.empty), |ms| {
        relative_date(ms, &shell.state.today_date, copy.today, &|at| {
            shell.local_zone.offset_minutes(at)
        })
    })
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
            assert_eq!(row.value, RowValue::Journal(None));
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
        assert!(
            initial
                .iter()
                .any(|row| row.id.as_ref() == id && row.value == RowValue::Custom("7".into()))
        );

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
        assert!(
            cached
                .iter()
                .any(|row| row.id.as_ref() == id && row.value == RowValue::Custom("7".into()))
        );

        let (updated, settled) = property_rows(store, &mut cache, DOC, "2026-12-07", &|_| 0);
        assert!(settled);
        assert!(
            updated
                .iter()
                .any(|row| row.id.as_ref() == id && row.value == RowValue::Custom("42".into()))
        );
    }
}
