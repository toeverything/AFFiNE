//! Thin Android adapter over [`affine_mobile_cloud::stream`] for [`super::host_calls::HostCalls`].

use std::sync::Arc;

use affine_client::remote::{ByteStream, ChunkSource, RemoteError, RemoteFuture, RemoteResult};
use affine_mobile_cloud::stream::{
    ChunkQueue, HeadReceiver, PendingStream as SharedPendingStream, StreamBody, StreamControl,
};
pub use affine_mobile_cloud::stream::{
    STREAM_FLOW_CANCELLED, STREAM_FLOW_KEEP, STREAM_FLOW_PAUSE, StreamTable,
};

use super::host_calls::HostCalls;

impl StreamControl for HostCalls {
    fn cancel_stream(&self, stream: u64) {
        HostCalls::cancel_stream(self, stream);
    }

    fn resume_stream(&self, stream: u64) {
        HostCalls::resume_stream(self, stream);
    }
}

struct AndroidStreamBody(StreamBody<HostCalls>);

impl ChunkSource for AndroidStreamBody {
    fn next_chunk(&mut self) -> RemoteFuture<'_, Option<Vec<u8>>> {
        Box::pin(async move {
            self.0
                .next_chunk()
                .await
                .map_err(|_| RemoteError::TransientNetwork)
        })
    }
}

/// A stream request that was queued on the host and waits for its response headers.
pub struct PendingStream(SharedPendingStream<HostCalls>);

impl PendingStream {
    pub(crate) fn new(
        host: Arc<HostCalls>,
        stream: u64,
        head: HeadReceiver,
        queue: Arc<ChunkQueue>,
    ) -> Self {
        Self(SharedPendingStream::new(host, stream, head, queue))
    }

    pub async fn into_stream(self) -> RemoteResult<ByteStream> {
        let (head, body) = self
            .0
            .open()
            .await
            .map_err(|_| RemoteError::TransientNetwork)?;
        Ok(ByteStream::new(
            head.status,
            head.headers,
            Box::new(AndroidStreamBody(body)),
        ))
    }
}
