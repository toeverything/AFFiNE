//! Bind a native token to each HTTP exchange and retry one rejected exchange.

use std::rc::Weak;

use affine_client::{
    auth::NativeRefresh,
    remote::{ByteStream, RemoteError, RemoteFuture},
};
use affine_compat_v027::{
    http::{
        RawHttpRequest, RawHttpResponse, RawHttpTransport, exchange_with_native_auth,
        response_requires_auth, response_signals_auth,
    },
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
        request: RawHttpRequest,
        mut exchange: impl AsyncFnMut(&mut NativeHttp, RawHttpRequest) -> Result<T, RemoteError>,
        permits_replay: impl Fn(&RawHttpRequest, &T, i64) -> bool,
        signals_auth: impl Fn(bool, &T, i64) -> bool,
    ) -> Result<T, RemoteError> {
        let Some(scope) = &self.scope else {
            return exchange(&mut self.raw, request).await;
        };
        if !request
            .headers
            .iter()
            .any(|(name, _)| name.eq_ignore_ascii_case("authorization"))
        {
            return exchange(&mut self.raw, request).await;
        }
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
        exchange_with_native_auth(
            &mut self.raw,
            request,
            current_token()?,
            exchange,
            (
                |request: &RawHttpRequest, response: &T| {
                    permits_replay(request, response, (auth.clock)())
                },
                |graphql, response: &T| signals_auth(graphql, response, (auth.clock)()),
            ),
            async |stamp| {
                cloud
                    .renew_token(scope, stamp, (auth.clock)(), NativeRefresh::Rejected)
                    .await
            },
            |stamp, rejected| auth.replay_finished(scope, stamp, rejected),
        )
        .await
    }
}

impl RawHttpTransport for AuthenticatedHttp {
    fn send(&mut self, request: RawHttpRequest) -> RemoteFuture<'_, RawHttpResponse> {
        Box::pin(self.exchange(
            request,
            async |raw, request| raw.send(request).await,
            response_requires_auth,
            response_signals_auth,
        ))
    }
}

impl RawStreamTransport for AuthenticatedHttp {
    fn open_stream(&mut self, request: RawHttpRequest) -> RemoteFuture<'_, ByteStream> {
        Box::pin(self.exchange(
            request,
            async |raw, request| raw.open_stream(request).await,
            |request, stream, _| {
                request.method == affine_compat_v027::api_client::ApiHttpMethod::Get
                    && stream.status == 401
            },
            |_, stream, _| stream.status == 401,
        ))
    }
}
