//! Zero-allocation static 23-locale tables and formatters for the desktop sign-in modal.

use super::{Locale, LocaleCache, compact_strings, sign_in_a, sign_in_b};

compact_strings! {
    /// Static translation table for all desktop sign-in and self-hosted server dialog surfaces.
    pub struct SignInStrings {
        pub sign_in_title: str,
        pub email_label: str,
        pub email_placeholder: str,
        pub email_continue: str,
        pub email_error: str,
        pub password_label: str,
        pub forgot_password: str,
        pub magic_link_sign_in: str,
        pub code_label: str,
        pub code_hint: str,
        pub code_continue: str,
        pub code_invalid: str,
        pub code_resend: str,
        pub code_resend_hint: str,
        pub code_password_link: str,
        pub add_server_title: str,
        pub add_server: str,
        pub server_url_label: str,
        pub server_connect: str,
        pub server_error: str,
        pub back: str,
        pub skip_hint: str,
        pub continue_local: str,
        pub legal_message: str,
        pub sign_in_failed: str,
        pub signed_in: str,
        pub close: str,
        pub magic_link_hint: str,
        pub oauth_waiting_hint: str,
        pub captcha_required_hint: str,
        pub cloud_unavailable_hint: str,
    }
}

/// Split segments of `com.affine.auth.sign.message` around `<1>...</1>` and `<3>...</3>`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LegalMessage<'a> {
    pub prefix: &'a str,
    pub terms: &'a str,
    pub middle: &'a str,
    pub privacy: &'a str,
    pub suffix: &'a str,
}

/// Return the static sign-in modal copy table for `language_code` with zero heap allocations.
pub fn sign_in(language_code: &str) -> &'static SignInStrings {
    sign_in_for(Locale::parse(language_code))
}

/// Return the static sign-in modal copy table for a resolved [`Locale`].
pub fn sign_in_for(locale: Locale) -> &'static SignInStrings {
    static TABLES: LocaleCache<SignInStrings> = LocaleCache::new();
    TABLES.get(locale, &sign_in_a::EN, sign_in_pool, SignInStrings::decode)
}

fn sign_in_pool(locale: Locale) -> Option<&'static str> {
    Some(match locale {
        Locale::En => return None,
        Locale::ZhHans => sign_in_a::ZH_HANS,
        Locale::ZhHant => sign_in_a::ZH_HANT,
        Locale::Ja => sign_in_a::JA,
        Locale::Ko => sign_in_a::KO,
        Locale::De => sign_in_a::DE,
        Locale::Fr => sign_in_a::FR,
        Locale::Es => sign_in_a::ES,
        Locale::PtBr => sign_in_a::PT_BR,
        Locale::Ru => sign_in_a::RU,
        Locale::Pl => sign_in_a::PL,
        Locale::Uk => sign_in_a::UK,
        Locale::It => sign_in_b::IT,
        Locale::Ca => sign_in_b::CA,
        Locale::Da => sign_in_b::DA,
        Locale::NbNo => sign_in_b::NB_NO,
        Locale::SvSe => sign_in_b::SV_SE,
        Locale::Ar => sign_in_b::AR,
        Locale::Fa => sign_in_b::FA,
        Locale::Tr => sign_in_b::TR,
        Locale::Hi => sign_in_b::HI,
        Locale::Kk => sign_in_b::KK,
        Locale::Ur => sign_in_b::UR,
    })
}

/// Parse `com.affine.auth.sign.message` into prose and `<1>` / `<3>` link spans without allocation.
pub fn parse_legal_message(template: &str) -> LegalMessage<'_> {
    let Some((prefix, rest)) = template.split_once("<1>") else {
        return LegalMessage {
            prefix: template,
            terms: "Terms of Conditions",
            middle: "",
            privacy: "Privacy Policy",
            suffix: "",
        };
    };
    let Some((terms, rest)) = rest.split_once("</1>") else {
        return LegalMessage {
            prefix: template,
            terms: "Terms of Conditions",
            middle: "",
            privacy: "Privacy Policy",
            suffix: "",
        };
    };
    let Some((middle, rest)) = rest.split_once("<3>") else {
        return LegalMessage {
            prefix: template,
            terms: "Terms of Conditions",
            middle: "",
            privacy: "Privacy Policy",
            suffix: "",
        };
    };
    let Some((privacy, suffix)) = rest.split_once("</3>") else {
        return LegalMessage {
            prefix: template,
            terms: "Terms of Conditions",
            middle: "",
            privacy: "Privacy Policy",
            suffix: "",
        };
    };
    LegalMessage {
        prefix,
        terms,
        middle,
        privacy,
        suffix,
    }
}

