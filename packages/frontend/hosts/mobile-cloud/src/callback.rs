//! Sign-in callbacks that reach the app as `affine://authentication` URLs.
//!
//! The `0.27.5` server redirects OAuth and magic-link sign-ins to
//! `affine://authentication?method=<oauth|magic-link>&payload=<JSON>&server=<origin>`. The
//! host passes the URL unchanged and never logs it. This module accepts only that shape and
//! drops everything else, so a crafted link cannot reach the sign-in flow.

use affine_store::CanonicalOrigin;
use serde_json::Value;

const MAX_URL_LEN: usize = 8 * 1024;
const MAX_FIELD_LEN: usize = 4 * 1024;

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum AuthCallback {
    OAuth {
        code: String,
        state: String,
        provider: Option<String>,
    },
    MagicLink {
        email: String,
        token: String,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ParsedCallback {
    pub callback: AuthCallback,
    /// The server that the callback names. `None` means the server of the started sign-in.
    pub server: Option<CanonicalOrigin>,
}

/// Whether `url` is an `affine://authentication` link. Other `affine://` links go to their own
/// handlers.
pub fn is_auth_callback(url: &str) -> bool {
    const PREFIX: &str = "affine://authentication";
    url.get(..PREFIX.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(PREFIX))
}

fn percent_decode(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'%' => {
                let hex = text.get(index + 1..index + 3)?;
                out.push(u8::from_str_radix(hex, 16).ok()?);
                index += 3;
            }
            b'+' => {
                out.push(b' ');
                index += 1;
            }
            byte => {
                out.push(byte);
                index += 1;
            }
        }
    }
    String::from_utf8(out).ok()
}

fn field(payload: &Value, name: &str) -> Option<String> {
    let value = payload.get(name)?.as_str()?;
    (!value.is_empty() && value.len() <= MAX_FIELD_LEN && !value.chars().any(char::is_control))
        .then(|| value.to_owned())
}

/// Parse a sign-in callback. Returns `None` for any other URL or for a malformed callback.
pub fn parse_auth_callback(url: &str) -> Option<ParsedCallback> {
    if url.len() > MAX_URL_LEN || url.chars().any(|c| c.is_control() || c == ' ') {
        return None;
    }
    let (scheme, rest) = url.split_once("://")?;
    if !scheme.eq_ignore_ascii_case("affine") {
        return None;
    }
    let rest = rest.split_once('#').map_or(rest, |(head, _)| head);
    let (authority, query) = rest.split_once('?')?;
    let host = authority.strip_suffix('/').unwrap_or(authority);
    if !host.eq_ignore_ascii_case("authentication") {
        return None;
    }
    let (mut method, mut payload, mut server) = (None, None, None);
    for pair in query.split('&').filter(|pair| !pair.is_empty()) {
        let (key, value) = pair.split_once('=')?;
        let slot = match key {
            "method" => &mut method,
            "payload" => &mut payload,
            "server" => &mut server,
            _ => continue,
        };
        if slot.replace(percent_decode(value)?).is_some() {
            return None;
        }
    }
    let payload: Value = serde_json::from_str(&payload?).ok()?;
    let callback = match method?.as_str() {
        "oauth" => AuthCallback::OAuth {
            code: field(&payload, "code")?,
            state: field(&payload, "state")?,
            provider: field(&payload, "provider"),
        },
        "magic-link" => AuthCallback::MagicLink {
            email: field(&payload, "email")?,
            token: field(&payload, "token")?,
        },
        _ => return None,
    };
    let server = match server {
        Some(server) => Some(CanonicalOrigin::parse(&server).ok()?),
        None => None,
    };
    Some(ParsedCallback { callback, server })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_well_formed_authentication_callbacks_pass() {
        let oauth = AuthCallback::OAuth {
            code: "c 1".into(),
            state: "s".into(),
            provider: Some("Google".into()),
        };
        let link = AuthCallback::MagicLink {
            email: "lin@example.com".into(),
            token: "t".into(),
        };
        let cases: &[(&str, Option<(AuthCallback, Option<&str>)>)] = &[
            (
                "affine://authentication?method=oauth&payload=%7B%22code%22%3A%22c+1%22%2C%22state%22%3A%22s%22%2C%22provider%22%3A%22Google%22%7D",
                Some((oauth.clone(), None)),
            ),
            (
                "AFFINE://Authentication/?method=magic-link&payload=%7B%22email%22%3A%22lin%40example.com%22%2C%22token%22%3A%22t%22%7D&server=https%3A%2F%2FNotes.Example.com%3A443%2Fpath#frag",
                Some((link, Some("https://notes.example.com"))),
            ),
            ("affine://share-inbox?method=oauth&payload=%7B%7D", None),
            ("https://authentication?method=oauth&payload=%7B%7D", None),
            (
                "affine://authentication?method=oauth&method=oauth&payload=%7B%22code%22%3A%22c%22%2C%22state%22%3A%22s%22%7D",
                None,
            ),
            (
                "affine://authentication?method=oauth&payload=%7B%22code%22%3A%22%22%2C%22state%22%3A%22s%22%7D",
                None,
            ),
            (
                "affine://authentication?method=password&payload=%7B%22code%22%3A%22c%22%2C%22state%22%3A%22s%22%7D",
                None,
            ),
            (
                "affine://authentication?method=oauth&payload=%7B%22code%22%3A%22c%22%2C%22state%22%3A%22s%22%7D&server=ftp%3A%2F%2Fx",
                None,
            ),
            ("affine://authentication?method=oauth&payload=%ZZ", None),
            (
                "affine://authentication?method=oauth&payload=%7B%22code%22%3A%22c%5Cn%22%2C%22state%22%3A%22s%22%7D",
                None,
            ),
        ];
        for (url, expected) in cases {
            let parsed = parse_auth_callback(url)
                .map(|p| (p.callback, p.server.map(|s| s.as_str().to_owned())));
            let expected = expected
                .clone()
                .map(|(callback, server)| (callback, server.map(str::to_owned)));
            assert_eq!(parsed, expected, "{url}");
        }
        assert!(is_auth_callback("affine://Authentication?x"));
        assert!(!is_auth_callback("affine://share-inbox"));
        assert!(
            parse_auth_callback(&format!(
                "affine://authentication?method=oauth&payload={}",
                "a".repeat(MAX_URL_LEN)
            ))
            .is_none()
        );
    }
}
