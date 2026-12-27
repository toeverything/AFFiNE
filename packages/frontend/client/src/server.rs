//! Multi-server registry (official cloud + self-hosted) enforcing iron rule `F3`.
//!
//! A Web host binds only its own origin. A native host adds, probes, and removes self-hosted
//! servers. Every self-hosted endpoint is an HTTP or HTTPS origin without user information. On
//! Android a public host must use HTTPS; plain HTTP is permitted only for `localhost`,
//! `127.0.0.0/8`, `[::1]`, and the RFC 1918 private ranges.

use std::{
    collections::{BTreeMap, BTreeSet},
    net::{Ipv4Addr, Ipv6Addr},
};

use affine_legacy_import::{LegacyLocalStorageSnapshot, LegacyServerMetadata};
use affine_store::{AccountScope, CanonicalOrigin};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{
    ClientError, ClientResult,
    host::{BuildChannel, HostKind, PlatformKind},
    remote::{
        OAuthProvider, RemoteError, ServerCapabilities, ServerProbe, ServerProbePort,
        ensure_supported_server_version, is_supported_server_version,
    },
};

/// Built-in official AFFiNE Cloud server identifier matching `BUILD_IN_SERVERS`.
pub const DEFAULT_CLOUD_SERVER_ID: &str = "affine-cloud";

/// The official cloud server of a build. Stable iOS builds use their own domain; every other
/// platform of a channel shares one server.
pub const fn official_cloud_base_url(
    platform: PlatformKind,
    channel: BuildChannel,
) -> &'static str {
    match (platform, channel) {
        (PlatformKind::Ios, BuildChannel::Stable) => "https://apple.getaffineapp.com",
        (
            PlatformKind::Desktop | PlatformKind::Android | PlatformKind::Web,
            BuildChannel::Stable,
        ) => "https://app.affine.pro",
        (_, BuildChannel::Beta | BuildChannel::Internal) => "https://insider.affine.pro",
        (_, BuildChannel::Canary) => "https://affine.fail",
    }
}

pub(crate) fn is_local_server_id(id: &str) -> bool {
    matches!(id, "" | "local")
}

/// Registered server entry managed by [`ServerRegistry`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerEntry {
    pub id: String,
    pub base_url: String,
    pub is_self_hosted: bool,
    pub built_in: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capabilities: Option<ServerCapabilities>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub captcha_required: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oauth_providers: Option<Vec<OAuthProvider>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config: Option<Value>,
}

impl ServerEntry {
    /// Return the typed capabilities cached from the latest probe, if available.
    pub fn cached_capabilities(&self) -> Option<&ServerCapabilities> {
        self.capabilities.as_ref()
    }

    /// Return whether the latest probe reported a captcha gate for sign-in emails.
    pub fn captcha_required(&self) -> bool {
        self.captcha_required.unwrap_or(false)
    }

    /// Return the typed OAuth providers cached from the latest probe, if known.
    ///
    /// Returns `Some(&[])` when the server explicitly disables OAuth or advertises an empty
    /// provider list, and `None` when the server has not yet reported OAuth provider metadata.
    pub fn oauth_providers(&self) -> Option<&[OAuthProvider]> {
        self.oauth_providers.as_deref()
    }

    /// The names in the stored server config. An empty array reports an empty set.
    pub fn feature_names(&self) -> Option<impl Iterator<Item = &str> + Clone> {
        let config = self.config.as_ref()?;
        if config
            .get("version")
            .and_then(Value::as_str)
            .is_some_and(|version| !is_supported_server_version(version))
        {
            return None;
        }
        Some(
            config
                .get("features")?
                .as_array()?
                .iter()
                .filter_map(Value::as_str),
        )
    }

    fn apply_probe(&mut self, probe: &ServerProbe) {
        self.capabilities = probe.capabilities;
        self.captcha_required = Some(probe.captcha_required);
        self.oauth_providers = probe.oauth_providers.clone();
        self.config = Some(verified_config(probe));
    }

    fn invalidate_probe(&mut self, version: String) {
        let mut config = match self.config.take() {
            Some(Value::Object(config)) => config,
            _ => serde_json::Map::new(),
        };
        config.insert("version".into(), Value::String(version));
        config.remove("features");
        self.capabilities = None;
        self.captcha_required = None;
        self.oauth_providers = None;
        self.config = Some(Value::Object(config));
    }
}

/// The set of advertised features for the current account.
#[derive(Default)]
pub struct ServerFeatures(Option<(AccountScope, BTreeSet<String>)>);

impl ServerFeatures {
    pub fn has_feature(&self, scope: &AccountScope, feature: &str) -> Option<bool> {
        let (current, names) = self.0.as_ref()?;
        (scope == current).then(|| names.get(feature).is_some())
    }

    /// Return a new value only if the account or its known set changes.
    pub fn updated(&self, scope: Option<&AccountScope>, servers: &[ServerEntry]) -> Option<Self> {
        let next = scope.and_then(|scope| {
            let entry = servers
                .iter()
                .find(|entry| entry.base_url == scope.origin.as_str())?;
            Some((scope, entry.feature_names()?))
        });
        match (self.0.as_ref(), next) {
            (None, None) => None,
            (Some(_), None) => Some(Self(None)),
            (Some((current, names)), Some((scope, next)))
                if current == scope
                    && next.clone().all(|name| names.get(name).is_some())
                    && names
                        .iter()
                        .all(|name| next.clone().any(|item| item == name)) =>
            {
                None
            }
            (_, Some((scope, names))) => Some(Self(Some((
                scope.clone(),
                names.map(str::to_owned).collect(),
            )))),
        }
    }
}

