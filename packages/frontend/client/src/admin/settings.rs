//! The typed allowlist of server settings that an administrator edits.
//!
//! Every other setting of the server stays out of these types. Secrets are write-only: a read
//! tells only whether the server holds one, and no `Debug` output shows one.

use std::fmt;

use super::{AdminField, IssueReason, PasswordLimits, ValidationIssue};
use crate::remote::OAuthProvider;

const REDACTED: &str = "<redacted>";

/// Where the server took the current value of a setting from.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum ConfigSource {
    #[default]
    Default,
    File,
    Environment,
    Database,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ServerBasicsConfig {
    /// The name that clients show for the server.
    pub name: Option<String>,
    /// The public base URL. Empty lets the server derive it from its host and port.
    pub external_url: String,
    /// More host names that the server accepts requests for.
    pub hosts: Vec<String>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AccessPasswordConfig {
    pub allow_signup: bool,
    pub allow_signup_for_oauth: bool,
    pub require_email_domain_verification: bool,
    pub password_requirements: PasswordLimits,
}

/// The SMTP server that sends the mail of the server.
#[derive(Clone, Default, Eq, PartialEq)]
pub struct MailerConfig {
    /// The host name for `HELO`. Empty uses the host name of the system.
    pub name: String,
    pub host: String,
    pub port: u16,
    pub username: String,
    /// A read never carries the password.
    pub password: Option<String>,
    pub sender: String,
    pub ignore_tls: bool,
}

impl fmt::Debug for MailerConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MailerConfig")
            .field("name", &self.name)
            .field("host", &self.host)
            .field("port", &self.port)
            .field("username", &self.username)
            .field("password", &self.password.as_ref().map(|_| REDACTED))
            .field("sender", &self.sender)
            .field("ignore_tls", &self.ignore_tls)
            .finish()
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct MailerSettings {
    pub config: MailerConfig,
    pub password_configured: bool,
}

/// The value of `after` when it differs from `before`.
fn changed<T: Clone + PartialEq>(before: &T, after: &T) -> Option<T> {
    (before != after).then(|| after.clone())
}

/// The basic settings to write. `None` keeps a setting, so a value that an environment variable
/// or the configuration file sets stays in charge until an administrator changes it.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ServerBasicsPatch {
    /// `Some(None)` clears the name.
    pub name: Option<Option<String>>,
    pub external_url: Option<String>,
    pub hosts: Option<Vec<String>>,
}

impl ServerBasicsPatch {
    /// The settings that differ between a read and an edit of it.
    pub fn between(before: &ServerBasicsConfig, after: &ServerBasicsConfig) -> Self {
        Self {
            name: changed(&before.name, &after.name),
            external_url: changed(&before.external_url, &after.external_url),
            hosts: changed(&before.hosts, &after.hosts),
        }
    }
}

/// The sign-up and password settings to write. `None` keeps a setting.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct AccessPasswordPatch {
    pub allow_signup: Option<bool>,
    pub allow_signup_for_oauth: Option<bool>,
    pub require_email_domain_verification: Option<bool>,
    pub password_requirements: Option<PasswordLimits>,
}

impl AccessPasswordPatch {
    pub fn between(before: &AccessPasswordConfig, after: &AccessPasswordConfig) -> Self {
        Self {
            allow_signup: changed(&before.allow_signup, &after.allow_signup),
            allow_signup_for_oauth: changed(
                &before.allow_signup_for_oauth,
                &after.allow_signup_for_oauth,
            ),
            require_email_domain_verification: changed(
                &before.require_email_domain_verification,
                &after.require_email_domain_verification,
            ),
            password_requirements: changed(
                &before.password_requirements,
                &after.password_requirements,
            ),
        }
    }
}

/// The mail server settings to write. `None` keeps a setting.
#[derive(Clone, Default, Eq, PartialEq)]
pub struct MailerPatch {
    pub name: Option<String>,
    pub host: Option<String>,
    pub port: Option<u16>,
    pub username: Option<String>,
    pub password: Option<String>,
    pub sender: Option<String>,
    pub ignore_tls: Option<bool>,
}

