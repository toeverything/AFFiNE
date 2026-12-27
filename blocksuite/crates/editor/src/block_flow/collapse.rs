//! Fold state of the page view: the document's `prop:collapsed` together with the
//! local-only sets of [`BlockFlow`].

use std::collections::BTreeSet;
use std::ops::ControlFlow;

use blocksuite_playground_doc::{
    read::{BlockContent, BlockNode, PageSnapshot, active_transcription_child},
    schema::ParagraphType,
};

use crate::overlays::covering_collapsed_headings_for_slot;

use super::{BlockFlow, FlowPass};

/// Whether the view hides the blocks below `node`.
pub(super) fn is_folded(
    node: &BlockNode,
    local_collapsed: &BTreeSet<String>,
    local_expanded: &BTreeSet<String>,
) -> bool {
    match &node.content {
        BlockContent::Paragraph {
            kind: ParagraphType::Text | ParagraphType::Quote,
            ..
        } => !node.children.is_empty() && local_collapsed.contains(&node.id),
        BlockContent::Paragraph { collapsed, .. } | BlockContent::List { collapsed, .. } => {
            *collapsed && !local_expanded.contains(&node.id)
        }
        _ => false,
    }
}

/// Each Page note has its own flow and heading folds.
pub(super) fn page_flow_sections(root: &BlockNode) -> impl Iterator<Item = &[BlockNode]> {
    root.children.iter().filter_map(|child| {
        if child.is_edgeless_only() {
            return None;
        }
        match &child.content {
            BlockContent::Note { hidden: true, .. } => None,
            BlockContent::Note { .. } => Some(child.children.as_slice()),
            _ => Some(std::slice::from_ref(child)),
        }
    })
}

/// Push the `(parent, child slot)` steps from `node` down to block `id`.
fn path_to<'a>(node: &'a BlockNode, id: &str, path: &mut Vec<(&'a BlockNode, usize)>) -> bool {
    for (slot, child) in node.children.iter().enumerate() {
        path.push((node, slot));
        if child.id == id || path_to(child, id, path) {
            return true;
        }
        path.pop();
    }
    false
}

impl FlowPass<'_> {
    pub(super) fn folded(&self, node: &BlockNode) -> bool {
        is_folded(node, self.local_collapsed, self.local_expanded)
    }
}

impl BlockFlow {
    /// Open, in local view state only, each fold that hides one of `block_ids`: an ancestor
    /// in `local_collapsed`, a collapsed `List` or heading ancestor, and each collapsed
    /// heading whose section covers the block or one of its ancestors. A collapsed target
    /// stays collapsed. Returns whether the view state changed, so the caller must lay the
    /// page out again.
    pub fn reveal_collapsed_ancestors(
        &mut self,
        snapshot: &PageSnapshot,
        block_ids: &[String],
    ) -> bool {
        let Some(root) = &snapshot.root else {
            return false;
        };
        let mut changed = false;
        for id in block_ids {
            let mut path = Vec::new();
            // A block that Page mode never lays out has no fold to open.
            let unreachable = |(parent, slot): &(&BlockNode, usize)| {
                parent.children[*slot].is_edgeless_only()
                    || matches!(
                        parent.content,
                        BlockContent::Note { hidden: true, .. }
                            | BlockContent::Database(_)
                            | BlockContent::Unknown(_)
                    )
            };
            if !path_to(root, id, &mut path) || path.iter().any(unreachable) {
                continue;
            }
            for (parent, slot) in path {
                match &parent.content {
                    BlockContent::Paragraph {
                        kind: ParagraphType::Text | ParagraphType::Quote,
                        ..
                    } => changed |= self.local_collapsed.remove(&parent.id),
                    BlockContent::Paragraph {
                        collapsed: true, ..
                    }
                    | BlockContent::List {
                        collapsed: true, ..
                    } => changed |= self.local_expanded.insert(parent.id.clone()),
                    _ => {}
                }
                // The level of the child keeps a collapsed heading target out of the result:
                // only a heading of a higher rank covers it.
                for heading in covering_collapsed_headings_for_slot(
                    &parent.children,
                    slot,
                    parent.children[slot].heading_level(),
                    |_| false,
                ) {
                    changed |= self.local_expanded.insert(heading);
                }
            }
        }
        changed
    }