/// Device-neutral server registry enforcing `F3` (no cross-origin self-hosted server addition on Web).
#[derive(Clone, Debug)]
pub struct ServerRegistry {
    platform: PlatformKind,
    servers: Vec<ServerEntry>,
}

impl ServerRegistry {
    /// Create a registry seeded with the built-in official server.
    pub fn new(platform: PlatformKind, official_base_url: impl Into<String>) -> Self {
        let raw = official_base_url.into();
        let base_url = CanonicalOrigin::parse(&raw).map_or_else(
            |_| raw.trim().trim_end_matches('/').to_owned(),
            |origin| origin.to_string(),
        );
        Self {
            platform,
            servers: vec![ServerEntry {
                id: DEFAULT_CLOUD_SERVER_ID.to_string(),
                base_url,
                is_self_hosted: false,
                built_in: true,
                capabilities: None,
                captcha_required: None,
                oauth_providers: None,
                config: None,
            }],
        }
    }

    /// Create a registry seeded with the official cloud server of `channel` on `platform`.
    pub fn for_channel(platform: PlatformKind, channel: BuildChannel) -> Self {
        Self::for_host(platform, channel, None)
    }

    /// Create a registry for a host. A Web host serves its own cloud server, so its non-empty
    /// page origin replaces the official server of `channel`.
    pub fn for_host(
        platform: PlatformKind,
        channel: BuildChannel,
        web_origin: Option<&str>,
    ) -> Self {
        let official = match web_origin.map(str::trim) {
            Some(origin) if platform == PlatformKind::Web && !origin.is_empty() => origin,
            _ => official_cloud_base_url(platform, channel),
        };
        Self::new(platform, official)
    }

    /// Hydrate self-hosted servers from an imported legacy `localStorage` snapshot.
    ///
    /// On `HostKind::Web`, cross-origin self-hosted entries are ignored in compliance with `F3`.
    pub fn hydrate_from_legacy(&mut self, snapshot: &LegacyLocalStorageSnapshot) {
        if let Some(cloud_cfg) = snapshot.server_configs.get(DEFAULT_CLOUD_SERVER_ID)
            && let Some(cloud) = self
                .servers
                .iter_mut()
                .find(|s| s.id == DEFAULT_CLOUD_SERVER_ID)
        {
            cloud.config = Some(cloud_cfg.clone());
        }
        if !self.can_add_self_hosted() {
            return;
        }
        for meta in &snapshot.server_list {
            let cfg = snapshot.server_configs.get(&meta.id).cloned();
            let _ = self.add_self_hosted_server(&meta.id, &meta.base_url, cfg);
        }
    }

    /// Return `true` only on `HostKind::Native` (`F3`: Web hosts never expose cross-origin server add).
    pub const fn can_add_self_hosted(&self) -> bool {
        matches!(self.platform.host_kind(), HostKind::Native)
    }

    pub const fn platform(&self) -> PlatformKind {
        self.platform
    }

    /// Check an endpoint that a person typed and return its canonical origin.
    pub fn validate_endpoint(&self, raw: &str) -> ClientResult<CanonicalOrigin> {
        validate_server_endpoint(self.platform, raw)
    }

    /// Probe a self-hosted server and add it with the configuration that it reports. A server
    /// older than [`crate::remote::MIN_SUPPORTED_SERVER_VERSION`] is not added.
    pub async fn probe_and_add(
        &mut self,
        port: &mut dyn ServerProbePort,
        id: impl Into<String>,
        raw: &str,
    ) -> ClientResult<(ServerProbe, &ServerEntry)> {
        if !self.can_add_self_hosted() {
            return Err(ClientError::SelfHostedForbiddenOnWeb);
        }
        let origin = self.validate_endpoint(raw)?;
        let probe = port.probe(&origin).await?;
        let _ = self.add_probed_self_hosted_server(id, origin.as_str(), &probe)?;
        let pos = self.servers.len() - 1;
        Ok((probe, &self.servers[pos]))
    }

    /// Add a self-hosted server from a completed probe, recording its capabilities, captcha gate,
    /// and verified config.
    pub fn add_probed_self_hosted_server(
        &mut self,
        id: impl Into<String>,
        base_url: &str,
        probe: &ServerProbe,
    ) -> ClientResult<&ServerEntry> {
        ensure_supported_server_version(&probe.version)?;
        let _ = self.add_self_hosted_server(id, base_url, None)?;
        let pos = self.servers.len() - 1;
        self.servers[pos].apply_probe(probe);
        Ok(&self.servers[pos])
    }

    /// Store a probe for a registered server. An unsupported version clears its old probe data.
    pub fn record_probe(&mut self, server_id: &str, probe: &ServerProbe) -> bool {
        let Some(entry) = self.servers.iter_mut().find(|s| s.id == server_id) else {
            return false;
        };
        if !is_supported_server_version(&probe.version) {
            entry.invalidate_probe(probe.version.clone());
            return false;
        }
        entry.apply_probe(probe);
        true
    }

    /// Store the advertised feature set without replacing the login or capability data.
    pub fn record_feature_probe(
        &mut self,
        server_id: &str,
        origin: &CanonicalOrigin,
        probe: &ServerProbe,
    ) -> bool {
        if !is_supported_server_version(&probe.version) {
            return self.record_unsupported_probe(server_id, origin, &probe.version);
        }
        let Some(features @ Value::Array(_)) = probe
            .config
            .as_ref()
            .and_then(|config| config.get("features"))
        else {
            return false;
        };
        let Some(entry) = self
            .servers
            .iter_mut()
            .find(|entry| entry.id == server_id && entry.base_url == origin.as_str())
        else {
            return false;
        };
        let Some(config) = entry
            .config
            .get_or_insert_with(|| Value::Object(serde_json::Map::new()))
            .as_object_mut()
        else {
            return false;
        };
        if config
            .get("version")
            .and_then(Value::as_str)
            .is_some_and(|version| !is_supported_server_version(version))
        {
            config.insert("version".into(), Value::String(probe.version.clone()));
        }
        config.insert("features".into(), features.clone());
        true
    }

