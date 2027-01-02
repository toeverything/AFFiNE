//! Single-source locked-subtree and write-block predicates for `editor_session` and
//! `database_authoring`.

use std::collections::{HashMap, HashSet, VecDeque};

use blocksuite_playground_doc::read::{BlockContent, BlockNode, PageSnapshot, SurfaceElementKind};

use crate::PlaygroundView;

#[inline]
fn node_locked_by_self(node: &BlockNode) -> bool {
    node.props
        .get("prop:lockedBySelf")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false)
}

/// Reusable, zero-allocation (when no locked Surface element or Group exists) lock index over a
/// [`PageSnapshot`]. Uses [`PageSnapshot::parent_of`] (O(1) per hop) instead of scanning the
/// document tree, so hot-path typing, eraser sweeps, and 10k-block documents stay O(1)/O(depth).
pub(crate) struct SnapshotLockIndex<'a> {
    snap: &'a PageSnapshot,
    /// Built lazily only when a top-level `affine:surface` contains at least one locked element
    /// or locked `SurfaceElementKind::Group`. Contains all directly locked surface element IDs,
    /// all locked Group IDs, and every descendant reachable top-down from locked Groups
    /// (order-independent for shared children, cycle-safe). `None` when no surface element is
    /// locked -> 0 heap allocations.
    locked_spatial_ids: Option<HashSet<&'a str>>,
}

impl<'a> SnapshotLockIndex<'a> {
    pub(crate) fn new(snap: &'a PageSnapshot) -> Self {
        let Some(root) = snap.root.as_ref() else {
            return Self {
                snap,
                locked_spatial_ids: None,
            };
        };
        let mut locked_spatial: Option<HashSet<&'a str>> = None;
        let mut locked_group_roots: Vec<&'a str> = Vec::new();
        for child in &root.children {
            let BlockContent::Surface { elements, .. } = &child.content else {
                continue;
            };
            for el in elements {
                if el.locked_by_self {
                    locked_spatial
                        .get_or_insert_with(HashSet::new)
                        .insert(el.id.as_str());
                    if matches!(el.kind, SurfaceElementKind::Group { .. }) {
                        locked_group_roots.push(el.id.as_str());
                    }
                }
            }
        }
        if !locked_group_roots.is_empty() {
            let mut group_children: HashMap<&'a str, &'a [String]> = HashMap::new();
            for child in &root.children {
                let BlockContent::Surface { elements, .. } = &child.content else {
                    continue;
                };
                for el in elements {
                    if let SurfaceElementKind::Group { children, .. } = &el.kind {
                        group_children.insert(el.id.as_str(), children.as_slice());
                    }
                }
            }
            let protected = locked_spatial.get_or_insert_with(HashSet::new);
            let mut queue: VecDeque<&'a str> = locked_group_roots.into_iter().collect();
            while let Some(cur) = queue.pop_front() {
                if let Some(children) = group_children.get(cur) {
                    for cid in *children {
                        if protected.insert(cid.as_str()) {
                            queue.push_back(cid.as_str());
                        }
                    }
                }
            }
        }
        Self {
            snap,
            locked_spatial_ids: locked_spatial,
        }
    }

    pub(crate) fn node_or_group_is_locked(&self, block_id: &str) -> bool {
        self.is_spatial_id_locked(block_id)
    }

    /// O(1) check: true when spatial item `id` (block or surface element) is directly locked or
    /// reachable under any locked Surface Group (order-independent and cycle-safe).
    pub(crate) fn is_spatial_id_locked(&self, id: &str) -> bool {
        if self.snap.block(id).is_some_and(node_locked_by_self) {
            return true;
        }
        self.locked_spatial_ids
            .as_ref()
            .is_some_and(|set| set.contains(id))
    }