    /// Visit the visible blocks of `scope` in live document order using the same fold and
    /// visibility rules as layout: `local_collapsed`, `local_expanded`, per-note heading
    /// fold scopes, `is_edgeless_only`, `Transcription` pass-through, `Attachment` children,
    /// and stopping at `Database`/`Unknown` children.
    pub fn visit_visible_nodes<'a>(
        &self,
        snapshot: &'a PageSnapshot,
        scope: &crate::editor_session::ContentScope<'_>,
        show_title: bool,
        mut visit: impl FnMut(&'a BlockNode) -> ControlFlow<()>,
    ) -> ControlFlow<()> {
        fn collect<'a>(
            nodes: &'a [BlockNode],
            local_collapsed: &BTreeSet<String>,
            local_expanded: &BTreeSet<String>,
            visit: &mut impl FnMut(&'a BlockNode) -> ControlFlow<()>,
        ) -> ControlFlow<()> {
            let mut folded_heading: Option<u8> = None;
            for node in nodes {
                if let Some(level) = folded_heading {
                    match node.heading_level() {
                        Some(next) if next <= level => folded_heading = None,
                        _ => continue,
                    }
                }
                if node.is_edgeless_only() {
                    continue;
                }
                if matches!(node.content, BlockContent::Transcription(_)) {
                    for child in &node.children {
                        collect(
                            std::slice::from_ref(child),
                            local_collapsed,
                            local_expanded,
                            visit,
                        )?;
                    }
                    continue;
                }
                visit(node)?;
                let folded = is_folded(node, local_collapsed, local_expanded);
                if folded && let Some(level) = node.heading_level() {
                    folded_heading = Some(level);
                }
                if matches!(node.content, BlockContent::Attachment { .. }) {
                    if !node.content.attachment_hides_children()
                        && let Some(tr) = active_transcription_child(node)
                    {
                        collect(
                            std::slice::from_ref(tr),
                            local_collapsed,
                            local_expanded,
                            visit,
                        )?;
                    }
                } else {
                    let shows_children = match &node.content {
                        BlockContent::Database(_) | BlockContent::Unknown(_) => false,
                        _ => !folded,
                    };
                    if shows_children && !node.children.is_empty() {
                        collect(&node.children, local_collapsed, local_expanded, visit)?;
                    }
                }
            }
            ControlFlow::Continue(())
        }

        let Some(root) = snapshot.root.as_ref() else {
            return ControlFlow::Continue(());
        };
        if show_title {
            visit(root)?;
        }
        match scope {
            crate::editor_session::ContentScope::Page => {
                for section in page_flow_sections(root) {
                    collect(
                        section,
                        &self.local_collapsed,
                        &self.local_expanded,
                        &mut visit,
                    )?;
                }
            }
            crate::editor_session::ContentScope::SpatialBlock(id) => {
                if let Some(node) = root.walk().find(|node| node.id == *id) {
                    collect(
                        &node.children,
                        &self.local_collapsed,
                        &self.local_expanded,
                        &mut visit,
                    )?;
                }
            }
        }
        ControlFlow::Continue(())
    }

    /// Return the visible blocks of `scope` in live document order using the same fold and
    /// visibility rules as layout.
    pub fn visible_nodes<'a>(
        &self,
        snapshot: &'a PageSnapshot,
        scope: &crate::editor_session::ContentScope<'_>,
        show_title: bool,
    ) -> Vec<&'a BlockNode> {
        let mut out = Vec::new();
        let _ = self.visit_visible_nodes(snapshot, scope, show_title, |node| {
            out.push(node);
            ControlFlow::Continue(())
        });
        out
    }

    /// Drop each `local_expanded` id that the document deleted or no longer collapses, so a
    /// later collapse of that block shows.
    pub(super) fn prune_local_expanded(&mut self, snapshot: &PageSnapshot) {
        self.local_expanded.retain(|id| {
            snapshot.block(id).is_some_and(|node| {
                matches!(
                    node.content,
                    BlockContent::Paragraph {
                        collapsed: true,
                        ..
                    } | BlockContent::List {
                        collapsed: true,
                        ..
                    }
                )
            })
        });
    }
}