    /// Record a rejected version if the registered server still has the given origin.
    /// An empty version means the port reported the rejection without a version number.
    pub fn record_unsupported_probe(
        &mut self,
        server_id: &str,
        origin: &CanonicalOrigin,
        version: &str,
    ) -> bool {
        let Some(entry) = self
            .servers
            .iter_mut()
            .find(|entry| entry.id == server_id && entry.base_url == origin.as_str())
        else {
            return false;
        };
        entry.invalidate_probe(version.to_owned());
        true
    }

    /// Copy cached probe fields from `previous` entries whose `id` and `base_url` match, and
    /// re-add self-hosted entries when this registry permits them.
    pub fn preserve_entries_from(&mut self, previous: &[ServerEntry]) {
        for entry in previous {
            if entry.built_in {
                let origin = CanonicalOrigin::parse(&entry.base_url).ok();
                if let Some(target) = self.servers.iter_mut().find(|s| {
                    s.id == entry.id
                        && (s.base_url.eq_ignore_ascii_case(&entry.base_url)
                            || origin
                                .as_ref()
                                .is_some_and(|origin| s.base_url == origin.as_str()))
                }) {
                    target.capabilities = entry.capabilities;
                    target.captcha_required = entry.captcha_required;
                    target.oauth_providers = entry.oauth_providers.clone();
                    if entry.config.is_some() {
                        target.config = entry.config.clone();
                    }
                }
                continue;
            }
            if !self.can_add_self_hosted() {
                continue;
            }
            if self
                .add_self_hosted_server(entry.id.clone(), &entry.base_url, entry.config.clone())
                .is_ok()
                && let Some(added) = self.servers.last_mut()
            {
                added.capabilities = entry.capabilities;
                added.captcha_required = entry.captcha_required;
                added.oauth_providers = entry.oauth_providers.clone();
            }
        }
    }

    pub fn list(&self) -> &[ServerEntry] {
        &self.servers
    }

    pub fn get(&self, server_id: &str) -> Option<&ServerEntry> {
        self.servers.iter().find(|s| s.id == server_id)
    }

    pub fn get_by_origin(&self, origin: &CanonicalOrigin) -> Option<&ServerEntry> {
        self.servers
            .iter()
            .find(|entry| entry.base_url == origin.as_str())
    }

    /// Add a self-hosted server on native hosts; returns [`ClientError::SelfHostedForbiddenOnWeb`] on Web.
    pub fn add_self_hosted_server(
        &mut self,
        id: impl Into<String>,
        base_url: &str,
        config: Option<Value>,
    ) -> ClientResult<&ServerEntry> {
        if !self.can_add_self_hosted() {
            return Err(ClientError::SelfHostedForbiddenOnWeb);
        }
        let id = id.into();
        if is_local_server_id(&id) {
            return Err(ClientError::InvalidServerId(id));
        }
        if self.servers.iter().any(|s| s.id == id) {
            return Err(ClientError::DuplicateServerId(id));
        }
        let normalized = validate_server_endpoint(self.platform, base_url)?
            .as_str()
            .to_string();
        if self
            .servers
            .iter()
            .any(|s| s.base_url.eq_ignore_ascii_case(&normalized))
        {
            return Err(ClientError::DuplicateServerUrl(normalized));
        }
        let pos = self.servers.len();
        self.servers.push(ServerEntry {
            id,
            base_url: normalized,
            is_self_hosted: true,
            built_in: false,
            capabilities: None,
            captcha_required: None,
            oauth_providers: None,
            config,
        });
        Ok(&self.servers[pos])
    }

    /// Remove a user-added self-hosted server; built-in official cloud cannot be removed.
    pub fn remove_server(&mut self, server_id: &str) -> ClientResult<()> {
        let Some(pos) = self.servers.iter().position(|s| s.id == server_id) else {
            return Err(ClientError::ServerNotFound(server_id.to_string()));
        };
        if self.servers[pos].built_in {
            return Err(ClientError::CannotRemoveBuiltInServer);
        }
        self.servers.remove(pos);
        Ok(())
    }

    /// Probe a registered server again and store the configuration that it reports. A server
    /// older than [`crate::remote::MIN_SUPPORTED_SERVER_VERSION`] replaces the stored version
    /// with the one that it reports, or with an empty one, so that no sign-in starts on it. Any
    /// other failure keeps the stored configuration.
    pub async fn refresh_server_config(
        &mut self,
        port: &mut dyn ServerProbePort,
        server_id: &str,
    ) -> ClientResult<ServerProbe> {
        let Some(entry) = self.servers.iter().find(|s| s.id == server_id) else {
            return Err(ClientError::ServerNotFound(server_id.to_string()));
        };
        let origin = CanonicalOrigin::parse(&entry.base_url)
            .map_err(|_| ClientError::InvalidServerUrl(entry.base_url.clone()))?;
        let checked = match port.probe(&origin).await {
            Ok(probe) => match ensure_supported_server_version(&probe.version) {
                Ok(()) => Ok(probe),
                Err(error) => Err((error, probe.version)),
            },
            Err(error) => Err((error, String::new())),
        };
        let Some(entry) = self.servers.iter_mut().find(|s| s.id == server_id) else {
            return Err(ClientError::ServerNotFound(server_id.to_string()));
        };
        match checked {
            Ok(probe) => {
                entry.apply_probe(&probe);
                Ok(probe)
            }
            Err((RemoteError::UnsupportedServerVersion, version)) => {
                entry.invalidate_probe(version);
                Err(RemoteError::UnsupportedServerVersion.into())
            }
            Err((error, _)) => Err(error.into()),
        }
    }

