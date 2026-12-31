//! Place links on the canvas as surface-parented cards.

use crate::{
    BlockLink, PlaygroundView,
    block_link::{percent_encode, workspace_doc_url},
};
use blocksuite_playground_doc::schema::BlockSpec;
use serde_json::{Map, Value};
use ui::{Context, Window};

pub(super) struct CanvasUrlCard {
    block: BlockSpec,
    params: Map<String, Value>,
}

fn decode_component(raw: &str) -> Option<String> {
    let mut bytes = raw.bytes();
    let mut out = Vec::with_capacity(raw.len());
    while let Some(byte) = bytes.next() {
        out.push(if byte == b'%' {
            let high = char::from(bytes.next()?).to_digit(16)?;
            let low = char::from(bytes.next()?).to_digit(16)?;
            (high * 16 + low) as u8
        } else {
            byte
        });
    }
    String::from_utf8(out).ok()
}

fn reference_params(query: &str) -> Option<Map<String, Value>> {
    let mut params = Map::new();
    for pair in query.split('&').filter(|pair| !pair.is_empty()) {
        let (key, raw) = pair.split_once('=').unwrap_or((pair, ""));
        let key = decode_component(&key.replace('+', " "))?;
        let value = decode_component(&raw.replace('+', " "))?;
        if matches!(key.as_str(), "blockIds" | "elementIds") {
            let ids = params
                .entry(key)
                .or_insert_with(|| Value::Array(Vec::new()));
            ids.as_array_mut()?
                .extend(value.split(',').filter(|s| !s.is_empty()).map(Value::from));
        } else {
            params.insert(key, Value::String(value));
        }
    }
    Some(params)
}

pub(crate) fn linked_card_url(room: &str, doc: &str, params: Option<&Value>) -> String {
    linked_card_url_for_origin(None, room, doc, params)
}

fn linked_card_url_for_origin(
    origin: Option<&str>,
    room: &str,
    doc: &str,
    params: Option<&Value>,
) -> String {
    let origin = BlockLink::workspace_origin(origin);
    let mut url = workspace_doc_url(&origin, room, doc);
    let mut delimiter = '?';
    for (key, value) in params.and_then(Value::as_object).into_iter().flatten() {
        let value = match value {
            Value::String(s) => s.clone(),
            Value::Array(ids) => ids
                .iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(","),
            _ => continue,
        };
        url.push(delimiter);
        url.push_str(&percent_encode(key));
        url.push('=');
        url.push_str(&percent_encode(&value));
        delimiter = '&';
    }
    url
}

fn split_url(raw: &str) -> Option<(&str, &str, &str, &str)> {
    let (scheme, rest) = raw.split_once("://")?;
    let rest = rest.split('#').next()?;
    let (address, query) = rest.split_once('?').unwrap_or((rest, ""));
    let path_start = address.find('/').unwrap_or(address.len());
    let (authority, path) = address.split_at(path_start);
    (!authority.is_empty()).then_some((scheme, authority, path, query))
}

/// The workspace, document and reference parameters of a document link: the
/// `/workspace/<workspace>/<doc>?<params>` form, or the Web Desktop
/// `/desktop/?workspace=<workspace>&doc=<doc>&<params>` form.
fn linked_doc_target(path: &str, query: &str) -> Option<(String, String, Map<String, Value>)> {
    let mut params = reference_params(query)?;
    if matches!(path, "/desktop" | "/desktop/") {
        let mut take = |key| match params.remove(key)? {
            Value::String(value) if !value.is_empty() => Some(value),
            _ => None,
        };
        let (room, doc) = (take("workspace")?, take("doc")?);
        return Some((room, doc, params));
    }
    let (room, doc) = path
        .trim_end_matches('/')
        .strip_prefix("/workspace/")?
        .split_once('/')?;
    if doc.contains('/') || path.contains('\\') {
        return None;
    }
    Some((decode_component(room)?, decode_component(doc)?, params))
}

