//! Workspace-scoped links to a block in a document.

use std::fmt::Write as _;

use crate::{
    PlaygroundView,
    directory::EditorDocMode,
    overlays::{OpenDocRequest, open_doc_request_from_inline},
    rich_text::InlineReference,
};

/// Percent-encode every byte outside the RFC 3986 unreserved set.
pub(crate) fn percent_encode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(char::from(byte));
        } else {
            let _ = write!(out, "%{byte:02X}");
        }
    }
    out
}

/// Decode `%HH` escapes. A `%` without two hex digits stays as it is, as in URL decoding.
fn percent_decode(value: &str) -> Vec<u8> {
    let digit = |b: Option<&u8>| b.and_then(|b| char::from(*b).to_digit(16));
    let mut bytes = Vec::with_capacity(value.len());
    let mut rest = value.as_bytes();
    while let Some((&byte, tail)) = rest.split_first() {
        rest = tail;
        if byte == b'%'
            && let (Some(hi), Some(lo)) = (digit(tail.first()), digit(tail.get(1)))
        {
            bytes.push(((hi << 4) | lo) as u8);
            rest = &tail[2..];
        } else {
            bytes.push(byte);
        }
    }
    bytes
}

/// The parts of an `http` or `https` URL that a block link reads, as the WHATWG URL
/// parser serializes them: the browser's `URL` on the Web and the `url` crate elsewhere.
struct HttpUrl {
    origin: String,
    path: String,
    query: String,
    has_fragment: bool,
}

impl HttpUrl {
    #[cfg(target_family = "wasm")]
    fn parse(raw: &str) -> Option<Self> {
        let url = web_sys::Url::new(raw).ok()?;
        if !matches!(url.protocol().as_str(), "http:" | "https:") {
            return None;
        }
        let query = url.search();
        Some(Self {
            origin: url.origin(),
            path: url.pathname(),
            query: query.strip_prefix('?').unwrap_or(&query).to_owned(),
            has_fragment: url.href().contains('#'),
        })
    }

    #[cfg(not(target_family = "wasm"))]
    fn parse(raw: &str) -> Option<Self> {
        let url = url::Url::parse(raw).ok()?;
        if !matches!(url.scheme(), "http" | "https") {
            return None;
        }
        Some(Self {
            origin: url.origin().ascii_serialization(),
            path: url.path().to_owned(),
            query: url.query().unwrap_or_default().to_owned(),
            has_fragment: url.fragment().is_some(),
        })
    }
}