    pub fn update_server_config(&mut self, server_id: &str, config: Value) -> ClientResult<()> {
        let Some(entry) = self.servers.iter_mut().find(|s| s.id == server_id) else {
            return Err(ClientError::ServerNotFound(server_id.to_string()));
        };
        entry.config = Some(config);
        Ok(())
    }

    /// Export non-built-in self-hosted servers and configs for rollback writeback.
    pub fn export_legacy_servers(&self) -> (Vec<LegacyServerMetadata>, BTreeMap<String, Value>) {
        let mut list = Vec::new();
        let mut configs = BTreeMap::new();
        for server in &self.servers {
            if !server.built_in {
                list.push(LegacyServerMetadata {
                    id: server.id.clone(),
                    base_url: server.base_url.clone(),
                });
            }
            if let Some(ref cfg) = server.config {
                configs.insert(server.id.clone(), cfg.clone());
            }
        }
        (list, configs)
    }
}

/// The stored config of a probed server. It always carries the version that passed the check,
/// so a reopened registry still knows that the server is supported.
fn verified_config(probe: &ServerProbe) -> Value {
    let mut config = match &probe.config {
        Some(Value::Object(config)) => config.clone(),
        _ => serde_json::Map::new(),
    };
    config.insert("version".into(), Value::String(probe.version.clone()));
    Value::Object(config)
}

/// Accept an HTTP or HTTPS origin, with at most a trailing `/`, that carries no user name or
/// password and that the transport policy of `platform` permits.
pub fn validate_server_endpoint(
    platform: PlatformKind,
    raw: &str,
) -> ClientResult<CanonicalOrigin> {
    let invalid = || ClientError::InvalidServerUrl(raw.to_string());
    let trimmed = raw.trim();
    let (scheme, rest) = trimmed.split_once("://").ok_or_else(invalid)?;
    let cleartext = if scheme.eq_ignore_ascii_case("http") {
        true
    } else if scheme.eq_ignore_ascii_case("https") {
        false
    } else {
        return Err(invalid());
    };
    let authority_end = rest.find(['/', '?', '#', '\\']).unwrap_or(rest.len());
    let (authority, tail) = rest.split_at(authority_end);
    if authority.contains('@') {
        return Err(ClientError::ServerCredentialsForbidden(raw.to_string()));
    }
    if !matches!(tail, "" | "/") {
        return Err(invalid());
    }
    let origin = CanonicalOrigin::parse(trimmed).map_err(|_| invalid())?;
    if cleartext && platform.requires_https_for_public_hosts() && !is_cleartext_exempt(&origin) {
        return Err(ClientError::CleartextServerForbidden(origin.to_string()));
    }
    Ok(origin)
}

