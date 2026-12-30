use std::{borrow::Cow, cmp::Ordering, collections::BTreeMap};

use affine_store::directory::DocMode;

use super::normalize_timestamp;
use crate::doc_store::DesktopDocMeta;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum DocOrder {
    #[default]
    Updated,
    Created,
    Title,
}

fn lower_cow(s: &str) -> Cow<'_, str> {
    if s.bytes().all(|b| b.is_ascii() && !b.is_ascii_uppercase()) {
        Cow::Borrowed(s)
    } else {
        Cow::Owned(s.to_lowercase())
    }
}

fn cmp_lowercase(a: &str, b: &str) -> Ordering {
    if a.is_ascii() && b.is_ascii() {
        return a
            .bytes()
            .map(|byte| byte.to_ascii_lowercase())
            .cmp(b.bytes().map(|byte| byte.to_ascii_lowercase()));
    }
    lower_cow(a).as_ref().cmp(lower_cow(b).as_ref())
}

pub(super) fn order_docs<'a>(
    created_at_ms: &BTreeMap<String, i64>,
    mut docs: Vec<&'a DesktopDocMeta>,
    mode: Option<DocMode>,
    order: DocOrder,
    ascending: bool,
) -> Vec<&'a DesktopDocMeta> {
    if let Some(mode) = mode {
        docs.retain(|doc| doc.default_mode == mode);
    }
    match order {
        DocOrder::Updated => {
            affine_client::sort_slice_by(&mut docs, |a, b| {
                let cmp = match (
                    a.updated_date_ms.and_then(normalize_timestamp),
                    b.updated_date_ms.and_then(normalize_timestamp),
                ) {
                    (Some(ta), Some(tb)) => {
                        let cmp = ta.cmp(&tb);
                        if ascending { cmp } else { cmp.reverse() }
                    }
                    (Some(_), None) => Ordering::Less,
                    (None, Some(_)) => Ordering::Greater,
                    (None, None) => Ordering::Equal,
                };
                cmp.then_with(|| a.id.cmp(&b.id))
            });
            docs
        }
        DocOrder::Created => {
            let mut keyed: Vec<_> = docs
                .into_iter()
                .map(|doc| (doc, created_at_ms.get(&doc.id).copied()))
                .collect();
            affine_client::sort_slice_by(&mut keyed, |(a, ts_a), (b, ts_b)| {
                let cmp = ts_a.cmp(ts_b);
                let cmp = if ascending { cmp } else { cmp.reverse() };
                cmp.then_with(|| a.id.cmp(&b.id))
            });
            keyed.into_iter().map(|(doc, _)| doc).collect()
        }
        DocOrder::Title => {
            affine_client::sort_slice_by(&mut docs, |a, b| {
                let cmp = cmp_lowercase(&a.title, &b.title);
                let cmp = if ascending { cmp } else { cmp.reverse() };
                cmp.then_with(|| a.id.cmp(&b.id))
            });
            docs
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn meta(
        id: &str,
        title: &str,
        mode: DocMode,
        updated_at_ms: i64,
        trashed: bool,
    ) -> DesktopDocMeta {
        DesktopDocMeta {
            id: id.to_owned(),
            title: title.to_owned(),
            summary: String::new(),
            default_mode: mode,
            page_width: None,
            tags: Vec::new(),
            is_favorite: false,
            trashed,
            journal_date: None,
            updated_date_ms: None,
            updated_at_ms,
            outgoing_refs: Vec::new(),
        }
    }

    #[test]
    fn order_docs_created_includes_trashed_missing_timestamps_and_tie_breaks() {
        let a = meta("doc-b", "B", DocMode::Page, 100, true);
        let b = meta("doc-a", "A", DocMode::Page, 100, true);
        let c = meta("doc-c", "C", DocMode::Page, 200, false);
        let d = meta("doc-d", "D", DocMode::Edgeless, 300, true);
        let created = BTreeMap::from([
            ("doc-b".to_owned(), 1_700_000_000_000),
            ("doc-a".to_owned(), 1_700_000_000_000),
            ("doc-d".to_owned(), 1_800_000_000_000),
        ]);

        let asc: Vec<&str> = order_docs(
            &created,
            vec![&a, &b, &c, &d],
            None,
            DocOrder::Created,
            true,
        )
        .into_iter()
        .map(|doc| doc.id.as_str())
        .collect();
        assert_eq!(asc, vec!["doc-c", "doc-a", "doc-b", "doc-d"]);

        let desc: Vec<&str> = order_docs(
            &created,
            vec![&a, &b, &c, &d],
            None,
            DocOrder::Created,
            false,
        )
        .into_iter()
        .map(|doc| doc.id.as_str())
        .collect();
        assert_eq!(desc, vec!["doc-d", "doc-a", "doc-b", "doc-c"]);

        let page_only: Vec<&str> = order_docs(
            &created,
            vec![&a, &b, &c, &d],
            Some(DocMode::Page),
            DocOrder::Created,
            false,
        )
        .into_iter()
        .map(|doc| doc.id.as_str())
        .collect();
        assert_eq!(page_only, vec!["doc-a", "doc-b", "doc-c"]);
    }

    #[test]
    fn order_docs_updated_uses_updated_date_ms_and_places_never_updated_last() {
        let mut older = meta("doc-old", "Old", DocMode::Page, 1_700_000_000_000, false);
        older.updated_date_ms = Some(1_700_000_000_000);
        let mut newer = meta("doc-new", "New", DocMode::Page, 1_800_000_000_000, false);
        newer.updated_date_ms = Some(1_800_000_000_000);
        // Never updated, even with a newer create_date fallback in updated_at_ms.
        let never_b = meta("doc-z", "Never Z", DocMode::Page, 1_900_000_000_000, false);
        let never_a = meta("doc-a", "Never A", DocMode::Page, 1_950_000_000_000, false);
        let created = BTreeMap::new();

        for (ascending, expected) in [
            (false, vec!["doc-new", "doc-old", "doc-a", "doc-z"]),
            (true, vec!["doc-old", "doc-new", "doc-a", "doc-z"]),
        ] {
            let got: Vec<&str> = order_docs(
                &created,
                vec![&never_b, &older, &never_a, &newer],
                None,
                DocOrder::Updated,
                ascending,
            )
            .into_iter()
            .map(|doc| doc.id.as_str())
            .collect();
            assert_eq!(got, expected, "ascending={ascending}");
        }
    }

    #[test]
    fn cmp_lowercase_and_title_order_match_to_lowercase() {
        let samples = [
            "",
            "_alpha",
            "Alpha",
            "[draft]",
            "]end",
            "beta",
            "Beta_2",
            "Éclair",
            "eclair",
            "über",
            "Uber",
            "İstanbul",
            "i\u{307}stanbul",
            "Straße",
            "文档",
            "📄Note",
        ];
        for &lhs in &samples {
            for &rhs in &samples {
                assert_eq!(
                    cmp_lowercase(lhs, rhs),
                    lhs.to_lowercase().cmp(&rhs.to_lowercase()),
                    "mismatch comparing {lhs:?} vs {rhs:?}"
                );
            }
        }

        let docs: Vec<DesktopDocMeta> = samples
            .iter()
            .enumerate()
            .map(|(idx, title)| meta(&format!("id-{idx:02}"), title, DocMode::Page, 100, false))
            .collect();
        let dup_a = meta("id-z", "_Alpha", DocMode::Page, 100, false);
        let dup_b = meta("id-a", "_alpha", DocMode::Page, 100, false);
        let mut input: Vec<&DesktopDocMeta> = docs.iter().collect();
        input.push(&dup_a);
        input.push(&dup_b);

        let created = BTreeMap::new();
        for ascending in [true, false] {
            let got: Vec<&str> =
                order_docs(&created, input.clone(), None, DocOrder::Title, ascending)
                    .into_iter()
                    .map(|doc| doc.id.as_str())
                    .collect();
            let mut expected = input.clone();
            expected.sort_by(|a, b| {
                let cmp = a.title.to_lowercase().cmp(&b.title.to_lowercase());
                let cmp = if ascending { cmp } else { cmp.reverse() };
                cmp.then_with(|| a.id.cmp(&b.id))
            });
            let expected_ids: Vec<&str> = expected.into_iter().map(|doc| doc.id.as_str()).collect();
            assert_eq!(got, expected_ids, "ascending={ascending}");
        }
    }
}
