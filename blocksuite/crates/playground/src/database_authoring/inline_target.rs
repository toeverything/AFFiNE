use blocksuite_playground_doc::session::PageDocSession;
use y_octo::{RelativePosition, SessionReadValue, TypePath, TypeTarget};

/// Which database text field currently owns the unified [`AnchoredInlineInput`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum DatabaseInlineTarget {
    DatabaseTitle {
        block_id: String,
    },
    DatabaseMenuTitle {
        block_id: String,
    },
    ViewRename {
        block_id: String,
        view_id: String,
        initial: String,
    },
    /// Live `Y.Text` cell (`title` or `rich-text`): incremental UTF-16 splice preserving marks
    /// and `@reference` embeds, `Shift+Enter` newline, and 0 CRDT writes on no-op.
    LiveRichCell {
        block_id: String,
        row_id: String,
        column_id: String,
        is_title: bool,
    },
    /// Validated scalar cell (`number`, `date`, `progress`, `link`).
    ScalarCell {
        block_id: String,
        row_id: String,
        column_id: String,
        col_type: String,
        initial: String,
    },
    ColumnRename {
        block_id: String,
        column_id: String,
        initial: String,
    },
    SelectFilter {
        block_id: String,
        row_id: String,
        column_id: String,
    },
    FilterValue {
        block_id: String,
    },
    /// Title of the row shown in the open record peek, edited in its live `Y.Text` like a
    /// `LiveRichCell` title.
    RecordTitle {
        block_id: String,
        row_id: String,
    },
    /// Text field of a toolbar popover that writes view state only.
    ViewField {
        block_id: String,
        field: ViewTextField,
    },
}

/// Field of a [`DatabaseInlineTarget::ViewField`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ViewTextField {
    Search,
    GroupName,
}

impl DatabaseInlineTarget {
    pub(crate) fn block_id(&self) -> &str {
        match self {
            Self::DatabaseTitle { block_id }
            | Self::DatabaseMenuTitle { block_id }
            | Self::ViewRename { block_id, .. }
            | Self::LiveRichCell { block_id, .. }
            | Self::ScalarCell { block_id, .. }
            | Self::ColumnRename { block_id, .. }
            | Self::SelectFilter { block_id, .. }
            | Self::FilterValue { block_id }
            | Self::RecordTitle { block_id, .. }
            | Self::ViewField { block_id, .. } => block_id,
        }
    }

    /// The live `Y.Text` that each keystroke splices into, as `(block_id, row_id, column_id,
    /// is_title)`.
    pub(crate) fn live_text(&self) -> Option<(&str, &str, &str, bool)> {
        match self {
            Self::LiveRichCell {
                block_id,
                row_id,
                column_id,
                is_title,
            } => Some((block_id, row_id, column_id, *is_title)),
            Self::RecordTitle { block_id, row_id } => Some((block_id, row_id, "", true)),
            _ => None,
        }
    }

    pub(super) fn tracks_text(&self) -> bool {
        matches!(
            self,
            Self::DatabaseTitle { .. } | Self::DatabaseMenuTitle { .. }
        ) || self.live_text().is_some()
    }

    fn paragraph_text(&self, page: &PageDocSession) -> Option<TypeTarget> {
        let (block_id, prop) = match self {
            Self::DatabaseTitle { block_id } | Self::DatabaseMenuTitle { block_id } => {
                (block_id, "prop:title")
            }
            _ => return None,
        };
        let block = TypeTarget::Path(TypePath::root("blocks").key(block_id));
        match page.inner().get_map_value(&block, prop).ok()?? {
            SessionReadValue::Text(id) => Some(TypeTarget::Identity(id)),
            _ => None,
        }
    }