/// `true` for loopback and RFC 1918 hosts, which Android reaches over plain HTTP.
fn is_cleartext_exempt(origin: &CanonicalOrigin) -> bool {
    let Some(host_port) = origin.as_str().strip_prefix("http://") else {
        return false;
    };
    if let Some(v6) = host_port.strip_prefix('[') {
        return v6
            .split_once(']')
            .and_then(|(addr, _)| addr.parse::<Ipv6Addr>().ok())
            .is_some_and(|addr| addr.is_loopback());
    }
    let host = host_port
        .split_once(':')
        .map_or(host_port, |(host, _)| host);
    if host == "localhost" {
        return true;
    }
    host.parse::<Ipv4Addr>()
        .is_ok_and(|addr| addr.is_loopback() || addr.is_private())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn f3_web_host_forbids_adding_cross_origin_self_hosted_servers() {
        let mut web = ServerRegistry::new(PlatformKind::Web, "https://app.affine.pro");
        assert!(!web.can_add_self_hosted());
        assert_eq!(
            web.add_self_hosted_server("self-1", "https://notes.example.com", None),
            Err(ClientError::SelfHostedForbiddenOnWeb)
        );
        assert_eq!(web.list().len(), 1);

        let mut native = ServerRegistry::new(PlatformKind::Desktop, "https://app.affine.pro/");
        assert!(native.can_add_self_hosted());
        for reserved in ["", "local"] {
            assert_eq!(
                native.add_self_hosted_server(reserved, "https://notes.example.com", None),
                Err(ClientError::InvalidServerId(reserved.into()))
            );
        }
        let added = native
            .add_self_hosted_server("self-1", "https://notes.example.com/", None)
            .unwrap();
        assert_eq!(added.base_url, "https://notes.example.com");
        assert_eq!(
            native.add_self_hosted_server("self-1", "https://other.example.com", None),
            Err(ClientError::DuplicateServerId("self-1".into()))
        );
        assert_eq!(
            native.add_self_hosted_server("self-2", "https://notes.example.com", None),
            Err(ClientError::DuplicateServerUrl(
                "https://notes.example.com".into()
            ))
        );
        assert_eq!(
            native.remove_server(DEFAULT_CLOUD_SERVER_ID),
            Err(ClientError::CannotRemoveBuiltInServer)
        );
        native.remove_server("self-1").unwrap();
        assert_eq!(native.list().len(), 1);
    }

    #[test]
    fn self_hosted_endpoints_follow_the_platform_transport_policy() {
        use ClientError::{CleartextServerForbidden, InvalidServerUrl, ServerCredentialsForbidden};
        let cleartext = |url: &str| CleartextServerForbidden(url.to_string());
        let invalid = |url: &str| InvalidServerUrl(url.to_string());
        let credentials = |url: &str| ServerCredentialsForbidden(url.to_string());
        type Expect = Result<&'static str, ClientError>;
        let cases: Vec<(&str, Expect, Expect)> = vec![
            // (endpoint, Android, Desktop)
            (
                "https://notes.example.com/",
                Ok("https://notes.example.com"),
                Ok("https://notes.example.com"),
            ),
            (
                "http://notes.example.com",
                Err(cleartext("http://notes.example.com")),
                Ok("http://notes.example.com"),
            ),
            (
                "http://8.8.8.8:3010",
                Err(cleartext("http://8.8.8.8:3010")),
                Ok("http://8.8.8.8:3010"),
            ),
            (
                "http://localhost:3010",
                Ok("http://localhost:3010"),
                Ok("http://localhost:3010"),
            ),
            (
                "http://127.0.0.1",
                Ok("http://127.0.0.1"),
                Ok("http://127.0.0.1"),
            ),
            (
                "http://127.9.8.7",
                Ok("http://127.9.8.7"),
                Ok("http://127.9.8.7"),
            ),
            (
                "http://[::1]:3010",
                Ok("http://[::1]:3010"),
                Ok("http://[::1]:3010"),
            ),
            (
                "http://10.1.2.3",
                Ok("http://10.1.2.3"),
                Ok("http://10.1.2.3"),
            ),
            (
                "http://172.16.0.1",
                Ok("http://172.16.0.1"),
                Ok("http://172.16.0.1"),
            ),
            (
                "http://172.31.255.254",
                Ok("http://172.31.255.254"),
                Ok("http://172.31.255.254"),
            ),
            (
                "http://172.32.0.1",
                Err(cleartext("http://172.32.0.1")),
                Ok("http://172.32.0.1"),
            ),
            (
                "http://192.168.1.17:3010",
                Ok("http://192.168.1.17:3010"),
                Ok("http://192.168.1.17:3010"),
            ),
            (
                "http://192.169.1.1",
                Err(cleartext("http://192.169.1.1")),
                Ok("http://192.169.1.1"),
            ),
            (
                "http://[fd00::1]",
                Err(cleartext("http://[fd00::1]")),
                Ok("http://[fd00::1]"),
            ),
            (
                "http://localhost.example.com",
                Err(cleartext("http://localhost.example.com")),
                Ok("http://localhost.example.com"),
            ),
            (
                "https://alice:secret@notes.example.com",
                Err(credentials("https://alice:secret@notes.example.com")),
                Err(credentials("https://alice:secret@notes.example.com")),
            ),
            (
                "http://alice@192.168.1.2",
                Err(credentials("http://alice@192.168.1.2")),
                Err(credentials("http://alice@192.168.1.2")),
            ),
            (
                "https://notes.example.com/affine",
                Err(invalid("https://notes.example.com/affine")),
                Err(invalid("https://notes.example.com/affine")),
            ),
            (
                "https://notes.example.com?x=1",
                Err(invalid("https://notes.example.com?x=1")),
                Err(invalid("https://notes.example.com?x=1")),
            ),
            (
                "ftp://notes.example.com",
                Err(invalid("ftp://notes.example.com")),
                Err(invalid("ftp://notes.example.com")),
            ),
            (
                "notes.example.com",
                Err(invalid("notes.example.com")),
                Err(invalid("notes.example.com")),
            ),
        ];
        for (endpoint, android, desktop) in cases {
            for (platform, expected) in [
                (PlatformKind::Android, android),
                (PlatformKind::Desktop, desktop),
            ] {
                let actual = validate_server_endpoint(platform, endpoint);
                assert_eq!(
                    actual.map(|origin| origin.to_string()),
                    expected.map(str::to_string),
                    "{platform:?} {endpoint}"
                );
            }
        }
        let mut android = ServerRegistry::new(PlatformKind::Android, "https://app.affine.pro");
        assert_eq!(
            android
                .add_self_hosted_server("lan", "http://192.168.1.17:3010/", None)
                .map(|e| e.base_url.clone()),
            Ok("http://192.168.1.17:3010".to_string())
        );
        assert!(
            android
                .add_self_hosted_server("public", "http://notes.example.com", None)
                .is_err()
        );
    }

    #[test]
    fn official_cloud_server_follows_the_platform_and_channel() {
        use BuildChannel::{Beta, Canary, Internal, Stable};
        use PlatformKind::{Android, Desktop, Ios, Web};
        const APP: &str = "https://app.affine.pro";
        const APPLE: &str = "https://apple.getaffineapp.com";
        const INSIDER: &str = "https://insider.affine.pro";
        const FAIL: &str = "https://affine.fail";
        let cases = [
            (Ios, Stable, APPLE),
            (Android, Stable, APP),
            (Desktop, Stable, APP),
            (Web, Stable, APP),
            (Ios, Beta, INSIDER),
            (Android, Beta, INSIDER),
            (Desktop, Beta, INSIDER),
            (Web, Beta, INSIDER),
            (Ios, Internal, INSIDER),
            (Android, Internal, INSIDER),
            (Desktop, Internal, INSIDER),
            (Web, Internal, INSIDER),
            (Ios, Canary, FAIL),
            (Android, Canary, FAIL),
            (Desktop, Canary, FAIL),
            (Web, Canary, FAIL),
        ];
        for (platform, channel, expected) in cases {
            assert_eq!(official_cloud_base_url(platform, channel), expected);
            let registry = ServerRegistry::for_channel(platform, channel);
            assert_eq!(
                registry.list()[0].base_url,
                expected,
                "{platform:?} {channel:?}"
            );
            assert!(registry.list()[0].built_in);
        }
        for (platform, web_origin, expected) in [
            (
                Web,
                Some("https://notes.example.com/"),
                "https://notes.example.com",
            ),
            (Web, Some("  "), INSIDER),
            (Web, None, INSIDER),
            (Desktop, Some("https://notes.example.com"), INSIDER),
        ] {
            let registry = ServerRegistry::for_host(platform, Beta, web_origin);
            assert_eq!(
                registry.list()[0].base_url,
                expected,
                "{platform:?} {web_origin:?}"
            );
        }
        for (raw, expected) in [
            ("stable", Some(Stable)),
            (" Beta ", Some(Beta)),
            ("INTERNAL", Some(Internal)),
            ("canary", Some(Canary)),
            ("nightly", None),
            ("", None),
        ] {
            assert_eq!(BuildChannel::parse(raw), expected, "{raw:?}");
        }
        assert_eq!(BuildChannel::default(), Stable);
    }

    #[test]
    fn probe_and_add_records_the_reported_config_only_for_supported_valid_endpoints() {
        struct Probe {
            origins: Vec<String>,
            version: &'static str,
        }
        impl ServerProbePort for Probe {
            fn probe<'a>(
                &'a mut self,
                origin: &'a CanonicalOrigin,
            ) -> crate::remote::RemoteFuture<'a, ServerProbe> {
                self.origins.push(origin.to_string());
                let version = self.version.to_string();
                Box::pin(async move {
                    Ok(ServerProbe {
                        name: "Team".into(),
                        version,
                        captcha_required: true,
                        capabilities: Some(ServerCapabilities {
                            deployment: crate::remote::ServerDeployment::Selfhosted,
                            has_payment: false,
                            has_selfhosted_oss: false,
                            has_selfhosted_pro: false,
                        }),
                        oauth_providers: Some(vec![OAuthProvider::GitHub]),
                        config: Some(serde_json::json!({ "name": "Team" })),
                    })
                })
            }
        }
        let mut probe = Probe {
            origins: Vec::new(),
            version: "0.27.5",
        };
        let mut native = ServerRegistry::new(PlatformKind::Ios, "https://app.affine.pro");
        let (report, entry) = crate::test_ports::block_on(native.probe_and_add(
            &mut probe,
            "team",
            "https://Team.Example.com/",
        ))
        .unwrap();
        assert_eq!(report.name, "Team");
        assert_eq!(entry.base_url, "https://team.example.com");
        assert_eq!(
            entry.cached_capabilities(),
            Some(&ServerCapabilities {
                deployment: crate::remote::ServerDeployment::Selfhosted,
                has_payment: false,
                has_selfhosted_oss: false,
                has_selfhosted_pro: false,
            })
        );
        assert_eq!(entry.captcha_required, Some(true));
        assert!(entry.captcha_required());
        assert_eq!(entry.oauth_providers(), Some(&[OAuthProvider::GitHub][..]));
        assert_eq!(
            entry.config,
            Some(serde_json::json!({ "name": "Team", "version": "0.27.5" }))
        );
        assert!(
            crate::test_ports::block_on(native.probe_and_add(
                &mut probe,
                "evil",
                "https://bob:pw@evil.example.com"
            ))
            .is_err()
        );
        let mut web = ServerRegistry::new(PlatformKind::Web, "https://app.affine.pro");
        assert_eq!(
            crate::test_ports::block_on(web.probe_and_add(
                &mut probe,
                "x",
                "https://x.example.com"
            ))
            .map(|_| ()),
            Err(ClientError::SelfHostedForbiddenOnWeb)
        );
        for version in ["0.27.4", "0.27.4-beta.9", "0.26.0", ""] {
            probe.version = version;
            assert_eq!(
                crate::test_ports::block_on(native.probe_and_add(
                    &mut probe,
                    "old",
                    "https://old.example.com"
                ))
                .map(|_| ()),
                Err(ClientError::Remote(
                    crate::remote::RemoteError::UnsupportedServerVersion
                )),
                "{version:?}"
            );
        }
        assert!(native.get("old").is_none());
        assert_eq!(native.list().len(), 2);
        assert_eq!(
            probe.origins,
            [
                "https://team.example.com",
                "https://old.example.com",
                "https://old.example.com",
                "https://old.example.com",
                "https://old.example.com",
            ]
        );
    }

    #[test]
    fn server_features_restore_known_and_unknown_sets_and_drop_old_scopes() {
        let saved: ServerEntry = serde_json::from_value(serde_json::json!({
            "id": "notes",
            "baseUrl": "https://Notes.Example.com:443/",
            "isSelfHosted": true,
            "builtIn": false,
            "config": {"features": ["Sync", "Indexer", "Sync"]}
        }))
        .unwrap();
        let mut registry = ServerRegistry::new(PlatformKind::Desktop, "https://other.example.com");
        registry.preserve_entries_from(&[saved]);
        let mut server = registry.get("notes").unwrap().clone();
        let scope = AccountScope {
            origin: CanonicalOrigin::parse("https://notes.example.com").unwrap(),
            user_id: "lin".into(),
        };
        let other = AccountScope {
            user_id: "ada".into(),
            ..scope.clone()
        };
        let mut features = ServerFeatures::default();
        for (config, expected) in [
            (server.config.take(), Some(true)),
            (
                Some(serde_json::json!({"features": ["Indexer", "Sync"]})),
                Some(true),
            ),
            (Some(serde_json::json!({"features": []})), Some(false)),
            (Some(serde_json::json!({"version": "0.27.5"})), None),
            (None, None),
        ] {
            server.config = config;
            let revision = features.updated(Some(&scope), std::slice::from_ref(&server));
            assert_eq!(
                revision.is_some(),
                features.has_feature(&scope, "Sync") != expected
            );
            if let Some(revision) = revision {
                features = revision;
            }
            assert_eq!(features.has_feature(&scope, "Sync"), expected);
            assert_eq!(features.has_feature(&other, "Sync"), None);
        }
        server.config = Some(serde_json::json!({"features": ["Sync"]}));
        let servers = [server];
        let first = features.updated(Some(&scope), &servers).unwrap();
        let second = first.updated(Some(&other), &servers).unwrap();
        assert_eq!(second.has_feature(&scope, "Sync"), None);
        assert_eq!(second.has_feature(&other, "Sync"), Some(true));
        let removed = second.updated(Some(&other), &[]).unwrap();
        assert_eq!(removed.has_feature(&other, "Sync"), None);
    }

    #[test]
    fn server_features_background_probe_preserves_login_and_capability_data() {
        let origin = CanonicalOrigin::parse("https://notes.example.com").unwrap();
        let id = DEFAULT_CLOUD_SERVER_ID;
        let mut registry = ServerRegistry::new(PlatformKind::Desktop, origin.as_str());
        let saved = ServerProbe {
            name: "Notes".into(),
            version: "0.28.0".into(),
            captcha_required: true,
            capabilities: Some(ServerCapabilities {
                deployment: crate::remote::ServerDeployment::Selfhosted,
                has_payment: true,
                has_selfhosted_oss: false,
                has_selfhosted_pro: false,
            }),
            oauth_providers: Some(vec![OAuthProvider::GitHub]),
            config: Some(serde_json::json!({"name": "Notes", "oauthProviders": ["GitHub"]})),
        };
        assert!(registry.record_probe(id, &saved));
        let mut startup = ServerProbe {
            name: "Changed".into(),
            version: "0.28.1".into(),
            captcha_required: false,
            capabilities: None,
            oauth_providers: None,
            config: None,
        };
        let before = registry.get(id).unwrap().clone();
        assert!(!registry.record_feature_probe(id, &origin, &startup));
        assert_eq!(registry.get(id), Some(&before));
        startup.config = Some(serde_json::json!({"features": ["Sync"], "name": "Changed"}));
        assert!(registry.record_feature_probe(id, &origin, &startup));
        let mut expected = before;
        expected.config.as_mut().unwrap()["features"] = serde_json::json!(["Sync"]);
        assert_eq!(registry.get(id), Some(&expected));
    }

    #[test]
    fn server_features_record_probe_invalidates_old_versions() {
        let mut registry = ServerRegistry::new(PlatformKind::Desktop, "https://notes.example.com");
        let id = DEFAULT_CLOUD_SERVER_ID;
        let mut report = ServerProbe {
            name: "Notes".into(),
            version: "0.28.0".into(),
            captcha_required: true,
            capabilities: Some(ServerCapabilities {
                deployment: crate::remote::ServerDeployment::Cloud,
                has_payment: false,
                has_selfhosted_oss: false,
                has_selfhosted_pro: false,
            }),
            oauth_providers: Some(vec![OAuthProvider::GitHub]),
            config: Some(serde_json::json!({"features": ["Sync"]})),
        };
        assert!(registry.record_probe(id, &report));
        let other = CanonicalOrigin::parse("https://other.example.com").unwrap();
        assert!(!registry.record_unsupported_probe(id, &other, "0.27.4"));
        assert!(registry.get(id).unwrap().feature_names().is_some());
        report.version = "0.27.4".into();
        assert!(!registry.record_probe(id, &report));
        let entry = registry.get(id).unwrap();
        assert_eq!(entry.config, Some(serde_json::json!({"version": "0.27.4"})));
        assert!(entry.feature_names().is_none());
        assert_eq!(entry.cached_capabilities(), None);
        assert_eq!(entry.captcha_required, None);
        assert_eq!(entry.oauth_providers(), None);
    }

    #[test]
    fn server_features_survive_offline_refresh_and_clear_on_downgrade() {
        struct Probe(RemoteError);
        impl ServerProbePort for Probe {
            fn probe<'a>(
                &'a mut self,
                _: &'a CanonicalOrigin,
            ) -> crate::remote::RemoteFuture<'a, ServerProbe> {
                let error = self.0.clone();
                Box::pin(async move { Err(error) })
            }
        }
        let mut registry = ServerRegistry::new(PlatformKind::Desktop, "https://notes.example.com");
        let id = DEFAULT_CLOUD_SERVER_ID;
        registry
            .update_server_config(
                id,
                serde_json::json!({"version": "0.27.5", "features": ["Sync"]}),
            )
            .unwrap();
        for (error, expected) in [
            (RemoteError::TransientNetwork, Some(vec!["Sync"])),
            (RemoteError::UnsupportedServerVersion, None),
        ] {
            assert_eq!(
                crate::test_ports::block_on(
                    registry.refresh_server_config(&mut Probe(error.clone()), id)
                ),
                Err(ClientError::Remote(error))
            );
            let (_, configs) = registry.export_legacy_servers();
            let stored = serde_json::to_value(registry.list()).unwrap();
            let entries: Vec<ServerEntry> = serde_json::from_value(stored).unwrap();
            let mut restored =
                ServerRegistry::new(PlatformKind::Desktop, "https://notes.example.com");
            restored.preserve_entries_from(&entries);
            let entry = restored.get(id).unwrap();
            assert_eq!(
                entry.feature_names().map(|names| names.collect::<Vec<_>>()),
                expected
            );
            assert_eq!(configs[id].get("features").is_some(), expected.is_some());
        }
    }

    #[test]
    fn server_entry_round_trips_capabilities_and_loads_legacy_json() {
        let caps = ServerCapabilities {
            deployment: crate::remote::ServerDeployment::Cloud,
            has_payment: true,
            has_selfhosted_oss: false,
            has_selfhosted_pro: false,
        };
        let entry = ServerEntry {
            id: DEFAULT_CLOUD_SERVER_ID.into(),
            base_url: "https://app.affine.pro".into(),
            is_self_hosted: false,
            built_in: true,
            capabilities: Some(caps),
            captcha_required: Some(true),
            oauth_providers: Some(vec![OAuthProvider::Google, OAuthProvider::Apple]),
            config: Some(serde_json::json!({ "version": "0.27.5" })),
        };
        let encoded = serde_json::to_string(&entry).unwrap();
        let decoded: ServerEntry = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded, entry);
        assert_eq!(decoded.cached_capabilities(), Some(&caps));
        assert!(decoded.captcha_required());
        assert_eq!(
            decoded.oauth_providers(),
            Some(&[OAuthProvider::Google, OAuthProvider::Apple][..])
        );

        let legacy_json = serde_json::json!({
            "id": "self-1",
            "baseUrl": "https://notes.example.com",
            "isSelfHosted": true,
            "builtIn": false,
            "config": { "version": "0.27.5" }
        })
        .to_string();
        let legacy: ServerEntry = serde_json::from_str(&legacy_json).unwrap();
        assert_eq!(legacy.cached_capabilities(), None);
        assert_eq!(legacy.captcha_required, None);
        assert!(!legacy.captcha_required());
        assert_eq!(legacy.oauth_providers(), None);
    }

    #[test]
    fn record_probe_and_preserve_entries_retain_capabilities_and_captcha_flag() {
        let caps = ServerCapabilities {
            deployment: crate::remote::ServerDeployment::Cloud,
            has_payment: true,
            has_selfhosted_oss: false,
            has_selfhosted_pro: false,
        };
        let official_probe = ServerProbe {
            name: "AFFiNE Cloud".into(),
            version: "0.28.0".into(),
            captcha_required: true,
            capabilities: Some(caps),
            oauth_providers: Some(vec![OAuthProvider::Google, OAuthProvider::GitHub]),
            config: Some(serde_json::json!({ "name": "AFFiNE Cloud" })),
        };
        let self_caps = ServerCapabilities {
            deployment: crate::remote::ServerDeployment::Selfhosted,
            has_payment: false,
            has_selfhosted_oss: false,
            has_selfhosted_pro: false,
        };
        let self_probe = ServerProbe {
            name: "Team".into(),
            version: "0.28.0".into(),
            captcha_required: true,
            capabilities: Some(self_caps),
            oauth_providers: Some(vec![OAuthProvider::Oidc]),
            config: Some(serde_json::json!({ "name": "Team" })),
        };

        let mut desktop = ServerRegistry::new(PlatformKind::Desktop, "https://app.affine.pro");
        assert!(desktop.record_probe(DEFAULT_CLOUD_SERVER_ID, &official_probe));
        assert!(!desktop.record_probe("missing", &official_probe));
        desktop
            .add_probed_self_hosted_server("team", "https://team.example.com", &self_probe)
            .unwrap();

        let mut android = ServerRegistry::for_channel(PlatformKind::Android, BuildChannel::Stable);
        android.preserve_entries_from(desktop.list());
        let android_official = android.get(DEFAULT_CLOUD_SERVER_ID).unwrap();
        assert_eq!(android_official.cached_capabilities(), Some(&caps));
        assert!(android_official.captcha_required());
        assert_eq!(
            android_official.oauth_providers(),
            Some(&[OAuthProvider::Google, OAuthProvider::GitHub][..])
        );
        let android_team = android.get("team").unwrap();
        assert_eq!(android_team.cached_capabilities(), Some(&self_caps));
        assert!(android_team.captcha_required());
        assert_eq!(
            android_team.oauth_providers(),
            Some(&[OAuthProvider::Oidc][..])
        );

        let mut canary = ServerRegistry::for_channel(PlatformKind::Android, BuildChannel::Canary);
        canary.preserve_entries_from(android.list());
        let canary_official = canary.get(DEFAULT_CLOUD_SERVER_ID).unwrap();
        assert_eq!(canary_official.cached_capabilities(), None);
        assert!(!canary_official.captcha_required());
        assert_eq!(canary_official.oauth_providers(), None);
        assert!(canary.get("team").unwrap().captcha_required());
        assert_eq!(
            canary.get("team").unwrap().oauth_providers(),
            Some(&[OAuthProvider::Oidc][..])
        );

        struct UnsupportedProbe;
        impl ServerProbePort for UnsupportedProbe {
            fn probe<'a>(
                &'a mut self,
                _origin: &'a CanonicalOrigin,
            ) -> crate::remote::RemoteFuture<'a, ServerProbe> {
                Box::pin(async { Err(RemoteError::UnsupportedServerVersion) })
            }
        }
        assert_eq!(
            crate::test_ports::block_on(
                canary.refresh_server_config(&mut UnsupportedProbe, "team")
            )
            .map(|_| ()),
            Err(ClientError::Remote(RemoteError::UnsupportedServerVersion))
        );
        let downgraded = canary.get("team").unwrap();
        assert_eq!(downgraded.cached_capabilities(), None);
        assert_eq!(downgraded.captcha_required, None);
        assert_eq!(downgraded.oauth_providers(), None);
    }
}
