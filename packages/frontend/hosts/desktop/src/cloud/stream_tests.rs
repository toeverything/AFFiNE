//! Loopback checks that every streaming [`ByteHttp`] passes, and the streams of `BearerPorts`.

use std::{
    io::{BufRead as _, BufReader, Read as _, Write as _},
    net::TcpListener,
    sync::mpsc,
    thread,
};

use affine_client::remote::{
    ByteStream, ByteStreamPort, ChunkSource, RemoteError, RemoteFuture, StreamMethod, StreamRequest,
};
use futures::executor::block_on;
use serde_json::json;

use super::{
    ports::{AccountTokens, SessionNotices},
    tests::{ORIGIN, Sent, Tape, ports, scope},
    transport::{ByteHttp, ByteHttpError, ByteRequest, ByteStreamFuture},
};

/// A loopback HTTP/1.1 server. `/chunks` sends `one`, waits for a message on the returned
/// sender, and sends `two`. `/hang` sends `one` and reports `closed` when the client closes
/// the connection. `/fail` answers 500 and `/redirect` answers 302. Any other request reports
/// its path.
fn serve() -> (String, mpsc::Sender<()>, mpsc::Receiver<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let base = format!("http://{}", listener.local_addr().expect("address"));
    let (release, released) = mpsc::channel::<()>();
    let (report, reports) = mpsc::channel();
    thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(stream) = stream else { return };
            let mut reader = BufReader::new(stream);
            let mut line = String::new();
            let _ = reader.read_line(&mut line);
            let mut header = String::new();
            while reader.read_line(&mut header).is_ok_and(|read| read > 2) {
                header.clear();
            }
            let path = line.split(' ').nth(1).unwrap_or_default().to_owned();
            const STREAM: &str = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\
                X-Content-Type-Options: nosniff\r\nConnection: close\r\nTransfer-Encoding: chunked\r\n\r\n3\r\none\r\n";
            let mut write = |text: &str| {
                let stream = reader.get_mut();
                let _ = stream
                    .write_all(text.as_bytes())
                    .and_then(|()| stream.flush());
            };
            match path.as_str() {
                "/chunks" => {
                    write(STREAM);
                    let _ = released.recv();
                    write("3\r\ntwo\r\n0\r\n\r\n");
                }
                "/hang" => {
                    write(STREAM);
                    let _ = reader.read(&mut [0; 1]);
                    let _ = report.send("closed".to_owned());
                }
                "/fail" => write(
                    "HTTP/1.1 500 Internal Server Error\r\nContent-Length: 4\r\n\
                     Connection: close\r\n\r\nnope",
                ),
                "/redirect" => write(
                    "HTTP/1.1 302 Found\r\nLocation: /landed\r\nContent-Length: 0\r\n\
                     Connection: close\r\n\r\n",
                ),
                other => {
                    let _ = report.send(other.to_owned());
                }
            }
        }
    });
    (base, release, reports)
}

fn open(http: &dyn ByteHttp, url: String) -> ByteStream {
    block_on(http.open_stream(ByteRequest {
        method: "GET",
        url,
        headers: vec![("Authorization".into(), "Bearer token".into())],
        body: None,
    }))
    .expect("response")
}

/// Read until the body holds `expected` bytes, or to its end with `None`.
fn read(stream: &mut ByteStream, expected: Option<usize>) -> String {
    let mut body = Vec::new();
    while expected.is_none_or(|expected| body.len() < expected) {
        match block_on(stream.next_chunk()).expect("chunk") {
            Some(chunk) => body.extend(chunk),
            None => break,
        }
    }
    String::from_utf8(body).expect("text")
}

/// The body arrives chunk by chunk, a dropped stream closes its connection, and error and
/// redirect statuses come back with their headers and bodies, without a followed redirect.
pub(super) fn check_streaming(http: &dyn ByteHttp) {
    let (base, release, reports) = serve();

    let mut stream = open(http, format!("{base}/chunks"));
    assert_eq!(stream.status, 200);
    assert_eq!(stream.header("content-type"), Some("text/event-stream"));
    // The server sends `two` only after the client read `one`.
    assert_eq!(read(&mut stream, Some(3)), "one");
    release.send(()).expect("release");
    assert_eq!(read(&mut stream, None), "two");

    let mut stream = open(http, format!("{base}/hang"));
    assert_eq!(read(&mut stream, Some(3)), "one");
    stream.cancel();
    assert_eq!(reports.recv().expect("close"), "closed");

    for (path, status, header, body) in [
        ("/fail", 500, None, "nope"),
        ("/redirect", 302, Some("/landed"), ""),
    ] {
        let mut stream = open(http, format!("{base}{path}"));
        assert_eq!(stream.status, status, "{path}");
        assert_eq!(stream.header("location"), header, "{path}");
        assert_eq!(read(&mut stream, None), body, "{path}");
    }
    // No request went to the redirect target.
    assert!(reports.try_recv().is_err());
}

/// A body of one chunk.
struct OneChunk(Option<Vec<u8>>);

impl ChunkSource for OneChunk {
    fn next_chunk(&mut self) -> RemoteFuture<'_, Option<Vec<u8>>> {
        let chunk = self.0.take();
        Box::pin(async move { Ok(chunk) })
    }
}

impl Tape {
    /// Record `request` and answer it with the next reply as a stream of one chunk.
    pub(super) fn stream(&self, request: ByteRequest) -> ByteStreamFuture {
        self.sent.lock().expect("tape").push(Sent {
            method: request.method,
            url: request.url,
            headers: request.headers,
            body: None,
        });
        let reply = self.replies.lock().expect("tape").pop_front();
        Box::pin(async move {
            let (status, body) = reply.ok_or(ByteHttpError::Network)?;
            let body = Box::new(OneChunk(Some(body.to_string().into_bytes())));
            Ok(ByteStream::new(status, Vec::new(), body))
        })
    }
}

#[test]
fn streams_bind_the_token_of_their_account_and_report_session_errors() {
    let tape = Tape::new([(200, json!("data: a")), (401, json!({}))]);
    let tokens = AccountTokens::default();
    let notices = SessionNotices::default();
    tokens
        .lock()
        .expect("tokens")
        .insert(scope("alice"), "alice-token".to_owned());
    let mut ports = ports(&tape, &tokens, &notices);
    let request = StreamRequest {
        method: StreamMethod::Get,
        path: "/api/items".into(),
        headers: Vec::new(),
        body: None,
    };
    let mut stream = block_on(ports.open_stream(&scope("alice"), request.clone())).expect("open");
    let chunk = block_on(stream.next_chunk()).expect("chunk");
    assert_eq!(chunk.as_deref(), Some(&br#""data: a""#[..]));
    assert_eq!(
        block_on(ports.open_stream(&scope("alice"), request.clone())).err(),
        Some(RemoteError::SessionExpired)
    );
    // An account without a token sends nothing.
    assert_eq!(
        block_on(ports.open_stream(&scope("bob"), request)).err(),
        Some(RemoteError::SessionExpired)
    );
    let sent = tape.sent.lock().expect("tape");
    let sent: Vec<_> = (sent.iter())
        .map(|sent| (sent.url.as_str(), sent.header("authorization")))
        .collect();
    let url = format!("{ORIGIN}/api/items");
    let alice = Some("Bearer alice-token");
    assert_eq!(sent, [(url.as_str(), alice), (url.as_str(), alice)]);
    assert_eq!(
        *notices.lock().expect("notices"),
        [
            (scope("alice"), None, RemoteError::SessionExpired),
            (scope("bob"), None, RemoteError::SessionExpired)
        ]
    );
}
