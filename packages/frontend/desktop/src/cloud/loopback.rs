//! Receive an OAuth callback for one pending desktop sign-in.

use std::{
    io,
    net::{Ipv4Addr, SocketAddrV4},
    time::Duration,
};

use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    time::timeout,
};

const CALLBACK_PATH: &str = "/auth-callback";
const MAX_REQUEST: usize = 8192;

pub struct DesktopOAuthListener {
    listener: TcpListener,
    authority: String,
    runtime: tokio::runtime::Handle,
}

pub struct DesktopOAuthCallback {
    pub code: String,
    pub state: String,
}

impl DesktopOAuthListener {
    pub fn bind(runtime: tokio::runtime::Handle) -> io::Result<Self> {
        let listener = std::net::TcpListener::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0))?;
        listener.set_nonblocking(true)?;
        let authority = listener.local_addr()?.to_string();
        let listener = {
            let _entered = runtime.enter();
            TcpListener::from_std(listener)?
        };
        Ok(Self {
            listener,
            authority,
            runtime,
        })
    }

    pub fn redirect_uri(&self) -> String {
        format!("http://{}{CALLBACK_PATH}", self.authority)
    }

    /// Wait for the one callback that belongs to this sign-in. Drop the future to cancel it.
    pub async fn receive(self, expected_state: &str) -> io::Result<DesktopOAuthCallback> {
        let runtime = self.runtime.clone();
        let state = expected_state.to_owned();
        let mut accept = runtime.spawn(async move { self.receive_on_runtime(&state).await });
        let _abort = AbortOnDrop(accept.abort_handle());
        (&mut accept).await.map_err(io::Error::other)?
    }

    async fn receive_on_runtime(self, expected_state: &str) -> io::Result<DesktopOAuthCallback> {
        if expected_state.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "missing sign-in state",
            ));
        }
        loop {
            let (mut stream, _) = self.listener.accept().await?;
            let received = timeout(Duration::from_secs(2), read_request(&mut stream)).await;
            let callback = received
                .ok()
                .and_then(Result::ok)
                .and_then(|request| parse_request(&request, &self.authority, expected_state));
            let (status, message) = if callback.is_some() {
                ("200 OK", "Sign-in received. You can close this window.")
            } else {
                ("400 Bad Request", "This sign-in link is invalid.")
            };
            let response = format!(
                "HTTP/1.1 {status}\r\nContent-Type: text/plain; charset=utf-8\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{message}",
                message.len()
            );
            let _ = timeout(
                Duration::from_secs(2),
                stream.write_all(response.as_bytes()),
            )
            .await;
            if let Some(callback) = callback {
                return Ok(callback);
            }
        }
    }
}

struct AbortOnDrop(tokio::task::AbortHandle);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

async fn read_request(stream: &mut TcpStream) -> io::Result<String> {
    let mut request = Vec::new();
    let mut chunk = [0; 512];
    while request.len() < MAX_REQUEST {
        let size = stream.read(&mut chunk).await?;
        request.extend_from_slice(&chunk[..size]);
        if let Some(end) = request.windows(4).position(|bytes| bytes == b"\r\n\r\n")
            && end + 4 <= MAX_REQUEST
        {
            return String::from_utf8(request[..end].to_vec())
                .map_err(|_| io::Error::from(io::ErrorKind::InvalidData));
        }
        if size == 0 {
            break;
        }
    }
    Err(io::Error::from(io::ErrorKind::InvalidData))
}

fn parse_request(
    request: &str,
    authority: &str,
    expected_state: &str,
) -> Option<DesktopOAuthCallback> {
    let mut lines = request.split("\r\n");
    let mut line = lines.next()?.split(' ');
    if line.next()? != "GET" {
        return None;
    }
    let (path, query) = line.next()?.split_once('?')?;
    if path != CALLBACK_PATH
        || !matches!(line.next()?, "HTTP/1.1" | "HTTP/1.0")
        || line.next().is_some()
    {
        return None;
    }
    let mut hosts = lines
        .filter_map(|line| line.split_once(':'))
        .filter(|(name, _)| name.eq_ignore_ascii_case("host"));
    if hosts.next()?.1.trim() != authority || hosts.next().is_some() {
        return None;
    }
    let mut code = None;
    let mut state = None;
    for pair in query.split('&') {
        let (key, value) = pair.split_once('=')?;
        match decode(key)?.as_str() {
            "code" if code.is_none() => code = Some(decode(value)?),
            "state" if state.is_none() => state = Some(decode(value)?),
            "code" | "state" | "error" => return None,
            _ => {}
        }
    }
    let state = state?;
    let code = code.filter(|code| !code.is_empty())?;
    (state == expected_state).then_some(DesktopOAuthCallback { code, state })
}

fn decode(value: &str) -> Option<String> {
    let mut decoded = Vec::with_capacity(value.len());
    let mut bytes = value.bytes();
    while let Some(byte) = bytes.next() {
        let byte = match byte {
            b'%' => {
                let high = char::from(bytes.next()?).to_digit(16)? as u8;
                let low = char::from(bytes.next()?).to_digit(16)? as u8;
                high << 4 | low
            }
            b'+' => b' ',
            byte => byte,
        };
        if byte.is_ascii_control() {
            return None;
        }
        decoded.push(byte);
    }
    String::from_utf8(decoded).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_callback_matches_the_path_host_and_single_state() {
        let good = "GET /auth-callback?state=s%2B1&code=x HTTP/1.1\r\nHost: 127.0.0.1:42";
        assert_eq!(
            parse_request(good, "127.0.0.1:42", "s+1").map(|c| c.code),
            Some("x".into())
        );
        for (before, after) in [
            ("/auth-callback", "/other"),
            ("127.0.0.1:42", "example.com"),
            ("state=s%2B1", "state=other"),
            ("&code=x", "&code=x&state=s%2B1"),
            ("&code=x", "&code=%00"),
        ] {
            assert!(parse_request(&good.replace(before, after), "127.0.0.1:42", "s+1").is_none());
        }
    }
}
