use affine_store::{AccountScope, CanonicalOrigin};

use super::RemoteFuture;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PublicDocViewMode {
    Page,
    Edgeless,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DocShareState {
    pub doc_id: String,
    pub public: bool,
    pub mode: PublicDocViewMode,
    pub can_publish: bool,
    pub can_unpublish: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PublicDocSummary {
    pub doc_id: String,
    pub mode: PublicDocViewMode,
    pub updated_at_ms: Option<i64>,
}

/// A published document on a specific server.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct PublicDocAddress {
    pub origin: CanonicalOrigin,
    pub workspace_id: String,
    pub doc_id: String,
}

impl PublicDocAddress {
    /// Build an absolute share URL. Return `None` for an invalid ID.
    pub fn to_share_url(&self) -> Option<String> {
        if !valid_id(&self.workspace_id) || !valid_id(&self.doc_id) {
            return None;
        }
        let mut url = format!("{}/workspace/", self.origin);
        append_path_segment(&mut url, &self.workspace_id);
        url.push('/');
        append_path_segment(&mut url, &self.doc_id);
        Some(url)
    }

    /// Read an absolute HTTP or HTTPS share URL. Ignore query and fragment parameters.
    pub fn from_share_url(url: &str) -> Option<Self> {
        let url = url.trim();
        if url.contains('\\') || url.chars().any(char::is_control) {
            return None;
        }
        let base = url.split(['?', '#']).next()?;
        let (scheme, rest) = base.split_once("://")?;
        let (authority, path) = rest.split_once('/')?;
        if authority.contains(['@', '%']) || authority.chars().any(char::is_whitespace) {
            return None;
        }
        let origin = CanonicalOrigin::parse(&format!("{scheme}://{authority}")).ok()?;
        let (workspace, doc) = path.strip_prefix("workspace/")?.split_once('/')?;
        let doc = doc.strip_suffix('/').unwrap_or(doc);
        if doc.contains('/') {
            return None;
        }
        Some(Self {
            origin,
            workspace_id: decode_path_segment(workspace)?,
            doc_id: decode_path_segment(doc)?,
        })
    }
}

fn valid_id(id: &str) -> bool {
    !matches!(id, "" | "." | "..") && !id.chars().any(char::is_control)
}

fn append_path_segment(url: &mut String, value: &str) {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            url.push(char::from(byte));
        } else {
            url.push('%');
            url.push(char::from(HEX[usize::from(byte >> 4)]));
            url.push(char::from(HEX[usize::from(byte & 15)]));
        }
    }
}

fn decode_path_segment(segment: &str) -> Option<String> {
    let mut bytes = segment.bytes();
    let mut decoded = Vec::with_capacity(segment.len());
    while let Some(byte) = bytes.next() {
        if byte == b'%' {
            let high = char::from(bytes.next()?).to_digit(16)? as u8;
            let low = char::from(bytes.next()?).to_digit(16)? as u8;
            decoded.push((high << 4) | low);
        } else {
            decoded.push(byte);
        }
    }
    let id = String::from_utf8(decoded).ok()?;
    valid_id(&id).then_some(id)
}

pub trait DocPublicationPort {
    fn get_doc_share_state<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        workspace_id: &'a str,
        doc_id: &'a str,
    ) -> RemoteFuture<'a, DocShareState>;

    /// Return the publication state that the server confirms.
    fn publish_doc<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        workspace_id: &'a str,
        doc_id: &'a str,
        mode: PublicDocViewMode,
    ) -> RemoteFuture<'a, DocShareState>;

    fn revoke_public_doc<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        workspace_id: &'a str,
        doc_id: &'a str,
    ) -> RemoteFuture<'a, DocShareState>;

    fn list_public_docs<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        workspace_id: &'a str,
    ) -> RemoteFuture<'a, Vec<PublicDocSummary>>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn share_urls_round_trip_on_their_server() {
        for (origin, workspace, doc, path) in [
            (
                "https://team.example.com:8443",
                "workspace-a",
                "doc-1",
                "/workspace/workspace-a/doc-1",
            ),
            (
                "http://[::1]:8080",
                "workspace a",
                "文/%?#",
                "/workspace/workspace%20a/%E6%96%87%2F%25%3F%23",
            ),
        ] {
            let address = PublicDocAddress {
                origin: CanonicalOrigin::parse(origin).unwrap(),
                workspace_id: workspace.into(),
                doc_id: doc.into(),
            };
            let url = format!("{origin}{path}");
            assert_eq!(address.to_share_url().as_deref(), Some(url.as_str()));
            assert_eq!(
                PublicDocAddress::from_share_url(&url),
                Some(address.clone())
            );
            assert_eq!(
                PublicDocAddress::from_share_url(&format!("{url}/?mode=page#selection")),
                Some(address)
            );
        }
    }

    #[test]
    fn share_urls_reject_invalid_origins_and_paths() {
        for url in [
            "/workspace/ws/doc",
            "file://team.example.com/workspace/ws/doc",
            "https://account@team.example.com/workspace/ws/doc",
            "https:///workspace/ws/doc",
            "https://team.example.com/path/workspace/ws/doc",
            "https://team.example.com/workspace/ws",
            "https://team.example.com/workspace//doc",
            "https://team.example.com/workspace/ws/",
            "https://team.example.com/workspace/ws/doc/extra",
            "https://team.example.com/workspace/ws/%2E%2E",
            "https://team.example.com/workspace/ws/%00",
            "https://team.example.com/workspace/ws/%FF",
            "https://team.example.com/workspace/ws/%2",
        ] {
            assert_eq!(PublicDocAddress::from_share_url(url), None, "{url}");
        }
    }
}
