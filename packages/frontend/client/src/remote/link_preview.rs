use affine_store::{CanonicalOrigin, address::ParsedUrl};

use super::RemoteFuture;

/// Normalized link preview metadata returned by a server worker.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct LinkPreview {
    pub title: Option<String>,
    pub description: Option<String>,
    pub site_name: Option<String>,
    pub icon: Option<String>,
    pub image: Option<String>,
}

impl LinkPreview {
    /// Whether no preview metadata field is populated.
    pub fn is_empty(&self) -> bool {
        self.title.is_none()
            && self.description.is_none()
            && self.site_name.is_none()
            && self.icon.is_none()
            && self.image.is_none()
    }
}

/// Fetches preview metadata for an external web URL through a server worker.
pub trait LinkPreviewPort {
    fn fetch_link_preview<'a>(
        &'a mut self,
        origin: &'a CanonicalOrigin,
        url: &'a str,
    ) -> RemoteFuture<'a, LinkPreview>;
}

/// Validates, normalizes, and trims an external `http://` or `https://` URL without userinfo or
/// control characters.
pub fn sanitize_web_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed
            .chars()
            .any(|ch| ch.is_whitespace() || ch.is_control())
    {
        return None;
    }
    let parsed = ParsedUrl::parse(trimmed)?;
    if !matches!(parsed.scheme().as_str(), "http" | "https")
        || parsed.host().is_none()
        || parsed.has_credentials()
        || parsed.port() == Some(0)
    {
        return None;
    }
    Some(parsed.href())
}

#[cfg(test)]
mod tests {
    use super::{LinkPreview, sanitize_web_url};

    #[test]
    fn sanitize_web_url_normalizes_http_and_https_and_rejects_unsafe_inputs() {
        for (input, expected) in [
            (
                "https://example.com/path?a=1#h",
                Some("https://example.com/path?a=1#h"),
            ),
            (
                "  http://example.com:8080/a  ",
                Some("http://example.com:8080/a"),
            ),
            ("HTTPS://Example.COM/path", Some("https://example.com/path")),
            ("HTTPS://[::1]:3010/doc", Some("https://[::1]:3010/doc")),
            (
                "https://例子.测试/图",
                Some("https://xn--fsqu00a.xn--0zwm56d/%E5%9B%BE"),
            ),
            (
                "https://sub_domain.example.com/ok",
                Some("https://sub_domain.example.com/ok"),
            ),
            ("", None),
            ("   ", None),
            ("javascript:alert(1)", None),
            ("data:text/html,hi", None),
            ("file:///etc/passwd", None),
            ("/relative/path", None),
            ("https://user:pass@example.com", None),
            ("https://example.com/a b", None),
            ("https://example.com/a\nb", None),
            ("https://example.com:0/", None),
            ("https://999.1.1.1/bad", None),
            ("https://", None),
            ("http://", None),
        ] {
            assert_eq!(
                sanitize_web_url(input).as_deref(),
                expected,
                "input={input:?}"
            );
        }
    }

    #[test]
    fn link_preview_is_empty_tracks_any_populated_field() {
        assert!(LinkPreview::default().is_empty());
        assert!(
            !LinkPreview {
                title: Some("AFFiNE".into()),
                ..LinkPreview::default()
            }
            .is_empty()
        );
    }
}
