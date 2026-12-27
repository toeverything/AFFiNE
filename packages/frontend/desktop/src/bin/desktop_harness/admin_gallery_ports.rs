//! The server administration ports of the `cloud-collab` fixture: a self-hosted server with
//! ten seats, five accounts, its settings with a stored mail password, two session signing
//! keys, a newer release, and a server-wide license. `setup` makes the server report that it
//! has no account yet, for the `Setup` page.

use std::{cell::Cell, rc::Rc};

use affine_client::{
    admin::{
        AccessPasswordConfig, AdminError, AdminFuture, AdminPort, AdminSettings, AdminSetupPort,
        AdminUser, AdminViewer, ConfigOutcome, ConfigSource, ImportOutcome, InfraSummary,
        InitialAdmin, InitialAdminCreated, MailDeliverySummary, MailerConfig, MailerSettings,
        NewUser, OAuthProviderSummary, ObjectStorageSummary, PasswordLimits, ServerAbout,
        ServerBasicsConfig, ServerLicense, ServerRelease, ServerSetupStatus, SettingsChange,
        SigningKey, SigningKeySource, SigningKeyStatus, SigningKeysSummary, UserPage, UserPatch,
        UserQuery, ValidationIssue,
    },
    remote::{OAuthProvider, ServerDeployment},
};
use affine_store::{AccountScope, CanonicalOrigin};

#[derive(Clone, Default)]
pub(super) struct GalleryAdmin {
    pub(super) setup: Rc<Cell<bool>>,
}

const ACCOUNTS: [(&str, &str, &str, bool, bool, bool); 5] = [
    ("lin", "Lin Chen", "lin@example.com", true, false, true),
    ("ada", "Ada Park", "ada@example.com", false, false, true),
    ("max", "Max Weber", "max@example.com", true, false, true),
    ("kai", "Kai Tanaka", "kai@example.com", false, true, true),
    ("noa", "Noa Levi", "noa@example.com", false, false, false),
];

fn ready<'a, T: 'a>(result: Result<T, AdminError>) -> AdminFuture<'a, T> {
    Box::pin(std::future::ready(result))
}

fn settings() -> AdminSettings {
    AdminSettings {
        basics: ServerBasicsConfig {
            name: Some("Notes".into()),
            external_url: "https://notes.example.com".into(),
            hosts: vec!["notes.internal".into()],
        },
        access: AccessPasswordConfig {
            allow_signup: true,
            allow_signup_for_oauth: true,
            require_email_domain_verification: false,
            password_requirements: PasswordLimits {
                min_length: 8,
                max_length: 32,
            },
        },
        mailer: MailerSettings {
            config: MailerConfig {
                host: "smtp.example.com".into(),
                port: 465,
                username: "notes".into(),
                sender: "noreply@example.com".into(),
                ..MailerConfig::default()
            },
            password_configured: true,
        },
        storage: ObjectStorageSummary {
            configured: true,
            source: ConfigSource::Database,
        },
        oauth: OAuthProvider::ALL
            .into_iter()
            .map(|provider| OAuthProviderSummary {
                provider,
                configured: provider == OAuthProvider::Google,
                source: if provider == OAuthProvider::Google {
                    ConfigSource::Environment
                } else {
                    ConfigSource::Default
                },
            })
            .collect(),
        infra: InfraSummary {
            database_configured: true,
            redis_host: Some("redis".into()),
            redis_port: Some(6379),
            redis_db: Some(0),
            indexer_provider: Some("manticoresearch".into()),
            indexer_endpoint: Some("http://indexer:9308".into()),
            listen_addr: Some("0.0.0.0".into()),
            port: Some(3010),
            trusted_cloudflare_headers: false,
        },
    }
}

fn signing_keys() -> SigningKeysSummary {
    let key = |id: &str, status, source, created: i64, retired: Option<i64>| SigningKey {
        id: id.into(),
        status,
        source,
        created_at_ms: Some(created),
        retired_at_ms: retired,
        verify_until_ms: retired.map(|ms| ms + 30 * 86_400_000),
        can_delete: retired.is_some(),
    };
    SigningKeysSummary {
        keys: vec![
            key(
                "sk_2026_11_01_7f3a",
                SigningKeyStatus::Active,
                SigningKeySource::Admin,
                1_793_491_200_000,
                None,
            ),
            key(
                "sk_2026_06_14_c2d9",
                SigningKeyStatus::Retiring,
                SigningKeySource::Auto,
                1_781_395_200_000,
                Some(1_793_491_200_000),
            ),
        ],
    }
}

impl AdminSetupPort for GalleryAdmin {
    fn server_status<'a>(
        &'a mut self,
        _: &'a CanonicalOrigin,
    ) -> AdminFuture<'a, ServerSetupStatus> {
        ready(Ok(ServerSetupStatus {
            version: "0.27.6".into(),
            initialized: !self.setup.get(),
            deployment: Some(ServerDeployment::Selfhosted),
        }))
    }

    fn create_initial_admin<'a>(
        &'a mut self,
        _: &'a CanonicalOrigin,
        admin: &'a InitialAdmin,
    ) -> AdminFuture<'a, InitialAdminCreated> {
        ready(Ok(InitialAdminCreated {
            user_id: "first".into(),
            email: admin.email.clone(),
        }))
    }
}