    /// True when `root_id` itself or any node in its recursive deletion closure (walking
    /// `Frame.prop:childElementIds` and `Group.children` on the snapshot, cycle-safe) is locked.
    pub(crate) fn target_closure_has_locked(&self, root_id: &str) -> bool {
        if self.is_spatial_id_locked(root_id) {
            return true;
        }
        let mut visited: HashSet<&str> = HashSet::from([root_id]);
        let mut queue: VecDeque<&str> = VecDeque::from([root_id]);
        while let Some(cur) = queue.pop_front() {
            if self.is_spatial_id_locked(cur) {
                return true;
            }
            if let Some(node) = self.snap.block(cur)
                && matches!(node.content, BlockContent::Frame { .. })
                && let Some(children) = node
                    .props
                    .get("prop:childElementIds")
                    .and_then(serde_json::Value::as_object)
            {
                for cid in children.keys() {
                    if visited.insert(cid.as_str()) {
                        queue.push_back(cid.as_str());
                    }
                }
            }
            if let Some((_, el)) = crate::edgeless::find_surface_element(self.snap, cur)
                && let SurfaceElementKind::Group { children, .. } = &el.kind
            {
                for cid in children {
                    if visited.insert(cid.as_str()) {
                        queue.push_back(cid.as_str());
                    }
                }
            }
        }
        false
    }

