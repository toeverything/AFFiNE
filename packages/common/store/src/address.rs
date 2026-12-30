use std::{fmt, str::FromStr};

use crate::{
    StoreError, StoreResult,
    directory::DocId,
    workspace_db::{TableDocId, UserdataTableName, WorkspaceDbTableName},
};

/// The canonical HTTP or HTTPS origin of a server.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct CanonicalOrigin(String);

impl CanonicalOrigin {
    pub fn parse(endpoint: &str) -> StoreResult<Self> {
        let invalid = || StoreError::InvalidPath("expected an HTTP or HTTPS origin".into());
        let url = ParsedUrl::parse(endpoint.trim()).ok_or_else(invalid)?;
        if !matches!(url.scheme().as_str(), "http" | "https") {
            return Err(invalid());
        }
        url.origin().map(Self).ok_or_else(invalid)
    }

    pub fn matches_transport_endpoint(&self, endpoint: &str) -> bool {
        let Some(url) = ParsedUrl::parse(endpoint) else {
            return false;
        };
        if url.has_credentials() {
            return false;
        }
        let Some(origin) = url.origin() else {
            return false;
        };
        match url.scheme().as_str() {
            "http" | "https" => self.0 == origin,
            "ws" => self.0.strip_prefix("http:") == origin.strip_prefix("ws:"),
            "wss" => self.0.strip_prefix("https:") == origin.strip_prefix("wss:"),
            _ => false,
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl FromStr for CanonicalOrigin {
    type Err = StoreError;

    fn from_str(endpoint: &str) -> StoreResult<Self> {
        Self::parse(endpoint)
    }
}

impl fmt::Display for CanonicalOrigin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// An absolute URL, parsed by the `url` crate on native targets and by the
/// browser's WHATWG `URL` on the Web, so that Web builds link no URL or IDNA
/// tables. Both parsers give the same parts for the URLs read here.
pub struct ParsedUrl {
    #[cfg(not(target_family = "wasm"))]
    url: url::Url,
    #[cfg(target_family = "wasm")]
    url: web_sys::Url,
}

impl ParsedUrl {
    pub fn parse(input: &str) -> Option<Self> {
        #[cfg(not(target_family = "wasm"))]
        let url = url::Url::parse(input).ok()?;
        #[cfg(target_family = "wasm")]
        let url = web_sys::Url::new(input).ok()?;
        Some(Self { url })
    }

    /// The scheme in lower case, without the trailing `:`.
    pub fn scheme(&self) -> String {
        #[cfg(not(target_family = "wasm"))]
        {
            self.url.scheme().to_owned()
        }
        #[cfg(target_family = "wasm")]
        {
            self.url.protocol().trim_end_matches(':').to_owned()
        }
    }

    /// The ASCII host, with brackets around an IPv6 address. `None` when the
    /// URL has no host or an empty host.
    pub fn host(&self) -> Option<String> {
        #[cfg(not(target_family = "wasm"))]
        let host = self.url.host_str().unwrap_or_default().to_owned();
        #[cfg(target_family = "wasm")]
        let host = self.url.hostname();
        (!host.is_empty()).then_some(host)
    }

    /// The port, or `None` when it is absent or the default port of the scheme.
    pub fn port(&self) -> Option<u16> {
        #[cfg(not(target_family = "wasm"))]
        {
            self.url.port()
        }
        #[cfg(target_family = "wasm")]
        {
            self.url.port().parse().ok()
        }
    }

    /// Whether the URL carries a user name or a non-empty password.
    pub fn has_credentials(&self) -> bool {
        #[cfg(not(target_family = "wasm"))]
        {
            !self.url.username().is_empty() || self.url.password().is_some()
        }
        #[cfg(target_family = "wasm")]
        {
            !self.url.username().is_empty() || !self.url.password().is_empty()
        }
    }

    /// The decoded value of the first query parameter named `key`.
    pub fn query_value(&self, key: &str) -> Option<String> {
        #[cfg(not(target_family = "wasm"))]
        {
            self.url
                .query_pairs()
                .find_map(|(name, value)| (name == key).then(|| value.into_owned()))
        }
        #[cfg(target_family = "wasm")]
        {
            self.url.search_params().get(key)
        }
    }

    /// The serialized URL string, with lower-case scheme and ASCII-encoded host.
    pub fn href(&self) -> String {
        #[cfg(not(target_family = "wasm"))]
        {
            self.url.as_str().to_owned()
        }
        #[cfg(target_family = "wasm")]
        {
            self.url.href()
        }
    }

    /// `scheme://host[:port]`, which is the ASCII origin of an `http`, `https`,
    /// `ws`, or `wss` URL. `None` when the URL has no host.
    pub fn origin(&self) -> Option<String> {
        let (scheme, host) = (self.scheme(), self.host()?);
        Some(match self.port() {
            Some(port) => format!("{scheme}://{host}:{port}"),
            None => format!("{scheme}://{host}"),
        })
    }
}

#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct AccountScope {
    pub origin: CanonicalOrigin,
    pub user_id: String,
}

#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum SpaceKind {
    Workspace(String),
    Userspace(String),
}

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum WorkspaceTableKind {
    Database(WorkspaceDbTableName),
    UserSettings,
    DocIntegrationRef,
}

#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum WorkspaceResource {
    Root,
    Page(String),
    Table(WorkspaceTableKind),
    UserFavorite,
}

