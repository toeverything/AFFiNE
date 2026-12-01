//! Saved collections with custom property filters: matches, per-document allocations, and
//! allocations of the custom property reads.

use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
    sync::Arc,
};

use affine_client::domain::{
    CivilDate, CollectionRule, CompiledCollection, DocFacts, FilterParams, FilterRule, FilterScope,
    PropertyColumn, PropertyColumns, PropertyKind, PropertySource, read_property_columns,
};
use affine_desktop::{DesktopCollection, DesktopDocMeta};
use affine_store::{
    directory::DocMode,
    workspace_db::{WorkspaceDb, WorkspaceDbTableName},
};
use serde_json::json;

thread_local! {
    static COUNTING: Cell<bool> = const { Cell::new(false) };
    static BYTES: Cell<u64> = const { Cell::new(0) };
}

struct CountingAllocator;

fn record(bytes: usize) {
    if COUNTING.try_with(Cell::get).unwrap_or(false) {
        let _ = BYTES.try_with(|total| total.set(total.get() + bytes as u64));
    }
}

// SAFETY: Delegates directly to `System` while counting allocated bytes per thread in TLS.
unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        record(layout.size());
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        record(layout.size());
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        record(new_size);
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

const DOCS: usize = 1_024;
const BASE_TIME: i64 = 1_796_342_400_000;

fn allocated_bytes<T>(run: impl FnOnce() -> T) -> (T, u64) {
    BYTES.with(|total| total.set(0));
    COUNTING.with(|counting| counting.set(true));
    let output = run();
    COUNTING.with(|counting| counting.set(false));
    (output, BYTES.with(Cell::get))
}

#[test]
fn saved_collection_scans_allocate_nothing_per_document_with_and_without_custom_properties() {
    let docs: Vec<_> = (0..DOCS)
        .map(|index| DesktopDocMeta {
            id: format!("doc-{index:04}"),
            title: format!("Cross memo {index}"),
            summary: String::new(),
            default_mode: DocMode::Page,
            page_width: None,
            tags: Vec::new(),
            is_favorite: index % 2 == 0,
            trashed: false,
            journal_date: None,
            updated_at_ms: BASE_TIME,
            outgoing_refs: Vec::new(),
        })
        .collect();
    // Every fourth document has each value. The other documents have no value.
    let column = |kind: &str, value: &dyn Fn(usize) -> String| PropertyColumn {
        kind: PropertyKind::parse(kind),
        values: (0..DOCS)
            .step_by(4)
            .map(|index| (docs[index].id.clone(), value(index)))
            .collect(),
    };
    let columns = PropertyColumns::from([
        ("state".into(), column("text", &|_| "ready".into())),
        ("score".into(), column("number", &|index| index.to_string())),
        ("done".into(), column("checkbox", &|_| "true".into())),
        ("due".into(), column("date", &|_| "2026-12-01".into())),
    ]);
    let scope = Arc::new(FilterScope {
        today: CivilDate::parse("2026-12-04"),
        properties: Some(Arc::new(PropertySource::new(columns))),
        ..FilterScope::default()
    });
    let rule = |kind: &str, key: &str, method: &str, value: &str| {
        CollectionRule::Filter(FilterRule::new(
            FilterParams {
                kind: kind.into(),
                key: key.into(),
                method: method.into(),
                value: Some(value.into()),
            },
            Arc::clone(&scope),
        ))
    };
    for (rules, expected) in [
        (
            vec![
                rule("system", "favorite", "is", "true"),
                rule("system", "title", "match", "cross memo"),
                rule("system", "updatedAt", "this-month", ""),
            ],
            DOCS / 2,
        ),
        (vec![rule("property", "state", "is", "ready")], DOCS / 4),
        (
            vec![
                rule("system", "title", "match", "cross memo"),
                rule("property", "score", "≥", "512"),
                rule("property", "done", "is", "true"),
                rule("property", "due", "after", "2026-11-30"),
            ],
            DOCS / 8,
        ),
        (vec![rule("property", "score", "≠", "0")], DOCS / 4 - 1),
    ] {
        let collection = DesktopCollection {
            id: "collection".into(),
            name: "Collection".into(),
            rules,
        };
        let (saved, bytes) =
            allocated_bytes(|| docs.iter().filter(|doc| collection.matches(doc)).count());
        assert_eq!((saved, bytes), (expected, 0), "{:?}", collection.rules);

        let compiled = CompiledCollection::new(&collection.rules);
        let mut scratch = String::new();
        let facts: Vec<_> = docs
            .iter()
            .map(|doc| DocFacts {
                id: &doc.id,
                title: &doc.title,
                tags: &doc.tags,
                mode: "page",
                page_width: None,
                favorite: doc.is_favorite,
                journal: false,
                trashed: false,
                created: None,
                updated: Some(doc.updated_at_ms),
            })
            .collect();
        let (counted, bytes) = allocated_bytes(|| {
            facts
                .iter()
                .filter(|doc| compiled.matches(doc, &mut scratch))
                .count()
        });
        assert_eq!((counted, bytes), (expected, 0), "{:?}", collection.rules);
    }
}

#[test]
fn custom_property_reads_copy_no_other_row_fields() {
    // The size of the other text in each row, or `None` for rows without other fields.
    let read = |other_text: Option<usize>| {
        let mut db = WorkspaceDb::new("workspace", "user", 1);
        db.upsert_db_row(
            WorkspaceDbTableName::DocCustomPropertyInfo,
            &json!({"id": "state", "type": "text"}),
        )
        .unwrap();
        for index in 0..64 {
            let mut row = json!({
                "id": format!("doc-{index:02}"),
                "custom:state": "ready",
                "custom:deleted": "old",
            });
            if let Some(len) = other_text {
                row["notes"] = json!("x".repeat(len));
                row["labels"] = json!(vec!["x".repeat(len / 256); 256]);
                row["custom:deleted"] = json!("x".repeat(len));
            }
            db.upsert_db_row(WorkspaceDbTableName::DocProperties, &row)
                .unwrap();
        }
        let (columns, bytes) = allocated_bytes(|| read_property_columns(&db));
        assert_eq!(columns["state"].values.len(), 64);
        bytes
    };
    // The rows hold 3 MiB of other text. Their values do not affect the bytes the read allocates.
    let large = read(Some(16 * 1024));
    assert!(large < 16 * 1024, "{large} B");
    for other in [read(Some(256)), read(None)] {
        assert!(large.abs_diff(other) < 4096, "{large} B and {other} B");
    }
}
