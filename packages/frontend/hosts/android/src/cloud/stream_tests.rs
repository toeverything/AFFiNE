//! Loopback HTTP/1.1 streaming tests for [`AndroidHttpTransport`] and [`ByteStreamPort`] on
//! [`AndroidCloudMobileHost`].

use std::{
    collections::BTreeMap,
    io::{BufRead as _, BufReader, Read as _, Write as _},
    net::{Shutdown, TcpListener, TcpStream},
    sync::{Arc, Mutex, mpsc},
    thread,
};

use affine_client::{
    auth::CredentialVault,
    remote::{ByteStream, RemoteError, StreamMethod, StreamRequest},
};
use affine_compat_v027::{
    api_client::ApiHttpMethod,
    http::{CredentialsMode, RawHttpRequest},
    stream::RawStreamTransport,
};
use futures::executor::block_on;

use super::{
    collab_dispatch::active_cloud_test_guard,
    host_calls::{HostCallKind, HostCalls},
    runtime::{CloudCommand, CloudConfig, CloudRuntime},
    stream::{ChunkQueue, STREAM_FLOW_CANCELLED, STREAM_FLOW_KEEP, STREAM_FLOW_PAUSE},
    transport::AndroidHttpTransport,
    vault::{
        AndroidCredentialVault,
        tests::{FakeKeystore, drive, record, scope, temp_files_dir},
    },
};

const NOW: i64 = 1_700_000_000_000;
const INSTALLATION: &str = "6F1C2C1E-0B7E-4D36-9D6A-2A1F3E4B5C6D";

/// A loopback HTTP/1.1 server. `/chunks` sends `one`, waits on the returned sender, and sends
/// `two`. `/hang` sends `one` and reports `closed` when the client closes the connection.
/// `/fail` answers 500 and `/redirect` answers 302. Any other path is reported.
fn serve() -> (String, mpsc::Sender<()>, mpsc::Receiver<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let base = format!("http://{}", listener.local_addr().expect("addr"));
    let (release, released) = mpsc::channel::<()>();
    let (report, reports) = mpsc::channel();
    thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(stream) = stream else { return };
            let mut reader = BufReader::new(stream);
            let mut line = String::new();
            let _ = reader.read_line(&mut line);
            let mut header = String::new();
            while reader.read_line(&mut header).is_ok_and(|n| n > 2) {
                header.clear();
            }
            let path = line.split(' ').nth(1).unwrap_or_default().to_owned();
            const STREAM: &str = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\
                Connection: close\r\nTransfer-Encoding: chunked\r\n\r\n3\r\none\r\n";
            let mut write = |text: &str| {
                let sock = reader.get_mut();
                let _ = sock.write_all(text.as_bytes()).and_then(|()| sock.flush());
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

/// Drive `HostCalls` streaming calls against a loopback `http://127.0.0.1:<port>` server.
fn spawn_loopback_host(host: Arc<HostCalls>) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        let sockets: Arc<Mutex<BTreeMap<u64, TcpStream>>> = Arc::default();
        while let Some((_, kind)) = host.next() {
            match kind {
                HostCallKind::HttpStreamOpen {
                    stream,
                    method,
                    url,
                    headers,
                    body,
                } => {
                    let host = host.clone();
                    let sockets = sockets.clone();
                    thread::spawn(move || {
                        run_loopback_stream(host, sockets, stream, method, url, headers, body);
                    });
                }
                HostCallKind::HttpStreamCancel { stream } => {
                    if let Some(sock) = sockets.lock().expect("sockets").remove(&stream) {
                        let _ = sock.shutdown(Shutdown::Both);
                    }
                }
                HostCallKind::HttpStreamResume { .. } => {}
                _ => {}
            }
        }
    })
}

