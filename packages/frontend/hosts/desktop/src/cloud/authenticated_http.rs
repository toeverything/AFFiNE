//! Bind a native token to each HTTP exchange and retry one rejected exchange.

use std::rc::Weak;

use affine_client::{
    auth::NativeRefresh,
    remote::{ByteStream, RemoteError, RemoteFuture},
};
use affine_compat_v027::{
    http::{RawHttpRequest, RawHttpResponse, RawHttpTransport, response_requires_auth},
    stream::RawStreamTransport,
};
use affine_store::AccountScope;

use super::{host::CloudShared, refresh::REFRESH_WINDOW_MS, transport::NativeHttp};

pub(super) struct AuthenticatedHttp {
    raw: NativeHttp,
    cloud: Weak<CloudShared>,
    scope: Option<AccountScope>,
    session_epoch: Option<u64>,
}

impl AuthenticatedHttp {
    pub(super) fn new(raw: NativeHttp, cloud: Weak<CloudShared>) -> Self {
        Self {
            raw,
            cloud,
            scope: None,
            session_epoch: None,
        }
    }

    pub(super) fn bind(&mut self, scope: Option<&AccountScope>, epoch: Option<u64>) {
        self.scope = scope.cloned();
        self.session_epoch = epoch;
    }

    async fn exchange<T>(
        &mut self,
        mut request: RawHttpRequest,
        mut exchange: impl AsyncFnMut(&mut NativeHttp, RawHttpRequest) -> Result<T, RemoteError>,
        rejected: impl Fn(&RawHttpRequest, &T, i64) -> bool,
    ) -> Result<T, RemoteError> {
        let Some(scope) = &self.scope else {
            return exchange(&mut self.raw, request).await;
        };
        let Some(header) = request
            .headers
            .iter()
            .position(|(name, _)| name.eq_ignore_ascii_case("authorization"))
        else {
            return exchange(&mut self.raw, request).await;
        };
        if !scope.origin.matches_transport_endpoint(&request.url) {
            return Err(RemoteError::PermissionRevoked);
        }
        let cloud = self.cloud.upgrade().ok_or(RemoteError::TransientNetwork)?;
        let auth = &cloud.auth;
        let current_token = || {
            auth.token(scope)
                .filter(|current| Some(current.stamp.session_epoch) == self.session_epoch)
                .ok_or(RemoteError::TransientNetwork)
        };
        let token = current_token()?;
        let now_ms = (auth.clock)();
        if token.expires_within(now_ms, REFRESH_WINDOW_MS)
            && let Err(error) = cloud
                .renew_token(
                    scope,
                    token.stamp,
                    now_ms,
                    NativeRefresh::BeforeExpiry {
                        now_ms,
                        window_ms: REFRESH_WINDOW_MS,
                    },
                )
                .await
            && (!matches!(
                error,
                RemoteError::TransientNetwork | RemoteError::RateLimited { .. }
            ) || current_token()?.expires_within((auth.clock)(), 0))
        {
            return Err(error);
        }
        let current = current_token()?;
        request.headers[header].1 = format!("Bearer {}", current.access_token);
        let response = exchange(&mut self.raw, request.clone()).await?;
        if !rejected(&request, &response, now_ms) {
            return Ok(response);
        }
        drop(response);
        cloud
            .renew_token(
                scope,
                current.stamp,
                (auth.clock)(),
                NativeRefresh::Rejected,
            )
            .await?;
        request.headers[header].1 = format!("Bearer {}", current_token()?.access_token);
        let response = exchange(&mut self.raw, request.clone()).await?;
        if rejected(&request, &response, (auth.clock)()) {
            return Err(RemoteError::TransientNetwork);
        }
        Ok(response)
    }
}

impl RawHttpTransport for AuthenticatedHttp {
    fn send(&mut self, request: RawHttpRequest) -> RemoteFuture<'_, RawHttpResponse> {
        Box::pin(self.exchange(
            request,
            async |raw, request| raw.send(request).await,
            response_requires_auth,
        ))
    }
}

impl RawStreamTransport for AuthenticatedHttp {
    fn open_stream(&mut self, request: RawHttpRequest) -> RemoteFuture<'_, ByteStream> {
        Box::pin(self.exchange(
            request,
            async |raw, request| raw.open_stream(request).await,
            |_, stream, _| stream.status == 401,
        ))
    }
}
