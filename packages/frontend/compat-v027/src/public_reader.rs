use affine_client::remote::{
    PublicDocAddress, PublicDocBlob, PublicDocBundle, PublicDocHead, PublicDocReader,
    PublicDocViewMode, RemoteError, RemoteFuture, RemoteResult,
};
use affine_store::{
    IdConverter,
    blob::{BlobSource, compute_blob_key},
};

use crate::{
    api_client::{ApiClientKind, ApiHttpMethod, ApiRequestContext},
    blob_api::{build_get_blob_request, encode_uri_component},
    http::{
        CredentialsMode, RawHttpRequest, RawHttpResponse, RawHttpTransport, check_status,
        error_name,
    },
};

/// Reads published documents as an anonymous visitor.
///
/// The reader has no account scope or session credential.
/// Its requests carry no `authorization` or `cookie` header and omit ambient browser cookies.
/// A `403` or `404` answer means that the document is not public. The reader does not retry
/// with credentials.
pub struct CompatV027PublicReader<T> {
    transport: T,
    client_kind: ApiClientKind,
    now_ms: i64,
}

impl<T> CompatV027PublicReader<T> {
    pub fn new(transport: T, client_kind: ApiClientKind, now_ms: i64) -> Self {
        Self {
            transport,
            client_kind,
            now_ms,
        }
    }

    pub fn set_now_ms(&mut self, now_ms: i64) {
        self.now_ms = now_ms;
    }

    pub fn into_transport(self) -> T {
        self.transport
    }
}

impl<T: RawHttpTransport> CompatV027PublicReader<T> {
    async fn send(
        &mut self,
        method: ApiHttpMethod,
        address: &PublicDocAddress,
        path: String,
    ) -> RemoteResult<RawHttpResponse> {
        let ctx = match self.client_kind {
            ApiClientKind::Web => ApiRequestContext::web(),
            ApiClientKind::Native => ApiRequestContext::native(None),
        };
        self.transport
            .send(RawHttpRequest {
                method,
                url: format!("{}{path}", address.origin),
                headers: ctx.base_headers(false),
                body: None,
                credentials_mode: CredentialsMode::Omit,
            })
            .await
    }

    async fn checked(
        &mut self,
        method: ApiHttpMethod,
        address: &PublicDocAddress,
        path: String,
    ) -> RemoteResult<RawHttpResponse> {
        let response = self.send(method, address, path).await?;
        self.check(&response)?;
        Ok(response)
    }

    fn check(&self, response: &RawHttpResponse) -> RemoteResult<()> {
        if matches!(response.status, 401 | 403 | 404) {
            return Err(RemoteError::PermissionRevoked);
        }
        check_status(response, self.now_ms)
    }

    fn public_doc_path(address: &PublicDocAddress) -> RemoteResult<String> {
        if !valid_segment(&address.workspace_id) || !valid_segment(&address.doc_id) {
            return Err(RemoteError::Protocol(
                "Invalid public document address".into(),
            ));
        }
        Ok(format!(
            "/api/workspaces/{}/public-docs/{}",
            encode_uri_component(&address.workspace_id),
            encode_uri_component(&address.doc_id)
        ))
    }
}

fn valid_segment(id: &str) -> bool {
    !matches!(id, "" | "." | "..")
}

fn header<'r>(response: &'r RawHttpResponse, name: &str) -> Option<&'r str> {
    response
        .headers
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case(name))
        .map(|(_, value)| value.trim())
}

fn publish_mode(response: &RawHttpResponse) -> RemoteResult<PublicDocViewMode> {
    match header(response, "publish-mode") {
        Some(mode) if mode.eq_ignore_ascii_case("edgeless") => Ok(PublicDocViewMode::Edgeless),
        Some(mode) if mode.eq_ignore_ascii_case("page") => Ok(PublicDocViewMode::Page),
        _ => Err(RemoteError::Protocol("Missing public document mode".into())),
    }
}

impl<T: RawHttpTransport> PublicDocReader for CompatV027PublicReader<T> {
    fn head_public_doc<'a>(
        &'a mut self,
        address: &'a PublicDocAddress,
    ) -> RemoteFuture<'a, PublicDocHead> {
        Box::pin(async move {
            let path = Self::public_doc_path(address)?;
            // A `HEAD` request does not download the document or count a view.
            let response = self.checked(ApiHttpMethod::Head, address, path).await?;
            Ok(PublicDocHead {
                mode: publish_mode(&response)?,
                etag: header(&response, "etag").map(str::to_owned),
            })
        })
    }

    fn fetch_public_doc<'a>(
        &'a mut self,
        address: &'a PublicDocAddress,
    ) -> RemoteFuture<'a, PublicDocBundle> {
        Box::pin(async move {
            let path = Self::public_doc_path(address)?;
            let response = self
                .checked(ApiHttpMethod::Get, address, path.clone())
                .await?;
            let mode = publish_mode(&response)?;
            let root = self
                .send(ApiHttpMethod::Get, address, format!("{path}/root-doc"))
                .await?;
            // A published document can belong to a workspace without a stored root document.
            let public_root_update_v1 =
                if root.status == 404 && error_name(&root).as_deref() == Some("DOC_NOT_FOUND") {
                    None
                } else {
                    self.check(&root)?;
                    Some(root.body)
                };
            Ok(PublicDocBundle {
                address: address.clone(),
                mode,
                doc_update_v1: response.body,
                public_root_update_v1,
            })
        })
    }

    fn fetch_public_blob<'a>(
        &'a mut self,
        address: &'a PublicDocAddress,
        key: &'a str,
    ) -> RemoteFuture<'a, PublicDocBlob> {
        Box::pin(async move {
            Self::public_doc_path(address)?;
            if !valid_segment(key) {
                return Err(RemoteError::Protocol("Invalid blob path".into()));
            }
            let source = BlobSource::CurrentDoc {
                workspace_id: address.workspace_id.clone(),
                doc_id: address.doc_id.clone(),
            };
            let ids = IdConverter::new(address.workspace_id.as_str());
            let request = build_get_blob_request(&address.workspace_id, key, &source, &ids);
            let response = self
                .checked(ApiHttpMethod::Get, address, request.path_and_query)
                .await?;
            if compute_blob_key(&response.body) != key {
                return Err(RemoteError::Protocol(
                    "Downloaded blob hash does not match".into(),
                ));
            }
            Ok(PublicDocBlob {
                content_type: header(&response, "content-type").map(str::to_owned),
                bytes: response.body,
            })
        })
    }
}
