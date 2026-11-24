//! `affine://` deep links that the operating system or the command line gives the app.
//!
//! The release channel sets the scheme (`affine`, `affine-beta`, `affine-canary`,
//! `affine-internal`, `affine-dev`). The host name is either `authentication` (a sign-in
//! callback) or the host of the web page that made the link. The path of a web page link
//! is a workspace route under `/workspace/<id>`.
//!
//! The parser rejects a link longer than [`MAX_LINK_BYTES`], an ID longer than
//! [`MAX_ID_BYTES`], more than [`MAX_TARGET_IDS`] block or element IDs, and an ID with a
//! control character, a path separator, or the value `.` or `..` after percent decoding.
//!
//! A sign-in callback keeps only the fields that the started sign-in checks: the OAuth code
//! and state, or the magic link email and token. Its `Debug` output hides them.

use affine_store::{CanonicalOrigin, directory::DocMode};
use percent_encoding::percent_decode_str;
use url::{Position, Url};

const SCHEMES: [&str; 5] = [
    "affine",
    "affine-beta",
    "affine-canary",
    "affine-internal",
    "affine-dev",
];

/// The longest link that the parser reads.
pub const MAX_LINK_BYTES: usize = 8 * 1024;
/// The longest workspace, document, collection, tag, block, or element ID.
pub const MAX_ID_BYTES: usize = 256;
/// The most block or element IDs of one link.
pub const MAX_TARGET_IDS: usize = 256;

/// The longest field of a sign-in callback payload.
const MAX_AUTH_FIELD_BYTES: usize = 4 * 1024;

/// One parsed deep link.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DeepLink {
    /// A sign-in callback for the sign-in that the shell started.
    Authentication {
        link: AuthLink,
        server: Option<String>,
    },
    /// A route in a workspace.
    Open(WorkspaceTarget),
}

/// The sign-in fields of an `affine://authentication` callback.
#[derive(Clone, PartialEq, Eq)]
pub enum AuthLink {
    OAuth {
        code: String,
        state: String,
    },
    MagicLink {
        email: String,
        token: String,
    },
    /// The `0.27.5` web page asks the app to open its own sign-in.
    OpenAppSignIn,
}

impl std::fmt::Debug for AuthLink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::OAuth { .. } => "OAuth",
            Self::MagicLink { .. } => "MagicLink",
            Self::OpenAppSignIn => "OpenAppSignIn",
        })
    }
}

impl AuthLink {
    fn parse(method: &str, payload: Option<&str>) -> Option<Self> {
        if method == "open-app-signin" {
            return Some(Self::OpenAppSignIn);
        }
        let payload: serde_json::Value = serde_json::from_str(payload?).ok()?;
        let field = |name: &str| {
            let value = payload.get(name)?.as_str()?;
            (!value.is_empty()
                && value.len() <= MAX_AUTH_FIELD_BYTES
                && !value.chars().any(char::is_control))
            .then(|| value.to_owned())
        };
        match method {
            "oauth" => Some(Self::OAuth {
                code: field("code")?,
                state: field("state")?,
            }),
            "magic-link" => Some(Self::MagicLink {
                email: field("email")?,
                token: field("token")?,
            }),
            _ => None,
        }
    }
}

/// The page of a workspace that a link opens.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum LinkRoute {
    /// The page that the workspace shows when it opens.
    #[default]
    Workspace,
    AllDocs,
    Trash,
    Journals,
    Collections,
    Tags,
    Settings,
    Doc(String),
    Collection(String),
    Tag(String),
}

/// The workspace route of a deep link.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WorkspaceTarget {
    pub workspace_id: String,
    pub route: LinkRoute,
    pub origin: Option<CanonicalOrigin>,
    pub new_tab: bool,
    pub mode: Option<DocMode>,
    pub block_ids: Vec<String>,
    pub element_ids: Vec<String>,
}

/// A usable ID: not empty, not `.` or `..`, no separator or control character, and short.
fn checked_id(id: String) -> Option<String> {
    (!id.is_empty()
        && id.len() <= MAX_ID_BYTES
        && id != "."
        && id != ".."
        && !id.chars().any(|c| c == '/' || c == '\\' || c.is_control()))
    .then_some(id)
}