impl MailerPatch {
    /// The settings that differ between a read and an edit of it. A password in `after` is new,
    /// because a read never carries one.
    pub fn between(before: &MailerConfig, after: &MailerConfig) -> Self {
        Self {
            name: changed(&before.name, &after.name),
            host: changed(&before.host, &after.host),
            port: changed(&before.port, &after.port),
            username: changed(&before.username, &after.username),
            password: after.password.clone(),
            sender: changed(&before.sender, &after.sender),
            ignore_tls: changed(&before.ignore_tls, &after.ignore_tls),
        }
    }
}

impl fmt::Debug for MailerPatch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MailerPatch")
            .field("name", &self.name)
            .field("host", &self.host)
            .field("port", &self.port)
            .field("username", &self.username)
            .field("password", &self.password.as_ref().map(|_| REDACTED))
            .field("sender", &self.sender)
            .field("ignore_tls", &self.ignore_tls)
            .finish()
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum R2Jurisdiction {
    #[default]
    Default,
    Eu,
}

/// The object storage of workspace blobs. A change replaces the whole storage setting.
#[derive(Clone, Eq, PartialEq)]
pub enum ObjectStorageConfig {
    Local {
        bucket: String,
        path: String,
    },
    S3 {
        bucket: String,
        region: String,
        endpoint: Option<String>,
        access_key_id: String,
        secret_access_key: String,
        force_path_style: bool,
    },
    R2 {
        bucket: String,
        account_id: String,
        jurisdiction: R2Jurisdiction,
        access_key_id: String,
        secret_access_key: String,
    },
}

impl fmt::Debug for ObjectStorageConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Local { bucket, path } => f
                .debug_struct("Local")
                .field("bucket", bucket)
                .field("path", path)
                .finish(),
            Self::S3 {
                bucket,
                region,
                endpoint,
                force_path_style,
                ..
            } => f
                .debug_struct("S3")
                .field("bucket", bucket)
                .field("region", region)
                .field("endpoint", endpoint)
                .field("access_key_id", &REDACTED)
                .field("secret_access_key", &REDACTED)
                .field("force_path_style", force_path_style)
                .finish(),
            Self::R2 {
                bucket,
                account_id,
                jurisdiction,
                ..
            } => f
                .debug_struct("R2")
                .field("bucket", bucket)
                .field("account_id", account_id)
                .field("jurisdiction", jurisdiction)
                .field("access_key_id", &REDACTED)
                .field("secret_access_key", &REDACTED)
                .finish(),
        }
    }
}

/// The storage setting holds credentials, so a read tells only whether it is set.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ObjectStorageSummary {
    pub configured: bool,
    pub source: ConfigSource,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OidcSettings {
    pub issuer: String,
    pub allow_private_network: bool,
}

/// The `.p8` signing key from which the server makes the client secret of Sign in with Apple.
#[derive(Clone, Eq, PartialEq)]
pub struct AppleOAuthKey {
    pub key_id: String,
    pub team_id: String,
    pub private_key: String,
}

impl AppleOAuthKey {
    fn is_complete(&self) -> bool {
        [&self.key_id, &self.team_id, &self.private_key]
            .iter()
            .all(|part| !part.trim().is_empty())
    }
}

impl fmt::Debug for AppleOAuthKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AppleOAuthKey")
            .field("key_id", &self.key_id)
            .field("team_id", &self.team_id)
            .field("private_key", &REDACTED)
            .finish()
    }
}

/// One sign-in provider. A change replaces the whole provider setting, secrets included.
#[derive(Clone, Eq, PartialEq)]
pub struct OAuthProviderConfig {
    pub provider: OAuthProvider,
    pub client_id: String,
    /// Empty sends no client secret. Apple needs it unless `apple_key` is complete.
    pub client_secret: String,
    /// Required for `OAuthProvider::Oidc` and absent for every other provider.
    pub oidc: Option<OidcSettings>,
    /// Only for `OAuthProvider::Apple`.
    pub apple_key: Option<AppleOAuthKey>,
}

