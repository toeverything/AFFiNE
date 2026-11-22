//! Canonical `0.27.5`-compatible URL classification for `Card` and `Embed` view conversions
//! (`EmbedOptionProvider` + `GenericEmbedConfig` in BlockSuite `0.27.5`).
//!
//! Hostname and path segments are parsed structurally (never via raw URL substring matching),
//! and `ExternalEmbedKind::Web` (`affine:embed-web`) is never emitted.

use blocksuite_playground_doc::read::ExternalEmbedKind;

use crate::clipboard::sanitize::sanitize_url;

/// AFFiNE Cloud/Canary domains excluded from generic iframe embedding (`generic.ts:17-23`).
const AFFINE_EXCLUDED_DOMAINS: &[&str] = &[
    "app.affine.pro",
    "insider.affine.pro",
    "affine.fail",
    "toeverything.app",
    "apple.getaffineapp.com",
];

struct ParsedHttpUrl<'a> {
    scheme: &'a str,
    host: String,
    path: &'a str,
    query: &'a str,
}

fn parse_http_url(raw: &str) -> Option<ParsedHttpUrl<'_>> {
    let trimmed = raw.trim();
    if trimmed.len() > 1000 {
        return None;
    }
    let (scheme, rest) = if let Some(r) = trimmed
        .get(..8)
        .filter(|p| p.eq_ignore_ascii_case("https://"))
        .and_then(|_| trimmed.get(8..))
    {
        ("https", r)
    } else if let Some(r) = trimmed
        .get(..7)
        .filter(|p| p.eq_ignore_ascii_case("http://"))
        .and_then(|_| trimmed.get(7..))
    {
        ("http", r)
    } else {
        return None;
    };
    let without_frag = rest.split('#').next().unwrap_or(rest);
    let (authority_and_path, query) = match without_frag.split_once('?') {
        Some((ap, q)) => (ap, q),
        None => (without_frag, ""),
    };
    let (authority, path) = match authority_and_path.find('/') {
        Some(idx) => (&authority_and_path[..idx], &authority_and_path[idx..]),
        None => (authority_and_path, "/"),
    };
    // Reject userinfo (`user@host`) and empty authorities.
    if authority.is_empty() || authority.contains('@') {
        return None;
    }
    let host_part = if authority.starts_with('[') {
        let end = authority.find(']')?;
        &authority[..=end]
    } else {
        authority.split(':').next().unwrap_or(authority)
    };
    let host = host_part.trim().to_ascii_lowercase();
    if host.is_empty() || !host.contains('.') && host != "localhost" {
        return None;
    }
    Some(ParsedHttpUrl {
        scheme,
        host,
        path,
        query,
    })
}

fn is_youtube_embed(p: &ParsedHttpUrl<'_>) -> bool {
    let is_id = |s: &str| {
        !s.is_empty()
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    };
    if p.host == "youtu.be" {
        let seg = p
            .path
            .trim_start_matches('/')
            .split('/')
            .next()
            .unwrap_or("");
        return is_id(seg);
    }
    if matches!(
        p.host.as_str(),
        "youtube.com" | "www.youtube.com" | "m.youtube.com"
    ) {
        for pair in p.query.split('&') {
            if let Some(val) = pair.strip_prefix("v=")
                && is_id(val)
            {
                return true;
            }
        }
        let mut segs = p.path.trim_start_matches('/').split('/');
        if let (Some(prefix), Some(id)) = (segs.next(), segs.next())
            && matches!(prefix, "embed" | "v" | "shorts" | "live")
            && is_id(id)
        {
            return true;
        }
    }
    false
}

fn is_figma_embed(p: &ParsedHttpUrl<'_>) -> bool {
    if p.scheme != "https" {
        return false;
    }
    if p.host != "figma.com" && !p.host.ends_with(".figma.com") {
        return false;
    }
    let mut segs = p.path.trim_start_matches('/').split('/');
    let Some(kind) = segs.next() else {
        return false;
    };
    let Some(file_key) = segs.next() else {
        return false;
    };
    !kind.is_empty()
        && kind
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        && (22..=128).contains(&file_key.len())
        && file_key.chars().all(|c| c.is_ascii_alphanumeric())
}

