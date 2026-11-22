//! Link URL validation and normalization: combines the URL standard (`url::Url`),
//! BlockSuite `isValidUrl` (`shared/src/utils/url.ts`) scheme-padding and TLD rules,
//! and the host's `sanitize_url` scheme allowlist so confirm buttons and actual link
//! writes share one source of truth. A database `link` cell reads the same rules with the
//! scheme set of `url.ts` and stores the serialized URL, as BlockSuite `normalizeUrl` does.

use url::{Host, Url};

use crate::clipboard::sanitize::sanitize_url;

/// `ALLOWED_SCHEMES` of `url.ts` intersected with host `sanitize_url`.
const ALLOWED_SCHEMES: [&str; 4] = ["http", "https", "mailto", "tel"];

/// `ALLOWED_SCHEMES` of `url.ts`, which a database `link` cell shows as a link.
const CELL_SCHEMES: [&str; 6] = ["http", "https", "ftp", "sftp", "mailto", "tel"];

/// Validate and normalize a typed link URL, returning `Some(normalized)` when the
/// link is valid and allowed by the host, or `None` when the confirm button should
/// stay disabled and submission should do nothing.
pub fn normalize_link_url(input: &str) -> Option<String> {
    let input = input.trim();
    let (parsed, padded) = resolve_url(input)?;
    if !ALLOWED_SCHEMES.contains(&parsed.scheme()) {
        return None;
    }
    let candidate = if padded {
        format!("https://{input}")
    } else {
        // Keep the input verbatim when it already has `scheme://` after its first colon
        // or uses a non-hierarchical scheme (`tel:`, `mailto:`), so `"https://affine.pro"`
        // does not gain a trailing slash; when `Url::parse` repairs a missing `//`
        // (such as `"https:affine.pro"` -> `"https://affine.pro/"`), use `parsed.as_str()`
        // and drop the empty-path `/` that `Url::parse` adds when the input had none.
        let has_authority_slashes = input
            .split_once(':')
            .is_some_and(|(_, rest)| rest.starts_with("//"));
        if has_authority_slashes
            || !matches!(
                parsed.scheme(),
                "http" | "https" | "ftp" | "ws" | "wss" | "file"
            )
        {
            input.to_string()
        } else {
            let normalized = parsed.as_str();
            if parsed.path() == "/"
                && parsed.query().is_none()
                && parsed.fragment().is_none()
                && !input.ends_with('/')
            {
                normalized
                    .strip_suffix('/')
                    .unwrap_or(normalized)
                    .to_string()
            } else {
                normalized.to_string()
            }
        }
    };
    sanitize_url(&candidate)
}

/// The stored form of a database `link` cell draft that is a valid URL (`LinkCell._setValue`:
/// `isValidUrl`, then `normalizeUrl`): the serialized URL, without the `/` that the serializer
/// adds when the input does not end in one. `None` for any other text, which the cell stores
/// as typed.
pub fn database_link_url(input: &str) -> Option<String> {
    let input = input.trim();
    let (parsed, _) = resolve_url(input).filter(|(url, _)| CELL_SCHEMES.contains(&url.scheme()))?;
    let href = parsed.as_str();
    Some(match href.strip_suffix('/') {
        Some(stripped) if !input.ends_with('/') => stripped.to_string(),
        _ => href.to_string(),
    })
}

/// `resolveURL` of `url.ts` with the `https://` retry of `isValidUrl`: the parsed URL and
/// whether it got `https://`, when its host passes the TLD rules. The caller checks the scheme.
fn resolve_url(input: &str) -> Option<(Url, bool)> {
    if input.is_empty() || input.chars().any(|c| c.is_ascii_control()) {
        return None;
    }
    let (parsed, padded) = match Url::parse(input) {
        Ok(parsed) => (parsed, false),
        Err(_) => {
            // A failed parse that starts with a URL scheme (an ASCII letter, then letters,
            // digits, `+`, `-` or `.`) is a broken URL, such as one with a bad port or host.
            // Text before the colon that cannot be a scheme, such as `365.example.com` or
            // `例子.example.com`, is a host with a port, and gets `https://` like other hosts.
            let authority = input.split(['/', '?', '#']).next().unwrap_or_default();
            if let Some((scheme, _)) = authority.split_once(':')
                && scheme.starts_with(|c: char| c.is_ascii_alphabetic())
                && scheme
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
            {
                return None;
            }
            let dot = input.find('.')?;
            if dot == 0 || dot + 1 >= input.len() {
                return None;
            }
            (Url::parse(&format!("https://{input}")).ok()?, true)
        }
    };
    if padded && !matches!(parsed.host(), Some(Host::Domain(domain)) if has_tld(domain)) {
        return None;
    }
    if !padded
        && let Some(Host::Domain(domain)) = parsed.host()
        && domain.contains('.')
        && !has_tld(domain)
    {
        return None;
    }
    Some((parsed, padded))
}

/// `TLD_REGEXP`: the host ends in a dot and two letters or more.
fn has_tld(host: &str) -> bool {
    host.rsplit_once('.').is_some_and(|(_, tld)| {
        tld.len() >= 2 && tld.bytes().all(|byte| byte.is_ascii_alphabetic())
    })
}

#[cfg(test)]
mod tests {
    use super::{database_link_url, normalize_link_url};