impl fmt::Debug for OAuthProviderConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OAuthProviderConfig")
            .field("provider", &self.provider)
            .field("client_id", &self.client_id)
            .field("client_secret", &REDACTED)
            .field("oidc", &self.oidc)
            .field("apple_key", &self.apple_key)
            .finish()
    }
}

/// A change of one sign-in provider. Its `Debug` output shows no secret, because each secret
/// field of `OAuthProviderConfig` prints redacted.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum OAuthProviderChange {
    Set(OAuthProviderConfig),
    Clear(OAuthProvider),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct OAuthProviderSummary {
    pub provider: OAuthProvider,
    pub configured: bool,
    pub source: ConfigSource,
}

/// Infrastructure settings that only the deployment changes. The administration pages show
/// them and never write them. No value carries credentials.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct InfraSummary {
    pub database_configured: bool,
    pub redis_host: Option<String>,
    pub redis_port: Option<u16>,
    pub redis_db: Option<u32>,
    pub indexer_provider: Option<String>,
    pub indexer_endpoint: Option<String>,
    pub listen_addr: Option<String>,
    pub port: Option<u16>,
    pub trusted_cloudflare_headers: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AdminSettings {
    pub basics: ServerBasicsConfig,
    pub access: AccessPasswordConfig,
    pub mailer: MailerSettings,
    pub storage: ObjectStorageSummary,
    /// One entry for each provider in `OAuthProvider::ALL`, in that order.
    pub oauth: Vec<OAuthProviderSummary>,
    pub infra: InfraSummary,
}

/// One saved group of settings. Its `Debug` output shows no secret, because each secret field
/// of the groups prints redacted.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SettingsChange {
    Basics(ServerBasicsPatch),
    Access(AccessPasswordPatch),
    Mailer(MailerPatch),
    Storage(ObjectStorageConfig),
    OAuth(OAuthProviderChange),
}

fn required(issues: &mut Vec<ValidationIssue>, field: AdminField, value: &str) {
    if value.trim().is_empty() {
        issues.push(ValidationIssue {
            field,
            reason: IssueReason::Required,
        });
    }
}

impl SettingsChange {
    /// The field that stands for the whole change when the server refuses it without naming a
    /// setting.
    pub fn group_field(&self) -> AdminField {
        match self {
            Self::Basics(_) => AdminField::ServerName,
            Self::Access(_) => AdminField::PasswordRequirements,
            Self::Mailer(_) => AdminField::SmtpHost,
            Self::Storage(_) => AdminField::ObjectStorage,
            Self::OAuth(OAuthProviderChange::Set(config)) => {
                AdminField::OAuthProvider(config.provider)
            }
            Self::OAuth(OAuthProviderChange::Clear(provider)) => {
                AdminField::OAuthProvider(*provider)
            }
        }
    }

    /// The issues that the client finds without the server. The server checks the change again.
    pub fn local_issues(&self) -> Vec<ValidationIssue> {
        let mut issues = Vec::new();
        let mut issue = |field, reason| issues.push(ValidationIssue { field, reason });
        match self {
            Self::Access(AccessPasswordPatch {
                password_requirements: Some(limits),
                ..
            }) => {
                if limits.min_length < 1 || limits.max_length > 100 {
                    issue(
                        AdminField::PasswordRequirements,
                        IssueReason::PasswordLengthRange,
                    );
                } else if limits.min_length >= limits.max_length {
                    issue(
                        AdminField::PasswordRequirements,
                        IssueReason::PasswordMinNotBelowMax,
                    );
                }
            }
            Self::Mailer(MailerPatch { port: Some(0), .. }) => {
                issue(AdminField::SmtpPort, IssueReason::ZeroPort);
            }
            Self::Storage(storage) => return storage_issues(storage),
            Self::OAuth(OAuthProviderChange::Set(config)) => return provider_issues(config),
            _ => {}
        }
        issues
    }
}