impl AdminPort for GalleryAdmin {
    fn viewer<'a>(&'a mut self, scope: &'a AccountScope) -> AdminFuture<'a, AdminViewer> {
        ready(Ok(AdminViewer {
            user_id: scope.user_id.clone(),
            is_admin: true,
        }))
    }
    fn list_users<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a UserQuery,
    ) -> AdminFuture<'a, UserPage> {
        let users = ACCOUNTS
            .iter()
            .map(
                |&(id, name, email, is_admin, disabled, email_verified)| AdminUser {
                    id: id.into(),
                    name: name.into(),
                    email: email.into(),
                    email_verified,
                    has_password: Some(true),
                    avatar_url: None,
                    disabled,
                    is_admin,
                },
            )
            .collect();
        ready(Ok(UserPage {
            users,
            total_count: ACCOUNTS.len() as u32,
            seat_limit: Some(10),
        }))
    }
    fn user_by_email<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
    ) -> AdminFuture<'a, Option<AdminUser>> {
        ready(Ok(None))
    }
    fn create_user<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a NewUser,
    ) -> AdminFuture<'a, String> {
        ready(Ok("new".into()))
    }
    fn update_user<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
        _: &'a UserPatch,
    ) -> AdminFuture<'a, ()> {
        ready(Ok(()))
    }
    fn suspend_user<'a>(&'a mut self, _: &'a AccountScope, _: &'a str) -> AdminFuture<'a, ()> {
        ready(Err(AdminError::Unsupported))
    }
    fn restore_user<'a>(&'a mut self, _: &'a AccountScope, _: &'a str) -> AdminFuture<'a, ()> {
        ready(Ok(()))
    }
    fn ban_user<'a>(&'a mut self, _: &'a AccountScope, _: &'a str) -> AdminFuture<'a, ()> {
        ready(Ok(()))
    }
    fn delete_user<'a>(&'a mut self, _: &'a AccountScope, _: &'a str) -> AdminFuture<'a, ()> {
        ready(Err(AdminError::OwnsTeamWorkspace))
    }
    fn import_users<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a [NewUser],
    ) -> AdminFuture<'a, Vec<ImportOutcome>> {
        ready(Ok(Vec::new()))
    }
    fn password_reset_link<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
    ) -> AdminFuture<'a, String> {
        ready(Ok("https://app.affine.pro/auth/reset".into()))
    }
    fn set_admin<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
        _: bool,
    ) -> AdminFuture<'a, ()> {
        ready(Ok(()))
    }
    fn settings<'a>(&'a mut self, _: &'a AccountScope) -> AdminFuture<'a, AdminSettings> {
        ready(Ok(settings()))
    }
    fn validate_settings<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a SettingsChange,
    ) -> AdminFuture<'a, Vec<ValidationIssue>> {
        ready(Ok(Vec::new()))
    }
    fn apply_settings<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a SettingsChange,
    ) -> AdminFuture<'a, ConfigOutcome> {
        ready(Ok(ConfigOutcome::Saved))
    }
    fn send_test_email<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a MailerConfig,
    ) -> AdminFuture<'a, ()> {
        ready(Err(AdminError::MailerNotConfigured))
    }
    fn mail_delivery_summary<'a>(
        &'a mut self,
        _: &'a AccountScope,
    ) -> AdminFuture<'a, MailDeliverySummary> {
        ready(Ok(MailDeliverySummary {
            window_hours: 24,
            total: 42,
            sent: 40,
            failed: 1,
            queued: 1,
            success_rate: 40.0 / 41.0,
            ..MailDeliverySummary::default()
        }))
    }
    fn signing_keys<'a>(&'a mut self, _: &'a AccountScope) -> AdminFuture<'a, SigningKeysSummary> {
        ready(Ok(signing_keys()))
    }
    fn rotate_signing_key<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
    ) -> AdminFuture<'a, SigningKeysSummary> {
        ready(Err(AdminError::Unsupported))
    }
    fn delete_signing_key<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
    ) -> AdminFuture<'a, SigningKeysSummary> {
        ready(Err(AdminError::Unsupported))
    }
    fn about<'a>(&'a mut self, _: &'a AccountScope) -> AdminFuture<'a, ServerAbout> {
        ready(Ok(ServerAbout {
            server_version: "0.27.6".into(),
            deployment: Some(ServerDeployment::Selfhosted),
            available_upgrade: Some(ServerRelease {
                version: "0.28.0".into(),
                url: "https://github.com/toeverything/AFFiNE/releases".into(),
                changelog: String::new(),
                published_at_ms: None,
            }),
            license: Some(ServerLicense {
                seat_limit: Some(10),
                expires_at_ms: Some(1_814_400_000_000),
                ..ServerLicense::default()
            }),
        }))
    }
}