fn run_loopback_stream(
    host: Arc<HostCalls>,
    sockets: Arc<Mutex<BTreeMap<u64, TcpStream>>>,
    stream: u64,
    method: &'static str,
    url: String,
    headers: Vec<(String, String)>,
    body: Option<Vec<u8>>,
) {
    let Some(rest) = url.strip_prefix("http://") else {
        host.stream_end(stream, false);
        return;
    };
    let (addr, path) = rest.split_once('/').map_or((rest, "/"), |(a, p)| (a, p));
    let Ok(mut sock) = TcpStream::connect(addr) else {
        host.stream_end(stream, false);
        return;
    };
    if let Ok(clone) = sock.try_clone() {
        sockets.lock().expect("sockets").insert(stream, clone);
    }
    let mut req = format!("{method} /{path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n");
    for (k, v) in &headers {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    if let Some(body) = &body {
        req.push_str(&format!("Content-Length: {}\r\n", body.len()));
    }
    req.push_str("\r\n");
    if sock.write_all(req.as_bytes()).is_err()
        || body.as_deref().is_some_and(|b| sock.write_all(b).is_err())
        || sock.flush().is_err()
    {
        sockets.lock().expect("sockets").remove(&stream);
        host.stream_end(stream, false);
        return;
    }
    let mut reader = BufReader::new(sock);
    let mut status_line = String::new();
    if reader.read_line(&mut status_line).is_err() {
        sockets.lock().expect("sockets").remove(&stream);
        host.stream_end(stream, false);
        return;
    }
    let status: i64 = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(-1);
    let mut resp_headers = Vec::new();
    let mut chunked = false;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).is_err() || line == "\r\n" || line.is_empty() {
            break;
        }
        if let Some((k, v)) = line.trim_end().split_once(':') {
            let (k, v) = (k.trim().to_owned(), v.trim().to_owned());
            if k.eq_ignore_ascii_case("transfer-encoding")
                && v.to_ascii_lowercase().contains("chunked")
            {
                chunked = true;
            }
            resp_headers.push((k, v));
        }
    }
    if !host.stream_head(stream, status, resp_headers) {
        sockets.lock().expect("sockets").remove(&stream);
        return;
    }
    let ok = if chunked {
        pump_chunked(&host, stream, &mut reader)
    } else {
        pump_plain(&host, stream, &mut reader)
    };
    sockets.lock().expect("sockets").remove(&stream);
    host.stream_end(stream, ok);
}

fn pump_chunked(host: &HostCalls, stream: u64, reader: &mut BufReader<TcpStream>) -> bool {
    loop {
        let mut size_line = String::new();
        if reader.read_line(&mut size_line).is_err() {
            return false;
        }
        let Ok(len) = usize::from_str_radix(size_line.trim(), 16) else {
            return false;
        };
        if len == 0 {
            return true;
        }
        let mut buf = vec![0u8; len];
        if reader.read_exact(&mut buf).is_err() {
            return false;
        }
        let mut crlf = [0u8; 2];
        let _ = reader.read_exact(&mut crlf);
        if host.stream_chunk(stream, buf) == STREAM_FLOW_CANCELLED {
            return false;
        }
    }
}

fn pump_plain(host: &HostCalls, stream: u64, reader: &mut BufReader<TcpStream>) -> bool {
    let mut buf = [0u8; 4096];
    loop {
        match reader.read(&mut buf) {
            Ok(0) => return true,
            Ok(n) => {
                if host.stream_chunk(stream, buf[..n].to_vec()) == STREAM_FLOW_CANCELLED {
                    return false;
                }
            }
            Err(_) => return false,
        }
    }
}

fn read_text(stream: &mut ByteStream, expected: Option<usize>) -> String {
    let mut body = Vec::new();
    while expected.is_none_or(|n| body.len() < n) {
        match block_on(stream.next_chunk()).expect("chunk") {
            Some(chunk) => body.extend(chunk),
            None => break,
        }
    }
    String::from_utf8(body).expect("utf8")
}

#[test]
fn loopback_http_stream_delivers_chunks_cancels_on_drop_and_keeps_error_and_redirect_statuses() {
    let (base, release, reports) = serve();
    let host = Arc::new(HostCalls::default());
    let driver = spawn_loopback_host(host.clone());
    let mut transport = AndroidHttpTransport::new(host.clone());
    let open = |transport: &mut AndroidHttpTransport, path: &str| {
        block_on(transport.open_stream(RawHttpRequest {
            method: ApiHttpMethod::Get,
            url: format!("{base}{path}"),
            headers: vec![("Authorization".into(), "Bearer token".into())],
            body: None,
            credentials_mode: CredentialsMode::Omit,
        }))
        .expect("open")
    };

    let mut stream = open(&mut transport, "/chunks");
    assert_eq!(stream.status, 200);
    assert_eq!(stream.header("content-type"), Some("text/event-stream"));
    // `two` is not written until after `one` is read.
    assert_eq!(read_text(&mut stream, Some(3)), "one");
    release.send(()).expect("release");
    assert_eq!(read_text(&mut stream, None), "two");

    let mut stream = open(&mut transport, "/hang");
    assert_eq!(read_text(&mut stream, Some(3)), "one");
    stream.cancel();
    assert_eq!(reports.recv().expect("close"), "closed");

    for (path, status, location, body) in [
        ("/fail", 500, None, "nope"),
        ("/redirect", 302, Some("/landed"), ""),
    ] {
        let mut stream = open(&mut transport, path);
        assert_eq!(stream.status, status, "{path}");
        assert_eq!(stream.header("location"), location, "{path}");
        assert_eq!(read_text(&mut stream, None), body, "{path}");
    }
    assert!(reports.try_recv().is_err(), "redirect target not requested");

    host.close();
    driver.join().expect("driver");
}