pub fn default_block_link_origin() -> String {
    #[cfg(target_family = "wasm")]
    if let Some(origin) = web_sys::window().and_then(|w| w.location().origin().ok())
        && (origin.starts_with("https://") || origin.starts_with("http://"))
    {
        return origin;
    }
    "https://app.affine.pro".into()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlockLink {
    pub origin: String,
    pub workspace_id: String,
    pub doc_id: String,
    /// The first block of the link.
    pub block_id: String,
}

#[derive(Debug, PartialEq, Eq)]
pub enum ParsedBlockLink {
    /// A Page link. `link` opens at the first of the ordered `block_ids`.
    Page {
        link: BlockLink,
        block_ids: Vec<String>,
    },
    Edgeless {
        origin: String,
        workspace_id: String,
        doc_id: String,
        block_ids: Vec<String>,
        element_ids: Vec<String>,
    },
}

pub(crate) fn workspace_doc_url(origin: &str, workspace_id: &str, doc_id: &str) -> String {
    format!(
        "{}/workspace/{}/{}",
        origin.trim_end_matches('/'),
        percent_encode(workspace_id),
        percent_encode(doc_id)
    )
}

impl BlockLink {
    pub fn server_origin(base_url: &str) -> Option<String> {
        HttpUrl::parse(base_url).map(|url| url.origin)
    }

    pub(crate) fn workspace_origin(origin: Option<&str>) -> String {
        origin
            .and_then(Self::server_origin)
            .unwrap_or_else(default_block_link_origin)
    }

    #[cfg(test)]
    pub(crate) fn url(origin: &str, workspace_id: &str, doc_id: &str, block_id: &str) -> String {
        Self::document_url(
            origin,
            workspace_id,
            doc_id,
            None,
            &[block_id],
            &[] as &[&str],
            false,
        )
    }

    /// The document URL with the non-empty `mode`, `blockIds` and `elementIds` parameters
    /// (`0.27.5` `generateDocUrl`).
    pub fn document_url(
        origin: &str,
        workspace_id: &str,
        doc_id: &str,
        mode: Option<&str>,
        block_ids: &[impl AsRef<str>],
        element_ids: &[impl AsRef<str>],
        web_desktop: bool,
    ) -> String {
        fn join(ids: &[impl AsRef<str>]) -> String {
            let ids: Vec<&str> = ids.iter().map(AsRef::as_ref).collect();
            ids.into_iter()
                .filter(|id| !id.is_empty())
                .collect::<Vec<_>>()
                .join(",")
        }
        let (mut url, mut separator) = if web_desktop {
            (
                format!(
                    "{}/desktop/?workspace={}&doc={}",
                    origin.trim_end_matches('/'),
                    percent_encode(workspace_id),
                    percent_encode(doc_id)
                ),
                '&',
            )
        } else {
            (workspace_doc_url(origin, workspace_id, doc_id), '?')
        };
        let params = [
            ("mode", mode.unwrap_or_default().to_owned()),
            ("blockIds", join(block_ids)),
            ("elementIds", join(element_ids)),
        ];
        for (key, value) in params.iter().filter(|(_, value)| !value.is_empty()) {
            let _ = write!(url, "{separator}{key}={}", percent_encode(value));
            separator = '&';
        }
        url
    }

    pub fn parse(raw: &str) -> Option<ParsedBlockLink> {
        let url = HttpUrl::parse(raw)?;
        let web_desktop = matches!(url.path.as_str(), "/desktop/" | "/desktop");
        let (mut workspace_id, mut doc_id) = (None, None);
        if !web_desktop {
            if url.has_fragment {
                return None;
            }
            let mut path = url.path.split('/');
            if path.next()? != "" || path.next()? != "workspace" {
                return None;
            }
            let segment = |s: &str| String::from_utf8(percent_decode(s)).ok();
            workspace_id = segment(path.next()?);
            doc_id = segment(path.next()?);
            if path.next().is_some() {
                return None;
            }
        }
        // Read `application/x-www-form-urlencoded` pairs as `URLSearchParams` does.
        let form =
            |s: &str| String::from_utf8_lossy(&percent_decode(&s.replace('+', " "))).into_owned();
        let mut mode = None;
        let mut block_ids = Vec::new();
        let mut element_ids = Vec::new();
        for pair in url.query.split('&').filter(|pair| !pair.is_empty()) {
            let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
            let value = form(value);
            let ids = match form(key).as_str() {
                "workspace" if web_desktop && workspace_id.is_none() => {
                    workspace_id = Some(value);
                    continue;
                }
                "doc" if web_desktop && doc_id.is_none() => {
                    doc_id = Some(value);
                    continue;
                }
                "mode" if mode.as_ref().is_none_or(|mode| mode == &value) => {
                    mode = Some(value);
                    continue;
                }
                "blockIds" if web_desktop || block_ids.is_empty() => &mut block_ids,
                "elementIds" if web_desktop || element_ids.is_empty() => &mut element_ids,
                _ => return None,
            };
            if !web_desktop && value.is_empty() {
                return None;
            }
            ids.extend(value.split(',').map(str::to_owned));
        }
        let workspace_id = workspace_id.filter(|id| !id.is_empty())?;
        let doc_id = doc_id.filter(|id| !id.is_empty())?;
        let has_elements = !element_ids.is_empty();
        let has_empty_block = block_ids.iter().any(String::is_empty);
        for ids in [&mut block_ids, &mut element_ids] {
            let mut seen = std::collections::HashSet::new();
            ids.retain(|id| !id.is_empty() && seen.insert(id.clone()));
        }
        match mode.as_deref() {
            Some("edgeless") if !block_ids.is_empty() || !element_ids.is_empty() => {
                Some(ParsedBlockLink::Edgeless {
                    origin: url.origin,
                    workspace_id,
                    doc_id,
                    block_ids,
                    element_ids,
                })
            }
            None | Some("page") if !has_elements && (web_desktop || !has_empty_block) => {
                let link = Self {
                    origin: url.origin,
                    workspace_id,
                    doc_id,
                    block_id: block_ids.first()?.clone(),
                };
                Some(ParsedBlockLink::Page { link, block_ids })
            }
            _ => None,
        }
    }
}

type DocumentBlockLinkHandler = Box<dyn Fn(ParsedBlockLink, &str, &mut ui::App)>;
type SingleBlockLinkHandler = Box<dyn Fn(BlockLink, &str, &mut ui::App)>;
type PageBlockLinkHandler = Box<dyn Fn(BlockLink, Vec<String>, &str, &mut ui::App)>;

#[derive(Default)]
pub(crate) struct OpenBlockLink {
    single: Option<SingleBlockLinkHandler>,
    page: Option<PageBlockLinkHandler>,
    document: Option<DocumentBlockLinkHandler>,
    last_external_url: Option<String>,
}

impl PlaygroundView {
    pub fn set_web_desktop_link_mode(&mut self, enabled: bool) {
        self.web_desktop_link_mode = enabled;
    }

    pub(crate) fn page_block_url(&self, doc_id: &str, ids: &[impl AsRef<str>]) -> String {
        self.workspace_link_url(doc_id, None, ids, &[] as &[&str])
    }

    pub(crate) fn workspace_link_url(
        &self,
        doc_id: &str,
        mode: Option<&str>,
        block_ids: &[impl AsRef<str>],
        element_ids: &[impl AsRef<str>],
    ) -> String {
        let origin = self
            .block_link_origin
            .clone()
            .unwrap_or_else(default_block_link_origin);
        BlockLink::document_url(
            &origin,
            self.document().workspace.room(),
            doc_id,
            mode,
            block_ids,
            element_ids,
            self.web_desktop_link_mode,
        )
    }

    /// The link that `Copy link` of a document reference or card gives (`0.27.5`
    /// `generateDocUrl`).
    pub(crate) fn doc_request_url(&self, request: &OpenDocRequest) -> String {
        let mode = request.mode.map(|mode| match mode {
            EditorDocMode::Page => "page",
            EditorDocMode::Edgeless => "edgeless",
        });
        self.workspace_link_url(
            &request.doc_id,
            mode,
            &request.block_ids,
            &request.element_ids,
        )
    }

    pub fn set_block_link_origin(&mut self, origin: Option<&str>) {
        let origin = origin.map(|origin| origin.trim_end_matches('/'));
        if self.block_link_origin.as_deref() != origin {
            self.block_link_origin = origin.map(str::to_owned);
        }
    }

    pub fn set_block_link_handler(
        &mut self,
        handler: impl Fn(BlockLink, &str, &mut ui::App) + 'static,
    ) {
        self.open_block_link.get_or_insert_default().single = Some(Box::new(handler));
    }

    /// Handle Page block links with the full ordered `blockIds` list before falling back to
    /// [`Self::set_block_link_handler`].
    pub fn set_page_block_link_handler(
        &mut self,
        handler: impl Fn(BlockLink, Vec<String>, &str, &mut ui::App) + 'static,
    ) {
        self.open_block_link.get_or_insert_default().page = Some(Box::new(handler));
    }

    /// Handle Page and Edgeless links with the selection from the URL.
    pub fn set_document_block_link_handler(
        &mut self,
        handler: impl Fn(ParsedBlockLink, &str, &mut ui::App) + 'static,
    ) {
        self.open_block_link.get_or_insert_default().document = Some(Box::new(handler));
    }

    /// The last URL passed to the platform external opener from [`Self::open_editor_url`].
    pub fn last_external_opened_url(&self) -> Option<&str> {
        self.open_block_link
            .as_ref()
            .and_then(|handlers| handlers.last_external_url.as_deref())
    }

    /// Validate and open an editor link.
    pub(crate) fn open_editor_url(&mut self, url: String, cx: &mut ui::Context<Self>) {
        let Some(url) =
            crate::clipboard::sanitize::sanitize_url(&url).filter(|url| !url.starts_with('#'))
        else {
            return;
        };
        let handled = self.open_block_link.as_ref().is_some_and(|handlers| {
            let Some(target) = BlockLink::parse(&url) else {
                return false;
            };
            if let Some(open) = &handlers.document {
                open(target, &url, cx);
                return true;
            }
            let ParsedBlockLink::Page { link, block_ids } = target else {
                return false;
            };
            if let Some(open) = &handlers.page {
                open(link, block_ids, &url, cx);
                true
            } else if let Some(open) = &handlers.single {
                open(link, &url, cx);
                true
            } else {
                false
            }
        });
        if !handled {
            self.open_block_link
                .get_or_insert_default()
                .last_external_url = Some(url.clone());
            cx.open_url(&url);
        }
        self.last_opened_link_url = Some(url);
    }

    /// Title and URL of the Markdown link for an inline `@reference`: its alias, else the
    /// title of its page, and the page URL with the reference's parameters.
    pub(crate) fn reference_markdown_link(&self, reference: &InlineReference) -> (String, String) {
        let title = match reference.title.as_deref() {
            Some(alias) if !alias.is_empty() => alias.to_owned(),
            _ => self.resolve_ref_title(&reference.page_id, ""),
        };
        let url = self.doc_request_url(&open_doc_request_from_inline(reference));
        (title, url)
    }

    pub fn reveal_linked_block(&mut self, id: String, cx: &mut ui::Context<Self>) {
        self.reveal_linked_blocks(vec![id], cx);
    }

    /// Select the linked blocks in URL order and scroll to the first Page block.
    pub fn reveal_linked_blocks(&mut self, mut ids: Vec<String>, cx: &mut ui::Context<Self>) {
        let Some(snapshot) = self.page_snapshot() else {
            return;
        };
        ids.retain(|id| snapshot.block(id).is_some());
        if ids.is_empty() {
            return;
        }
        self.defer_block_reveal(cx, move |view, window, cx| {
            if let Some(snapshot) = view.snapshot.clone()
                && view.flow.reveal_collapsed_ancestors(&snapshot, &ids)
            {
                view.page_fold_visibility_changed();
            }
            let (_, size) = view.canvas_rect(window);
            let width = view.current_page_geometry(size.width.into()).column_width;
            let Some(layout) = view.ensure_layout(width, window) else {
                return;
            };
            let mut seen = std::collections::HashSet::new();
            ids.retain(|id| layout.block(id).is_some() && seen.insert(id.clone()));
            let Some(first) = ids.first().cloned() else {
                return;
            };
            view.set_mode_immediate(crate::PlaygroundMode::Page, cx);
            view.finish_inline_targets(
                crate::overlays::InlineTargetEnd::CommitPreedit,
                Some(window),
                Some(cx),
            );
            view.set_block_selection(ids, false, window, cx);
            view.page_scroll_fling = None;
            view.editor.reveal = false;
            view.reading_anchor = Some((first, 24.0));
        });
    }

    /// Select the linked canvas items and fit the camera to their bounds.
    pub fn reveal_linked_edgeless_selection(
        &mut self,
        block_ids: Vec<String>,
        element_ids: Vec<String>,
        cx: &mut ui::Context<Self>,
    ) {
        self.defer_block_reveal(cx, move |view, window, cx| {
            if view.mode() != crate::PlaygroundMode::Edgeless {
                return;
            }
            let blocks: std::collections::HashSet<_> = block_ids.iter().collect();
            let elements: std::collections::HashSet<_> = element_ids.iter().collect();
            let selection: Vec<_> = view
                .edgeless
                .authoring
                .painted_items
                .iter()
                // `elementIds` names any canvas item, frames and other blocks included
                // (`gfx.getElementById`); `blockIds` names blocks only.
                .filter(|item| {
                    elements.contains(&item.id)
                        || (item.surface_id.is_none() && blocks.contains(&item.id))
                })
                .map(|item| item.id.clone())
                .collect();
            if selection.is_empty() {
                return;
            }
            view.edgeless_commit_inline_edit(window, cx);
            view.edgeless_set_selection(selection, cx);
            if let Some(bounds) = view.edgeless.authoring.selection_world_aabb() {
                let mut camera = view.edgeless_camera();
                camera.fit_to_bounds(bounds, view.canvas_rect(window).1, 48.0);
                view.set_edgeless_camera(camera.pan_x, camera.pan_y, camera.zoom, cx);
            }
        });
    }

    fn defer_block_reveal(
        &self,
        cx: &mut ui::Context<Self>,
        reveal: impl FnOnce(&mut Self, &mut ui::Window, &mut ui::Context<Self>) + 'static,
    ) {
        let Some(doc_id) = self.active_doc_id().map(str::to_owned) else {
            return;
        };
        let workspace_id = self.document().workspace.room().to_owned();
        let entity = cx.weak_entity();
        let entity_id = cx.entity_id();
        // Let the window mount the editor and prepare the canvas for the target document.
        cx.defer(move |app| {
            app.with_window(entity_id, |window, app| {
                let _ = entity.update(app, |view, cx| {
                    if view.active_doc_id() == Some(doc_id.as_str())
                        && view.document().workspace.room() == workspace_id
                    {
                        reveal(view, window, cx);
                    }
                });
            });
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn link(origin: &str, workspace_id: &str, doc_id: &str, block_id: &str) -> BlockLink {
        BlockLink {
            origin: origin.into(),
            workspace_id: workspace_id.into(),
            doc_id: doc_id.into(),
            block_id: block_id.into(),
        }
    }

    #[test]
    fn block_links_round_trip_literal_path_and_query_characters() {
        for (target, encoded) in [
            (
                link("https://h.test:8080", "team /研", "doc:%2F", "src#+&="),
                "https://h.test:8080/workspace/team%20%2F%E7%A0%94/doc%3A%252F?blockIds=src%23%2B%26%3D",
            ),
            (
                link("https://h.test", "a/b", "d", "line /甲&+"),
                "https://h.test/workspace/a%2Fb/d?blockIds=line%20%2F%E7%94%B2%26%2B",
            ),
            (
                link("http://[::1]:8080", "w", "d", "part.one_~-"),
                "http://[::1]:8080/workspace/w/d?blockIds=part.one_~-",
            ),
        ] {
            let raw = BlockLink::url(
                &format!("{}/", target.origin),
                &target.workspace_id,
                &target.doc_id,
                &target.block_id,
            );
            assert_eq!(raw, encoded);
            let block_ids = vec![target.block_id.clone()];
            assert_eq!(
                BlockLink::parse(&raw),
                Some(ParsedBlockLink::Page {
                    link: target,
                    block_ids
                })
            );
        }
    }

    #[test]
    fn page_selection_links_keep_ordered_block_ids_and_open_the_first() {
        for (ids, query) in [
            (&["b 2", "a/1"][..], "b%202%2Ca%2F1"),
            (&["first", "second", "third"][..], "first%2Csecond%2Cthird"),
        ] {
            let url =
                BlockLink::document_url("https://h", "w", "d", None, ids, &[] as &[&str], false);
            assert_eq!(url, format!("https://h/workspace/w/d?blockIds={query}"));
            assert_eq!(
                BlockLink::parse(&url),
                Some(ParsedBlockLink::Page {
                    link: link("https://h", "w", "d", ids[0]),
                    block_ids: ids.iter().map(|id| id.to_string()).collect(),
                })
            );
        }
    }

    #[test]
    fn edgeless_selection_links_round_trip_encoded_ids() {
        let url = BlockLink::document_url(
            "https://docs.example.test/",
            "team /研",
            "doc:%2F",
            Some("edgeless"),
            &["note#+&=", "frame 1"],
            &["shape/甲", "shape%2F"],
            false,
        );
        assert_eq!(
            url,
            "https://docs.example.test/workspace/team%20%2F%E7%A0%94/doc%3A%252F?mode=edgeless&blockIds=note%23%2B%26%3D%2Cframe%201&elementIds=shape%2F%E7%94%B2%2Cshape%252F"
        );
        assert_eq!(
            BlockLink::parse(&url),
            Some(ParsedBlockLink::Edgeless {
                origin: "https://docs.example.test".into(),
                workspace_id: "team /研".into(),
                doc_id: "doc:%2F".into(),
                block_ids: vec!["note#+&=".into(), "frame 1".into()],
                element_ids: vec!["shape/甲".into(), "shape%2F".into()],
            })
        );
    }

    #[test]
    fn block_links_follow_whatwg_origin_path_and_query_rules() {
        for (raw, origin, workspace_id, block_id) in [
            (
                "https://h/workspace/w/d?blockIds=code%26example",
                "https://h",
                "w",
                "code&example",
            ),
            (
                "https://h/workspace/w/d?mode=page&blockIds=code-1",
                "https://h",
                "w",
                "code-1",
            ),
            (
                "https://h/workspace/w/d?blockIds=code%2F1&mode=page",
                "https://h",
                "w",
                "code/1",
            ),
            (
                "HTTPS://H.TEST:443/workspace/w/d?blockIds=b",
                "https://h.test",
                "w",
                "b",
            ),
            ("http://h:80/workspace/w/d?blockIds=b", "http://h", "w", "b"),
            (
                "https://h:443/workspace/w/d?blockIds=b",
                "https://h",
                "w",
                "b",
            ),
            (
                "http://h:443/workspace/w/d?blockIds=b",
                "http://h:443",
                "w",
                "b",
            ),
            ("https://h:/workspace/w/d?blockIds=b", "https://h", "w", "b"),
            (
                "http://[::1]:8080/workspace/w/d?blockIds=b",
                "http://[::1]:8080",
                "w",
                "b",
            ),
            (
                "https://[0:0::1]:443/workspace/w/d?blockIds=b",
                "https://[::1]",
                "w",
                "b",
            ),
            (
                "https://\u{e4}.test/workspace/w/d?blockIds=b",
                "https://xn--4ca.test",
                "w",
                "b",
            ),
            (
                "https://h/x/../workspace/./w/d?blockIds=b",
                "https://h",
                "w",
                "b",
            ),
            (
                "https://h/workspace/x/%2E%2e/w/%2e/d?blockIds=b",
                "https://h",
                "w",
                "b",
            ),
            (
                "https://h/workspace/a%2Fb/d?blockIds=b",
                "https://h",
                "a/b",
                "b",
            ),
            (
                "https://h/workspace/a b/d?blockIds=b",
                "https://h",
                "a b",
                "b",
            ),
            (
                "https://h/workspace/a%zz/d?blockIds=b",
                "https://h",
                "a%zz",
                "b",
            ),
            (
                "https://h/workspace/a+b/d?blockIds=a+b%2B",
                "https://h",
                "a+b",
                "a b+",
            ),
            (
                "https://h/workspace/w/d?blockIds=%FF",
                "https://h",
                "w",
                "\u{fffd}",
            ),
            (
                "https://h/workspace/w/d?blockIds=b&&mode=page&",
                "https://h",
                "w",
                "b",
            ),
        ] {
            assert_eq!(
                BlockLink::parse(raw),
                Some(ParsedBlockLink::Page {
                    link: link(origin, workspace_id, "d", block_id),
                    block_ids: vec![block_id.into()],
                }),
                "{raw}"
            );
        }
    }

    #[test]
    fn desktop_links_match_canonical_links_and_keep_first_occurrence_of_each_id() {
        for (mode, blocks, elements) in [
            (Some("page"), &["second", "first"][..], &[][..]),
            (Some("edgeless"), &["note"][..], &["shape", "frame"][..]),
        ] {
            let build = |web| {
                BlockLink::document_url(
                    "https://docs.example.test",
                    "work /&",
                    "doc+#",
                    mode,
                    blocks,
                    elements,
                    web,
                )
            };
            let canonical = BlockLink::parse(&build(false));
            let desktop = build(true);
            assert!(desktop.starts_with(
                "https://docs.example.test/desktop/?workspace=work%20%2F%26&doc=doc%2B%23&"
            ));
            assert!(canonical.is_some());
            assert_eq!(BlockLink::parse(&desktop), canonical);
            let with_duplicates = format!(
                "{}&blockIds={},#section",
                desktop.replace("/desktop/?", "/desktop?"),
                blocks[0]
            );
            assert_eq!(BlockLink::parse(&with_duplicates), canonical);
        }
    }

    #[test]
    fn other_urls_are_not_block_links() {
        for raw in [
            "file:///workspace/a/b?blockIds=c",
            "javascript://host/workspace/w/d?blockIds=b",
            "https://app.affine.pro/workspace/a/b",
            "https://app.affine.pro/workspace/a/b?",
            "https://app.affine.pro/workspace/a/b/extra?blockIds=c",
            "https://host/workspace/w/d/?blockIds=b",
            "https://host//workspace/w/d?blockIds=b",
            "https://host/workspace/w/d/.?blockIds=b",
            "https://host/workspace/w/d/x/..?blockIds=b",
            "https://host/workspace/w/%2e%2e?blockIds=b",
            "https://host/workspace/%E7%94/d?blockIds=b",
            "https://host/workspace/w/d?blockIds=a%2C%2Cb",
            "https://host/workspace/w/d?blockIds=%2Ca",
            "https://host/workspace/w/d?blockIds=a,",
            "https://host/workspace/w/d?blockIds=,",
            "https://host/workspace/w/d?blockIds=b#",
            "https://host/workspace/w/d?blockIds=b&tab=1",
            "https://host:65536/workspace/w/d?blockIds=b",
            "https://[::1/workspace/w/d?blockIds=b",
        ] {
            assert_eq!(BlockLink::parse(raw), None, "{raw:?}");
        }
    }

    #[test]
    fn server_origins_serialize_like_block_link_origins() {
        for (base_url, origin) in [
            ("https://app.affine.pro/", Some("https://app.affine.pro")),
            (
                "HTTP://Example.TEST:80/api/v1?x=1",
                Some("http://example.test"),
            ),
            ("https://[2001:0db8::1]:443", Some("https://[2001:db8::1]")),
            (
                "https://example.test:3010#top",
                Some("https://example.test:3010"),
            ),
            ("ftp://example.test", None),
            ("example.test", None),
        ] {
            assert_eq!(
                BlockLink::server_origin(base_url).as_deref(),
                origin,
                "{base_url}"
            );
        }
    }

    #[cfg(not(target_family = "wasm"))]
    #[test]
    fn hosts_store_trimmed_origins_and_complex_share_urls_bypass_the_handler() {
        use ui::AppContext;

        let platform = ui::HeadlessPlatform::new(800, 600, 1.0);
        ui::Application::with_platform(platform).run_embedded(|cx| {
            let editor = cx.new(PlaygroundView::new);
            editor.update(cx, |view, cx| {
                view.set_block_link_origin(Some("https://docs.example.test//"));
                assert_eq!(
                    view.block_link_origin.as_deref(),
                    Some("https://docs.example.test")
                );
                view.set_block_link_handler(|_, url, _| panic!("unexpected workspace link {url}"));
                for query in [
                    "mode=edgeless&blockIds=note-1&elementIds=shape-1",
                    "blockIds=note-1&mode=edgeless",
                    "elementIds=shape-1&blockIds=note-1",
                    "blockIds=a&blockIds=b",
                    "blockIds=",
                    "mode=page",
                    "blockIds=a&xywh=1",
                    "blockIds=a#section",
                    "blockIds=a#",
                ] {
                    let url = format!("https://docs.example.test/workspace/w/d?{query}");
                    view.open_editor_url(url.clone(), cx);
                    assert_eq!(view.last_opened_link_url.as_ref(), Some(&url));
                    assert_eq!(view.last_external_opened_url(), Some(url.as_str()));
                }
            });
        });
    }

    /// A page whose `list`, `h1`, and `h2` are collapsed in the document, with `para` over
    /// `para-child`, and enough blocks below them to scroll to each target.
    fn folded_doc() -> crate::room_client::DocState {
        use blocksuite_playground_doc::schema::{BlockSpec, ListType, ParagraphType};
        use y_octo::{Any, SessionValue};

        let mut state = crate::room_client::DocState::new("folded", 77).expect("state");
        state
            .workspace
            .create_page(crate::HOME_PAGE_ID, "Folded", 1)
            .expect("page");
        let page = state
            .workspace
            .ensure_page(crate::HOME_PAGE_ID)
            .expect("session");
        let title = "Folded".into();
        page.add_block("root", BlockSpec::Page { title }, None, None, 1)
            .expect("root");
        page.add_block(
            "note",
            BlockSpec::Note { xywh: None },
            Some("root"),
            None,
            2,
        )
        .expect("note");
        let paragraph = |paragraph_type, text: &str| BlockSpec::Paragraph {
            paragraph_type,
            text: text.into(),
        };
        let toggle = BlockSpec::List {
            list_type: ListType::Toggle,
            text: "List".into(),
            checked: false,
            order: None,
        };
        let filler = (0..80).map(|index| format!("filler-{index}"));
        let filler: Vec<String> = filler.collect();
        let mut blocks = vec![
            ("list", "note", toggle),
            (
                "list-child",
                "list",
                paragraph(ParagraphType::Text, "In list"),
            ),
            ("h1", "note", paragraph(ParagraphType::H1, "One")),
            ("under-h1", "note", paragraph(ParagraphType::Text, "In one")),
            ("h2", "note", paragraph(ParagraphType::H2, "Two")),
            ("under-h2", "note", paragraph(ParagraphType::Text, "In two")),
            ("h1-b", "note", paragraph(ParagraphType::H1, "Next")),
            ("para", "note", paragraph(ParagraphType::Text, "Parent")),
            (
                "para-child",
                "para",
                paragraph(ParagraphType::Text, "Child"),
            ),
        ];
        for id in &filler {
            blocks.push((id, "note", paragraph(ParagraphType::Text, "Filler")));
        }
        for (id, parent, spec) in blocks {
            page.add_block(id, spec, Some(parent), None, 3).expect(id);
        }
        for id in ["list", "h1", "h2"] {
            page.set_block_prop(id, "prop:collapsed", SessionValue::Any(Any::True), 4)
                .expect(id);
        }
        state
    }

    #[test]
    fn jumps_open_folds_in_view_state_only_and_the_chevron_closes_them_again() {
        use std::collections::BTreeSet;

        use ui::AppContext as _;

        use crate::overlays::OverlayEvent;

        enum Jump {
            Link,
            EdgelessLink,
            Scroll,
        }
        let set = |ids: &[&str]| ids.iter().map(|id| id.to_string()).collect::<BTreeSet<_>>();
        for (label, jump, readonly, target, expanded, hidden, refold) in [
            (
                "list child",
                Jump::Link,
                false,
                "list-child",
                &["list"][..],
                "under-h1",
                "list",
            ),
            (
                "read-only list child",
                Jump::Link,
                true,
                "list-child",
                &["list"],
                "under-h1",
                "list",
            ),
            (
                "heading section",
                Jump::Link,
                false,
                "under-h1",
                &["h1"],
                "under-h2",
                "h1",
            ),
            (
                "nested section",
                Jump::Scroll,
                false,
                "under-h2",
                &["h1", "h2"],
                "list-child",
                "h2",
            ),
            (
                "read-only nested section",
                Jump::Scroll,
                true,
                "under-h2",
                &["h1", "h2"],
                "list-child",
                "h1",
            ),
            // A collapsed heading target stays collapsed.
            (
                "collapsed heading",
                Jump::Link,
                true,
                "h2",
                &["h1"],
                "under-h2",
                "h1",
            ),
            (
                "from Edgeless",
                Jump::EdgelessLink,
                false,
                "under-h2",
                &["h1", "h2"],
                "list-child",
                "h2",
            ),
        ] {
            let platform = ui::HeadlessPlatform::new(1280, 800, 1.0);
            let app = ui::Application::with_platform(platform.clone()).run_embedded(|cx| {
                crate::register_bundled_fonts(cx).expect("fonts");
            });
            let window = app.update(|cx| {
                cx.open_window(ui::WindowOptions::default(), |_, cx| {
                    cx.new(|cx| {
                        let mut view = crate::PlaygroundView::new(cx);
                        view.set_document(folded_doc(), cx);
                        view.set_page_readonly(readonly, cx);
                        view
                    })
                })
                .expect("window")
            });
            let frame = platform.windows().into_iter().next().expect("frame");
            frame.request_frame();
            let document = |view: &crate::PlaygroundView| {
                let page = view.page().expect("page");
                (page.encode_update_v1().expect("update"), page.can_undo())
            };
            let before = app.update(|cx| {
                window
                    .update(cx, |view, _, cx| {
                        let layout = view.flow_layout().expect("layout");
                        assert!(layout.block(target).is_none(), "{label}: starts hidden");
                        let before = document(view);
                        match jump {
                            Jump::Link => view.reveal_linked_block(target.into(), cx),
                            Jump::EdgelessLink => {
                                view.set_mode_immediate(crate::PlaygroundMode::Edgeless, cx);
                                view.reveal_linked_block(target.into(), cx);
                            }
                            Jump::Scroll => assert!(view.scroll_to_block(target, cx), "{label}"),
                        }
                        before
                    })
                    .expect("jump")
            });
            frame.request_frame();
            app.update(|cx| {
                window
                    .update(cx, |view, window, cx| {
                        assert_eq!(view.mode(), crate::PlaygroundMode::Page, "{label}");
                        assert_eq!(view.flow.local_expanded, set(expanded), "{label}");
                        let layout = view.flow_layout().expect("layout");
                        let block = layout.block(target).expect(label);
                        assert!(layout.block(hidden).is_none(), "{label}: {hidden}");
                        assert_eq!(view.scroll_y, (block.y - 24.0).round(), "{label}");
                        if !matches!(jump, Jump::Scroll) {
                            assert_eq!(view.block_selection(), [target.to_string()], "{label}");
                        }
                        assert_eq!(document(view), before, "{label}: the jump writes nothing");

                        let event = OverlayEvent::ToggleCollapsed(refold.into());
                        view.dispatch_overlay(event, window, cx);
                        assert!(!view.flow.local_expanded.contains(refold), "{label}");
                        assert_eq!(
                            document(view),
                            before,
                            "{label}: the chevron writes nothing"
                        );
                    })
                    .expect("refold")
            });
            frame.request_frame();
            app.update(|cx| {
                window
                    .update(cx, |view, window, cx| {
                        let layout = view.flow_layout().expect("layout");
                        let below = match refold {
                            "list" => "list-child",
                            "h1" => "under-h1",
                            _ => "under-h2",
                        };
                        assert!(
                            layout.block(below).is_none(),
                            "{label}: {refold} folds again"
                        );

                        // The next press is a document edit again, which a read-only page refuses.
                        let event = OverlayEvent::ToggleCollapsed(refold.into());
                        view.dispatch_overlay(event, window, cx);
                        assert_eq!(document(view) == before, readonly, "{label}");
                        // A new document starts with no view state of the previous one.
                        view.set_document(folded_doc(), cx);
                        assert!(view.flow.local_expanded.is_empty(), "{label}");
                    })
                    .expect("document edit")
            });
        }
    }

    #[test]
    fn scroll_to_block_opens_a_locally_collapsed_parent() {
        use ui::AppContext as _;

        let platform = ui::HeadlessPlatform::new(1280, 800, 1.0);
        let app = ui::Application::with_platform(platform.clone()).run_embedded(|cx| {
            crate::register_bundled_fonts(cx).expect("fonts");
        });
        let window = app.update(|cx| {
            cx.open_window(ui::WindowOptions::default(), |_, cx| {
                cx.new(|cx| {
                    let mut view = crate::PlaygroundView::new(cx);
                    view.set_document(folded_doc(), cx);
                    view
                })
            })
            .expect("window")
        });
        let frame = platform.windows().into_iter().next().expect("frame");
        frame.request_frame();
        app.update(|cx| {
            window
                .update(cx, |view, window, cx| {
                    let event = crate::overlays::OverlayEvent::ToggleCollapsed("para".into());
                    view.dispatch_overlay(event, window, cx);
                    assert!(view.flow.local_collapsed.contains("para"));
                })
                .expect("collapse")
        });
        frame.request_frame();
        app.update(|cx| {
            window
                .update(cx, |view, _, cx| {
                    let layout = view.flow_layout().expect("layout");
                    assert!(layout.block("para-child").is_none());
                    // A block that the layout holds scrolls at once, and one that the
                    // document does not hold is refused.
                    assert!(view.scroll_to_block("filler-70", cx));
                    assert!(view.scroll_y > 0.0);
                    assert!(!view.scroll_to_block("missing", cx));
                    assert!(view.scroll_to_block("para-child", cx));
                    assert!(view.flow.local_collapsed.is_empty());
                    assert!(view.flow.local_expanded.is_empty());
                })
                .expect("scroll")
        });
        frame.request_frame();
        app.update(|cx| {
            window
                .update(cx, |view, _, _| {
                    let layout = view.flow_layout().expect("layout");
                    let block = layout.block("para-child").expect("shown");
                    assert_eq!(view.scroll_y, (block.y - 24.0).round());
                })
                .expect("shown")
        });
    }
}
