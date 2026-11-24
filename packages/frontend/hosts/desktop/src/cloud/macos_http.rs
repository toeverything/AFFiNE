//! HTTP over the system `NSURLSession`: TLS with the trust roots, proxies, and HTTP/2 of the
//! system.
//!
//! The session sends no cookies and follows no redirect. A dropped request or stream cancels
//! its task.

use std::sync::Arc;

use affine_client::remote::{ByteStream, ChunkSource, RemoteFuture};
use futures::{channel::oneshot, future::poll_fn};

use super::{
    macos_objc::{
        Entry, Id, Owned, autoreleased, insert_task, msg, ns_data, ns_string, remove_task, session,
        task_id, tasks, url_request,
    },
    transport::{
        ByteHttp, ByteHttpError, ByteHttpFuture, ByteRequest, ByteStreamFuture, ChunkQueue, Flow,
        remote_error,
    },
};

pub struct UrlSessionHttp;

/// Cancels the task of a request or a stream that its caller dropped.
struct Running(u64);

impl Drop for Running {
    fn drop(&mut self) {
        if let Some(entry) = remove_task(self.0) {
            // SAFETY: the task is live; a cancel releases what the session keeps for it.
            autoreleased(|| unsafe { msg![entry.task().id(), "cancel"; ()] });
        }
    }
}

/// The body of a streamed response. A take that drains a paused queue resumes the task.
///
/// The take and the resume run under the task table lock, as the push and the suspend of the
/// delegate do, so a resume never overtakes the suspend that it answers.
struct StreamBody {
    running: Running,
    queue: Arc<ChunkQueue>,
}

impl ChunkSource for StreamBody {
    fn next_chunk(&mut self) -> RemoteFuture<'_, Option<Vec<u8>>> {
        Box::pin(async move {
            poll_fn(|cx| {
                let all = tasks();
                let (chunk, flow) = std::task::ready!(self.queue.poll_take(cx));
                if flow == Flow::Resume
                    && let Some(entry) = all.as_ref().and_then(|all| all.get(&self.running.0))
                {
                    // SAFETY: the task is live; a resume of a suspended task reads on.
                    autoreleased(|| unsafe { msg![entry.task().id(), "resume"; ()] });
                }
                std::task::Poll::Ready(chunk.map_err(remote_error))
            })
            .await
        })
    }
}

/// Make and start the task of `request`, with the entry that `entry` makes from the task.
fn start_task(
    request: ByteRequest,
    entry: impl FnOnce(Owned) -> Entry,
) -> Result<Running, ByteHttpError> {
    let unsupported = || ByteHttpError::Unsupported("This URL cannot be reached.".into());
    if !(request.url.starts_with("https://") || request.url.starts_with("http://")) {
        return Err(unsupported());
    }
    let session = session().ok_or(ByteHttpError::Network)?;
    autoreleased(|| {
        let url_request = url_request(&request.url, &request.headers).ok_or_else(unsupported)?;
        let method = ns_string(request.method).ok_or_else(unsupported)?;
        let body = match &request.body {
            Some(body) => Some(ns_data(body).ok_or(ByteHttpError::Network)?),
            None => None,
        };
        // SAFETY: each call follows the Foundation signature of its selector with live objects.
        unsafe {
            msg![url_request.id(), "setHTTPMethod:", method.id() => Id; ()];
            if let Some(body) = &body {
                msg![url_request.id(), "setHTTPBody:", body.id() => Id; ()];
            }
            let task = Owned::retain(msg![
                session,
                "dataTaskWithRequest:",
                url_request.id() => Id;
                Id
            ])
            .ok_or(ByteHttpError::Network)?;
            let id = task_id(task.id());
            insert_task(id, entry(task.clone()));
            msg![task.id(), "resume"; ()];
            Ok(Running(id))
        }
    })
}

impl ByteHttp for UrlSessionHttp {
    fn send(&self, request: ByteRequest) -> ByteHttpFuture {
        let (done, received) = oneshot::channel();
        let started = start_task(request, |task| Entry::Http {
            task,
            body: Vec::new(),
            done,
        });
        Box::pin(async move {
            let running = started?;
            let response = received.await.map_err(|_| ByteHttpError::Network)?;
            drop(running);
            response
        })
    }

    fn open_stream(&self, request: ByteRequest) -> ByteStreamFuture {
        let (head, received) = oneshot::channel();
        let queue = Arc::new(ChunkQueue::default());
        let body = queue.clone();
        let started = start_task(request, |task| Entry::Stream {
            task,
            head: Some(head),
            body,
        });
        Box::pin(async move {
            let running = started?;
            let (status, headers) = received.await.map_err(|_| ByteHttpError::Network)??;
            let body = StreamBody { running, queue };
            Ok(ByteStream::new(status, headers, Box::new(body)))
        })
    }
}

#[cfg(test)]
mod tests {
    use std::{
        io::{BufRead as _, BufReader, Read as _, Write as _},
        net::{TcpListener, TcpStream},
        sync::mpsc,
        thread,
    };

    use futures::executor::block_on;

    use super::*;

    /// One request that the loopback server read: the request line, the `Authorization`
    /// header, and the body.
    #[derive(Debug, PartialEq)]
    struct Seen {
        line: String,
        authorization: Option<String>,
        body: String,
    }