impl DeepLink {
    /// Parse `raw`, or return `None` for a URL that is not a usable AFFiNE deep link.
    pub fn parse(raw: &str) -> Option<Self> {
        if raw.len() > MAX_LINK_BYTES {
            return None;
        }
        let url = Url::parse(raw).ok()?;
        if !SCHEMES.contains(&url.scheme()) {
            return None;
        }
        let query = |key: &str| {
            url.query_pairs()
                .find(|(name, _)| name == key)
                .map(|(_, value)| value.into_owned())
                .filter(|value| !value.is_empty())
        };
        if url.host_str() == Some("authentication") {
            let single = |key: &str| url.query_pairs().filter(|(name, _)| name == key).count() <= 1;
            if !single("method") || !single("payload") {
                return None;
            }
            return Some(Self::Authentication {
                link: AuthLink::parse(&query("method")?, query("payload").as_deref())?,
                server: query("server"),
            });
        }
        let segments = url
            .path_segments()?
            .filter(|segment| !segment.is_empty())
            .map(|segment| {
                let decoded = percent_decode_str(segment).decode_utf8().ok()?;
                checked_id(decoded.into_owned())
            })
            .collect::<Option<Vec<_>>>()?;
        let [workspace, workspace_id, path @ ..] = segments.as_slice() else {
            return None;
        };
        if workspace != "workspace" {
            return None;
        }
        let route = match path {
            [] => LinkRoute::Workspace,
            [name] => match name.as_str() {
                "all" => LinkRoute::AllDocs,
                "trash" => LinkRoute::Trash,
                "journals" => LinkRoute::Journals,
                "collection" => LinkRoute::Collections,
                "tag" => LinkRoute::Tags,
                "settings" => LinkRoute::Settings,
                doc => LinkRoute::Doc(doc.to_owned()),
            },
            [kind, item] if kind == "collection" => LinkRoute::Collection(item.clone()),
            [kind, item] if kind == "tag" => LinkRoute::Tag(item.clone()),
            _ => return None,
        };
        // A self-hosted link gives its HTTP(S) origin, since the app scheme hides it.
        let origin = if let Some(server) = query("server") {
            Url::parse(&server)
                .ok()
                .filter(|server| server.username().is_empty() && server.password().is_none())
                .and_then(|server| CanonicalOrigin::parse(server.as_str()).ok())
        } else {
            url.host_str().and_then(|_| {
                let authority = &url[Position::BeforeHost..Position::AfterPort];
                CanonicalOrigin::parse(&format!("https://{authority}")).ok()
            })
        };
        let mut target = WorkspaceTarget {
            workspace_id: workspace_id.clone(),
            route,
            origin,
            new_tab: query("new-tab").is_some(),
            ..Default::default()
        };
        if matches!(target.route, LinkRoute::Doc(_)) {
            target.mode = match query("mode").as_deref() {
                Some("page") => Some(DocMode::Page),
                Some("edgeless") => Some(DocMode::Edgeless),
                _ => None,
            };
            let ids = |key| -> Option<Vec<String>> {
                let Some(ids) = query(key) else {
                    return Some(Vec::new());
                };
                let ids = ids
                    .split(',')
                    .filter(|id| !id.is_empty())
                    .map(|id| checked_id(id.to_owned()))
                    .collect::<Option<Vec<_>>>()?;
                (ids.len() <= MAX_TARGET_IDS).then_some(ids)
            };
            target.block_ids = ids("blockIds")?;
            target.element_ids = ids("elementIds")?;
        }
        Some(Self::Open(target))
    }

