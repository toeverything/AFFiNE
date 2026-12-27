//! Links that open the mobile shell: `affine://<kind>/...` and the `https` links of a server.
//!
//! A link only names IDs. The shell looks them up among the workspaces it lists, so a link
//! never becomes a file path and never selects an account.

use affine_store::CanonicalOrigin;

use crate::state::DocMode;

/// Longest link that the shell reads.
const MAX_LINK_LEN: usize = 4096;
/// Longest workspace ID, document ID, or invitation token in a link.
const MAX_ID_LEN: usize = 256;

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum DeepLink {
    /// `/workspace/<workspace>/<doc>`: a document of a listed workspace, else the published
    /// document at the same address. `?mode=page` or `?mode=edgeless` picks the view.
    Workspace {
        origin: Option<CanonicalOrigin>,
        workspace_id: String,
        doc_id: String,
        mode: Option<DocMode>,
    },
    /// `/share/<workspace>/<doc>`: a published document, read without an account.
    /// `?mode=page` or `?mode=edgeless` picks the view.
    Share {
        origin: Option<CanonicalOrigin>,
        workspace_id: String,
        doc_id: String,
        mode: Option<DocMode>,
    },
    /// `/invite/<token>`: an invitation to a workspace.
    Invite {
        origin: Option<CanonicalOrigin>,
        token: String,
    },
}

impl DeepLink {
    /// Report the link as a `mobile.deep_link` fact. Its workspace is the listed workspace
    /// that the link names on its server, else the IDs of the link. An invitation token stays
    /// out of it.
    pub(crate) fn report_opened(&self, state: &crate::state::MobileAppState) {
        use crate::telemetry_hub::{FactWorkspace, deep_link_opened};

        let (kind, origin, ids) = match self {
            Self::Workspace {
                origin,
                workspace_id,
                doc_id,
                ..
            } => ("workspace", origin, Some((workspace_id, doc_id))),
            Self::Share {
                origin,
                workspace_id,
                doc_id,
                ..
            } => ("share", origin, Some((workspace_id, doc_id))),
            Self::Invite { origin, .. } => ("invite", origin, None),
        };
        let target = ids.map(|(workspace_id, doc_id)| {
            let listed = matches!(self, Self::Workspace { .. })
                .then(|| super::linked_workspace(state, origin.as_ref(), workspace_id))
                .flatten();
            let workspace = match listed {
                Some(idx) => FactWorkspace::of(&state.workspace_store[idx]),
                None => FactWorkspace::unlisted(
                    origin.as_ref().map(CanonicalOrigin::as_str),
                    workspace_id,
                ),
            };
            (workspace, doc_id.as_str())
        });
        deep_link_opened(state, kind, origin.is_some(), target);
    }
}

/// Read a shell link. An `affine://` link has no origin: the shell uses its official server.
/// Return `None` for any other URL, including `affine://authentication` and
/// `affine://share-inbox`.
pub fn parse_deep_link(url: &str) -> Option<DeepLink> {
    let url = url.trim();
    if url.len() > MAX_LINK_LEN || url.contains('\\') || url.chars().any(char::is_control) {
        return None;
    }
    let base = url.split(['?', '#']).next()?;
    let (scheme, rest) = base.split_once("://")?;
    let (origin, path) = if scheme.eq_ignore_ascii_case("affine") {
        (None, rest)
    } else if scheme.eq_ignore_ascii_case("https") || scheme.eq_ignore_ascii_case("http") {
        let (authority, path) = rest.split_once('/')?;
        if authority.contains(['@', '%']) || authority.chars().any(char::is_whitespace) {
            return None;
        }
        let origin = CanonicalOrigin::parse(&format!("{scheme}://{authority}")).ok()?;
        (Some(origin), path)
    } else {
        return None;
    };
    let path = path.strip_suffix('/').unwrap_or(path);
    let mut segments = path.split('/');
    let kind = segments.next()?.to_ascii_lowercase();
    let link = match kind.as_str() {
        "workspace" | "share" => {
            let workspace_id = decode_id(segments.next()?)?;
            let doc_id = decode_id(segments.next()?)?;
            let mode = view_mode(url);
            if kind == "workspace" {
                DeepLink::Workspace {
                    origin,
                    workspace_id,
                    doc_id,
                    mode,
                }
            } else {
                DeepLink::Share {
                    origin,
                    workspace_id,
                    doc_id,
                    mode,
                }
            }
        }
        "invite" => {
            let token = segments.next()?;
            let valid = !token.is_empty()
                && token.len() <= MAX_ID_LEN
                && token
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~'));
            if !valid {
                return None;
            }
            DeepLink::Invite {
                origin,
                token: token.to_owned(),
            }
        }
        _ => return None,
    };
    segments.next().is_none().then_some(link)
}

/// The `mode` query parameter of `url`: `page` or `edgeless`. Any other value picks no mode.
fn view_mode(url: &str) -> Option<DocMode> {
    let query = url.split('#').next()?.split_once('?')?.1;
    query
        .split('&')
        .filter_map(|pair| pair.split_once('='))
        .find(|(key, _)| *key == "mode")
        .and_then(|(_, value)| match value {
            "page" => Some(DocMode::Page),
            "edgeless" => Some(DocMode::Edgeless),
            _ => None,
        })
}