fn is_loom_embed(p: &ParsedHttpUrl<'_>) -> bool {
    if p.host != "loom.com" && p.host != "www.loom.com" {
        return false;
    }
    let mut segs = p.path.trim_start_matches('/').split('/');
    matches!(segs.next(), Some("share"))
        && segs
            .next()
            .is_some_and(|id| !id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric()))
}

fn is_github_card(p: &ParsedHttpUrl<'_>) -> bool {
    if p.host != "github.com" && p.host != "www.github.com" {
        return false;
    }
    let segs: Vec<&str> = p
        .path
        .trim_matches('/')
        .split('/')
        .filter(|s| !s.is_empty())
        .collect();
    segs.len() == 4
        && matches!(segs[2], "issue" | "issues" | "pull" | "pulls")
        && segs[3].chars().all(|c| c.is_ascii_digit())
}

fn is_generic_https_iframe(p: &ParsedHttpUrl<'_>) -> bool {
    if p.scheme != "https" || p.host == "localhost" {
        return false;
    }
    !AFFINE_EXCLUDED_DOMAINS
        .iter()
        .any(|d| p.host == *d || p.host.ends_with(&format!(".{d}")))
}

/// Resolve specialized `Card view` embed kind (`EmbedOptionConfig.viewType === 'card'`).
/// Returns `Some(Github)` for GitHub issue/PR URLs; `None` means standard `affine:bookmark`.
pub fn card_embed_kind_for_url(url: &str) -> Option<ExternalEmbedKind> {
    let clean = sanitize_url(url).filter(|u| !u.starts_with('#'))?;
    let parsed = parse_http_url(&clean)?;
    if is_github_card(&parsed) {
        Some(ExternalEmbedKind::Github)
    } else {
        None
    }
}

/// Resolve `Embed view` flavour (`EmbedOptionProvider` `viewType === 'embed'` + `GenericEmbedConfig`
/// `affine:embed-iframe`). Returns `None` when the URL cannot be embedded in JS `0.27.5`.
pub fn embed_view_kind_for_url(url: &str) -> Option<ExternalEmbedKind> {
    let clean = sanitize_url(url).filter(|u| !u.starts_with('#'))?;
    let parsed = parse_http_url(&clean)?;
    if is_youtube_embed(&parsed) {
        Some(ExternalEmbedKind::Youtube)
    } else if is_figma_embed(&parsed) {
        Some(ExternalEmbedKind::Figma)
    } else if is_loom_embed(&parsed) {
        Some(ExternalEmbedKind::Loom)
    } else if is_generic_https_iframe(&parsed) {
        Some(ExternalEmbedKind::Iframe)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_parsing_prevents_query_substring_spoofing_and_web_flavour() {
        assert_eq!(
            embed_view_kind_for_url("https://www.youtube.com/watch?v=dQw4w9WgXcQ"),
            Some(ExternalEmbedKind::Youtube)
        );
        assert_eq!(
            embed_view_kind_for_url("https://evil.example/?u=https://youtube.com/watch?v=abc"),
            Some(ExternalEmbedKind::Iframe)
        );
        assert_eq!(
            card_embed_kind_for_url("https://evil.example/?u=github.com/org/repo/pull/1"),
            None
        );
        assert_eq!(
            card_embed_kind_for_url("https://github.com/toeverything/AFFiNE/pull/42"),
            Some(ExternalEmbedKind::Github)
        );
        assert_eq!(embed_view_kind_for_url("http://plain.example/page"), None);
        assert_eq!(
            embed_view_kind_for_url("https://app.affine.pro/workspace/abc"),
            None
        );
    }
}