#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum UserspaceResource {
    EditorSetting,
}

/// A resource and its space form one route. The enum prevents a cross-space pairing.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum DocRoute {
    Workspace {
        id: String,
        resource: WorkspaceResource,
    },
    Userspace {
        id: String,
        resource: UserspaceResource,
    },
}

#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct DocAddress {
    pub scope: AccountScope,
    pub route: DocRoute,
}

impl DocAddress {
    pub fn space(&self) -> SpaceKind {
        match &self.route {
            DocRoute::Workspace { id, .. } => SpaceKind::Workspace(id.clone()),
            DocRoute::Userspace { id, .. } => SpaceKind::Userspace(id.clone()),
        }
    }

    /// Interpret a storage key within a known workspace.
    pub fn from_workspace_storage_key(
        scope: AccountScope,
        workspace_id: &str,
        key: &str,
    ) -> Option<Self> {
        let resource = if key == workspace_id {
            WorkspaceResource::Root
        } else {
            match TableDocId::parse(key, &scope.user_id) {
                Some(TableDocId::Db(table)) => {
                    WorkspaceResource::Table(WorkspaceTableKind::Database(table))
                }
                Some(TableDocId::Userdata(UserdataTableName::Favorite)) => {
                    WorkspaceResource::UserFavorite
                }
                Some(TableDocId::Userdata(UserdataTableName::Settings)) => {
                    WorkspaceResource::Table(WorkspaceTableKind::UserSettings)
                }
                Some(TableDocId::Userdata(UserdataTableName::DocIntegrationRef)) => {
                    WorkspaceResource::Table(WorkspaceTableKind::DocIntegrationRef)
                }
                None if DocId::is_canonical(key) => WorkspaceResource::Page(key.into()),
                None => return None,
            }
        };
        Some(Self {
            scope,
            route: DocRoute::Workspace {
                id: workspace_id.into(),
                resource,
            },
        })
    }

    /// Find the local storage key for a route in this account and workspace.
    pub fn workspace_storage_key(
        &self,
        scope: &AccountScope,
        workspace_id: &str,
    ) -> Option<String> {
        if &self.scope != scope {
            return None;
        }
        let DocRoute::Workspace { id, resource } = &self.route else {
            return None;
        };
        if id != workspace_id {
            return None;
        }
        Some(match resource {
            WorkspaceResource::Root => id.clone(),
            WorkspaceResource::Page(page) if page != id && DocId::is_canonical(page) => {
                page.clone()
            }
            WorkspaceResource::Page(_) => return None,
            WorkspaceResource::Table(table) => match table {
                WorkspaceTableKind::Database(table) => table.local_doc_id(),
                WorkspaceTableKind::UserSettings => {
                    UserdataTableName::Settings.local_doc_id(&scope.user_id)
                }
                WorkspaceTableKind::DocIntegrationRef => {
                    UserdataTableName::DocIntegrationRef.local_doc_id(&scope.user_id)
                }
            },
            WorkspaceResource::UserFavorite => {
                UserdataTableName::Favorite.local_doc_id(&scope.user_id)
            }
        })
    }
}