#[cfg(test)]
mod tests {
    use blocksuite_playground_doc::{read::NoteDisplayMode, schema::ListType};

    use super::*;

    fn node(id: &str, content: BlockContent, children: Vec<BlockNode>) -> BlockNode {
        BlockNode {
            id: id.into(),
            flavour: String::new(),
            version: None,
            content,
            props: Default::default(),
            children,
        }
    }

    fn para(id: &str, kind: ParagraphType, collapsed: bool, children: Vec<BlockNode>) -> BlockNode {
        let content = BlockContent::Paragraph {
            kind,
            text: Default::default(),
            collapsed,
            text_align: None,
        };
        node(id, content, children)
    }

    fn toggle(id: &str, collapsed: bool, children: Vec<BlockNode>) -> BlockNode {
        let content = BlockContent::List {
            kind: ListType::Toggle,
            checked: false,
            collapsed,
            text: Default::default(),
            order: None,
            numbered_index: None,
            text_align: None,
        };
        node(id, content, children)
    }

    fn page(children: Vec<BlockNode>) -> PageSnapshot {
        let title = Default::default();
        PageSnapshot {
            doc_id: "doc".into(),
            surface_ref_registration: Default::default(),
            root: Some(node("page", BlockContent::Page { title }, children)),
            detached: vec![],
            lookup: Default::default(),
        }
    }

    fn text(id: &str, children: Vec<BlockNode>) -> BlockNode {
        para(id, ParagraphType::Text, false, children)
    }

    /// A hidden note holds `hidden`. `h1` (collapsed) covers `under-h1`, `h2` (collapsed, with child `h2-child`) and
    /// `under-h2`; `list` (collapsed) holds `quote` (locally collapsed) over `deep`.
    fn sample() -> PageSnapshot {
        page(vec![
            text("intro", vec![]),
            node(
                "hidden-note",
                BlockContent::Note {
                    display_mode: NoteDisplayMode::Both,
                    xywh: String::new(),
                    background: Default::default(),
                    hidden: true,
                },
                vec![toggle("hidden-list", true, vec![text("hidden", vec![])])],
            ),
            para("h1", ParagraphType::H1, true, vec![]),
            text("under-h1", vec![]),
            para(
                "h2",
                ParagraphType::H2,
                true,
                vec![text("h2-child", vec![])],
            ),
            text("under-h2", vec![]),
            para("h1-open", ParagraphType::H1, false, vec![]),
            toggle(
                "list",
                true,
                vec![para(
                    "quote",
                    ParagraphType::Quote,
                    false,
                    vec![text("deep", vec![])],
                )],
            ),
        ])
    }

    #[test]
    fn reveal_opens_only_the_folds_that_hide_the_target() {
        let snapshot = sample();
        for (target, changed, expanded, still_collapsed) in [
            ("intro", false, &[][..], &["quote"][..]),
            ("under-h1", true, &["h1"], &["quote"]),
            // A collapsed heading target stays collapsed below its opened section.
            ("h2", true, &["h1"], &["quote"]),
            ("h2-child", true, &["h1", "h2"], &["quote"]),
            ("under-h2", true, &["h1", "h2"], &["quote"]),
            ("h1-open", false, &[], &["quote"]),
            ("list", false, &[], &["quote"]),
            ("quote", true, &["list"], &["quote"]),
            ("deep", true, &["list"], &[]),
            ("missing", false, &[], &["quote"]),
            ("hidden", false, &[], &["quote"]),
        ] {
            let mut flow = BlockFlow::new();
            flow.local_collapsed.insert("quote".into());
            let ids = [target.to_string()];
            assert_eq!(
                flow.reveal_collapsed_ancestors(&snapshot, &ids),
                changed,
                "{target}"
            );
            let set = |ids: &[&str]| ids.iter().map(|id| id.to_string()).collect::<BTreeSet<_>>();
            assert_eq!(flow.local_expanded, set(expanded), "{target}");
            assert_eq!(flow.local_collapsed, set(still_collapsed), "{target}");
            assert!(
                !flow.reveal_collapsed_ancestors(&snapshot, &ids),
                "{target}: a second reveal changes nothing"
            );
        }
    }

