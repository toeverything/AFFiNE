//! Multi-server registry (official cloud + self-hosted) enforcing iron rule `F3`.
//!
//! A Web host binds only its own origin. A native host adds, probes, and removes self-hosted
//! servers. Every self-hosted endpoint is an HTTP or HTTPS origin without user information. On
//! Android a public host must use HTTPS; plain HTTP is permitted only for `localhost`,
//! `127.0.0.0/8`, `[::1]`, and the RFC 1918 private ranges.

use std::{
    collections::BTreeMap,
    net::{Ipv4Addr, Ipv6Addr},
};

use affine_legacy_import::{LegacyLocalStorageSnapshot, LegacyServerMetadata};
use affine_store::CanonicalOrigin;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{
    ClientError, ClientResult,
    host::{HostKind, PlatformKind},
    remote::{ServerProbe, ServerProbePort},
};

/// Built-in official AFFiNE Cloud server identifier matching `BUILD_IN_SERVERS`.
pub const DEFAULT_CLOUD_SERVER_ID: &str = "affine-cloud";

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
    pub config: Option<Value>,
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
        let base_url = normalize_base_url(&official_base_url.into());
        Self {
            platform,
            servers: vec![ServerEntry {
                id: DEFAULT_CLOUD_SERVER_ID.to_string(),
                base_url,
                is_self_hosted: false,
                built_in: true,
                config: None,
            }],
        }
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

    /// Probe a self-hosted server and add it with the configuration that it reports.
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
        let entry = self.add_self_hosted_server(id, origin.as_str(), probe.config.clone())?;
        Ok((probe, entry))
    }

    pub fn list(&self) -> &[ServerEntry] {
        &self.servers
    }

    pub fn get(&self, server_id: &str) -> Option<&ServerEntry> {
        self.servers.iter().find(|s| s.id == server_id)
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

fn normalize_base_url(raw: &str) -> String {
    raw.trim().trim_end_matches('/').to_string()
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
    fn probe_and_add_records_the_reported_config_only_for_valid_endpoints() {
        struct Probe(Vec<String>);
        impl ServerProbePort for Probe {
            fn probe<'a>(
                &'a mut self,
                origin: &'a CanonicalOrigin,
            ) -> crate::remote::RemoteFuture<'a, ServerProbe> {
                self.0.push(origin.to_string());
                Box::pin(async {
                    Ok(ServerProbe {
                        name: "Team".into(),
                        version: "0.27.5".into(),
                        captcha_required: false,
                        config: Some(serde_json::json!({ "name": "Team" })),
                    })
                })
            }
        }
        let mut probe = Probe(Vec::new());
        let mut native = ServerRegistry::new(PlatformKind::Ios, "https://app.affine.pro");
        let (report, entry) = crate::test_ports::block_on(native.probe_and_add(
            &mut probe,
            "team",
            "https://Team.Example.com/",
        ))
        .unwrap();
        assert_eq!(report.name, "Team");
        assert_eq!(entry.base_url, "https://team.example.com");
        assert_eq!(entry.config, Some(serde_json::json!({ "name": "Team" })));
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
        assert_eq!(probe.0, vec!["https://team.example.com".to_string()]);
    }
}