fn storage_issues(storage: &ObjectStorageConfig) -> Vec<ValidationIssue> {
    let mut issues = Vec::new();
    match storage {
        ObjectStorageConfig::Local { bucket, path } => {
            required(&mut issues, AdminField::StorageBucket, bucket);
            required(&mut issues, AdminField::StoragePath, path);
        }
        ObjectStorageConfig::S3 { bucket, region, .. } => {
            required(&mut issues, AdminField::StorageBucket, bucket);
            required(&mut issues, AdminField::StorageRegion, region);
        }
        ObjectStorageConfig::R2 {
            bucket, account_id, ..
        } => {
            required(&mut issues, AdminField::StorageBucket, bucket);
            required(&mut issues, AdminField::StorageAccountId, account_id);
        }
    }
    issues
}

fn provider_issues(config: &OAuthProviderConfig) -> Vec<ValidationIssue> {
    let field = AdminField::OAuthProvider(config.provider);
    let mut issues = Vec::new();
    required(&mut issues, field, &config.client_id);
    let mut issue = |reason| issues.push(ValidationIssue { field, reason });
    match (config.provider, &config.oidc) {
        (OAuthProvider::Oidc, Some(oidc)) if !oidc.issuer.trim().is_empty() => {}
        (OAuthProvider::Oidc, _) => issue(IssueReason::MissingOidcIssuer),
        (_, Some(_)) => issue(IssueReason::IssuerOnlyForOidc),
        (_, None) => {}
    }
    match (config.provider, &config.apple_key) {
        (OAuthProvider::Apple, key) => {
            let secret = !config.client_secret.trim().is_empty();
            if !secret && !key.as_ref().is_some_and(AppleOAuthKey::is_complete) {
                issue(IssueReason::MissingAppleSecret);
            }
        }
        (_, Some(_)) => issue(IssueReason::AppleKeyOnlyForApple),
        (_, None) => {}
    }
    issues
}

/// The result of a saved settings change.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ConfigOutcome {
    /// The server stored the change and does not tell when it takes effect.
    Saved,
    /// The server stored the change and uses it now.
    HotApplied,
    /// The server stored the change and uses it after a restart.
    RestartRequired,
    /// The server refused the change and stored nothing.
    Invalid(Vec<ValidationIssue>),
}

