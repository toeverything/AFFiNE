use affine_store::workspace_db::DocCustomPropertyInfoRow;
use ui::AnyElement;

use super::custom_rows::Row;

#[derive(Clone, Copy)]
pub(super) struct Builtin<'a> {
    pub(super) id: &'static str,
    pub(super) label: &'a str,
    index: &'a str,
    hidden: bool,
}

pub(super) enum RenderedRow<'a> {
    Builtin(Builtin<'a>),
    Custom(AnyElement),
}

#[derive(Clone, Copy)]
pub(super) enum OrderedRow<'a> {
    Builtin(Builtin<'a>),
    Custom(Row<'a>),
}

impl OrderedRow<'_> {
    fn key(&self) -> (&str, &str) {
        match self {
            Self::Builtin(row) => (row.index, row.id),
            Self::Custom(row) => (row.info.index.as_deref().unwrap_or_default(), &row.info.id),
        }
    }

    pub(super) fn hidden(self) -> bool {
        match self {
            Self::Builtin(row) => row.hidden,
            Self::Custom(row) => row.hidden(),
        }
    }
}

pub(super) fn builtins<'a>(
    definitions: &'a [(DocCustomPropertyInfoRow, String)],
    has_tags: bool,
    has_created: bool,
    has_width: bool,
    has_journal: bool,
) -> Vec<Builtin<'a>> {
    [
        ("tags", "Tags", "a0000001", has_tags, true),
        ("docPrimaryMode", "Default mode", "a0000002", true, false),
        ("journal", "Journal", "a0000003", has_journal, false),
        ("createdAt", "Created", "a0000004", has_created, true),
        ("updatedAt", "Updated", "a0000005", true, true),
        ("pageWidth", "Page width", "a0000008", has_width, false),
    ]
    .into_iter()
    .filter_map(|(id, label, index, populated, default_visible)| {
        let row = definitions.iter().find(|(row, _)| row.id == id);
        match row {
            Some((row, _)) if row.is_deleted == Some(true) => None,
            Some((row, _)) => Some(Builtin {
                id,
                label: row
                    .name
                    .as_deref()
                    .filter(|name| !name.is_empty())
                    .unwrap_or(label),
                index: row.index.as_deref().unwrap_or_default(),
                hidden: match row.show.as_deref() {
                    Some("always-hide") => true,
                    Some("hide-when-empty") => !populated,
                    _ => false,
                },
            }),
            None if default_visible => Some(Builtin {
                id,
                label,
                index,
                hidden: false,
            }),
            None => None,
        }
    })
    .collect()
}

pub(super) fn merge<'a>(builtins: &[Builtin<'a>], custom: &[Row<'a>]) -> Vec<OrderedRow<'a>> {
    let mut rows = builtins
        .iter()
        .copied()
        .map(OrderedRow::Builtin)
        .chain(custom.iter().copied().map(OrderedRow::Custom))
        .collect::<Vec<_>>();
    rows.sort_by(|a, b| a.key().cmp(&b.key()));
    rows
}
