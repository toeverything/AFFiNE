use std::collections::HashSet;

use blocksuite_playground_doc::{
    DocResult,
    read::PageSnapshot,
    schema::{BlockSpec, DatabaseSpec, DatabaseViewSpec},
};
use serde_json::json;
use ui::{Context, Window};

use crate::PlaygroundView;

struct ConversionSource {
    block_id: String,
    parent_id: String,
    slot: usize,
}

impl PlaygroundView {
    pub(in crate::overlays) fn can_convert_to_database(
        &self,
        snapshot: &PageSnapshot,
        ids: &[String],
    ) -> bool {
        self.database_conversion_sources(snapshot, ids).is_some()
    }

    fn database_conversion_sources(
        &self,
        snapshot: &PageSnapshot,
        ids: &[String],
    ) -> Option<Vec<ConversionSource>> {
        let whole_blocks = self.editor.selection.is_none();
        let min_blocks = if whole_blocks { 1 } else { 2 };
        if self.database_readonly() || ids.len() < min_blocks {
            return None;
        }
        let root = snapshot.root.as_ref()?;
        let lock_index = crate::editor_session::SnapshotLockIndex::new(snapshot);
        let mut remaining: HashSet<_> = ids.iter().map(String::as_str).collect();
        let mut sources = Vec::new();
        let mut pending = vec![(root, None, 0, false, false)];
        while let Some((block, parent_id, slot, selected_ancestor, inside_database)) = pending.pop()
        {
            if remaining.is_empty() && !selected_ancestor {
                break;
            }
            let selected = remaining.remove(block.id.as_str()) || selected_ancestor;
            if selected {
                if inside_database
                    || !matches!(block.flavour.as_str(), "affine:paragraph" | "affine:list")
                    || lock_index.is_block_locked(&block.id)
                    || crate::editor_session::any_locked_in_subtree(block, &lock_index)
                {
                    return None;
                }
                sources.push(ConversionSource {
                    block_id: block.id.clone(),
                    parent_id: String::from(parent_id?),
                    slot,
                });
            }
            pending.extend(
                block
                    .children
                    .iter()
                    .enumerate()
                    .rev()
                    .map(|(slot, child)| {
                        (
                            child,
                            Some(block.id.as_str()),
                            slot,
                            whole_blocks && selected,
                            inside_database || block.flavour == "affine:database",
                        )
                    }),
            );
        }
        remaining.is_empty().then_some(sources)
    }

    pub(crate) fn run_create_table_from_selection(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> DocResult {
        let Some(snapshot) = self.page_snapshot() else {
            return Ok(());
        };
        let text_ids;
        let ids = if self.editor.selection.is_some() {
            let Some(layout) = self.flow_layout() else {
                return Ok(());
            };
            text_ids = self.format_text_block_ids(snapshot, &layout);
            &text_ids
        } else {
            &self.editor.block_selection
        };
        let Some(sources) = self.database_conversion_sources(snapshot, ids) else {
            return Ok(());
        };
        let Some(first) = sources.first() else {
            return Ok(());
        };
        let before = self.selection_snapshot();
        let database = self.fresh_block_id();
        let now = self.now_ms(cx) as u64;
        let page = self.page_mut()?;
        let commit = page.structural_edit(now, |page| {
            page.add_block(
                &database,
                BlockSpec::Database(DatabaseSpec {
                    title: "Database".into(),
                    views: vec![DatabaseViewSpec {
                        id: "view-table".into(),
                        name: "Table View".into(),
                        mode: "table".into(),
                        raw: json!({
                            "columns": [{"id": "title", "width": 220}],
                            "filter": {"type": "group", "op": "and", "conditions": []},
                            "header": {"titleColumn": "title", "iconColumn": "type"}
                        }),
                    }],
                    ..DatabaseSpec::default()
                }),
                Some(&first.parent_id),
                Some(first.slot as u64),
                now,
            )?;
            for (row, source) in sources.iter().enumerate() {
                page.reparent_block(
                    &source.block_id,
                    &source.parent_id,
                    &database,
                    row as u64,
                    now,
                )?;
            }
            Ok(())
        })?;
        if let Some(before) = before {
            page.set_undo_selection_snapshot(before)?;
        }
        self.editor.selection = None;
        self.clear_block_selection_fields();
        self.did_edit(commit, None, window, cx);
        Ok(())
    }
}