    /// Returns `true` when `block_id` itself, any Surface Group containing it, or any ancestor
    /// block up to the root (including an enclosing `affine:note` or its Surface Group) is locked.
    pub(crate) fn is_block_locked(&self, block_id: &str) -> bool {
        if self.snap.root.is_none() {
            return false;
        }
        let mut cur = block_id;
        loop {
            if self.node_or_group_is_locked(cur) {
                return true;
            }
            match self.snap.parent_of(cur) {
                Some((parent, _)) => cur = parent.id.as_str(),
                None => return false,
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RangeLockWalk {
    Before,
    Inside,
    Done,
    FoundLocked,
}

pub(crate) fn any_locked_in_subtree(node: &BlockNode, index: &SnapshotLockIndex<'_>) -> bool {
    if node_locked_by_self(node) || index.node_or_group_is_locked(node.id.as_str()) {
        return true;
    }
    node.children
        .iter()
        .any(|c| any_locked_in_subtree(c, index))
}

pub(crate) fn cross_block_selection_touches_locked(
    snap: &PageSnapshot,
    index: &SnapshotLockIndex<'_>,
    a: &str,
    b: &str,
) -> bool {
    // Fast path: anchor and focus are siblings under the same parent (common case).
    // Endpoints `a` and `b` were already checked by `is_block_locked`, so only check `lo..hi`
    // (avoiding unrelated locked descendants hanging off the trailing endpoint `hi`).
    if let (Some((pa, ia)), Some((pb, ib))) = (snap.parent_of(a), snap.parent_of(b))
        && pa.id == pb.id
    {
        let (lo, hi) = if ia <= ib { (ia, ib) } else { (ib, ia) };
        return pa.children[lo..hi]
            .iter()
            .any(|child| any_locked_in_subtree(child, index));
    }
    // Cross-parent selection: zero-allocation streaming DFS between `a` and `b`.
    let Some(root) = snap.root.as_ref() else {
        return false;
    };
    fn dfs<'n>(
        node: &'n BlockNode,
        a: &str,
        b: &str,
        index: &SnapshotLockIndex<'_>,
        started_with: &mut Option<&'n str>,
        state: &mut RangeLockWalk,
    ) {
        if matches!(*state, RangeLockWalk::Done | RangeLockWalk::FoundLocked) {
            return;
        }
        let id = node.id.as_str();
        let is_endpoint = id == a || id == b;
        let just_entered = if is_endpoint && *state == RangeLockWalk::Before {
            *started_with = Some(id);
            *state = RangeLockWalk::Inside;
            true
        } else {
            false
        };
        if *state == RangeLockWalk::Inside
            && (node_locked_by_self(node) || index.node_or_group_is_locked(id))
        {
            *state = RangeLockWalk::FoundLocked;
            return;
        }
        if !just_entered
            && is_endpoint
            && *state == RangeLockWalk::Inside
            && *started_with != Some(id)
        {
            *state = RangeLockWalk::Done;
            return;
        }
        for child in &node.children {
            dfs(child, a, b, index, started_with, state);
            if matches!(*state, RangeLockWalk::Done | RangeLockWalk::FoundLocked) {
                return;
            }
        }
    }
    let mut started_with = None;
    let mut state = RangeLockWalk::Before;
    dfs(root, a, b, index, &mut started_with, &mut state);
    state == RangeLockWalk::FoundLocked
}

impl PlaygroundView {
    /// Returns `true` when `block_id` itself or any ancestor block up to the root (including an
    /// enclosing `affine:note` or any Surface Group containing that note) is locked.
    pub(crate) fn is_block_locked_in_subtree(&self, block_id: &str) -> bool {
        self.snapshot
            .as_deref()
            .is_some_and(|snap| SnapshotLockIndex::new(snap).is_block_locked(block_id))
    }

    /// Returns `true` when the active text selection, block selection, or focused table cell
    /// touches any block inside a locked note or locked surface group.
    pub(crate) fn is_active_selection_in_locked_subtree(&self) -> bool {
        let Some(snap) = self.snapshot.as_deref() else {
            return false;
        };
        let index = SnapshotLockIndex::new(snap);
        if let Some(sel) = self.editor.selection.as_ref() {
            if index.is_block_locked(&sel.anchor.block_id)
                || index.is_block_locked(&sel.focus.block_id)
            {
                return true;
            }
            if sel.anchor.block_id != sel.focus.block_id
                && cross_block_selection_touches_locked(
                    snap,
                    &index,
                    &sel.anchor.block_id,
                    &sel.focus.block_id,
                )
            {
                return true;
            }
        }
        if self
            .editor
            .block_selection
            .iter()
            .any(|id| index.is_block_locked(id))
        {
            return true;
        }
        if self
            .table_cell
            .as_ref()
            .is_some_and(|cell| index.is_block_locked(&cell.block_id))
        {
            return true;
        }
        false
    }

    /// Unified write gate for `editor_session`: true when the active view mode is read-only OR
    /// the active text/block/table selection touches a locked subtree.
    pub(crate) fn is_editor_write_blocked(&self) -> bool {
        self.active_mode_readonly() || self.is_active_selection_in_locked_subtree()
    }

    /// Unified write gate for a specific block ID.
    pub(crate) fn is_block_write_blocked(&self, block_id: &str) -> bool {
        self.active_mode_readonly() || self.is_block_locked_in_subtree(block_id)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use blocksuite_playground_doc::schema::{
        BlockSpec, DatabaseColumnSpec, DatabaseSpec, ParagraphType, SurfaceElementSpec,
    };
    use ui::{AppContext, Application, HeadlessPlatform};
    use y_octo::{Any, SessionValue};

    use super::*;
    use crate::editor_session::EditRejected;

    #[test]
    fn locked_note_and_group_block_editor_and_database_writes_while_unlocked_note_stays_writable() {
        let app =
            Application::with_platform(HeadlessPlatform::new(1280, 800, 1.0)).run_embedded(|cx| {
                crate::register_bundled_fonts(cx).unwrap();
            });
        app.update(|cx| {
            let view = cx.new(PlaygroundView::new);
            view.update(cx, |v, cx| {
                let page = v.page_mut().unwrap();
                let root_id = page.read_page_snapshot().unwrap().root.unwrap().id;

                // 1. Directly locked note with a paragraph and a database.
                page.add_block(
                    "note-locked",
                    BlockSpec::Note { xywh: None },
                    Some(&root_id),
                    None,
                    10,
                )
                .unwrap();
                page.set_block_prop(
                    "note-locked",
                    "prop:lockedBySelf",
                    SessionValue::Any(Any::True),
                    11,
                )
                .unwrap();
                page.add_block(
                    "p-locked",
                    BlockSpec::Paragraph {
                        paragraph_type: ParagraphType::Text,
                        text: "Locked text".into(),
                    },
                    Some("note-locked"),
                    None,
                    12,
                )
                .unwrap();
                page.add_block(
                    "db-locked",
                    BlockSpec::Database(DatabaseSpec {
                        title: "Locked DB".into(),
                        columns: vec![DatabaseColumnSpec {
                            id: "title".into(),
                            name: "Title".into(),
                            column_type: "title".into(),
                            data: serde_json::json!({}),
                        }],
                        views: vec![],
                        cells: Default::default(),
                    }),
                    Some("note-locked"),
                    None,
                    13,
                )
                .unwrap();

                // 2. Note inside a locked Surface Group.
                page.add_block(
                    "note-grouped",
                    BlockSpec::Note { xywh: None },
                    Some(&root_id),
                    None,
                    14,
                )
                .unwrap();
                page.add_block(
                    "p-grouped",
                    BlockSpec::Paragraph {
                        paragraph_type: ParagraphType::Text,
                        text: "Grouped text".into(),
                    },
                    Some("note-grouped"),
                    None,
                    15,
                )
                .unwrap();
                let snap = page.read_page_snapshot().unwrap();
                let surf_id = snap
                    .root
                    .as_ref()
                    .unwrap()
                    .children
                    .iter()
                    .find(|n| matches!(n.content, BlockContent::Surface { .. }))
                    .map(|n| n.id.clone());
                let surf_id = match surf_id {
                    Some(id) => id,
                    None => {
                        page.add_block("surf-1", BlockSpec::Surface, Some(&root_id), None, 16)
                            .unwrap();
                        "surf-1".into()
                    }
                };
                page.add_surface_element(
                    &surf_id,
                    "grp-locked",
                    "a0",
                    SurfaceElementSpec::Group {
                        seed: 1,
                        title: "Locked Group".into(),
                        children: vec!["note-grouped".into()],
                    },
                    17,
                )
                .unwrap();
                page.set_surface_element_field(
                    &surf_id,
                    "grp-locked",
                    "lockedBySelf",
                    SessionValue::Any(Any::True),
                    18,
                )
                .unwrap();

                // 3. Unlocked sibling note with paragraph and database.
                page.add_block(
                    "note-open",
                    BlockSpec::Note { xywh: None },
                    Some(&root_id),
                    None,
                    19,
                )
                .unwrap();
                page.add_block(
                    "p-open",
                    BlockSpec::Paragraph {
                        paragraph_type: ParagraphType::Text,
                        text: "Open text".into(),
                    },
                    Some("note-open"),
                    None,
                    20,
                )
                .unwrap();
                page.add_block(
                    "db-open",
                    BlockSpec::Database(DatabaseSpec {
                        title: "Open DB".into(),
                        columns: vec![DatabaseColumnSpec {
                            id: "title".into(),
                            name: "Title".into(),
                            column_type: "title".into(),
                            data: serde_json::json!({}),
                        }],
                        views: vec![],
                        cells: Default::default(),
                    }),
                    Some("note-open"),
                    None,
                    21,
                )
                .unwrap();

                v.snapshot = v
                    .page()
                    .and_then(|p| p.read_page_snapshot().ok())
                    .map(Arc::new);

                // Single-source subtree lock checks.
                assert!(v.is_block_locked_in_subtree("note-locked"));
                assert!(v.is_block_locked_in_subtree("p-locked"));
                assert!(v.is_block_locked_in_subtree("db-locked"));
                assert!(v.is_block_locked_in_subtree("note-grouped"));
                assert!(v.is_block_locked_in_subtree("p-grouped"));
                assert!(!v.is_block_locked_in_subtree("note-open"));
                assert!(!v.is_block_locked_in_subtree("p-open"));
                assert!(!v.is_block_locked_in_subtree("db-open"));

                // Database block write gate blocks locked DB and allows open DB.
                assert!(v.is_database_block_write_readonly("db-locked"));
                assert!(!v.is_database_block_write_readonly("db-open"));

                // `edit_page_with_group` rejects edits inside locked note or locked group,
                // while allowing edits inside the unlocked note.
                let err_locked = v.edit_page_with_group(None, cx, |page| {
                    page.splice_editable_text("p-locked", &[(0..0, "X")], 30)?;
                    Ok(())
                });
                assert!(matches!(err_locked, Err(EditRejected::ReadOnly)));

                let err_grouped = v.edit_page_with_group(None, cx, |page| {
                    page.splice_editable_text("p-grouped", &[(0..0, "Y")], 31)?;
                    Ok(())
                });
                assert!(matches!(err_grouped, Err(EditRejected::ReadOnly)));

                let ok_open = v.edit_page_with_group(None, cx, |page| {
                    page.splice_editable_text("p-open", &[(0..0, "Z")], 32)?;
                    Ok(())
                });
                assert!(ok_open.is_ok());

                // Active selection write gate follows locked subtree.
                v.editor.selection = Some(crate::editor_session::DocumentSelection::caret(
                    crate::editor_session::DocPoint::new("p-locked", 0),
                ));
                assert!(v.is_editor_write_blocked());

                v.editor.selection = Some(crate::editor_session::DocumentSelection::caret(
                    crate::editor_session::DocPoint::new("p-open", 0),
                ));
                assert!(!v.is_editor_write_blocked());

                // Deleting a locked block is still rejected, while explicitly unlocking succeeds.
                let err_del = v.edit_page_with_group(None, cx, |page| {
                    page.delete_block_subtree("note-locked", "p-locked", 33)?;
                    Ok(())
                });
                assert!(matches!(err_del, Err(EditRejected::ReadOnly)));

                let ok_unlock = v.edit_page_with_group(None, cx, |page| {
                    page.set_block_prop(
                        "note-locked",
                        "prop:lockedBySelf",
                        SessionValue::Any(Any::False),
                        34,
                    )?;
                    Ok(())
                });
                assert!(ok_unlock.is_ok());
                assert!(!v.is_block_locked_in_subtree("p-locked"));
                assert!(!v.is_database_block_write_readonly("db-locked"));
            });
        });
    }

    #[test]
    fn block_selection_undo_preserves_selection_on_empty_stack_and_clears_on_commit() {
        use ui::{
            Bounds, KeyDownEvent, Keystroke, Modifiers, WindowBounds, WindowOptions, point, px,
            size,
        };

        let app =
            Application::with_platform(HeadlessPlatform::new(1280, 800, 1.0)).run_embedded(|cx| {
                crate::register_bundled_fonts(cx).unwrap();
            });
        let win = app.update(|cx| {
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        point(px(0.0), px(0.0)),
                        size(px(1280.0), px(800.0)),
                    ))),
                    ..Default::default()
                },
                |_, cx| cx.new(PlaygroundView::new),
            )
            .unwrap()
        });

