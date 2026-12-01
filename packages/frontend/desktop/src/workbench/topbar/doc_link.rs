use std::collections::BTreeSet;

use blocksuite_playground_doc::read::{BlockContent, BlockNode};
use playground::{BlockLink, ParsedBlockLink};
use ui::{Context, Modifiers};

use crate::{
    peek_view::PeekSelection,
    split_view::DocViewMode,
    workbench::{BlockReveal, DesktopShellView, PendingBlockLink},
};

use super::DocTarget;

#[derive(Clone, Copy)]
pub(super) enum ShareUrlBase<'a> {
    Web(&'a str),
    Native(&'a str),
    Cloud {
        origin: &'a str,
        workspace_id: &'a str,
    },
}

pub(crate) fn build_doc_link_url(
    origin: &str,
    workspace_id: &str,
    doc_id: &str,
    mode: Option<DocViewMode>,
    selection: Option<&PeekSelection>,
    web: bool,
) -> String {
    let mode = mode.map(|mode| match mode {
        DocViewMode::Page => "page",
        DocViewMode::Edgeless => "edgeless",
    });
    let (block_ids, element_ids) = selection.map_or((&[][..], &[][..]), |sel| {
        (sel.block_ids.as_slice(), sel.element_ids.as_slice())
    });
    playground::BlockLink::document_url(
        origin,
        workspace_id,
        doc_id,
        mode,
        block_ids,
        element_ids,
        web,
    )
}

pub(super) fn build_share_doc_url(
    base: ShareUrlBase<'_>,
    target: &DocTarget,
    mode: Option<DocViewMode>,
    selection: Option<&PeekSelection>,
) -> String {
    let (origin, workspace_id, web) = match base {
        ShareUrlBase::Web(origin) => (origin, target.workspace.as_str(), true),
        ShareUrlBase::Native(origin) => (origin, target.workspace.as_str(), false),
        ShareUrlBase::Cloud {
            origin,
            workspace_id,
        } => (origin, workspace_id, false),
    };
    build_doc_link_url(origin, workspace_id, &target.doc, mode, selection, web)
}

/// Returns the active editor selection for `target` in `mode`, matching `0.27.5`
/// `getSelectedNodes`: non-empty Page block/text selections populate `block_ids`,
/// while Edgeless selections split block nodes and surface elements apart.
pub(super) fn current_share_selection(
    shell: &DesktopShellView,
    target: &DocTarget,
    mode: DocViewMode,
    cx: &Context<DesktopShellView>,
) -> Option<PeekSelection> {
    let editor = shell.editor_host.pane_entity(target.pane)?;
    let view = editor.read(cx);
    if view.active_doc_id() != Some(target.doc.as_str()) {
        return None;
    }
    let snapshot = view.page_snapshot()?;
    match mode {
        DocViewMode::Edgeless => {
            let selected = view.edgeless_selection();
            if selected.is_empty() {
                return None;
            }
            let surface_ids: BTreeSet<&str> = snapshot
                .root
                .as_ref()
                .into_iter()
                .flat_map(BlockNode::walk)
                .flat_map(|node| match &node.content {
                    BlockContent::Surface { elements, .. } => elements.as_slice(),
                    _ => &[],
                })
                .map(|element| element.id.as_str())
                .collect();
            let mut block_ids = Vec::new();
            let mut element_ids = Vec::new();
            for id in selected {
                if snapshot.block(id).is_some() {
                    block_ids.push(id.clone());
                } else if surface_ids.contains(id.as_str()) {
                    element_ids.push(id.clone());
                }
            }
            (!block_ids.is_empty() || !element_ids.is_empty()).then_some(PeekSelection {
                block_ids,
                element_ids,
            })
        }
        DocViewMode::Page => {
            let blocks = view.block_selection();
            if !blocks.is_empty() {
                let mut seen = BTreeSet::new();
                let mut block_ids = Vec::new();
                for id in blocks {
                    if snapshot
                        .block(id)
                        .is_some_and(|node| !matches!(node.content, BlockContent::Page { .. }))
                        && seen.insert(id.as_str())
                    {
                        block_ids.push(id.clone());
                    }
                }
                return (!block_ids.is_empty()).then_some(PeekSelection {
                    block_ids,
                    element_ids: Vec::new(),
                });
            }
            let sel = view.document_selection()?;
            if sel.empty() {
                return None;
            }
            if sel.anchor.block_id == sel.focus.block_id {
                let valid = snapshot
                    .block(&sel.anchor.block_id)
                    .is_some_and(|node| !matches!(node.content, BlockContent::Page { .. }));
                return valid.then(|| PeekSelection {
                    block_ids: vec![sel.anchor.block_id.clone()],
                    element_ids: Vec::new(),
                });
            }
            let root = snapshot.root.as_ref()?;
            let ordered = collect_page_ordered_blocks(root);
            let block_ids =
                highest_selected_block_ids(&ordered, &sel.anchor.block_id, &sel.focus.block_id)?;
            (!block_ids.is_empty()).then_some(PeekSelection {
                block_ids,
                element_ids: Vec::new(),
            })
        }
    }
}

fn collect_page_ordered_blocks(root: &BlockNode) -> Vec<(&str, usize)> {
    fn visit<'a>(node: &'a BlockNode, depth: usize, out: &mut Vec<(&'a str, usize)>) {
        out.push((node.id.as_str(), depth));
        for child in &node.children {
            visit(child, depth + 1, out);
        }
    }
    let mut ordered = Vec::new();
    for note in root
        .children
        .iter()
        .filter(|node| node.is_page_visible_note())
    {
        for child in &note.children {
            visit(child, 0, &mut ordered);
        }
    }
    ordered
}

/// Filters a pre-order block range to its highest-level ancestors, matching
/// BlockSuite `getSelectedModelsCommand({ mode: 'highest' })` (`range-manager.ts:115`).
fn highest_selected_block_ids(
    ordered: &[(&str, usize)],
    anchor_id: &str,
    focus_id: &str,
) -> Option<Vec<String>> {
    let anchor_idx = ordered.iter().position(|(id, _)| *id == anchor_id)?;
    let focus_idx = ordered.iter().position(|(id, _)| *id == focus_id)?;
    let (start, end) = if anchor_idx <= focus_idx {
        (anchor_idx, focus_idx)
    } else {
        (focus_idx, anchor_idx)
    };
    let mut block_ids = Vec::new();
    let mut kept_depth: Option<usize> = None;
    for &(id, depth) in ordered.get(start..=end)? {
        if let Some(parent_depth) = kept_depth
            && depth > parent_depth
        {
            continue;
        }
        kept_depth = Some(depth);
        block_ids.push(id.to_owned());
    }
    Some(block_ids)
}

impl DesktopShellView {
    /// Reveal `reveal` in the active pane once its editor shows `doc_id`, also after the sync
    /// fetched the document. A new link of the pane replaces it.
    pub(crate) fn queue_block_reveal(
        &mut self,
        workspace_id: String,
        doc_id: String,
        reveal: BlockReveal,
    ) {
        let pane = self.state.split.active();
        let (pane, visit) = (pane.id, link_visit(pane));
        self.pending_blocks.retain(|target| target.pane != pane);
        self.pending_blocks.push(PendingBlockLink {
            pane,
            visit,
            workspace_id,
            doc_id,
            reveal,
        });
    }

    /// Reveal the waiting link of pane `idx` once its editor rendered. A link leaves when its
    /// pane closes or shows another visit, document, or workspace. A focus change keeps it.
    pub(crate) fn reveal_pending_block(&mut self, idx: usize, cx: &mut Context<Self>) {
        let workspace = &self.state.store.active_workspace().id;
        let panes = &self.state.split.panes;
        self.pending_blocks.retain(|target| {
            &target.workspace_id == workspace
                && panes.iter().any(|pane| {
                    pane.id == target.pane
                        && link_visit(pane) == target.visit
                        && pane.active_route().doc_id() == Some(target.doc_id.as_str())
                })
        });
        let pane = panes[idx].id;
        let Some(editor) = self.editor_host.rendered_pane_entity(pane) else {
            return;
        };
        let Some(index) = self.pending_blocks.iter().position(|t| t.pane == pane) else {
            return;
        };
        let target = self.pending_blocks.swap_remove(index);
        editor.update(cx, |view, cx| match target.reveal {
            BlockReveal::Outline(id) => view.reveal_outline_heading(Some(id), cx),
            BlockReveal::Page(ids) => view.reveal_linked_blocks(ids, cx),
            BlockReveal::Edgeless {
                block_ids,
                element_ids,
            } => {
                view.reveal_linked_edgeless_selection(block_ids, element_ids, cx);
            }
        });
    }

    /// Open `block_id` of `doc_id` in the active workspace with the link modifiers: `Shift`
    /// opens Peek View, `Cmd`/`Ctrl` a new tab, and a plain click the active pane. Panes and
    /// new tabs open in Page mode and select the block.
    pub(crate) fn open_doc_block(
        &mut self,
        doc_id: &str,
        block_id: &str,
        modifiers: Modifiers,
        cx: &mut Context<Self>,
    ) {
        if self.state.store.get_doc(doc_id).is_none() {
            return;
        }
        let workspace_id = self.state.store.active_workspace().id.clone();
        let reveal = BlockReveal::Page(vec![block_id.to_owned()]);
        self.sync_editors(cx);
        if modifiers.shift {
            self.state
                .open_peek_view_with_mode(doc_id, Some(DocViewMode::Page));
            if self.state.peek_view.doc_id.as_deref() == Some(doc_id) {
                self.state.peek_view.pending_selection = Some(PeekSelection {
                    block_ids: vec![block_id.to_owned()],
                    element_ids: Vec::new(),
                });
            }
        } else if modifiers.platform || modifiers.control {
            #[cfg(target_arch = "wasm32")]
            if self.state.web_chrome {
                let url = BlockLink::document_url(
                    "",
                    &workspace_id,
                    doc_id,
                    Some("page"),
                    &[block_id],
                    &[] as &[&str],
                    true,
                );
                self.save_local_workspaces();
                crate::wasm_entry::open_document_tab(&url, "_blank", "noopener");
                return;
            }
            self.state.peek_view.close();
            self.state.open_header_doc_in_new_tab(doc_id);
            self.state.split.active_mut().set_mode(DocViewMode::Page);
            self.queue_block_reveal(workspace_id, doc_id.to_owned(), reveal);
        } else {
            self.state.peek_view.close();
            if self.state.split.active().active_route().doc_id() == Some(doc_id) {
                self.state.split.active_mut().set_mode(DocViewMode::Page);
            } else {
                self.state
                    .open_doc_in_active_pane_with_mode(doc_id, Some(DocViewMode::Page));
            }
            self.queue_block_reveal(workspace_id, doc_id.to_owned(), reveal);
        }
        cx.notify();
    }

    /// Open the URL of a database `link` cell: a document link of this workspace in the active
    /// pane, as `0.27.5` `resolveLinkToDoc` does, and any other URL in the browser. A path
    /// resolves against the workspace origin, and a full URL of another origin stays external.
    pub(crate) fn open_cell_link(&mut self, url: &str, cx: &mut Context<Self>) {
        let workspace_id = self.state.store.active_workspace().id.clone();
        let origin = self.workspace_link_origin(&workspace_id);
        let Some(url) = absolute_cell_url(url, &origin) else {
            return;
        };
        let document_url = cell_document_url(&url);
        if let Some(target) = document_url.as_deref().and_then(BlockLink::parse)
            && self.open_document_block_link(target, cx)
        {
            return;
        }
        if let Some((doc_id, mode)) = document_url
            .as_deref()
            .and_then(|url| workspace_doc_of(url, &origin, &workspace_id))
            && self.state.store.get_doc(&doc_id).is_some()
        {
            self.sync_editors(cx);
            self.state.peek_view.close();
            self.state.open_doc_in_active_pane_with_mode(&doc_id, mode);
            cx.notify();
            return;
        }
        cx.open_url(&url);
    }

    /// The origin of the block and document links of a workspace.
    fn workspace_link_origin(&self, workspace_id: &str) -> String {
        self.editor_host
            .workspace_origins
            .get(workspace_id)
            .cloned()
            .unwrap_or_else(playground::default_block_link_origin)
    }

    /// Builds the shareable document URL for the open Center Peek document, preserving mode and selection.
    pub(crate) fn peek_doc_url(&self, doc_id: &str) -> Option<String> {
        if self.state.store.get_doc(doc_id).is_none() {
            return None;
        }
        let ws_id = &self.state.store.active_workspace().id;
        let origin = if self.state.web_chrome {
            playground::default_block_link_origin()
        } else {
            self.workspace_link_origin(ws_id)
        };
        let mode = self
            .state
            .peek_view
            .mode
            .or_else(|| self.state.openable_doc_mode(doc_id));
        let selection = self.state.peek_view.retained_selection();
        Some(build_doc_link_url(
            &origin,
            ws_id,
            doc_id,
            mode,
            selection.as_ref(),
            self.state.web_chrome,
        ))
    }

    #[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
    pub(crate) fn peek_new_tab_url(&self, doc_id: &str, mode: DocViewMode) -> String {
        let ws_id = &self.state.store.active_workspace().id;
        let selection = self.state.peek_view.retained_selection();
        build_doc_link_url("", ws_id, doc_id, Some(mode), selection.as_ref(), true)
    }

    pub(crate) fn open_block_link(&mut self, target: BlockLink, cx: &mut Context<Self>) -> bool {
        self.open_link_target(
            target.origin,
            target.workspace_id,
            target.doc_id,
            BlockReveal::Outline(target.block_id),
            cx,
        )
    }

    pub(crate) fn open_document_block_link(
        &mut self,
        target: ParsedBlockLink,
        cx: &mut Context<Self>,
    ) -> bool {
        match target {
            ParsedBlockLink::Page { link, block_ids } => self.open_link_target(
                link.origin,
                link.workspace_id,
                link.doc_id,
                BlockReveal::Page(block_ids),
                cx,
            ),
            ParsedBlockLink::Edgeless {
                origin,
                workspace_id,
                doc_id,
                block_ids,
                element_ids,
            } => self.open_link_target(
                origin,
                workspace_id,
                doc_id,
                BlockReveal::Edgeless {
                    block_ids,
                    element_ids,
                },
                cx,
            ),
        }
    }

    fn open_link_target(
        &mut self,
        origin: String,
        workspace_id: String,
        doc_id: String,
        reveal: BlockReveal,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(index) = (self.state.store.workspaces.iter()).position(|ws| ws.id == workspace_id)
        else {
            return false;
        };
        if origin != self.workspace_link_origin(&workspace_id) {
            return false;
        }
        let previous = self.state.store.active_workspace_idx;
        self.sync_editors(cx);
        self.state.switch_workspace(index);
        if self.state.store.active_workspace_idx != index
            || self.state.store.get_doc(&doc_id).is_none()
        {
            self.state.switch_workspace(previous);
            return false;
        }
        #[cfg(not(target_family = "wasm"))]
        if previous != index && self.disconnect_workspace().is_err() {
            self.state.switch_workspace(previous);
            return false;
        }
        self.explorer_order_cache.borrow_mut().clear();
        self.state.peek_view.close();
        let mode = match reveal {
            BlockReveal::Edgeless { .. } => DocViewMode::Edgeless,
            BlockReveal::Page(_) | BlockReveal::Outline(_) => DocViewMode::Page,
        };
        if self.state.split.active().active_route().doc_id() == Some(doc_id.as_str()) {
            self.state.split.active_mut().set_mode(mode);
        } else {
            self.state
                .open_doc_in_active_pane_with_mode(&doc_id, Some(mode));
        }
        self.queue_block_reveal(workspace_id, doc_id, reveal);
        cx.notify();
        true
    }
}

/// The tab and the history entry that a pane shows. A focus change keeps both, and another
/// visit or tab changes one of them.
fn link_visit(pane: &crate::split_view::PaneState) -> (u64, Option<u64>) {
    (
        pane.active_tab().id,
        pane.history.current().map(|entry| entry.seq),
    )
}

/// The full URL of a `link` cell value: a path joins `origin`, a value without a scheme gets
/// `https://`, and any other value stays as it is. Only `http`, `https`, and `mailto` URLs
/// are returned.
fn absolute_cell_url(url: &str, origin: &str) -> Option<String> {
    let url = url.trim();
    let mailto = url
        .get(..7)
        .is_some_and(|scheme| scheme.eq_ignore_ascii_case("mailto:"));
    let absolute = if url.starts_with('/') && !url.starts_with("//") {
        format!("{}{url}", origin.trim_end_matches('/'))
    } else if url.contains("://") || mailto {
        url.to_owned()
    } else {
        format!("https://{}", url.trim_start_matches('/'))
    };
    (mailto || BlockLink::server_origin(&absolute).is_some()).then_some(absolute)
}

fn decode_url_part(part: &str) -> Option<String> {
    let bytes = part.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        let byte = bytes[index];
        let escaped = (byte == b'%')
            .then(|| part.get(index + 1..index + 3))
            .flatten()
            .and_then(|hex| u8::from_str_radix(hex, 16).ok());
        match escaped {
            Some(value) => {
                out.push(value);
                index += 3;
            }
            None => {
                out.push(byte);
                index += 1;
            }
        }
    }
    String::from_utf8(out).ok()
}