/// The monotonic sequence of a local commit.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct LocalSeq(pub u64);

/// Proof that a peer durably accepted this commit.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CommitReceipt {
    pub address: DocAddress,
    pub seq: LocalSeq,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn websocket_endpoint_must_match_the_account_origin() {
        let scope = CanonicalOrigin::parse("https://example.org:8443").unwrap();
        for (url, matches) in [
            ("wss://EXAMPLE.org:8443/socket.io/?EIO=4", true),
            ("https://example.org:8443/sync", true),
            ("ws://example.org:8443/sync", false),
            ("wss://example.org/sync", false),
            ("wss://example.org.evil.test:8443/sync", false),
            ("wss://person:secret@example.org:8443/sync", false),
            ("wss://person@example.org:8443/sync", false),
            ("wss://:secret@example.org:8443/sync", false),
            ("wss://:@example.org:8443/sync", true),
            ("wss://@example.org:8443/sync", true),
            ("capacitor://example.org:8443/sync", false),
        ] {
            assert_eq!(scope.matches_transport_endpoint(url), matches, "{url}");
        }
    }

    #[test]
    fn normalizes_http_origins_and_rejects_non_http_origins() {
        for (input, expected) in [
            (
                " HTTPS://EXAMPLE.COM:443/path?q=1#f ",
                Some("https://example.com"),
            ),
            ("http://[::1]:80/", Some("http://[::1]")),
            ("https://[::1]:8443", Some("https://[::1]:8443")),
            (
                "https://bücher.example/",
                Some("https://xn--bcher-kva.example"),
            ),
            ("file:///tmp/a", None),
            ("//example.com", None),
            ("about:blank", None),
        ] {
            let actual = CanonicalOrigin::parse(input).ok();
            assert_eq!(actual.as_ref().map(CanonicalOrigin::as_str), expected);
        }
    }

    #[test]
    fn parsed_url_href_normalizes_scheme_and_idn_host() {
        for (input, expected) in [
            (
                "HTTPS://Example.COM/Path?a=1#h",
                "https://example.com/Path?a=1#h",
            ),
            (
                "https://例子.测试/图",
                "https://xn--fsqu00a.xn--0zwm56d/%E5%9B%BE",
            ),
            ("HTTPS://[::1]:3010/doc", "https://[::1]:3010/doc"),
            (
                "https://sub_domain.example.com/a",
                "https://sub_domain.example.com/a",
            ),
        ] {
            let parsed = ParsedUrl::parse(input).expect("valid url");
            assert_eq!(parsed.href(), expected, "{input}");
        }
        assert!(ParsedUrl::parse("https://999.1.1.1/bad").is_none());
    }

    #[test]
    fn identical_space_ids_do_not_alias_across_spaces_or_accounts() {
        let scope = AccountScope {
            origin: CanonicalOrigin::parse("https://example.com").unwrap(),
            user_id: "alice".into(),
        };
        let favorite = DocAddress {
            scope: scope.clone(),
            route: DocRoute::Workspace {
                id: "same-id".into(),
                resource: WorkspaceResource::UserFavorite,
            },
        };
        let setting = DocAddress {
            scope,
            route: DocRoute::Userspace {
                id: "same-id".into(),
                resource: UserspaceResource::EditorSetting,
            },
        };
        assert_ne!(favorite, setting);
        assert_ne!(favorite.space(), setting.space());
        let mut other_account = favorite.clone();
        other_account.scope.user_id = "bob".into();
        assert_ne!(favorite, other_account);
        let mut forged_page = favorite.clone();
        forged_page.route = DocRoute::Workspace {
            id: "same-id".into(),
            resource: WorkspaceResource::Page("db$folders".into()),
        };
        assert!(
            forged_page
                .workspace_storage_key(&favorite.scope, "same-id")
                .is_none()
        );
        assert!(
            favorite
                .workspace_storage_key(&other_account.scope, "same-id")
                .is_none()
        );
    }
}