        let mod_z = KeyDownEvent {
            keystroke: Keystroke {
                key: "z".into(),
                modifiers: Modifiers {
                    platform: cfg!(target_os = "macos"),
                    control: !cfg!(target_os = "macos"),
                    ..Default::default()
                },
                ..Default::default()
            },
            is_held: false,
            prefer_character_input: false,
        };

        app.update(|cx| {
            win.update(cx, |v, w, cx| {
                let page = v.page_mut().unwrap();
                let root_id = page.read_page_snapshot().unwrap().root.unwrap().id;
                page.add_block(
                    "note-u",
                    BlockSpec::Note { xywh: None },
                    Some(&root_id),
                    None,
                    10,
                )
                .unwrap();
                page.add_block(
                    "p-u",
                    BlockSpec::Paragraph {
                        paragraph_type: ParagraphType::Text,
                        text: "hello".into(),
                    },
                    Some("note-u"),
                    None,
                    11,
                )
                .unwrap();
                page.clear_undo_history().unwrap();
                v.snapshot = v
                    .page()
                    .and_then(|p| p.read_page_snapshot().ok())
                    .map(Arc::new);

                // 1. Empty undo stack: Mod+Z preserves block_selection.
                v.set_block_selection(vec!["p-u".into()], false, w, cx);
                assert_eq!(v.editor.block_selection, vec!["p-u".to_string()]);
                assert!(v.handle_block_selection_key(&mod_z, w, cx).unwrap());
                assert_eq!(
                    v.editor.block_selection,
                    vec!["p-u".to_string()],
                    "empty undo stack must preserve block selection"
                );

                // 2. Real tracked edit followed by block selection: Mod+Z commits undo and clears
                //    block_selection so text + block dual selection cannot coexist.
                v.editor.selection = Some(crate::editor_session::DocumentSelection::caret(
                    crate::editor_session::DocPoint::new("p-u", 5),
                ));
                v.edit_page_with_group(None, cx, |page| {
                    page.splice_editable_text("p-u", &[(5..5, "!")], 20)?;
                    Ok(())
                })
                .unwrap();
                v.set_block_selection(vec!["p-u".into()], false, w, cx);
                assert_eq!(v.editor.block_selection, vec!["p-u".to_string()]);
                assert!(v.handle_block_selection_key(&mod_z, w, cx).unwrap());
                assert!(
                    v.editor.block_selection.is_empty(),
                    "committed undo must clear block selection to prevent dual selection"
                );
                assert_eq!(v.block_text("p-u"), Some("hello"));
            })
            .unwrap()
        });
    }

    #[test]
    fn table_and_caption_commit_preedit_hover_add_and_enter_split_respect_locks() {
        use blocksuite_editor::overlays::{
            InlineCaptionEditor, InlineTableCell, TableAddDrag, TableAddDragKind,
        };
        use ui::{
            Bounds, KeyDownEvent, Keystroke, Modifiers, WindowBounds, WindowOptions, point, px,
            size,
        };

        use crate::overlays::InlineTargetEnd;

        let app =
            Application::with_platform(HeadlessPlatform::new(1280, 800, 1.0)).run_embedded(|cx| {
                crate::register_bundled_fonts(cx).unwrap();
            });
        let win = app.update(|cx| {
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        point(px(0.0), px(0.0)),
                        size(px(1280.0), px(800.0)),
                    ))),
                    ..Default::default()
                },
                |_, cx| cx.new(PlaygroundView::new),
            )
            .unwrap()
        });

        let enter_key = KeyDownEvent {
            keystroke: Keystroke {
                key: "enter".into(),
                modifiers: Modifiers::default(),
                ..Default::default()
            },
            is_held: false,
            prefer_character_input: false,
        };

        app.update(|cx| {
            win.update(cx, |v, w, cx| {
                let page = v.page_mut().unwrap();
                let root_id = page.read_page_snapshot().unwrap().root.unwrap().id;
                let snap = page.read_page_snapshot().unwrap();
                let surf_id = snap
                    .root
                    .as_ref()
                    .unwrap()
                    .children
                    .iter()
                    .find(|n| matches!(n.content, BlockContent::Surface { .. }))
                    .map(|n| n.id.clone())
                    .unwrap_or_else(|| {
                        page.add_block("surf-tc", BlockSpec::Surface, Some(&root_id), None, 9)
                            .unwrap();
                        "surf-tc".into()
                    });

                for (note_id, tbl_id, img_id, ts) in [
                    ("note-tc-locked", "tbl-locked", "img-locked", 10u64),
                    ("note-tc-grouped", "tbl-grouped", "img-grouped", 20u64),
                    ("note-tc-open", "tbl-open", "img-open", 30u64),
                ] {
                    page.add_block(
                        note_id,
                        BlockSpec::Note { xywh: None },
                        Some(&root_id),
                        None,
                        ts,
                    )
                    .unwrap();
                    page.add_block(
                        tbl_id,
                        BlockSpec::Table {
                            rows: vec![vec!["Cell".into()]],
                        },
                        Some(note_id),
                        None,
                        ts + 1,
                    )
                    .unwrap();
                    page.add_block(
                        img_id,
                        BlockSpec::Image {
                            source_id: "src".into(),
                            caption: "Cap".into(),
                            width: 200.0,
                            height: 100.0,
                            xywh: None,
                        },
                        Some(note_id),
                        None,
                        ts + 2,
                    )
                    .unwrap();
                }

                // Direct Note lock + Surface Group lock.
                page.set_block_prop(
                    "note-tc-locked",
                    "prop:lockedBySelf",
                    SessionValue::Any(Any::True),
                    40,
                )
                .unwrap();
                page.add_surface_element(
                    &surf_id,
                    "grp-tc-locked",
                    "a0",
                    SurfaceElementSpec::Group {
                        seed: 2,
                        title: "Locked TC Group".into(),
                        children: vec!["note-tc-grouped".into()],
                    },
                    41,
                )
                .unwrap();
                page.set_surface_element_field(
                    &surf_id,
                    "grp-tc-locked",
                    "lockedBySelf",
                    SessionValue::Any(Any::True),
                    42,
                )
                .unwrap();

                v.snapshot = v
                    .page()
                    .and_then(|p| p.read_page_snapshot().ok())
                    .map(Arc::new);

                let table_cell_text =
                    |v: &PlaygroundView, tbl_id: &str| -> (usize, String, String, String) {
                        let snap = v.page().unwrap().read_page_snapshot().unwrap();
                        let BlockContent::Table(t) = &snap.block(tbl_id).unwrap().content else {
                            panic!("expected table");
                        };
                        let r = t.rows[0].row_id.clone();
                        let c = t.columns[0].column_id.clone();
                        let txt = t
                            .cells
                            .get(&(r.clone(), c.clone()))
                            .unwrap()
                            .text
                            .plain
                            .clone();
                        (t.rows.len(), r, c, txt)
                    };
                let image_caption = |v: &PlaygroundView, img_id: &str| -> String {
                    let snap = v.page().unwrap().read_page_snapshot().unwrap();
                    match &snap.block(img_id).unwrap().content {
                        BlockContent::Image { caption, .. } => caption.clone(),
                        _ => panic!("expected image"),
                    }
                };
                let note_child_count = |v: &PlaygroundView, note_id: &str| -> usize {
                    let snap = v.page().unwrap().read_page_snapshot().unwrap();
                    snap.block(note_id).unwrap().children.len()
                };

                for (note_id, tbl_id, img_id, expect_locked) in [
                    ("note-tc-locked", "tbl-locked", "img-locked", true),
                    ("note-tc-grouped", "tbl-grouped", "img-grouped", true),
                    ("note-tc-open", "tbl-open", "img-open", false),
                ] {
                    // 1. Table CommitPreedit.
                    let (_, row_id, col_id, before_cell) = table_cell_text(v, tbl_id);
                    let mut cell =
                        InlineTableCell::new(tbl_id.into(), row_id, col_id, before_cell.clone());
                    cell.input.mark(None, "IME", None);
                    v.table_cell = Some(cell);
                    v.finish_inline_targets(InlineTargetEnd::CommitPreedit, Some(w), Some(cx));
                    let (_, _, _, after_cell) = table_cell_text(v, tbl_id);
                    if expect_locked {
                        assert_eq!(
                            after_cell, before_cell,
                            "{tbl_id} CommitPreedit must not write"
                        );
                    } else {
                        assert!(
                            after_cell.contains("IME"),
                            "{tbl_id} CommitPreedit should commit"
                        );
                    }

                    // 2. Table hover add-row drag with `table_cell == None`.
                    assert!(v.table_cell.is_none());
                    let rows_before = table_cell_text(v, tbl_id).0;
                    v.overlays.table_hover.add_drag = Some(TableAddDrag {
                        block_id: tbl_id.into(),
                        kind: TableAddDragKind::Row,
                        start_screen: (0.0, 0.0),
                        preview_rows: 1,
                        preview_cols: 0,
                        moved: false,
                    });
                    v.finish_table_add_drag(w, cx);
                    let rows_after = table_cell_text(v, tbl_id).0;
                    if expect_locked {
                        assert_eq!(
                            rows_after, rows_before,
                            "{tbl_id} hover add row must not write"
                        );
                    } else {
                        assert_eq!(
                            rows_after,
                            rows_before + 1,
                            "{tbl_id} hover add row should append"
                        );
                    }

                    // 3. Caption CommitPreedit.
                    let cap_before = image_caption(v, img_id);
                    let mut ed = InlineCaptionEditor::new(img_id.into(), cap_before.clone());
                    ed.input.mark(None, "IME", None);
                    v.caption_editor = Some(ed);
                    v.finish_inline_targets(InlineTargetEnd::CommitPreedit, Some(w), Some(cx));
                    let cap_after = image_caption(v, img_id);
                    if expect_locked {
                        assert_eq!(
                            cap_after, cap_before,
                            "{img_id} caption CommitPreedit must not write"
                        );
                    } else {
                        assert!(
                            cap_after.contains("IME"),
                            "{img_id} caption CommitPreedit should commit"
                        );
                    }

                    // 4. Caption Enter split into sibling paragraph.
                    let children_before = note_child_count(v, note_id);
                    let cap_before_split = image_caption(v, img_id);
                    let mut ed = InlineCaptionEditor::new(img_id.into(), cap_before_split.clone());
                    ed.input.select(1..1);
                    v.caption_editor = Some(ed);
                    assert!(v.caption_editor_key_down(&enter_key, w, cx));
                    let children_after = note_child_count(v, note_id);
                    let cap_after_split = image_caption(v, img_id);
                    if expect_locked {
                        assert_eq!(
                            children_after, children_before,
                            "{img_id} Enter must not split"
                        );
                        assert_eq!(cap_after_split, cap_before_split);
                    } else {
                        assert_eq!(
                            children_after,
                            children_before + 1,
                            "{img_id} Enter should split"
                        );
                    }
                }
            })
            .unwrap()
        });
    }
}