    pub(super) fn encode_anchor(
        &self,
        page: &PageDocSession,
        offset: usize,
    ) -> Option<RelativePosition> {
        if let Some((block, row, col, title)) = self.live_text() {
            return page
                .encode_database_cell_relative_position(block, row, col, title, offset as u64)
                .ok()
                .flatten();
        }
        let target = self.paragraph_text(page)?;
        let len = page.inner().read_text_len(&target).ok()?;
        page.inner()
            .create_relative_position(&target, len.min(offset as u64), -1)
            .ok()
    }

    pub(super) fn resolve_anchor(
        &self,
        page: &PageDocSession,
        pos: &RelativePosition,
    ) -> Option<usize> {
        if let Some((block, row, col, title)) = self.live_text() {
            return page
                .resolve_database_cell_relative_position(block, row, col, title, pos)
                .ok()
                .flatten()
                .map(|i| i as usize);
        }
        let target = self.paragraph_text(page)?;
        let absolute = page.inner().resolve_relative_position(pos, true)?;
        (target == TypeTarget::Identity(absolute.r#type)).then_some(absolute.index as usize)
    }
    pub(crate) fn is_popover_field(&self) -> bool {
        matches!(
            self,
            Self::DatabaseMenuTitle { .. }
                | Self::ViewRename { .. }
                | Self::ColumnRename { .. }
                | Self::SelectFilter { .. }
                | Self::FilterValue { .. }
                | Self::RecordTitle { .. }
                | Self::ViewField {
                    field: ViewTextField::GroupName,
                    ..
                }
        )
    }

    pub(crate) fn is_inline_search(&self) -> bool {
        matches!(
            self,
            Self::ViewField {
                field: ViewTextField::Search,
                ..
            }
        )
    }

    pub(crate) fn same_slot(&self, other: &Self) -> bool {
        match (self, other) {
            (
                Self::LiveRichCell {
                    block_id: b1,
                    row_id: r1,
                    column_id: c1,
                    is_title: t1,
                },
                Self::LiveRichCell {
                    block_id: b2,
                    row_id: r2,
                    column_id: c2,
                    is_title: t2,
                },
            ) => b1 == b2 && r1 == r2 && c1 == c2 && t1 == t2,
            (
                Self::ScalarCell {
                    block_id: b1,
                    row_id: r1,
                    column_id: c1,
                    col_type: ty1,
                    ..
                },
                Self::ScalarCell {
                    block_id: b2,
                    row_id: r2,
                    column_id: c2,
                    col_type: ty2,
                    ..
                },
            ) => b1 == b2 && r1 == r2 && c1 == c2 && ty1 == ty2,
            (
                Self::ColumnRename {
                    block_id: b1,
                    column_id: c1,
                    ..
                },
                Self::ColumnRename {
                    block_id: b2,
                    column_id: c2,
                    ..
                },
            ) => b1 == b2 && c1 == c2,
            (
                Self::SelectFilter {
                    block_id: b1,
                    row_id: r1,
                    column_id: c1,
                },
                Self::SelectFilter {
                    block_id: b2,
                    row_id: r2,
                    column_id: c2,
                },
            ) => b1 == b2 && r1 == r2 && c1 == c2,
            (Self::FilterValue { block_id: b1 }, Self::FilterValue { block_id: b2 }) => b1 == b2,
            (
                Self::RecordTitle {
                    block_id: b1,
                    row_id: r1,
                },
                Self::RecordTitle {
                    block_id: b2,
                    row_id: r2,
                },
            ) => b1 == b2 && r1 == r2,
            (
                Self::ViewRename {
                    block_id: b1,
                    view_id: v1,
                    ..
                },
                Self::ViewRename {
                    block_id: b2,
                    view_id: v2,
                    ..
                },
            ) => b1 == b2 && v1 == v2,
            (Self::DatabaseTitle { .. }, Self::DatabaseTitle { .. })
            | (Self::DatabaseMenuTitle { .. }, Self::DatabaseMenuTitle { .. })
            | (Self::ViewField { .. }, Self::ViewField { .. }) => self == other,
            _ => false,
        }
    }
}