pub(super) fn canvas_url_card(
    raw: &str,
    origin: Option<&str>,
    workspace: &str,
) -> Option<CanvasUrlCard> {
    let url = crate::clipboard::sanitize::sanitize_url(raw)?;
    if url.chars().any(char::is_whitespace) {
        return None;
    }
    let (scheme, authority, path, query) = split_url(&url)?;
    let is_http = scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https");
    // A linked document card cannot store a URL fragment.
    if !authority.contains(['@', '\\'])
        && (scheme.eq_ignore_ascii_case("affine")
            || is_http
                && !url.contains('#')
                && BlockLink::server_origin(&url)
                    .is_some_and(|candidate| candidate == BlockLink::workspace_origin(origin)))
        && let Some((room, page_id, params)) = linked_doc_target(path, query)
        && room == workspace
        && !matches!(page_id.as_str(), "." | "..")
        && !matches!(room.as_str(), "." | "..")
    {
        return Some(CanvasUrlCard {
            block: BlockSpec::EmbedLinkedDoc {
                page_id,
                style: "horizontal".into(),
                caption: String::new(),
            },
            params,
        });
    }
    is_http.then_some(CanvasUrlCard {
        block: BlockSpec::Bookmark {
            url,
            title: None,
            description: None,
        },
        params: Map::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn self_hosted_canvas_links_round_trip_reference_params() {
        let origin = Some("https://team.example:8443/");
        let room = "team /研";
        let url = "https://TEAM.example:8443/workspace/team%20%2F%E7%A0%94/doc%20id?blockIds=a,,b&mode=edgeless&elementIds=e&elementIds=f,";
        let card = canvas_url_card(url, origin, room).unwrap();
        let BlockSpec::EmbedLinkedDoc { page_id, .. } = card.block else {
            panic!("expected a linked document");
        };
        assert_eq!(page_id, "doc id");
        let params = Value::Object(card.params);
        assert_eq!(
            params,
            json!({"blockIds": ["a", "b"], "elementIds": ["e", "f"], "mode": "edgeless"})
        );

        let copied = linked_card_url_for_origin(origin, room, &page_id, Some(&params));
        assert_eq!(
            copied,
            "https://team.example:8443/workspace/team%20%2F%E7%A0%94/doc%20id?blockIds=a%2Cb&mode=edgeless&elementIds=e%2Cf"
        );
        let pasted = canvas_url_card(&copied, origin, room).unwrap();
        assert!(
            matches!(pasted.block, BlockSpec::EmbedLinkedDoc { page_id: id, .. } if id == page_id)
        );
        assert_eq!(Value::Object(pasted.params), params);
    }

    #[test]
    fn canvas_url_card_checks_origin_and_workspace() {
        for (origin, raw, linked) in [
            (None, "https://app.affine.pro:443/workspace/w/d", true),
            (Some(" "), "https://app.affine.pro/workspace/w/d", true),
            (
                None,
                "http://app.affine.pro/workspace/w/d?mode=edgeless&elementIds=e1",
                false,
            ),
            (None, "https://app.affine.pro:8443/workspace/w/d", false),
            (None, "https://app.affine.pro/workspace/other/d", false),
            (None, "https://external.example/workspace/w/d", false),
            (None, "affine://desktop/workspace/w/d", true),
            (
                Some("http://[::1]:8080"),
                "http://[::1]:8080/workspace/w/d",
                true,
            ),
            (
                Some("http://[::1]:8080"),
                "http://[0:0:0:0:0:0:0:1]:8080/workspace/w/d",
                true,
            ),
            (
                Some("https://team.example:8443"),
                "https://user@team.example:8443/workspace/w/d",
                false,
            ),
            (
                Some("http://team.example"),
                "http://team.example:80/workspace/w/d",
                true,
            ),
            (
                Some("http://localhost:8080"),
                "http://localhost:8080/workspace/w/d?mode=page&blockIds=b1",
                true,
            ),
            (
                Some("http://localhost:8080"),
                "https://localhost:8080/workspace/w/d",
                false,
            ),
            (
                Some("https://team.example:8443"),
                "https://team.example/workspace/w/d",
                false,
            ),
        ] {
            let card = canvas_url_card(raw, origin, "w").unwrap();
            match card.block {
                BlockSpec::EmbedLinkedDoc { page_id, .. } => {
                    assert!(linked, "{raw}");
                    assert_eq!(page_id, "d", "{raw}");
                }
                BlockSpec::Bookmark { url, .. } => {
                    assert!(!linked, "{raw}");
                    assert_eq!(url, raw);
                }
                _ => panic!("unexpected card for {raw}"),
            }
        }
    }

    #[test]
    fn canvas_url_card_reads_web_desktop_document_links() {
        let copied = BlockLink::document_url(
            "https://app.affine.pro",
            "w",
            "doc id",
            Some("edgeless"),
            &["b1"],
            &["e1", "e2"],
            true,
        );
        for (raw, linked) in [
            (
                copied.as_str(),
                Some((
                    "doc id",
                    json!({"mode": "edgeless", "blockIds": ["b1"], "elementIds": ["e1", "e2"]}),
                )),
            ),
            (
                "https://app.affine.pro/desktop?workspace=w&doc=d",
                Some(("d", json!({}))),
            ),
            (
                "affine://desktop/desktop/?doc=d&workspace=w&mode=page",
                Some(("d", json!({"mode": "page"}))),
            ),
            (
                "https://app.affine.pro/desktop/?workspace=other&doc=d",
                None,
            ),
            ("https://app.affine.pro/desktop/?workspace=w", None),
            ("https://app.affine.pro/desktop/?workspace=w&doc=", None),
            ("https://app.affine.pro/desktop/x?workspace=w&doc=d", None),
            ("https://external.example/desktop/?workspace=w&doc=d", None),
            (
                "https://app.affine.pro/desktop/?workspace=w&doc=d#top",
                None,
            ),
        ] {
            let card = canvas_url_card(raw, None, "w").unwrap();
            match (card.block, linked) {
                (BlockSpec::EmbedLinkedDoc { page_id, .. }, Some((doc, params))) => {
                    assert_eq!(page_id, doc, "{raw}");
                    assert_eq!(Value::Object(card.params), params, "{raw}");
                }
                (BlockSpec::Bookmark { url, .. }, None) => assert_eq!(url, raw),
                (block, _) => panic!("unexpected card {block:?} for {raw}"),
            }
        }
    }

    #[test]
    fn canvas_bookmarks_keep_url_fragments() {
        for (raw, expected) in [
            ("http://example.com/#section", "http://example.com/#section"),
            (
                " https://example.com/guide?lang=en#part%202?x=y ",
                "https://example.com/guide?lang=en#part%202?x=y",
            ),
            (
                "https://app.affine.pro/workspace/w/d?blockIds=b#section",
                "https://app.affine.pro/workspace/w/d?blockIds=b#section",
            ),
        ] {
            let card = canvas_url_card(raw, None, "w").expect("URL card");
            let BlockSpec::Bookmark { url, .. } = card.block else {
                panic!("expected a bookmark for {raw}");
            };
            assert_eq!(url, expected);
        }
    }

    #[test]
    fn canvas_url_card_filters_empty_reference_ids() {
        let url = "https://team.example/workspace/w/d?blockIds=&elementIds=";
        let card = canvas_url_card(url, Some("https://team.example"), "w").unwrap();
        assert!(matches!(card.block, BlockSpec::EmbedLinkedDoc { .. }));
        assert_eq!(
            Value::Object(card.params),
            json!({"blockIds": [], "elementIds": []})
        );
    }
}

impl PlaygroundView {
    pub(crate) fn canvas_linked_card_url(&self, doc: &str, params: Option<&Value>) -> String {
        linked_card_url_for_origin(
            self.block_link_origin.as_deref(),
            self.state.workspace.room(),
            doc,
            params,
        )
    }

    pub(super) fn paste_canvas_url(
        &mut self,
        card: CanvasUrlCard,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let (_, size) = self.canvas_rect(window);
        let (x, y) = self.edgeless.camera.viewport_center_world(size);
        let Some((w, h)) = crate::block_flow::embed_card_size("horizontal") else {
            return false;
        };
        let id = self.fresh_block_id();
        let now = self.now_ms(cx) as u64;
        let Some(index) = self
            .snapshot
            .as_deref()
            .and_then(|s| super::next_spatial_index(s, &self.edgeless_runtime.surface_cards).ok())
        else {
            return false;
        };
        let commit = self.page_mut().ok().and_then(|page| {
            page.structural_edit(now, |page| {
                let surface = page.ensure_surface_block(now)?;
                page.add_block(&id, card.block, Some(&surface), None, now)?;
                if !card.params.is_empty() {
                    let params = blocksuite_playground_doc::schema::json_to_session_value(
                        &Value::Object(card.params),
                    );
                    page.set_block_prop(&id, "prop:params", params, now)?;
                }
                page.set_block_xywh(
                    &id,
                    [
                        (x - w / 2.0).into(),
                        (y - h / 2.0).into(),
                        w.into(),
                        h.into(),
                    ],
                    now,
                )?;
                page.set_block_index(&id, &index, now)?;
                Ok(())
            })
            .ok()
            .flatten()
        });
        if let Some(commit) = commit {
            self.did_edgeless_doc_commit(commit, cx);
            self.edgeless_set_selection([id], cx);
            return true;
        }
        false
    }
}
