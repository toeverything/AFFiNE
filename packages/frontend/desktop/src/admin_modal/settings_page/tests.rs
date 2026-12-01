//! The changes that the settings form makes, without a shell.

use affine_client::{
    admin::{
        AccessPasswordConfig, AccessPasswordPatch, AdminSettings, AppleOAuthKey, InfraSummary,
        MailerConfig, MailerPatch, MailerSettings, OAuthProviderChange, ObjectStorageConfig,
        ObjectStorageSummary, OidcSettings, PasswordLimits, R2Jurisdiction, ServerBasicsConfig,
        ServerBasicsPatch, SettingsChange,
    },
    remote::OAuthProvider,
};

use super::{Form, SettingsGroup, basics_access, change, mailer, oauth, storage, unchanged};

fn settings() -> AdminSettings {
    AdminSettings {
        basics: ServerBasicsConfig {
            name: Some("Notes".into()),
            external_url: "https://notes.example.com".into(),
            hosts: vec!["a.example.com".into()],
        },
        access: AccessPasswordConfig {
            allow_signup: true,
            allow_signup_for_oauth: false,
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
                ..MailerConfig::default()
            },
            password_configured: true,
        },
        storage: ObjectStorageSummary::default(),
        oauth: Vec::new(),
        infra: InfraSummary::default(),
    }
}

/// The form that a read of `settings` starts, with `edits` over it.
fn form(settings: &AdminSettings, edits: &[(&'static str, &str)]) -> Form {
    let mut values = Vec::new();
    basics_access::prefill(settings, &mut values);
    mailer::prefill(&settings.mailer.config, &mut values);
    let mut form: Form = values.into_iter().collect();
    form.extend(
        edits
            .iter()
            .map(|(name, value)| (*name, (*value).to_owned())),
    );
    form
}

#[test]
fn a_prefilled_form_changes_nothing_and_edits_change_only_their_settings() {
    let settings = settings();
    let groups = [
        SettingsGroup::Basics,
        SettingsGroup::Access,
        SettingsGroup::Mailer,
    ];
    for group in groups {
        let change = change(group, &form(&settings, &[]), &settings);
        assert!(unchanged(&change), "{group:?}: {change:?}");
    }
    let cases: [(&[(&'static str, &str)], SettingsGroup, SettingsChange); 5] = [
        (
            &[
                ("basics.name", " "),
                ("basics.hosts", " b.example.com, ,c "),
            ],
            SettingsGroup::Basics,
            SettingsChange::Basics(ServerBasicsPatch {
                name: Some(None),
                hosts: Some(vec!["b.example.com".into(), "c".into()]),
                ..ServerBasicsPatch::default()
            }),
        ),
        (
            &[("access.signup", ""), ("access.max", "x")],
            SettingsGroup::Access,
            SettingsChange::Access(AccessPasswordPatch {
                allow_signup: Some(false),
                password_requirements: Some(PasswordLimits {
                    min_length: 8,
                    max_length: 0,
                }),
                ..AccessPasswordPatch::default()
            }),
        ),
        (
            &[("mailer.port", "587"), ("mailer.password", " pw ")],
            SettingsGroup::Mailer,
            SettingsChange::Mailer(MailerPatch {
                port: Some(587),
                password: Some(" pw ".into()),
                ..MailerPatch::default()
            }),
        ),
        (
            &[
                ("storage.kind", "r2"),
                ("storage.bucket", " blobs "),
                ("storage.eu", "1"),
            ],
            SettingsGroup::Storage,
            SettingsChange::Storage(ObjectStorageConfig::R2 {
                bucket: "blobs".into(),
                account_id: String::new(),
                jurisdiction: R2Jurisdiction::Eu,
                access_key_id: String::new(),
                secret_access_key: String::new(),
            }),
        ),
        (
            &[
                ("oauth.provider", "2"),
                ("oauth.client_id", "id"),
                ("oauth.apple_p8", "p8"),
                ("oauth.issuer", "https://ignored.example.com"),
            ],
            SettingsGroup::OAuth,
            SettingsChange::OAuth(OAuthProviderChange::Set(
                affine_client::admin::OAuthProviderConfig {
                    provider: OAuthProvider::Apple,
                    client_id: "id".into(),
                    client_secret: String::new(),
                    oidc: None,
                    apple_key: Some(AppleOAuthKey {
                        key_id: String::new(),
                        team_id: String::new(),
                        private_key: "p8".into(),
                    }),
                },
            )),
        ),
    ];
    for (edits, group, expected) in cases {
        let change = change(group, &form(&settings, edits), &settings);
        assert_eq!(change, expected, "{edits:?}");
        assert!(!unchanged(&change), "{edits:?}");
    }
}

#[test]
fn storage_and_provider_forms_carry_only_the_fields_of_their_kind() {
    let s3: Form = [
        ("storage.kind", "s3"),
        ("storage.bucket", "b"),
        ("storage.region", "r"),
        ("storage.endpoint", " "),
        ("storage.path", "ignored"),
        ("storage.secret", "s"),
    ]
    .into_iter()
    .map(|(name, value)| (name, value.to_owned()))
    .collect();
    assert_eq!(
        storage::config(&s3),
        ObjectStorageConfig::S3 {
            bucket: "b".into(),
            region: "r".into(),
            endpoint: None,
            access_key_id: String::new(),
            secret_access_key: "s".into(),
            force_path_style: false,
        }
    );
    assert_eq!(
        storage::config(&Form::new()),
        ObjectStorageConfig::Local {
            bucket: String::new(),
            path: String::new(),
        }
    );
    let oidc: Form = [("oauth.provider", "3"), ("oauth.issuer", " https://id ")]
        .into_iter()
        .map(|(name, value)| (name, value.to_owned()))
        .collect();
    let config = oauth::config(&oidc);
    assert_eq!(
        config.oidc,
        Some(OidcSettings {
            issuer: "https://id".into(),
            allow_private_network: false,
        })
    );
    assert_eq!(config.apple_key, None);
    // A provider index out of range edits the last provider.
    let out_of_range: Form = [("oauth.provider", "9".to_owned())].into_iter().collect();
    assert_eq!(oauth::provider(&out_of_range), OAuthProvider::Oidc);
    assert_eq!(oauth::provider(&Form::new()), OAuthProvider::Google);
}
