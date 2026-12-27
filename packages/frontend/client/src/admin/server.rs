use std::fmt;

use crate::remote::{LicenseActivationMode, LicenseScopeKind, ServerDeployment};

/// What a server reports about its setup before any sign-in.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ServerSetupStatus {
    pub version: String,
    /// `false` until the server has its first account.
    pub initialized: bool,
    /// `None` when the server reports a deployment that this client does not know.
    pub deployment: Option<ServerDeployment>,
}

impl ServerSetupStatus {
    /// Whether the first administrator can be created now.
    pub fn needs_setup(&self) -> bool {
        !self.initialized && self.deployment == Some(ServerDeployment::Selfhosted)
    }
}

#[derive(Clone, Eq, PartialEq)]
pub struct InitialAdmin {
    pub email: String,
    pub password: String,
    pub name: Option<String>,
}

impl fmt::Debug for InitialAdmin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("InitialAdmin")
            .field("email", &self.email)
            .field("password", &"<redacted>")
            .field("name", &self.name)
            .finish()
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct InitialAdminCreated {
    pub user_id: String,
    pub email: String,
}

/// The administration rights of the signed-in account.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AdminViewer {
    pub user_id: String,
    pub is_admin: bool,
}

/// A newer server release.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ServerRelease {
    pub version: String,
    pub url: String,
    pub changelog: String,
    pub published_at_ms: Option<i64>,
}

/// The server-wide license, read-only.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ServerLicense {
    pub seat_limit: Option<u32>,
    pub expires_at_ms: Option<i64>,
    pub activation_mode: Option<LicenseActivationMode>,
    pub scope: Option<LicenseScopeKind>,
    pub organization: Option<String>,
    pub read_only: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ServerAbout {
    pub server_version: String,
    pub deployment: Option<ServerDeployment>,
    pub available_upgrade: Option<ServerRelease>,
    /// `None` when the server reports no server-wide license.
    pub license: Option<ServerLicense>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_uninitialized_self_hosted_server_needs_setup() {
        for (initialized, deployment, needs_setup) in [
            (false, Some(ServerDeployment::Selfhosted), true),
            (true, Some(ServerDeployment::Selfhosted), false),
            (false, Some(ServerDeployment::Cloud), false),
            (false, None, false),
        ] {
            let status = ServerSetupStatus {
                version: "0.27.5".into(),
                initialized,
                deployment,
            };
            assert_eq!(status.needs_setup(), needs_setup, "{status:?}");
        }
    }

    #[test]
    fn initial_admin_debug_hides_the_password() {
        let admin = InitialAdmin {
            email: "lin@example.com".into(),
            password: "first-secret".into(),
            name: None,
        };
        assert!(!format!("{admin:?}").contains("first-secret"));
    }
}
