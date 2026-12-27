//! WebSockets over the system `NSURLSessionWebSocketTask`.
//!
//! The delegate reports the open. A receive block waits for each frame and asks
//! for the next one while the socket is in the task table. A close, a dropped command sender, a
//! failed send, or a close of the server removes the socket from the table and cancels its task,
//! so the blocks that are still queued find nothing and stop.

use futures::{
    StreamExt as _,
    channel::mpsc::{self, UnboundedSender},
};
use tokio::runtime::Handle;

use super::{
    macos_objc::{
        Entry, Id, Imp, Owned, TaskBlock, autoreleased, class, guarded, insert_task, msg, ns_data,
        ns_string, remove_task, rust_bytes, rust_string, session, task_id, tasks, url_request,
    },
    transport::{ByteSocket, SocketCommand, SocketEvent},
};

/// The largest frame that a socket takes. Foundation takes 1 MiB without this.
const MAX_FRAME_BYTES: isize = 64 << 20;
/// `NSURLSessionWebSocketCloseCodeNormalClosure`.
const NORMAL_CLOSURE: isize = 1000;

pub struct UrlSessionSocket {
    runtime: Handle,
}

impl UrlSessionSocket {
    pub fn new(runtime: Handle) -> Self {
        Self { runtime }
    }
}

/// Remove the socket from the task table, cancel its task, and report `reason`.
fn finish(id: u64, reason: &str) {
    if let Some(Entry::Socket { task, events }) = remove_task(id) {
        // SAFETY: the task is live; a cancel releases what the session keeps for it.
        autoreleased(|| unsafe {
            msg![
                task.id(),
                "cancelWithCloseCode:reason:",
                NORMAL_CLOSURE => isize,
                std::ptr::null_mut::<std::ffi::c_void>() => Id;
                ()
            ];
        });
        let _ = events.unbounded_send(SocketEvent::Closed(reason.into()));
    }
}

/// Closes the socket of the command loop when the loop ends or the runtime drops it.
struct Closing(u64);

impl Drop for Closing {
    fn drop(&mut self) {
        finish(self.0, "closed by client");
    }
}

/// The task of a socket that is still in the task table.
fn live_task(id: u64) -> Option<Owned> {
    match tasks().as_ref()?.get(&id)? {
        Entry::Socket { task, .. } => Some(task.clone()),
        Entry::Http { .. } | Entry::Stream { .. } => None,
    }
}

/// Ask for the next frame of socket `id`.
fn receive(id: u64) {
    let Some(task) = live_task(id) else { return };
    // SAFETY: `received` takes the block, a message, and an error, as the handler does.
    let invoke = unsafe {
        std::mem::transmute::<unsafe extern "C" fn(*const TaskBlock, Id, Id), Imp>(received)
    };
    let block = TaskBlock::new(invoke, id);
    // SAFETY: the task copies the block before the call returns.
    autoreleased(|| unsafe {
        msg![
            task.id(),
            "receiveMessageWithCompletionHandler:",
            &raw const block => *const TaskBlock;
            ()
        ];
    });
}

unsafe extern "C" fn received(block: *const TaskBlock, message: Id, error: Id) {
    guarded(|| {
        // SAFETY: Foundation calls the copy of the block that `receive` made.
        let id = unsafe { (*block).task };
        if !error.is_null() || message.is_null() {
            // SAFETY: `closeCode` is an `NSInteger` property of the task; 0 means that no
            // close frame came.
            let closed = live_task(id)
                .is_some_and(|task| unsafe { msg![task.id(), "closeCode"; isize] } != 0);
            return finish(
                id,
                if closed {
                    "closed by server"
                } else {
                    "connection lost"
                },
            );
        }
        // SAFETY: `message` is an `NSURLSessionWebSocketMessage`: type 0 holds data and type
        // 1 holds a string.
        let event = unsafe {
            match msg![message, "type"; isize] {
                0 => SocketEvent::Binary(rust_bytes(msg![message, "data"; Id])),
                _ => {
                    SocketEvent::Text(rust_string(msg![message, "string"; Id]).unwrap_or_default())
                }
            }
        };
        let delivered = match tasks().as_ref().and_then(|all| all.get(&id)) {
            Some(Entry::Socket { events, .. }) => events.unbounded_send(event).is_ok(),
            _ => return,
        };
        if delivered {
            receive(id);
        } else {
            finish(id, "closed by client");
        }
    });
}