    fn read_request(stream: &mut BufReader<TcpStream>) -> Option<Seen> {
        let mut line = String::new();
        stream.read_line(&mut line).ok().filter(|read| *read > 0)?;
        let (mut length, mut authorization) = (0usize, None);
        loop {
            let mut header = String::new();
            stream.read_line(&mut header).ok()?;
            let header = header.trim_end();
            if header.is_empty() {
                break;
            }
            let (name, value) = header.split_once(':')?;
            match name.to_ascii_lowercase().as_str() {
                "content-length" => length = value.trim().parse().ok()?,
                "authorization" => authorization = Some(value.trim().to_owned()),
                _ => {}
            }
        }
        let mut body = vec![0; length];
        stream.read_exact(&mut body).ok()?;
        Some(Seen {
            line: line.trim_end().to_owned(),
            authorization,
            body: String::from_utf8(body).ok()?,
        })
    }

    /// A loopback HTTP/1.1 server that answers each request on a new connection. `/redirect`
    /// sends a redirect, `/hang` never answers and reports when the client closes the
    /// connection, and any other path echoes the request.
    fn serve() -> (String, mpsc::Receiver<Seen>) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let base = format!("http://{}", listener.local_addr().expect("address"));
        let (seen, requests) = mpsc::channel();
        thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(stream) = stream else { return };
                let seen = seen.clone();
                thread::spawn(move || {
                    let mut reader = BufReader::new(stream);
                    let Some(request) = read_request(&mut reader) else {
                        return;
                    };
                    let path = request
                        .line
                        .split(' ')
                        .nth(1)
                        .unwrap_or_default()
                        .to_owned();
                    let echo = format!(
                        "{}|{}|{}",
                        request.line.split(' ').next().unwrap_or_default(),
                        request.authorization.clone().unwrap_or_default(),
                        request.body
                    );
                    let _ = seen.send(request);
                    let response = match path.as_str() {
                        "/redirect" => "HTTP/1.1 302 Found\r\nLocation: /landed\r\n\
                             Content-Length: 0\r\nConnection: close\r\n\r\n"
                            .to_owned(),
                        "/hang" => {
                            // The client closes the connection when it cancels the task.
                            let _ = reader.read(&mut [0; 1]);
                            let _ = seen.send(Seen {
                                line: "closed".into(),
                                authorization: None,
                                body: String::new(),
                            });
                            return;
                        }
                        _ => format!(
                            "HTTP/1.1 200 OK\r\nX-Echo: yes\r\nContent-Length: {}\r\n\
                             Connection: close\r\n\r\n{echo}",
                            echo.len()
                        ),
                    };
                    let _ = reader.get_mut().write_all(response.as_bytes());
                });
            }
        });
        (base, requests)
    }

    fn request(method: &'static str, url: String, body: Option<&str>) -> ByteRequest {
        ByteRequest {
            method,
            url,
            headers: vec![("Authorization".into(), "Bearer token".into())],
            body: body.map(|body| body.as_bytes().to_vec()),
        }
    }

    #[test]
    fn requests_carry_their_method_headers_and_body_and_redirects_stay_unfollowed() {
        let (base, requests) = serve();
        for (method, path, body, status, answer) in [
            ("GET", "/echo", None, 200, "GET|Bearer token|"),
            (
                "POST",
                "/echo",
                Some("hello"),
                200,
                "POST|Bearer token|hello",
            ),
            ("HEAD", "/echo", None, 200, ""),
            ("GET", "/redirect", None, 302, ""),
        ] {
            let response =
                block_on(UrlSessionHttp.send(request(method, format!("{base}{path}"), body)))
                    .expect(path);
            assert_eq!(response.status, status, "{method} {path}");
            assert_eq!(String::from_utf8_lossy(&response.body), answer, "{method}");
            let header = |name: &str| {
                response
                    .headers
                    .iter()
                    .find(|(key, _)| key == name)
                    .map(|(_, value)| value.as_str())
            };
            match status {
                302 => assert_eq!(header("location"), Some("/landed")),
                _ => assert_eq!(header("x-echo"), Some("yes"), "{method}"),
            }
            let seen = requests.recv().expect("request");
            assert_eq!(seen.line, format!("{method} {path} HTTP/1.1"));
            assert_eq!(seen.authorization.as_deref(), Some("Bearer token"));
        }
        // The redirect response came back, and no request went to its target.
        assert!(requests.try_recv().is_err());
    }

    #[test]
    fn a_dropped_request_cancels_its_connection() {
        let (base, requests) = serve();
        let sent = UrlSessionHttp.send(request("GET", format!("{base}/hang"), None));
        assert_eq!(requests.recv().expect("request").line, "GET /hang HTTP/1.1");
        drop(sent);
        assert_eq!(requests.recv().expect("close").line, "closed");
    }

    #[test]
    fn url_session_streams_chunks_cancels_on_drop_and_keeps_error_and_redirect_statuses() {
        crate::cloud::stream_tests::check_streaming(&UrlSessionHttp);
    }

    #[test]
    fn url_session_reads_a_body_up_to_64_mib_and_refuses_a_larger_body_before_it_ends() {
        crate::cloud::plain::tests::check_response_limit(&UrlSessionHttp);
    }

    #[test]
    fn urls_that_are_not_http_are_refused_before_a_task_starts() {
        for url in ["ftp://127.0.0.1/", "wss://app.affine.pro/", "not a url"] {
            assert!(
                matches!(
                    block_on(UrlSessionHttp.send(request("GET", url.into(), None))),
                    Err(ByteHttpError::Unsupported(_))
                ),
                "{url}"
            );
        }
    }
}
