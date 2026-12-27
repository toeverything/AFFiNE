//! Link validation uses the URL standard and the BlockSuite rules in
//! `shared/src/utils/url.ts`. The toolbar also checks the host scheme allowlist.
//! Database link cells use the BlockSuite scheme list and store the serialized URL.

use std::borrow::Cow;

use crate::clipboard::sanitize::sanitize_url;

/// `ALLOWED_SCHEMES` of `url.ts` intersected with host `sanitize_url`.
const ALLOWED_SCHEMES: [&str; 4] = ["http", "https", "mailto", "tel"];

/// `ALLOWED_SCHEMES` of `url.ts`, which a database `link` cell shows as a link.
const CELL_SCHEMES: [&str; 6] = ["http", "https", "ftp", "sftp", "mailto", "tel"];

struct ParsedUrl {
    #[cfg(not(target_family = "wasm"))]
    url: url::Url,
    #[cfg(target_family = "wasm")]
    url: web_sys::Url,
}

impl ParsedUrl {
    fn parse(input: &str) -> Option<Self> {
        #[cfg(not(target_family = "wasm"))]
        let url = url::Url::parse(input).ok()?;
        #[cfg(target_family = "wasm")]
        let url = web_sys::Url::new(input).ok()?;
        Some(Self { url })
    }

    fn scheme(&self) -> Cow<'_, str> {
        #[cfg(not(target_family = "wasm"))]
        {
            Cow::Borrowed(self.url.scheme())
        }
        #[cfg(target_family = "wasm")]
        {
            let mut protocol = self.url.protocol();
            if let Some(scheme) = protocol.strip_suffix(':') {
                protocol.truncate(scheme.len());
            }
            Cow::Owned(protocol)
        }
    }

    fn domain(&self) -> Option<Cow<'_, str>> {
        #[cfg(not(target_family = "wasm"))]
        {
            self.url.domain().map(Cow::Borrowed)
        }
        #[cfg(target_family = "wasm")]
        {
            let host = self.url.hostname();
            if host.is_empty() || (host.starts_with('[') && host.ends_with(']')) {
                return None;
            }
            if is_special_scheme(&self.scheme()) && host.parse::<std::net::Ipv4Addr>().is_ok() {
                return None;
            }
            Some(Cow::Owned(host))
        }
    }

    fn href(&self) -> Cow<'_, str> {
        #[cfg(not(target_family = "wasm"))]
        {
            let href = self.url.as_str();
            // Match the Web serializer for an opaque path before a query or fragment.
            if self.url.cannot_be_a_base()
                && self.url.path().ends_with(' ')
                && let Some(delimiter) = href.find(['?', '#'])
                && let Some(path) = href[..delimiter].strip_suffix(' ')
            {
                return Cow::Owned(format!("{path}%20{}", &href[delimiter..]));
            }
            Cow::Borrowed(href)
        }
        #[cfg(target_family = "wasm")]
        {
            Cow::Owned(self.url.href())
        }
    }

    fn has_root_path(&self) -> bool {
        #[cfg(not(target_family = "wasm"))]
        {
            self.url.path() == "/"
        }
        #[cfg(target_family = "wasm")]
        {
            self.url.pathname() == "/"
        }
    }
}

fn is_special_scheme(scheme: &str) -> bool {
    matches!(scheme, "http" | "https" | "ftp" | "ws" | "wss" | "file")
}