    #[test]
    fn local_expanded_overrides_the_document_fold_until_pruned() {
        let snapshot = sample();
        let root = snapshot.root.as_ref().expect("root");
        let mut flow = BlockFlow::new();
        flow.local_collapsed.insert("quote".into());
        let folded = |flow: &BlockFlow, id: &str| {
            let node = root.walk().find(|node| node.id == id).expect("node");
            is_folded(node, &flow.local_collapsed, &flow.local_expanded)
        };
        for (id, expected) in [
            ("h1", true),
            ("h2", true),
            ("h1-open", false),
            ("list", true),
            ("quote", true),
            ("intro", false),
        ] {
            assert_eq!(folded(&flow, id), expected, "{id}");
        }
        flow.reveal_collapsed_ancestors(&snapshot, &["deep".into(), "h2-child".into()]);
        for id in ["h1", "h2", "list", "quote"] {
            assert!(!folded(&flow, id), "{id}");
        }

        // The document expands `h1` and deletes `list`: only the live override stays.
        flow.local_expanded.insert("intro".into());
        let edited = page(vec![
            text("intro", vec![]),
            para("h1", ParagraphType::H1, false, vec![]),
            para("h2", ParagraphType::H2, true, vec![]),
        ]);
        flow.prune_local_expanded(&edited);
        assert_eq!(flow.local_expanded, BTreeSet::from(["h2".to_string()]));
        // A different document keeps no override.
        flow.prune_local_expanded(&page(vec![]));
        assert!(flow.local_expanded.is_empty());
    }

    fn visibility_fixture() -> PageSnapshot {
        use blocksuite_playground_doc::{
            read::{DatabaseData, TranscriptionData},
            schema::UnknownBlock,
        };

        let note = |id: &str, display_mode: NoteDisplayMode, hidden: bool, children| {
            node(
                id,
                BlockContent::Note {
                    display_mode,
                    xywh: String::new(),
                    background: Default::default(),
                    hidden,
                },
                children,
            )
        };
        let attachment = |id: &str, mime_type: &str, embed: bool, children| {
            node(
                id,
                BlockContent::Attachment {
                    name: id.into(),
                    size: 16,
                    mime_type: mime_type.into(),
                    source_id: "blob".into(),
                    caption: String::new(),
                    embed,
                },
                children,
            )
        };
        let transcription = |id: &str, children| {
            node(
                id,
                BlockContent::Transcription(TranscriptionData::default()),
                children,
            )
        };
        page(vec![
            note(
                "note1",
                NoteDisplayMode::Both,
                false,
                vec![
                    para("h1", ParagraphType::H1, true, vec![text("h1-kid", vec![])]),
                    text("under-h1", vec![]),
                    para("h1-open", ParagraphType::H1, false, vec![]),
                    para(
                        "quote",
                        ParagraphType::Quote,
                        false,
                        vec![text("quote-kid", vec![])],
                    ),
                    transcription("tr-direct", vec![text("tr-direct-kid", vec![])]),
                    attachment(
                        "att-audio",
                        "audio/mpeg",
                        true,
                        vec![
                            transcription("tr-old", vec![text("tr-old-kid", vec![])]),
                            transcription("tr-active", vec![text("tr-active-kid", vec![])]),
                        ],
                    ),
                    attachment(
                        "att-card",
                        "audio/mpeg",
                        false,
                        vec![transcription("tr-card", vec![text("tr-card-kid", vec![])])],
                    ),
                    node(
                        "db",
                        BlockContent::Database(DatabaseData::default()),
                        vec![text("db-row", vec![])],
                    ),
                    node(
                        "unk",
                        BlockContent::Unknown(UnknownBlock {
                            id: "unk".into(),
                            flavour: "custom:block".into(),
                            version: None,
                            children: vec![],
                            prop_keys: vec![],
                        }),
                        vec![text("unk-kid", vec![])],
                    ),
                    // A trailing collapsed heading in note1 must not fold note2's children.
                    para(
                        "h1-tail",
                        ParagraphType::H1,
                        true,
                        vec![text("h1-tail-kid", vec![])],
                    ),
                ],
            ),
            note(
                "hidden-note",
                NoteDisplayMode::Both,
                true,
                vec![text("hidden-note-kid", vec![])],
            ),
            note(
                "edgeless-only",
                NoteDisplayMode::EdgelessOnly,
                false,
                vec![text("edgeless-kid", vec![])],
            ),
            note(
                "note2",
                NoteDisplayMode::Both,
                false,
                vec![text("n2-text", vec![])],
            ),
        ])
    }