#[test]
fn stream_backpressure_pending_drop_and_close_behave_deterministically() {
    let host = Arc::new(HostCalls::default());
    let mut transport = AndroidHttpTransport::new(host.clone());

    // Dropping open_stream future before headers arrive posts HttpStreamCancel.
    {
        let mut fut = transport.open_stream(RawHttpRequest {
            method: ApiHttpMethod::Post,
            url: "https://app.affine.pro/api/stream".into(),
            headers: Vec::new(),
            body: Some(b"{}".to_vec()),
            credentials_mode: CredentialsMode::Omit,
        });
        assert!(futures::executor::block_on(futures::future::poll_fn(
            |cx| { std::task::Poll::Ready(fut.as_mut().poll(cx).is_pending()) }
        )));
    }
    let (_, open_call) = host.try_next().expect("open");
    let HostCallKind::HttpStreamOpen { stream, .. } = open_call else {
        panic!("expected HttpStreamOpen");
    };
    assert_eq!(
        host.try_next().map(|(_, k)| k),
        Some(HostCallKind::HttpStreamCancel { stream })
    );

    // Backpressure: > HIGH returns Pause, draining to <= LOW posts HttpStreamResume.
    let pending = host
        .open_stream(
            "GET",
            "https://app.affine.pro/api/stream".into(),
            Vec::new(),
            None,
        )
        .expect("open");
    let HostCallKind::HttpStreamOpen { stream, .. } = host.try_next().expect("open").1 else {
        panic!("expected open");
    };
    assert!(host.stream_head(
        stream,
        200,
        vec![("Content-Type".into(), "text/plain".into())]
    ));
    let mut body = block_on(pending.into_stream()).expect("stream");
    assert_eq!(body.header("content-type"), Some("text/plain"));
    let quarter = ChunkQueue::LOW;
    let flows: Vec<i32> = (0..6)
        .map(|_| host.stream_chunk(stream, vec![b'a'; quarter]))
        .collect();
    assert_eq!(
        flows,
        [
            STREAM_FLOW_KEEP,
            STREAM_FLOW_KEEP,
            STREAM_FLOW_KEEP,
            STREAM_FLOW_KEEP,
            STREAM_FLOW_PAUSE,
            STREAM_FLOW_KEEP,
        ]
    );
    for _ in 0..5 {
        let chunk = block_on(body.next_chunk()).expect("ok").expect("chunk");
        assert_eq!(chunk.len(), quarter);
    }
    assert_eq!(
        host.try_next().map(|(_, k)| k),
        Some(HostCallKind::HttpStreamResume { stream })
    );

    // Closing host fails remaining stream reads with TransientNetwork.
    let _ = block_on(body.next_chunk()).expect("last buffered chunk");
    host.close();
    assert_eq!(
        block_on(body.next_chunk()),
        Err(RemoteError::TransientNetwork)
    );
}

