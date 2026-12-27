use affine_store::AccountScope;

use super::RemoteFuture;

/// The method of a streamed request.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StreamMethod {
    Get,
    Post,
    Put,
}

/// A request to a path on the server of one account. The port adds the credentials of that
/// account and sends the request to the origin of that account only.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StreamRequest {
    pub method: StreamMethod,
    /// An absolute path with an optional query, for example `/api/items?id=1`.
    pub path: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<Vec<u8>>,
}

/// The chunks of one response body in the order that they arrived.
pub trait ChunkSource {
    /// The next chunk, or `None` after the last chunk.
    fn next_chunk(&mut self) -> RemoteFuture<'_, Option<Vec<u8>>>;
}

/// A response with a success status whose body arrives in chunks. The stream holds its
/// connection only. Dropping it (or [`ByteStream::cancel`]) stops the transfer at once.
pub struct ByteStream {
    pub status: u16,
    /// The response headers with lowercase names.
    pub headers: Vec<(String, String)>,
    body: Box<dyn ChunkSource>,
}

impl ByteStream {
    pub fn new(status: u16, headers: Vec<(String, String)>, body: Box<dyn ChunkSource>) -> Self {
        Self {
            status,
            headers,
            body,
        }
    }

    /// The first value of the header `name`, in any letter case.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    pub fn next_chunk(&mut self) -> RemoteFuture<'_, Option<Vec<u8>>> {
        self.body.next_chunk()
    }

    pub fn cancel(self) {}
}

/// Open a streamed response on the server of an account.
///
/// A response without a success status is an error, and redirects are not followed. The
/// returned stream borrows nothing from the port.
pub trait ByteStreamPort {
    fn open_stream<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        request: StreamRequest,
    ) -> RemoteFuture<'a, ByteStream>;
}