    #[test]
    fn link_urls_validate_and_normalize_uniformly() {
        let cases = [
            ("affine.pro", Some("https://affine.pro")),
            (" affine.pro ", Some("https://affine.pro")),
            ("https://affine.pro", Some("https://affine.pro")),
            ("HTTP://Affine.Pro/a b", Some("HTTP://Affine.Pro/a b")),
            ("http://affine.pro/d", Some("http://affine.pro/d")),
            ("https:affine.pro", Some("https://affine.pro")),
            (
                "https:affine.pro/?next=https://example.org",
                Some("https://affine.pro/?next=https://example.org"),
            ),
            (
                "affine.pro/?next=https://x.com",
                Some("https://affine.pro/?next=https://x.com"),
            ),
            ("https://localhost", Some("https://localhost")),
            ("https://intranet:3000/a", Some("https://intranet:3000/a")),
            ("http://127.0.0.1", Some("http://127.0.0.1")),
            ("https://[::1]", Some("https://[::1]")),
            ("http://[::1]:8080/a", Some("http://[::1]:8080/a")),
            // A host that cannot start a scheme keeps its port and gets `https://`:
            (
                "365.example.com:8443/a",
                Some("https://365.example.com:8443/a"),
            ),
            (
                "例子.example.com:8443/a",
                Some("https://例子.example.com:8443/a"),
            ),
            ("365.example.com:8443", Some("https://365.example.com:8443")),
            ("365.example.com:99999/a", None),
            ("127.0.0.1:8080", None),
            // A host that can start a scheme parses as that scheme:
            ("affine.pro:8443/a", None),
            ("mailto:a@b.c", Some("mailto:a@b.c")),
            ("tel:123456", Some("tel:123456")),
            // Disallowed by host `sanitize_url` scheme allowlist:
            ("ftp://files.example.com", None),
            ("sftp://files.example.com/a", None),
            ("javascript:alert(1)", None),
            ("data:text/html,hi", None),
            ("file:///etc/passwd", None),
            // Invalid URLs / hosts / TLDs:
            ("", None),
            ("   ", None),
            ("a", None),
            ("hello world", None),
            ("affine.p", None),
            (".pro", None),
            ("affine.", None),
            ("127.0.0.1", None),
            ("https://", None),
            ("https://a.b", None),
            ("http://a.b", None),
            ("https://[bad]", None),
            ("https://[::1]foo", None),
            ("HTTP://affine.pro:99999", None),
            ("HTTP://a b.com", None),
            ("hello/a.b", None),
            ("https://ex\nample.com", None),
            ("https:ex\nample.com", None),
        ];
        for (input, expected) in cases {
            assert_eq!(normalize_link_url(input).as_deref(), expected, "{input:?}");
        }
    }

    #[test]
    fn database_link_cells_store_valid_urls_serialized_and_other_text_as_typed() {
        // `None` is text that a `link` cell stores as typed and shows as plain text.
        let cases = [
            ("https://example.com", Some("https://example.com")),
            ("https://example.com/", Some("https://example.com/")),
            (
                "  HTTPS://Example.COM/Path  ",
                Some("https://example.com/Path"),
            ),
            ("example.com", Some("https://example.com")),
            ("affine.pro/docs", Some("https://affine.pro/docs")),
            (
                "www.example.co.uk/a b",
                Some("https://www.example.co.uk/a%20b"),
            ),
            ("http:example.com", Some("http://example.com")),
            ("https://example.com:443/x", Some("https://example.com/x")),
            ("http://example.com:8080", Some("http://example.com:8080")),
            (
                "https://example.com/a/./b/../c",
                Some("https://example.com/a/c"),
            ),
            (
                "https://example.com/?q=a b#f g",
                Some("https://example.com/?q=a%20b#f%20g"),
            ),
            (
                "https://example.com/中",
                Some("https://example.com/%E4%B8%AD"),
            ),
            (
                "https://例子.example.com",
                Some("https://xn--fsqu00a.example.com"),
            ),
            (
                "https://lin x@example.com",
                Some("https://lin%20x@example.com"),
            ),
            ("http://localhost:3000", Some("http://localhost:3000")),
            ("http://192.168.0.1", Some("http://192.168.0.1")),
            ("http://0x7f.1", Some("http://127.0.0.1")),
            ("ftp://files.example.org", Some("ftp://files.example.org")),
            (
                "sftp://Host.Example.org/x",
                Some("sftp://Host.Example.org/x"),
            ),
            ("mailto:lin@example.com", Some("mailto:lin@example.com")),
            ("tel:+15550100", Some("tel:+15550100")),
            ("5a", None),
            ("TBD", None),
            ("N/A", None),
            ("", None),
            ("a.b", None),
            ("1.5", None),
            ("v1.2", None),
            ("192.168.0.1", None),
            ("localhost", None),
            ("localhost:3000", None),
            ("bad url with space", None),
            ("javascript:alert(1)", None),
            ("data:text/plain,x", None),
            ("http://", None),
            ("https://example.c", None),
            ("https://exa mple.com", None),
            ("http://example.com:99999", None),
            (".example.com", None),
            ("example.", None),
        ];
        for (input, expected) in cases {
            assert_eq!(database_link_url(input).as_deref(), expected, "{input:?}");
        }
    }
}