unsafe extern "C" fn sent(block: *const TaskBlock, error: Id) {
    guarded(|| {
        if !error.is_null() {
            // SAFETY: Foundation calls the copy of the block that `send` made.
            finish(unsafe { (*block).task }, "send failed");
        }
    });
}

/// Send one frame on socket `id`. Frames go out in the order of these calls.
fn send(id: u64, command: &SocketCommand) {
    let Some(task) = live_task(id) else { return };
    autoreleased(|| {
        let message = match command {
            SocketCommand::Text(text) => ns_string(text).map(|text| (text, "text")),
            SocketCommand::Binary(bytes) => ns_data(bytes).map(|bytes| (bytes, "data")),
            SocketCommand::Close => None,
        };
        let Some((payload, kind)) = message else {
            return finish(id, "send failed");
        };
        // SAFETY: each call follows the Foundation signature of its selector with live
        // objects, and the task copies the block before the call returns.
        unsafe {
            let allocated: Id = msg![class("NSURLSessionWebSocketMessage\0"), "alloc"; Id];
            let message = if kind == "text" {
                msg![allocated, "initWithString:", payload.id() => Id; Id]
            } else {
                msg![allocated, "initWithData:", payload.id() => Id; Id]
            };
            let Some(message) = Owned::from_owned(message) else {
                return finish(id, "send failed");
            };
            let invoke =
                std::mem::transmute::<unsafe extern "C" fn(*const TaskBlock, Id), Imp>(sent);
            let block = TaskBlock::new(invoke, id);
            msg![
                task.id(),
                "sendMessage:completionHandler:",
                message.id() => Id,
                &raw const block => *const TaskBlock;
                ()
            ];
        }
    });
}

fn open_task(url: &str, headers: &[(String, String)]) -> Option<Owned> {
    if !(url.starts_with("wss://") || url.starts_with("ws://")) {
        return None;
    }
    let session = session()?;
    autoreleased(|| {
        let request = url_request(url, headers)?;
        // SAFETY: the request has a ws or wss URL, which a WebSocket task takes.
        unsafe {
            let task = Owned::retain(msg![
                session,
                "webSocketTaskWithRequest:",
                request.id() => Id;
                Id
            ])?;
            msg![task.id(), "setMaximumMessageSize:", MAX_FRAME_BYTES => isize; ()];
            Some(task)
        }
    })
}

impl ByteSocket for UrlSessionSocket {
    fn open(
        &self,
        url: String,
        headers: Vec<(String, String)>,
        events: UnboundedSender<SocketEvent>,
    ) -> UnboundedSender<SocketCommand> {
        let (commands, mut received) = mpsc::unbounded::<SocketCommand>();
        let Some(task) = open_task(&url, &headers) else {
            let _ = events.unbounded_send(SocketEvent::Closed("invalid socket URL".into()));
            return commands;
        };
        // SAFETY: `task` is a live task.
        let id = unsafe { task_id(task.id()) };
        insert_task(
            id,
            Entry::Socket {
                task: task.clone(),
                events,
            },
        );
        // SAFETY: `task` is a live task.
        autoreleased(|| unsafe { msg![task.id(), "resume"; ()] });
        receive(id);
        // A runtime that shuts down drops this future without running it to its end; the guard
        // still closes the socket.
        let closing = Closing(id);
        self.runtime.spawn(async move {
            let _closing = closing;
            while let Some(command) = received.next().await {
                if command == SocketCommand::Close {
                    break;
                }
                send(id, &command);
            }
        });
        commands
    }
}

#[cfg(test)]
mod tests {
    use std::{net::TcpListener, sync::mpsc as std_mpsc, thread};