#[test]
fn byte_stream_port_isolates_account_bearers_and_maps_non_2xx_statuses() {
    let _guard = active_cloud_test_guard();
    let dir = temp_files_dir("stream-port-isolation");
    let keystore = FakeKeystore::default();
    let alice = scope("https://app.affine.pro", "alice");
    let bob = scope("https://app.affine.pro", "bob");
    let charlie = scope("https://app.affine.pro", "charlie");

    let seed_calls = Arc::new(HostCalls::default());
    let mut vault = AndroidCredentialVault::new(seed_calls.clone(), &dir);
    let alice_rec = record(&alice, 1, 1);
    let bob_rec = record(&bob, 2, 1);
    for rec in [alice_rec, bob_rec] {
        drive(&seed_calls, vault.compare_and_swap(None, rec), |kind| {
            keystore.answer(kind)
        })
        .expect("seed");
    }

    let runtime = CloudRuntime::start(CloudConfig {
        installation_id: INSTALLATION.into(),
        device_name: Some("Pixel".into()),
        files_dir: dir.clone(),
    })
    .expect("runtime");
    let host = runtime.host().clone();
    let seen_auth: Arc<Mutex<Vec<(String, Option<String>, Option<String>)>>> = Arc::default();
    let seen_clone = seen_auth.clone();
    let driver = thread::spawn(move || {
        let mut reply_idx = 0usize;
        let replies: Vec<(i64, Vec<(String, String)>, Vec<Vec<u8>>)> = vec![
            (
                200,
                vec![("Content-Type".into(), "text/event-stream".into())],
                vec![b"data: alice\n\n".to_vec()],
            ),
            (
                200,
                vec![("Content-Type".into(), "text/event-stream".into())],
                vec![b"data: bob\n\n".to_vec()],
            ),
            (
                403,
                Vec::new(),
                vec![br#"{"name":"ACTION_FORBIDDEN"}"#.to_vec()],
            ),
            (429, vec![("Retry-After".into(), "3".into())], Vec::new()),
            (503, Vec::new(), Vec::new()),
            (302, vec![("Location".into(), "/other".into())], Vec::new()),
        ];
        while let Some((id, kind)) = host.next() {
            match kind {
                HostCallKind::Seal { .. } | HostCallKind::Open { .. } => {
                    if let Some(reply) = keystore.answer(&kind) {
                        host.complete(id, reply);
                    }
                }
                HostCallKind::HttpStreamOpen {
                    stream,
                    url,
                    headers,
                    ..
                } => {
                    let find = |name: &str| {
                        headers
                            .iter()
                            .find(|(k, _)| k.eq_ignore_ascii_case(name))
                            .map(|(_, v)| v.clone())
                    };
                    seen_clone.lock().expect("seen").push((
                        url,
                        find("authorization"),
                        find("cookie"),
                    ));
                    let (status, hdrs, chunks) = replies[reply_idx].clone();
                    reply_idx += 1;
                    if host.stream_head(stream, status, hdrs) {
                        for chunk in chunks {
                            if host.stream_chunk(stream, chunk) == STREAM_FLOW_CANCELLED {
                                break;
                            }
                        }
                        host.stream_end(stream, true);
                    }
                }
                _ => {}
            }
        }
    });

    assert!(runtime.send(CloudCommand::Restore, NOW));
    let req = || StreamRequest {
        method: StreamMethod::Post,
        path: "/api/items".into(),
        headers: vec![
            ("Authorization".into(), "Bearer injected".into()),
            ("Cookie".into(), "sid=evil".into()),
        ],
        body: Some(b"{}".to_vec()),
    };
    let mut port = runtime.byte_stream_port();
    let mut s_alice = block_on(port.open_stream(&alice, req())).expect("alice stream");
    assert_eq!(read_text(&mut s_alice, None), "data: alice\n\n");

    let mut s_bob = block_on(port.open_stream(&bob, req())).expect("bob stream");
    assert_eq!(read_text(&mut s_bob, None), "data: bob\n\n");

    // Unsigned account sends no HTTP request at all.
    assert_eq!(
        block_on(port.open_stream(&charlie, req())).err(),
        Some(RemoteError::SessionExpired)
    );

    // Non-2xx status mappings.
    for expected in [
        RemoteError::PermissionRevoked,
        RemoteError::RateLimited {
            retry_after_ms: Some(3_000),
        },
        RemoteError::TransientNetwork,
        RemoteError::Protocol("Remote request failed".into()),
    ] {
        assert_eq!(
            block_on(port.open_stream(&alice, req())).err(),
            Some(expected)
        );
    }

    let seen = seen_auth.lock().expect("seen").clone();
    assert_eq!(seen.len(), 6);
    assert_eq!(
        seen[0],
        (
            "https://app.affine.pro/api/items".into(),
            Some("Bearer access-1".into()),
            None,
        )
    );
    assert_eq!(
        seen[1],
        (
            "https://app.affine.pro/api/items".into(),
            Some("Bearer access-2".into()),
            None,
        )
    );

    runtime.close();
    driver.join().expect("driver");
    let _ = std::fs::remove_dir_all(&dir);
}