/// Extract the `<1>...</1>` link text from `com.affine.auth.sign.auth.code.message.password`.
pub fn extract_password_link_label(template: &str) -> &str {
    template
        .split_once("<1>")
        .and_then(|(_, rest)| rest.split_once("</1>"))
        .map_or(template, |(label, _)| label)
}

/// Format `com.affine.auth.sign.auth.code.hint` with `email`, stripping `<a>` wrappers.
pub fn format_code_hint(template: &str, email: &str) -> String {
    if template.contains("<a>{{email}}</a>") {
        template.replace("<a>{{email}}</a>", email)
    } else {
        template.replace("{{email}}", email)
    }
}

/// Format `magic_link_hint` with the target `email`.
pub fn format_magic_link_hint(template: &str, email: &str) -> String {
    template.replace("{{email}}", email)
}

/// Format `com.affine.auth.sign.auth.code.resend.hint` with the remaining cooldown `seconds`.
pub fn format_resend_in(template: &str, seconds: i64) -> String {
    template.replace("{{second}}", &seconds.max(0).to_string())
}

/// Map known client validation and internal protocol error messages to the active locale's copy.
pub fn localize_sign_in_error(error: &str, strings: &'static SignInStrings) -> String {
    match error {
        "Enter a valid email address." => strings.email_error.to_owned(),
        "Enter a 6-digit code." => strings.code_invalid.to_owned(),
        _ if is_internal_sign_in_error(error) => strings.sign_in_failed.to_owned(),
        _ => error.to_owned(),
    }
}

fn is_internal_sign_in_error(error: &str) -> bool {
    error.contains("invalid remote protocol response:")
        || error.starts_with("the system random source failed:")
        || error == "the sign-in step does not accept this action"
}

/// Map remote self-hosted server probe failures to `strings.server_error` while keeping local validation errors.
pub fn localize_server_error(error: &str, strings: &'static SignInStrings) -> String {
    if is_local_server_validation_error(error) {
        error.to_owned()
    } else {
        strings.server_error.to_owned()
    }
}

