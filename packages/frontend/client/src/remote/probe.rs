use affine_store::CanonicalOrigin;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{RemoteError, RemoteFuture};

/// The oldest server release that the client signs in to.
pub const MIN_SUPPORTED_SERVER_VERSION: &str = "0.27.5";
const MIN_SUPPORTED_RELEASE: (u64, u64, u64) = (0, 27, 5);

/// Typed OAuth provider advertised by a server.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum OAuthProvider {
    Google,
    #[serde(rename = "github", alias = "GitHub")]
    GitHub,
    Apple,
    Oidc,
}

impl OAuthProvider {
    pub const ALL: [Self; 4] = [Self::Google, Self::GitHub, Self::Apple, Self::Oidc];
}

/// What a server reports about itself before it is added.
#[derive(Clone, Debug, PartialEq)]
pub struct ServerProbe {
    pub name: String,
    pub version: String,
    pub captcha_required: bool,
    pub capabilities: Option<ServerCapabilities>,
    pub oauth_providers: Option<Vec<OAuthProvider>>,
    pub config: Option<Value>,
}

/// Whether a server runs as managed AFFiNE Cloud or a self-hosted instance.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ServerDeployment {
    #[default]
    Cloud,
    Selfhosted,
}

/// Typed deployment and payment capabilities reported by a server.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerCapabilities {
    pub deployment: ServerDeployment,
    pub has_payment: bool,
    #[serde(default)]
    pub has_selfhosted_oss: bool,
    #[serde(default)]
    pub has_selfhosted_pro: bool,
}

impl ServerCapabilities {
    /// Whether this server is a free open-source self-hosted instance (`SelfhostedOss` without
    /// `SelfhostedPro`). Legacy `0.27.5` servers omit both flags and are not gated.
    pub const fn is_free_oss(self) -> bool {
        matches!(self.deployment, ServerDeployment::Selfhosted)
            && self.has_selfhosted_oss
            && !self.has_selfhosted_pro
    }
}

pub trait ServerProbePort {
    fn probe<'a>(&'a mut self, origin: &'a CanonicalOrigin) -> RemoteFuture<'a, ServerProbe>;
}

/// `true` for `canary` and for each semantic version at or above `0.27.5-0`, with an optional
/// leading `v`. Pre-releases of `0.27.5` count; every release of `0.27.4` and earlier does not.
pub fn is_supported_server_version(version: &str) -> bool {
    let version = version.trim();
    version == "canary" || parse_release(version).is_some_and(|core| core >= MIN_SUPPORTED_RELEASE)
}

pub fn ensure_supported_server_version(version: &str) -> Result<(), RemoteError> {
    if is_supported_server_version(version) {
        Ok(())
    } else {
        Err(RemoteError::UnsupportedServerVersion)
    }
}

/// Parse `major.minor.patch[-pre-release][+build]` and return the release triple.
fn parse_release(version: &str) -> Option<(u64, u64, u64)> {
    let version = version.strip_prefix(['v', 'V']).unwrap_or(version);
    let (version, build) = match version.split_once('+') {
        Some((version, build)) => (version, Some(build)),
        None => (version, None),
    };
    let (core, pre_release) = match version.split_once('-') {
        Some((core, pre_release)) => (core, Some(pre_release)),
        None => (version, None),
    };
    let valid_identifiers = |part: &str| {
        part.split('.').all(|identifier| {
            !identifier.is_empty()
                && identifier
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
    };
    if !pre_release.into_iter().chain(build).all(valid_identifiers) {
        return None;
    }
    let mut numbers = core.split('.').map(|number| {
        if number.is_empty() || !number.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        number.parse::<u64>().ok()
    });
    let release = (numbers.next()??, numbers.next()??, numbers.next()??);
    numbers.next().is_none().then_some(release)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn server_versions_below_0_27_5_are_unsupported() {
        let cases = [
            ("0.27.5", true),
            ("0.27.5-0", true),
            ("0.27.5-beta.5", true),
            ("0.27.5-rc.1", true),
            ("0.27.5-canary.1", true),
            ("0.27.5+build.7", true),
            ("v0.27.6", true),
            (" V0.28.0 ", true),
            ("0.28.0", true),
            ("1.0.0", true),
            ("canary", true),
            ("2026.11.30-canary.907", true),
            ("2027.01.05-canary.1", true),
            ("0.27.4", false),
            ("0.27.4-beta.9", false),
            ("0.27.4-rc.1", false),
            ("v0.27.4", false),
            ("0.27.0", false),
            ("0.26.9", false),
            ("0.26.0", false),
            ("", false),
            ("unknown", false),
            ("0.27", false),
            ("0.27.5.1", false),
            ("0.27.5-", false),
            ("0.27.5-beta..1", false),
            ("0.27.5+", false),
            ("0.27.x", false),
            ("Canary", false),
        ];
        for (version, supported) in cases {
            assert_eq!(
                is_supported_server_version(version),
                supported,
                "{version:?}"
            );
            assert_eq!(
                ensure_supported_server_version(version),
                if supported {
                    Ok(())
                } else {
                    Err(RemoteError::UnsupportedServerVersion)
                },
                "{version:?}"
            );
        }
    }
}