/// Validate and normalize a typed link URL, returning `Some(normalized)` when the
/// link is valid and allowed by the host, or `None` when the confirm button should
/// stay disabled and submission should do nothing.
pub fn normalize_link_url(input: &str) -> Option<String> {
    let input = input.trim();
    let (parsed, padded) = resolve_url(input)?;
    let scheme = parsed.scheme();
    if !ALLOWED_SCHEMES.contains(&scheme.as_ref()) {
        return None;
    }
    let candidate = if padded {
        format!("https://{input}")
    } else {
        // Keep the input for URLs with `scheme://` or an opaque scheme.
        // Use the serialized URL when the parser adds the missing authority slashes.
        let has_authority_slashes = input
            .split_once(':')
            .is_some_and(|(_, rest)| rest.starts_with("//"));
        if has_authority_slashes || !is_special_scheme(&scheme) {
            input.to_string()
        } else {
            let normalized = parsed.href();
            // The serialized URL keeps the delimiters of empty queries and fragments.
            if parsed.has_root_path() && !normalized.contains(['?', '#']) && !input.ends_with('/') {
                normalized
                    .strip_suffix('/')
                    .unwrap_or(&normalized)
                    .to_string()
            } else {
                normalized.into_owned()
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
    let (parsed, _) =
        resolve_url(input).filter(|(url, _)| CELL_SCHEMES.contains(&url.scheme().as_ref()))?;
    let href = parsed.href();
    Some(match href.strip_suffix('/') {
        Some(stripped) if !input.ends_with('/') => stripped.to_string(),
        _ => href.into_owned(),
    })
}

/// `resolveURL` of `url.ts` with the `https://` retry of `isValidUrl`: the parsed URL and
/// whether it got `https://`, when its host passes the TLD rules. The caller checks the scheme.
fn resolve_url(input: &str) -> Option<(ParsedUrl, bool)> {
    if input.is_empty() || input.chars().any(|c| c.is_ascii_control()) {
        return None;
    }
    let (parsed, padded) = match ParsedUrl::parse(input) {
        Some(parsed) => (parsed, false),
        None => {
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
            (ParsedUrl::parse(&format!("https://{input}"))?, true)
        }
    };
    let domain = parsed.domain();
    if padded && !domain.as_deref().is_some_and(has_tld) {
        return None;
    }
    if !padded
        && let Some(domain) = domain.as_deref()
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
    fn database_links_serialize_spaces_and_toolbar_links_keep_the_input() {
        let cases = [
            (
                "mailto:a@example.com ?subject=x",
                Some("mailto:a@example.com%20?subject=x"),
            ),
            (
                "mailto:a@example.com  ?subject=x",
                Some("mailto:a@example.com %20?subject=x"),
            ),
            ("tel:123 #x", Some("tel:123%20#x")),
            (
                "mailto:a@example.com%20?subject=x",
                Some("mailto:a@example.com%20?subject=x"),
            ),
            (
                "mailto:a@example.com?subject=a b",
                Some("mailto:a@example.com?subject=a%20b"),
            ),
            (
                "https://example.com/a ?b",
                Some("https://example.com/a%20?b"),
            ),
        ];
        for (input, expected) in cases {
            assert_eq!(database_link_url(input).as_deref(), expected, "{input:?}");
            assert_eq!(
                normalize_link_url(input).as_deref(),
                Some(input),
                "{input:?}"
            );
        }
    }

    #[test]
    fn link_urls_validate_and_normalize_uniformly() {
        let cases = [
            ("affine.pro", Some("https://affine.pro")),
            (" affine.pro ", Some("https://affine.pro")),
            ("https://affine.pro", Some("https://affine.pro")),
            ("HTTP://Affine.Pro/a b", Some("HTTP://Affine.Pro/a b")),
            ("http://affine.pro/d", Some("http://affine.pro/d")),
            ("https:affine.pro", Some("https://affine.pro")),
            ("https:affine.pro/?", Some("https://affine.pro/?")),
            ("https:affine.pro/#", Some("https://affine.pro/#")),
            ("https://example.com/?", Some("https://example.com/?")),
            ("https://example.com/#", Some("https://example.com/#")),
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
            ("sftp://127.0.0.1/a", None),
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
            ("https:affine.pro/?", Some("https://affine.pro/?")),
            ("https:affine.pro/#", Some("https://affine.pro/#")),
            ("https://example.com/?", Some("https://example.com/?")),
            ("https://example.com/#", Some("https://example.com/#")),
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
                "https://bücher.example.de/path",
                Some("https://xn--bcher-kva.example.de/path"),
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
            ("sftp://127.0.0.1/a", None),
            ("sftp://[::1]/a", Some("sftp://[::1]/a")),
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