fn is_local_server_validation_error(error: &str) -> bool {
    error.starts_with("invalid server URL ")
        || error.contains("must not contain a user name or password")
        || error.contains("must use HTTPS on this platform")
        || error.starts_with("server with ")
        || error.starts_with("the server version is not supported")
        || error == "adding cross-origin self-hosted servers is forbidden on Web hosts"
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::assert_pools;

    #[test]
    fn compact_pools_round_trip_in_every_locale() {
        assert_pools(
            SignInStrings::named_texts,
            sign_in_pool,
            SignInStrings::decode,
            sign_in_for,
            &[],
        );
    }

    const ALL_LOCALES: [&str; 23] = [
        "en", "zh-Hans", "zh-Hant", "ja", "ko", "de", "fr", "es", "pt-BR", "ru", "pl", "uk", "it",
        "ca", "da", "nb-NO", "sv-SE", "ar", "fa", "tr", "hi", "kk", "ur",
    ];

    #[test]
    fn all_23_locales_parse_templates_without_anomalies() {
        for code in ALL_LOCALES {
            let s = sign_in(code);
            for field in [
                s.sign_in_title,
                s.email_label,
                s.email_placeholder,
                s.email_continue,
                s.email_error,
                s.password_label,
                s.forgot_password,
                s.magic_link_sign_in,
                s.code_label,
                s.code_hint,
                s.code_continue,
                s.code_invalid,
                s.code_resend,
                s.code_resend_hint,
                s.code_password_link,
                s.add_server_title,
                s.add_server,
                s.server_url_label,
                s.server_connect,
                s.server_error,
                s.back,
                s.skip_hint,
                s.continue_local,
                s.legal_message,
                s.sign_in_failed,
                s.signed_in,
                s.close,
                s.magic_link_hint,
                s.oauth_waiting_hint,
                s.captcha_required_hint,
                s.cloud_unavailable_hint,
            ] {
                assert!(!field.is_empty(), "empty sign_in field for {code}");
            }

            let legal = parse_legal_message(s.legal_message);
            assert!(!legal.prefix.is_empty(), "legal prefix empty for {code}");
            assert!(!legal.terms.is_empty(), "legal terms empty for {code}");
            assert!(!legal.privacy.is_empty(), "legal privacy empty for {code}");
            assert!(!legal.terms.contains("<1>"), "unparsed <1> in {code}");
            assert!(!legal.privacy.contains("<3>"), "unparsed <3> in {code}");

            let pw_link = extract_password_link_label(s.code_password_link);
            assert!(!pw_link.is_empty(), "password link empty for {code}");
            assert_ne!(
                pw_link, s.code_password_link,
                "password link tag not matched for {code}"
            );

            let hint = format_code_hint(s.code_hint, "lin@example.com");
            assert!(
                hint.contains("lin@example.com"),
                "hint missing email for {code}"
            );
            assert!(
                !hint.contains("<a>") && !hint.contains("{{email}}"),
                "unreplaced hint tag for {code}"
            );

            let resend = format_resend_in(s.code_resend_hint, 42);
            assert!(resend.contains("42"), "resend missing seconds for {code}");
            assert!(
                !resend.contains("{{second}}"),
                "unreplaced resend tag for {code}"
            );

            let magic = format_magic_link_hint(s.magic_link_hint, "lin@example.com");
            assert!(
                magic.contains("lin@example.com"),
                "magic link hint missing email for {code}"
            );
            assert!(
                !magic.contains("{{email}}"),
                "unreplaced magic link email tag for {code}"
            );

            if code != "en" {
                let en = sign_in("en");
                assert_ne!(
                    s.magic_link_hint, en.magic_link_hint,
                    "{code}.magic_link_hint"
                );
                assert_ne!(
                    s.oauth_waiting_hint, en.oauth_waiting_hint,
                    "{code}.oauth_waiting_hint"
                );
                assert_ne!(
                    s.captcha_required_hint, en.captcha_required_hint,
                    "{code}.captcha_required_hint"
                );
                assert_ne!(
                    s.cloud_unavailable_hint, en.cloud_unavailable_hint,
                    "{code}.cloud_unavailable_hint"
                );
            }
        }
    }

    #[test]
    fn localize_sign_in_error_hides_internal_protocol_prefixes() {
        use affine_client::{auth::AuthError, remote::RemoteError};

        assert_eq!(sign_in("zh-Hans").skip_hint, "想要将数据保留在本地吗？");
        for code in ["en", "zh-Hans", "fr"] {
            let s = sign_in(code);
            assert_eq!(
                localize_sign_in_error("Enter a valid email address.", s),
                s.email_error
            );
            assert_eq!(
                localize_sign_in_error("Enter a 6-digit code.", s),
                s.code_invalid
            );
            let protocol_err = RemoteError::Protocol("missing nonce".into()).to_string();
            let wrapped_protocol_err = format!(
                "preflight failed: {}",
                RemoteError::Protocol("HTTP 502".into())
            );
            let auth_protocol_err =
                AuthError::Remote(RemoteError::Protocol("bad body".into())).to_string();
            let auth_random_err = AuthError::Random("entropy unavailable".into()).to_string();
            let auth_step_err = AuthError::InvalidStep.to_string();
            for internal in [
                protocol_err.as_str(),
                wrapped_protocol_err.as_str(),
                auth_protocol_err.as_str(),
                auth_random_err.as_str(),
                auth_step_err.as_str(),
            ] {
                let localized = localize_sign_in_error(internal, s);
                assert_eq!(localized, s.sign_in_failed, "{code}: {internal}");
                assert!(
                    !localized.contains("invalid remote protocol response:"),
                    "leaked raw protocol prefix for {code}: {localized}"
                );
            }
            let cooldown_err = AuthError::CooldownActive {
                retry_at_ms: 42_000,
            }
            .to_string();
            assert_eq!(localize_sign_in_error(&cooldown_err, s), cooldown_err);
            let restore_notice = "Cannot restore sync for alice on https://app.affine.pro. Cannot read saved sync data.";
            assert_eq!(localize_sign_in_error(restore_notice, s), restore_notice);
        }
    }
}