/// The mail delivery counts of one time window.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MailDeliverySummary {
    pub window_hours: u32,
    pub total: u32,
    pub sent: u32,
    pub failed: u32,
    pub skipped: u32,
    pub canceled: u32,
    pub queued: u32,
    pub sending: u32,
    pub retry_wait: u32,
    /// From 0 to 1.
    pub success_rate: f64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SigningKeyStatus {
    Active,
    Retiring,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SigningKeySource {
    Auto,
    Admin,
}

/// A session signing key. The key material never leaves the server.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SigningKey {
    pub id: String,
    pub status: SigningKeyStatus,
    pub source: SigningKeySource,
    pub created_at_ms: Option<i64>,
    pub retired_at_ms: Option<i64>,
    pub verify_until_ms: Option<i64>,
    pub can_delete: bool,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct SigningKeysSummary {
    pub keys: Vec<SigningKey>,
}

impl SigningKeysSummary {
    pub fn active(&self) -> Option<&SigningKey> {
        self.keys
            .iter()
            .find(|key| key.status == SigningKeyStatus::Active)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn access(min_length: u32, max_length: u32) -> SettingsChange {
        SettingsChange::Access(AccessPasswordPatch {
            password_requirements: Some(PasswordLimits {
                min_length,
                max_length,
            }),
            ..AccessPasswordPatch::default()
        })
    }

    fn provider(
        provider: OAuthProvider,
        secret: &str,
        issuer: Option<&str>,
        apple_key: Option<AppleOAuthKey>,
    ) -> SettingsChange {
        SettingsChange::OAuth(OAuthProviderChange::Set(OAuthProviderConfig {
            provider,
            client_id: "id".into(),
            client_secret: secret.into(),
            oidc: issuer.map(|issuer| OidcSettings {
                issuer: issuer.into(),
                allow_private_network: false,
            }),
            apple_key,
        }))
    }

    fn apple_key(private_key: &str) -> AppleOAuthKey {
        AppleOAuthKey {
            key_id: "KEY123".into(),
            team_id: "TEAM456".into(),
            private_key: private_key.into(),
        }
    }

    fn storage(storage: ObjectStorageConfig) -> SettingsChange {
        SettingsChange::Storage(storage)
    }

    #[test]
    fn local_issues_name_the_refused_field_and_reason() {
        use IssueReason::*;
        let oidc = AdminField::OAuthProvider(OAuthProvider::Oidc);
        let google = AdminField::OAuthProvider(OAuthProvider::Google);
        let apple = AdminField::OAuthProvider(OAuthProvider::Apple);
        let s3 = |bucket: &str, region: &str| {
            storage(ObjectStorageConfig::S3 {
                bucket: bucket.into(),
                region: region.into(),
                endpoint: None,
                access_key_id: String::new(),
                secret_access_key: String::new(),
                force_path_style: false,
            })
        };
        for (change, found) in [
            (access(8, 32), vec![]),
            (
                access(0, 32),
                vec![(AdminField::PasswordRequirements, PasswordLengthRange)],
            ),
            (
                access(8, 101),
                vec![(AdminField::PasswordRequirements, PasswordLengthRange)],
            ),
            (
                access(32, 32),
                vec![(AdminField::PasswordRequirements, PasswordMinNotBelowMax)],
            ),
            (
                SettingsChange::Access(AccessPasswordPatch::default()),
                vec![],
            ),
            (
                SettingsChange::Mailer(MailerPatch {
                    port: Some(0),
                    ..MailerPatch::default()
                }),
                vec![(AdminField::SmtpPort, ZeroPort)],
            ),
            (SettingsChange::Mailer(MailerPatch::default()), vec![]),
            (
                storage(ObjectStorageConfig::Local {
                    bucket: "blobs".into(),
                    path: " ".into(),
                }),
                vec![(AdminField::StoragePath, Required)],
            ),
            (
                s3("", "us-east-1"),
                vec![(AdminField::StorageBucket, Required)],
            ),
            (s3("blobs", ""), vec![(AdminField::StorageRegion, Required)]),
            (
                storage(ObjectStorageConfig::R2 {
                    bucket: "blobs".into(),
                    account_id: String::new(),
                    jurisdiction: R2Jurisdiction::Default,
                    access_key_id: String::new(),
                    secret_access_key: String::new(),
                }),
                vec![(AdminField::StorageAccountId, Required)],
            ),
            (
                provider(
                    OAuthProvider::Oidc,
                    "s",
                    Some("https://id.example.com"),
                    None,
                ),
                vec![],
            ),
            (
                provider(OAuthProvider::Oidc, "s", Some(" "), None),
                vec![(oidc, MissingOidcIssuer)],
            ),
            (
                provider(OAuthProvider::Oidc, "s", None, None),
                vec![(oidc, MissingOidcIssuer)],
            ),
            (provider(OAuthProvider::Google, "s", None, None), vec![]),
            (
                provider(
                    OAuthProvider::Google,
                    "s",
                    Some("https://id.example.com"),
                    None,
                ),
                vec![(google, IssuerOnlyForOidc)],
            ),
            (
                provider(OAuthProvider::Google, "s", None, Some(apple_key("k"))),
                vec![(google, AppleKeyOnlyForApple)],
            ),
            (provider(OAuthProvider::Apple, "s", None, None), vec![]),
            (
                provider(OAuthProvider::Apple, "", None, Some(apple_key("k"))),
                vec![],
            ),
            (
                provider(OAuthProvider::Apple, "", None, Some(apple_key(" "))),
                vec![(apple, MissingAppleSecret)],
            ),
            (
                provider(OAuthProvider::Apple, "", None, None),
                vec![(apple, MissingAppleSecret)],
            ),
            (
                SettingsChange::OAuth(OAuthProviderChange::Clear(OAuthProvider::Oidc)),
                vec![],
            ),
        ] {
            let issues: Vec<_> = change
                .local_issues()
                .into_iter()
                .map(|issue| (issue.field, issue.reason))
                .collect();
            assert_eq!(issues, found, "{change:?}");
        }
    }

    #[test]
    fn patches_carry_only_the_changed_settings() {
        let basics = ServerBasicsConfig {
            name: Some("Notes".into()),
            external_url: "https://notes.example.com".into(),
            hosts: vec![],
        };
        let renamed = ServerBasicsConfig {
            name: None,
            ..basics.clone()
        };
        assert_eq!(
            ServerBasicsPatch::between(&basics, &renamed),
            ServerBasicsPatch {
                name: Some(None),
                ..ServerBasicsPatch::default()
            }
        );
        assert_eq!(
            ServerBasicsPatch::between(&basics, &basics),
            ServerBasicsPatch::default()
        );
        let access = AccessPasswordConfig {
            allow_signup: true,
            allow_signup_for_oauth: true,
            require_email_domain_verification: false,
            password_requirements: PasswordLimits {
                min_length: 8,
                max_length: 32,
            },
        };
        let closed = AccessPasswordConfig {
            allow_signup: false,
            ..access
        };
        assert_eq!(
            AccessPasswordPatch::between(&access, &closed),
            AccessPasswordPatch {
                allow_signup: Some(false),
                ..AccessPasswordPatch::default()
            }
        );
        let mailer = MailerConfig {
            host: "smtp.example.com".into(),
            port: 465,
            ..MailerConfig::default()
        };
        let moved = MailerConfig {
            port: 587,
            password: Some("new".into()),
            ..mailer.clone()
        };
        assert_eq!(
            MailerPatch::between(&mailer, &moved),
            MailerPatch {
                port: Some(587),
                password: Some("new".into()),
                ..MailerPatch::default()
            }
        );
    }

    #[test]
    fn debug_output_never_shows_a_secret() {
        let changes = [
            SettingsChange::Mailer(MailerPatch {
                password: Some("smtp-secret".into()),
                ..MailerPatch::default()
            }),
            storage(ObjectStorageConfig::S3 {
                bucket: "blobs".into(),
                region: "us-east-1".into(),
                endpoint: None,
                access_key_id: "AKIA-secret".into(),
                secret_access_key: "s3-secret".into(),
                force_path_style: false,
            }),
            storage(ObjectStorageConfig::R2 {
                bucket: "blobs".into(),
                account_id: "account".into(),
                jurisdiction: R2Jurisdiction::Eu,
                access_key_id: "r2-key-secret".into(),
                secret_access_key: "r2-secret".into(),
            }),
            provider(
                OAuthProvider::Apple,
                "client-secret",
                None,
                Some(apple_key("p8-secret")),
            ),
        ];
        let mailer = MailerConfig {
            password: Some("smtp-secret".into()),
            ..MailerConfig::default()
        };
        let shown = format!("{changes:?} {mailer:?}");
        for secret in [
            "smtp-secret",
            "AKIA-secret",
            "s3-secret",
            "r2-key-secret",
            "r2-secret",
            "client-secret",
            "p8-secret",
        ] {
            assert!(!shown.contains(secret), "{secret} in {shown}");
        }
        assert!(shown.contains(REDACTED));
    }

    #[test]
    fn the_active_signing_key_is_the_one_with_active_status() {
        let key = |id: &str, status| SigningKey {
            id: id.into(),
            status,
            source: SigningKeySource::Auto,
            created_at_ms: None,
            retired_at_ms: None,
            verify_until_ms: None,
            can_delete: false,
        };
        let summary = SigningKeysSummary {
            keys: vec![
                key("old", SigningKeyStatus::Retiring),
                key("new", SigningKeyStatus::Active),
            ],
        };
        assert_eq!(summary.active().map(|key| key.id.as_str()), Some("new"));
        assert_eq!(SigningKeysSummary::default().active(), None);
    }
}