/// Percent-decode one path segment into an ID. Reject an empty or dot ID, a separator, a
/// control character, and bytes that are not UTF-8.
fn decode_id(segment: &str) -> Option<String> {
    let mut bytes = segment.bytes();
    let mut decoded = Vec::with_capacity(segment.len());
    while let Some(byte) = bytes.next() {
        if byte != b'%' {
            decoded.push(byte);
            continue;
        }
        let high = char::from(bytes.next()?).to_digit(16)?;
        let low = char::from(bytes.next()?).to_digit(16)?;
        decoded.push(u8::try_from(high * 16 + low).ok()?);
    }
    let id = String::from_utf8(decoded).ok()?;
    let valid = !matches!(id.as_str(), "" | "." | "..")
        && id.len() <= MAX_ID_LEN
        && !id.contains(['/', '\\'])
        && !id.chars().any(char::is_control);
    valid.then_some(id)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn origin(url: &str) -> Option<CanonicalOrigin> {
        CanonicalOrigin::parse(url).ok()
    }

    #[test]
    fn links_name_ids_only_and_reject_paths_and_other_hosts() {
        let workspace = |o: Option<&str>, w: &str, d: &str, mode| DeepLink::Workspace {
            origin: o.and_then(origin),
            workspace_id: w.into(),
            doc_id: d.into(),
            mode,
        };
        let share = |o: Option<&str>, w: &str, d: &str, mode| DeepLink::Share {
            origin: o.and_then(origin),
            workspace_id: w.into(),
            doc_id: d.into(),
            mode,
        };
        let invite = |o: Option<&str>, t: &str| DeepLink::Invite {
            origin: o.and_then(origin),
            token: t.into(),
        };
        let long = "a".repeat(MAX_ID_LEN + 1);
        let cases: Vec<(String, Option<DeepLink>)> = vec![
            (
                "affine://workspace/ws-1/doc-1".into(),
                Some(workspace(None, "ws-1", "doc-1", None)),
            ),
            (
                "affine://workspace/ws-1/doc-1?mode=edgeless".into(),
                Some(workspace(None, "ws-1", "doc-1", Some(DocMode::Edgeless))),
            ),
            (
                "affine://workspace/ws-1/doc-1?x=1&mode=page#b".into(),
                Some(workspace(None, "ws-1", "doc-1", Some(DocMode::Page))),
            ),
            (
                "affine://workspace/ws-1/doc-1?mode=slides".into(),
                Some(workspace(None, "ws-1", "doc-1", None)),
            ),
            (
                "https://app.affine.pro/workspace/ws%201/doc-1/?mode=page#b".into(),
                Some(workspace(
                    Some("https://app.affine.pro"),
                    "ws 1",
                    "doc-1",
                    Some(DocMode::Page),
                )),
            ),
            (
                "AFFINE://Share/ws/doc".into(),
                Some(share(None, "ws", "doc", None)),
            ),
            (
                "affine://share/ws/doc?mode=edgeless".into(),
                Some(share(None, "ws", "doc", Some(DocMode::Edgeless))),
            ),
            (
                "https://notes.example.com:8443/share/ws/doc".into(),
                Some(share(
                    Some("https://notes.example.com:8443"),
                    "ws",
                    "doc",
                    None,
                )),
            ),
            (
                "affine://invite/Ab-9_x.~".into(),
                Some(invite(None, "Ab-9_x.~")),
            ),
            (
                "https://app.affine.pro/invite/tok".into(),
                Some(invite(Some("https://app.affine.pro"), "tok")),
            ),
            // Paths, separators, and traversal never pass.
            ("affine://workspace/..%2F..%2Fetc/doc".into(), None),
            ("affine://workspace/ws/%2E%2E".into(), None),
            ("affine://workspace/ws/a%2Fb".into(), None),
            ("affine://workspace/ws/doc/extra".into(), None),
            ("affine://workspace/ws".into(), None),
            ("affine://workspace/ws/%ZZ".into(), None),
            ("affine://workspace/ws/%FF".into(), None),
            ("affine://workspace/ws/d%00c".into(), None),
            (format!("affine://workspace/ws/{long}"), None),
            ("affine://invite/a%2Fb".into(), None),
            ("affine://invite/".into(), None),
            // Other hosts, schemes, and credentials in the authority.
            ("affine://authentication?method=oauth".into(), None),
            ("affine://share-inbox".into(), None),
            ("ftp://app.affine.pro/workspace/ws/doc".into(), None),
            ("https://user@app.affine.pro/workspace/ws/doc".into(), None),
            ("https://app.affine.pro\\workspace/ws/doc".into(), None),
            ("https://app.affine.pro/other/ws/doc".into(), None),
        ];
        for (url, expected) in cases {
            assert_eq!(parse_deep_link(&url), expected, "{url}");
        }
        assert_eq!(
            parse_deep_link(&format!(
                "affine://workspace/ws/{}",
                "b".repeat(MAX_LINK_LEN)
            )),
            None
        );
    }
}