    /// The first AFFiNE deep link in command line arguments.
    pub fn from_args<I: IntoIterator<Item = String>>(args: I) -> Option<Self> {
        args.into_iter().find_map(|arg| Self::parse(&arg))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn open(host: &str, workspace: &str, route: LinkRoute, new_tab: bool) -> Option<DeepLink> {
        Some(DeepLink::Open(WorkspaceTarget {
            workspace_id: workspace.into(),
            route,
            origin: Some(CanonicalOrigin::parse(&format!("https://{host}")).unwrap()),
            new_tab,
            ..Default::default()
        }))
    }

    #[test]
    fn parses_workspace_routes_and_sign_in_callbacks() {
        let doc = |id: &str| LinkRoute::Doc(id.into());
        let cases: Vec<(&str, Option<DeepLink>)> = vec![
            (
                "affine://app.affine.pro/workspace/ws-1/doc-1?new-tab=1",
                open("app.affine.pro", "ws-1", doc("doc-1"), true),
            ),
            (
                "affine-canary://localhost/workspace/ws%201/doc%20one",
                open("localhost", "ws 1", doc("doc one"), false),
            ),
            (
                "affine://h/workspace/ws/doc?mode=edgeless&blockIds=b1,,b2&elementIds=e1",
                Some(DeepLink::Open(WorkspaceTarget {
                    workspace_id: "ws".into(),
                    route: doc("doc"),
                    origin: Some(CanonicalOrigin::parse("https://h").unwrap()),
                    new_tab: false,
                    mode: Some(DocMode::Edgeless),
                    block_ids: vec!["b1".into(), "b2".into()],
                    element_ids: vec!["e1".into()],
                })),
            ),
            (
                "affine://h/workspace/ws/all?mode=page",
                open("h", "ws", LinkRoute::AllDocs, false),
            ),
            (
                "affine://h/workspace/ws/",
                open("h", "ws", LinkRoute::Workspace, false),
            ),
            (
                "affine://h/workspace/ws/collection/c1",
                open("h", "ws", LinkRoute::Collection("c1".into()), false),
            ),
            (
                "affine://h/workspace/ws/tag/t1",
                open("h", "ws", LinkRoute::Tag("t1".into()), false),
            ),
            (
                "affine://authentication?method=oauth&payload=%7B%22code%22%3A%22c+1%22%2C%22state%22%3A%22s%22%7D&server=https%3A%2F%2Fa.example",
                Some(DeepLink::Authentication {
                    link: AuthLink::OAuth {
                        code: "c 1".into(),
                        state: "s".into(),
                    },
                    server: Some("https://a.example".into()),
                }),
            ),
            (
                "affine-canary://authentication?method=magic-link&payload=%7B%22email%22%3A%22lin%40example.com%22%2C%22token%22%3A%22t%22%7D",
                Some(DeepLink::Authentication {
                    link: AuthLink::MagicLink {
                        email: "lin@example.com".into(),
                        token: "t".into(),
                    },
                    server: None,
                }),
            ),
            (
                "affine://authentication?method=open-app-signin&payload=x",
                Some(DeepLink::Authentication {
                    link: AuthLink::OpenAppSignIn,
                    server: None,
                }),
            ),
            ("affine://authentication?method=oauth&payload=%7B%7D", None),
            (
                "affine://authentication?method=oauth&payload=%7B%22code%22%3A%22%22%2C%22state%22%3A%22s%22%7D",
                None,
            ),
            (
                "affine://authentication?method=oauth&payload=%7B%22code%22%3A%22c%5Cn%22%2C%22state%22%3A%22s%22%7D",
                None,
            ),
            (
                "affine://authentication?method=oauth&method=oauth&payload=%7B%22code%22%3A%22c%22%2C%22state%22%3A%22s%22%7D",
                None,
            ),
            ("affine://authentication?method=oauth&payload=%ZZ", None),
            ("affine://authentication?method=token&payload=x", None),
            ("affine://authentication?payload=x", None),
            ("affine://h/workspace", None),
            ("affine://h/workspace/ws/doc/extra", None),
            ("affine://h/sign-in", None),
            ("affine://h/workspace/ws/%FF", None),
            ("affine://h/workspace/ws/a%2Fb", None),
            ("affine://h/workspace/ws/a%5Cb", None),
            ("affine://h/workspace/ws/a%00b", None),
            ("affine://h/workspace/ws/a%0Ab", None),
            ("affine://h/workspace/%2E%2E/doc", None),
            ("affine://h/workspace/ws/doc?blockIds=a,..", None),
            ("affine://h/workspace/ws/doc?blockIds=a%00b", None),
            ("https://app.affine.pro/workspace/ws/doc", None),
            ("affine-nightly://h/workspace/ws/doc", None),
            ("not a url", None),
        ];
        for (raw, expected) in cases {
            assert_eq!(DeepLink::parse(raw), expected, "{raw}");
        }
    }

    #[test]
    fn parses_standard_workspace_paths_with_tab_and_server_parameters() {
        for (path, route) in [
            ("trash", LinkRoute::Trash),
            ("journals", LinkRoute::Journals),
            ("collection", LinkRoute::Collections),
            ("tag", LinkRoute::Tags),
            ("settings", LinkRoute::Settings),
        ] {
            let raw = format!(
                "affine-dev://self.example:3000/workspace/ws/{path}?new-tab=0&server=http%3A%2F%2Fself.example%3A3000"
            );
            let Some(DeepLink::Open(target)) = DeepLink::parse(&raw) else {
                panic!("expected a workspace link");
            };
            assert_eq!(target.route, route);
            assert!(target.new_tab);
            assert_eq!(target.origin.unwrap().as_str(), "http://self.example:3000");
        }
        let raw = "affine://h/workspace/ws/doc?new-tab=&server=ftp%3A%2F%2Fh";
        let Some(DeepLink::Open(target)) = DeepLink::parse(raw) else {
            panic!("expected a workspace link");
        };
        assert!(!target.new_tab);
        assert!(target.origin.is_none());
    }

    #[test]
    fn rejects_links_and_ids_over_their_limits() {
        let id = "a".repeat(MAX_ID_BYTES);
        let ids = vec!["b"; MAX_TARGET_IDS].join(",");
        let long_link = format!(
            "affine://h/workspace/ws/doc?pad={}",
            "p".repeat(MAX_LINK_BYTES)
        );
        for (raw, accepted) in [
            (format!("affine://h/workspace/{id}/doc"), true),
            (format!("affine://h/workspace/{id}a/doc"), false),
            (format!("affine://h/workspace/ws/doc?blockIds={ids}"), true),
            (
                format!("affine://h/workspace/ws/doc?blockIds={ids},b"),
                false,
            ),
            (long_link, false),
        ] {
            assert_eq!(DeepLink::parse(&raw).is_some(), accepted, "{}", &raw[..80]);
        }
    }

    #[test]
    fn takes_the_first_deep_link_from_arguments() {
        let args = [
            "--data-dir",
            "/tmp/x",
            "affine://h/workspace/a/b",
            "affine://h/workspace/c",
        ];
        assert_eq!(
            DeepLink::from_args(args.map(String::from)),
            open("h", "a", LinkRoute::Doc("b".into()), false)
        );
        assert_eq!(DeepLink::from_args(["--data-dir".to_owned()]), None);
    }
}