    use futures::executor::block_on;
    use tokio_tungstenite::tungstenite::{self, Message};

    use super::*;

    /// A loopback WebSocket server for one client. It echoes each frame, answers the text `bye`
    /// with `last` and a close frame, and reports how the client went.
    fn serve() -> (String, std_mpsc::Receiver<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let url = format!(
            "ws://{}/socket.io/",
            listener.local_addr().expect("address")
        );
        let (report, reports) = std_mpsc::channel();
        thread::spawn(move || {
            let Ok((stream, _)) = listener.accept() else {
                return;
            };
            let Ok(mut socket) = tungstenite::accept(stream) else {
                return;
            };
            loop {
                let message = match socket.read() {
                    Ok(Message::Text(text)) if text.as_str() == "bye" => {
                        let _ = socket.send(Message::text("last"));
                        let _ = socket.close(None);
                        let _ = socket.flush();
                        continue;
                    }
                    Ok(message @ (Message::Text(_) | Message::Binary(_))) => message,
                    Ok(Message::Close(_)) | Err(_) => break,
                    Ok(_) => continue,
                };
                if socket.send(message).is_err() {
                    break;
                }
            }
            let _ = report.send("client gone".to_owned());
        });
        (url, reports)
    }

    fn open(
        sockets: &UrlSessionSocket,
        url: &str,
    ) -> (
        UnboundedSender<SocketCommand>,
        mpsc::UnboundedReceiver<SocketEvent>,
    ) {
        let (events, received) = mpsc::unbounded();
        let commands = sockets.open(
            url.to_owned(),
            vec![("Authorization".into(), "Bearer token".into())],
            events,
        );
        (commands, received)
    }

    fn next(events: &mut mpsc::UnboundedReceiver<SocketEvent>) -> Option<SocketEvent> {
        block_on(events.next())
    }

    #[test]
    fn a_socket_carries_text_and_binary_frames_in_order_and_ends_with_one_close() {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .expect("runtime");
        let sockets = UrlSessionSocket::new(runtime.handle().clone());
        // The client closes, the server closes, and the client drops its commands.
        for ending in ["close", "bye", "drop"] {
            let (url, reports) = serve();
            let (commands, mut events) = open(&sockets, &url);
            assert_eq!(next(&mut events), Some(SocketEvent::Opened), "{ending}");
            for command in [
                SocketCommand::Text("hello".into()),
                SocketCommand::Binary(vec![1, 2, 3]),
            ] {
                commands.unbounded_send(command).expect("send");
            }
            assert_eq!(next(&mut events), Some(SocketEvent::Text("hello".into())));
            assert_eq!(next(&mut events), Some(SocketEvent::Binary(vec![1, 2, 3])));
            let reason = match ending {
                "close" => {
                    commands
                        .unbounded_send(SocketCommand::Close)
                        .expect("close");
                    "closed by client"
                }
                "bye" => {
                    commands
                        .unbounded_send(SocketCommand::Text("bye".into()))
                        .expect("bye");
                    assert_eq!(next(&mut events), Some(SocketEvent::Text("last".into())));
                    "closed by server"
                }
                _ => {
                    drop(commands);
                    "closed by client"
                }
            };
            assert_eq!(
                next(&mut events),
                Some(SocketEvent::Closed(reason.into())),
                "{ending}"
            );
            assert_eq!(
                next(&mut events),
                None,
                "{ending}: an event after the close"
            );
            assert_eq!(reports.recv().expect("report"), "client gone", "{ending}");
        }
    }

    #[test]
    fn a_socket_to_a_url_that_is_not_a_websocket_closes_at_once() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("runtime");
        let sockets = UrlSessionSocket::new(runtime.handle().clone());
        for url in ["https://app.affine.pro/", "not a url"] {
            let (_commands, mut events) = open(&sockets, url);
            assert_eq!(
                next(&mut events),
                Some(SocketEvent::Closed("invalid socket URL".into())),
                "{url}"
            );
        }
    }
}