    /// Compare `visit_visible_nodes` and `visible_nodes` against fixed ground-truth ID lists
    /// across Page/SpatialBlock scopes, per-note heading fold isolation, hidden/edgeless-only
    /// notes, local fold overrides, Transcription pass-through, Attachment, Database, and Unknown.
    #[test]
    fn visit_visible_nodes_matches_visible_nodes_across_fold_and_visibility_rules() {
        use crate::editor_session::ContentScope;

        let snapshot = visibility_fixture();
        for (name, scope, show_title, collapsed, expanded, want) in [
            (
                "page default",
                ContentScope::Page,
                true,
                &["quote"][..],
                &[][..],
                &[
                    "page",
                    "h1",
                    "h1-open",
                    "quote",
                    "tr-direct-kid",
                    "att-audio",
                    "tr-active-kid",
                    "att-card",
                    "db",
                    "unk",
                    "h1-tail",
                    "n2-text",
                ][..],
            ),
            (
                "page no title and local_expanded",
                ContentScope::Page,
                false,
                &[][..],
                &["h1"][..],
                &[
                    "h1",
                    "h1-kid",
                    "under-h1",
                    "h1-open",
                    "quote",
                    "quote-kid",
                    "tr-direct-kid",
                    "att-audio",
                    "tr-active-kid",
                    "att-card",
                    "db",
                    "unk",
                    "h1-tail",
                    "n2-text",
                ][..],
            ),
            (
                "spatial note1 with title",
                ContentScope::SpatialBlock("note1"),
                true,
                &["quote"][..],
                &[][..],
                &[
                    "page",
                    "h1",
                    "h1-open",
                    "quote",
                    "tr-direct-kid",
                    "att-audio",
                    "tr-active-kid",
                    "att-card",
                    "db",
                    "unk",
                    "h1-tail",
                ][..],
            ),
            (
                "spatial note2 without title",
                ContentScope::SpatialBlock("note2"),
                false,
                &[][..],
                &[][..],
                &["n2-text"][..],
            ),
        ] {
            let mut flow = BlockFlow::new();
            flow.local_collapsed = collapsed.iter().map(|s| (*s).into()).collect();
            flow.local_expanded = expanded.iter().map(|s| (*s).into()).collect();
            let collected: Vec<&str> = flow
                .visible_nodes(&snapshot, &scope, show_title)
                .into_iter()
                .map(|n| n.id.as_str())
                .collect();
            let mut visited = Vec::new();
            let status = flow.visit_visible_nodes(&snapshot, &scope, show_title, |n| {
                visited.push(n.id.as_str());
                ControlFlow::Continue(())
            });
            assert_eq!(status, ControlFlow::Continue(()), "{name}");
            assert_eq!(visited, want, "{name}");
            assert_eq!(collected, want, "{name}");
        }
    }

    #[test]
    fn visit_visible_nodes_stops_immediately_on_break() {
        use crate::editor_session::ContentScope;

        let snapshot = visibility_fixture();
        let mut flow = BlockFlow::new();
        flow.local_expanded.insert("h1".into());
        for (name, scope, show_title) in [
            ("page", ContentScope::Page, true),
            ("spatial", ContentScope::SpatialBlock("note1"), false),
        ] {
            let full: Vec<&str> = flow
                .visible_nodes(&snapshot, &scope, show_title)
                .into_iter()
                .map(|n| n.id.as_str())
                .collect();
            assert!(full.len() >= 10, "{name}: {full:?}");
            for stop_at in 0..full.len() {
                let mut seen = Vec::new();
                let status = flow.visit_visible_nodes(&snapshot, &scope, show_title, |n| {
                    seen.push(n.id.as_str());
                    if seen.len() == stop_at + 1 {
                        ControlFlow::Break(())
                    } else {
                        ControlFlow::Continue(())
                    }
                });
                assert_eq!(status, ControlFlow::Break(()), "{name} stop_at={stop_at}");
                assert_eq!(seen, &full[..=stop_at], "{name} stop_at={stop_at}");
            }
        }
    }
}