/// Keep the parameters that identify a document, its mode, or its selection.
fn cell_document_url(url: &str) -> Option<String> {
    let url = url.split_once('#').map_or(url, |(head, _)| head);
    let (base, query) = url.split_once('?').unwrap_or((url, ""));
    let (_, authority) = base.split_once("://")?;
    let path = &authority[authority.find('/')?..];
    let desktop = matches!(path, "/desktop/" | "/desktop");
    if !desktop && !path.starts_with("/workspace/") {
        return None;
    }
    let mut normalized = base.to_owned();
    let mut separator = '?';
    for (key, value) in query.split('&').filter_map(|pair| pair.split_once('=')) {
        let Some(key) = decode_url_part(key) else {
            continue;
        };
        let mode;
        let value = match key.as_str() {
            "workspace" | "doc" if desktop => value,
            "blockIds" | "elementIds" if !value.is_empty() => value,
            "mode" => {
                mode = decode_url_part(value);
                match mode.as_deref() {
                    Some(mode @ ("page" | "edgeless")) => mode,
                    _ => continue,
                }
            }
            _ => continue,
        };
        normalized.push(separator);
        normalized.push_str(&key);
        normalized.push('=');
        normalized.push_str(value);
        separator = '&';
    }
    Some(normalized)
}

/// The document and optional mode of a workspace link at the active workspace origin.
fn workspace_doc_of(
    url: &str,
    origin: &str,
    workspace_id: &str,
) -> Option<(String, Option<DocViewMode>)> {
    if BlockLink::server_origin(url)? != origin.trim_end_matches('/') {
        return None;
    }
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    let path = &rest[rest.find('/')?..];
    let (path, query) = path.split_once('?').unwrap_or((path, ""));
    let desktop = matches!(path, "/desktop/" | "/desktop");
    let (mut workspace, mut doc, mut mode) = (None, None, None);
    if let Some(tail) = path.strip_prefix("/workspace/") {
        let (id, page) = tail.trim_end_matches('/').split_once('/')?;
        if page.contains('/') {
            return None;
        }
        (workspace, doc) = (decode_url_part(id), decode_url_part(page));
    } else if !desktop {
        return None;
    }
    for pair in query.split('&').filter(|pair| !pair.is_empty()) {
        match pair.split_once('=')? {
            ("workspace", value) if desktop => {
                workspace = decode_url_part(&value.replace('+', " "))
            }
            ("doc", value) if desktop => doc = decode_url_part(&value.replace('+', " ")),
            ("mode", "page") => mode = Some(DocViewMode::Page),
            ("mode", "edgeless") => mode = Some(DocViewMode::Edgeless),
            _ => {}
        }
    }
    let doc = doc.filter(|doc| !doc.is_empty())?;
    (workspace? == workspace_id).then_some((doc, mode))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cloud_share_url_uses_encoded_server_ids_and_active_mode() {
        let target = DocTarget {
            workspace: "local-copy".into(),
            pane: 1,
            tab: 2,
            doc: "Notes #1".into(),
        };
        let base = ShareUrlBase::Cloud {
            origin: "https://app.affine.pro",
            workspace_id: "Team Notes",
        };
        for (mode, path) in [
            (None, "/workspace/Team%20Notes/Notes%20%231"),
            (
                Some(DocViewMode::Edgeless),
                "/workspace/Team%20Notes/Notes%20%231?mode=edgeless",
            ),
        ] {
            assert_eq!(
                build_share_doc_url(base, &target, mode, None),
                format!("https://app.affine.pro{path}")
            );
        }
    }

    #[test]
    fn cell_links_open_safe_schemes_and_documents_of_the_workspace_origin_only() {
        const ORIGIN: &str = "https://app.affine.pro";
        for (value, url, doc) in [
            (
                "https://app.affine.pro/workspace/ws-1/doc-a",
                "https://app.affine.pro/workspace/ws-1/doc-a",
                Some(("doc-a", None)),
            ),
            (
                "/workspace/ws-1/doc-a",
                "https://app.affine.pro/workspace/ws-1/doc-a",
                Some(("doc-a", None)),
            ),
            (
                "https://app.affine.pro/workspace/ws-1/%E6%96%87",
                "https://app.affine.pro/workspace/ws-1/%E6%96%87",
                Some(("文", None)),
            ),
            (
                "/desktop/?workspace=ws-1&doc=doc-b&mode=page",
                "https://app.affine.pro/desktop/?workspace=ws-1&doc=doc-b&mode=page",
                Some(("doc-b", Some(DocViewMode::Page))),
            ),
            (
                "https://app.affine.pro/workspace/ws-1/doc-a?mode=edgeless",
                "https://app.affine.pro/workspace/ws-1/doc-a?mode=edgeless",
                Some(("doc-a", Some(DocViewMode::Edgeless))),
            ),
            (
                "/desktop?doc=doc-b&mode=edgeless&workspace=ws-1",
                "https://app.affine.pro/desktop?doc=doc-b&mode=edgeless&workspace=ws-1",
                Some(("doc-b", Some(DocViewMode::Edgeless))),
            ),
            (
                "/workspace/ws-1/doc-a?mode=slides",
                "https://app.affine.pro/workspace/ws-1/doc-a?mode=slides",
                Some(("doc-a", None)),
            ),
            (
                "/workspace/ws-1/doc-a?doc=doc-b",
                "https://app.affine.pro/workspace/ws-1/doc-a?doc=doc-b",
                Some(("doc-a", None)),
            ),
            (
                "https://example.org/workspace/ws-1/doc-a",
                "https://example.org/workspace/ws-1/doc-a",
                None,
            ),
            (
                "https://example.org/desktop/?workspace=ws-1&doc=doc-b",
                "https://example.org/desktop/?workspace=ws-1&doc=doc-b",
                None,
            ),
            (
                "https://app.affine.pro/workspace/ws-2/doc-a",
                "https://app.affine.pro/workspace/ws-2/doc-a",
                None,
            ),
            (
                "https://app.affine.pro/workspace/ws-1/doc-a?blockIds=b",
                "https://app.affine.pro/workspace/ws-1/doc-a?blockIds=b",
                Some(("doc-a", None)),
            ),
            (
                "//example.org/workspace/ws-1/doc-a",
                "https://example.org/workspace/ws-1/doc-a",
                None,
            ),
            ("affine.pro", "https://affine.pro", None),
            ("mailto:a@example.com", "mailto:a@example.com", None),
            ("MAILTO:a@example.com", "MAILTO:a@example.com", None),
            ("HTTPS://example.org/a", "HTTPS://example.org/a", None),
            ("localhost:3000/a", "https://localhost:3000/a", None),
        ] {
            let absolute = absolute_cell_url(value, ORIGIN);
            assert_eq!(absolute.as_deref(), Some(url), "{value}");
            let absolute = absolute.unwrap_or_default();
            assert_eq!(
                cell_document_url(&absolute)
                    .as_deref()
                    .and_then(|url| workspace_doc_of(url, ORIGIN, "ws-1")),
                doc.map(|(doc, mode)| (doc.to_owned(), mode)),
                "{value}"
            );
        }
        for value in [
            "javascript:alert(1)",
            "JavaScript://example.org/%0Aalert(1)",
            "data:text/html,<script>alert(1)</script>",
            "file:///etc/passwd",
            "vbscript:msgbox(1)",
            "ftp://example.org/a",
        ] {
            assert_eq!(absolute_cell_url(value, ORIGIN), None, "{value}");
        }
    }

    #[test]
    fn cell_document_links_keep_modes_and_selections_with_extra_parameters() {
        const ORIGIN: &str = "https://app.affine.pro";
        for (route, separator) in [
            ("/workspace/ws-1/doc-a", '?'),
            ("/desktop/?workspace=ws-1&doc=doc-a", '&'),
        ] {
            for (suffix, mode) in [
                ("#notes".to_owned(), None),
                (format!("{separator}commentId=c1"), None),
                (
                    format!("{separator}mode=edgeless#notes"),
                    Some(DocViewMode::Edgeless),
                ),
            ] {
                let url = cell_document_url(&format!("{ORIGIN}{route}{suffix}")).unwrap();
                assert_eq!(
                    workspace_doc_of(&url, ORIGIN, "ws-1"),
                    Some(("doc-a".to_owned(), mode))
                );
            }
            for (selection, expected_mode) in [
                ("blockIds=b&mode=slides", DocViewMode::Page),
                ("mode=edgeless&elementIds=e", DocViewMode::Edgeless),
            ] {
                let url = cell_document_url(&format!(
                    "{ORIGIN}{route}{separator}{selection}&commentId=c1#notes"
                ))
                .unwrap();
                match BlockLink::parse(&url).unwrap() {
                    ParsedBlockLink::Page { link, block_ids } => {
                        assert_eq!(expected_mode, DocViewMode::Page);
                        assert_eq!(link.doc_id, "doc-a");
                        assert_eq!(block_ids, ["b"]);
                    }
                    ParsedBlockLink::Edgeless {
                        doc_id,
                        element_ids,
                        ..
                    } => {
                        assert_eq!(expected_mode, DocViewMode::Edgeless);
                        assert_eq!(doc_id, "doc-a");
                        assert_eq!(element_ids, ["e"]);
                    }
                }
            }
        }
    }

    #[test]
    fn share_url_encodes_workspace_and_document_on_both_hosts() {
        let target = DocTarget {
            workspace: "a/b &".into(),
            doc: "文?#+%".into(),
            pane: 1,
            tab: 1,
        };
        for (base, path, separator) in [
            (
                ShareUrlBase::Web("https://example.com"),
                "/desktop/?workspace=a%2Fb%20%26&doc=%E6%96%87%3F%23%2B%25",
                '&',
            ),
            (
                ShareUrlBase::Native("https://example.com"),
                "/workspace/a%2Fb%20%26/%E6%96%87%3F%23%2B%25",
                '?',
            ),
        ] {
            for (mode, suffix) in [
                (None, String::new()),
                (Some(DocViewMode::Page), format!("{separator}mode=page")),
                (
                    Some(DocViewMode::Edgeless),
                    format!("{separator}mode=edgeless"),
                ),
            ] {
                assert_eq!(
                    build_share_doc_url(base, &target, mode, None),
                    format!("https://example.com{path}{suffix}")
                );
            }
            let selection = PeekSelection {
                block_ids: vec!["blk-1".into()],
                element_ids: vec!["el-2".into()],
            };
            assert_eq!(
                build_share_doc_url(base, &target, Some(DocViewMode::Edgeless), Some(&selection)),
                format!(
                    "https://example.com{path}{separator}mode=edgeless&blockIds=blk-1&elementIds=el-2"
                )
            );
        }
    }

    #[test]
    fn nested_text_selection_keeps_highest_ancestors_in_both_directions() {
        let ordered = [
            ("l-1", 0),
            ("inside-l1", 1),
            ("deep-inside-l1", 2),
            ("l-2", 0),
            ("inside-l2", 1),
            ("l-3", 0),
        ];
        for (anchor, focus, expected) in [
            ("l-1", "l-2", vec!["l-1", "l-2"]),
            ("l-2", "l-1", vec!["l-1", "l-2"]),
            ("inside-l1", "l-2", vec!["inside-l1", "l-2"]),
            ("l-2", "inside-l1", vec!["inside-l1", "l-2"]),
            ("l-1", "deep-inside-l1", vec!["l-1"]),
            ("deep-inside-l1", "l-1", vec!["l-1"]),
            ("l-1", "l-3", vec!["l-1", "l-2", "l-3"]),
        ] {
            let expected: Vec<String> = expected.into_iter().map(str::to_owned).collect();
            assert_eq!(
                highest_selected_block_ids(&ordered, anchor, focus),
                Some(expected),
                "{anchor} -> {focus}"
            );
        }
    }
}
