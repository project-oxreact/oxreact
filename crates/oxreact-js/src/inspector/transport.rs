// SPDX-License-Identifier: MIT

use std::{
    io,
    net::{SocketAddr, TcpListener as StdListener},
    sync::Arc,
    thread,
    time::Duration,
};

use futures_util::{SinkExt, StreamExt};
use oxreact_types::pack::runtime_hooks::RuntimeHooks;
use serde_json::{Value, json};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::{Semaphore, oneshot},
    time::timeout,
};
use tokio_tungstenite::{
    WebSocketStream,
    tungstenite::{
        Message,
        handshake::{
            machine::TryParse,
            server::{Request, create_response, write_response},
        },
        protocol::{Role, WebSocketConfig},
    },
};

use super::{InspectorRegistry, MAX_MESSAGE, SocketSession};

const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_HEADER: usize = 16 * 1024;

#[derive(Debug)]
pub struct InspectorServer {
    registry: InspectorRegistry,
    stop: Option<oneshot::Sender<()>>,
    thread: Option<thread::JoinHandle<()>>,
}

impl InspectorServer {
    pub fn bind(addr: SocketAddr) -> io::Result<Self> {
        if RuntimeHooks::current() == RuntimeHooks::Disabled {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "developer hooks are disabled",
            ));
        }
        if !addr.ip().is_loopback() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "inspector requires a loopback address",
            ));
        }
        let listener = StdListener::bind(addr)?;
        listener.set_nonblocking(true)?;
        let registry = InspectorRegistry::new(listener.local_addr()?);
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let listener = {
            let _guard = runtime.enter();
            TcpListener::from_std(listener)?
        };
        let (stop, stopped) = oneshot::channel();
        let targets = registry.clone();
        let thread = thread::Builder::new()
            .name("oxreact-inspector".into())
            .spawn(move || {
                runtime.block_on(serve(listener, targets, stopped));
            })?;
        Ok(Self {
            registry,
            stop: Some(stop),
            thread: Some(thread),
        })
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.registry.addr
    }
    pub fn registry(&self) -> InspectorRegistry {
        self.registry.clone()
    }
}

impl Drop for InspectorServer {
    fn drop(&mut self) {
        // Drop the sender before join so accept wakes even on an idle listener.
        {
            let mut registry = self.registry.state.lock().unwrap();
            registry.closed = true;
            for target in registry.targets.values() {
                target.signal.close();
            }
            registry.targets.clear();
        }
        self.stop.take();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

async fn serve(
    listener: TcpListener,
    registry: InspectorRegistry,
    mut stop: oneshot::Receiver<()>,
) {
    let capacity = Arc::new(Semaphore::new(64));
    loop {
        tokio::select! {
            biased;
            _ = &mut stop => break,
            incoming = listener.accept() => {
                let Ok((stream, _)) = incoming else {
                    // Accept can fail transiently, e.g. when file descriptors run out.
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    continue;
                };
                let Ok(permit) = capacity.clone().try_acquire_owned() else { continue };
                let registry = registry.clone();
                tokio::spawn(async move {
                    let _permit = permit;
                    if let Ok(Ok(Some((socket, session)))) = timeout(HANDSHAKE_TIMEOUT, handshake(stream, registry)).await {
                        exchange(socket, session).await;
                    }
                });
            }
        }
    }
}

type Connection = (WebSocketStream<TcpStream>, SocketSession);

async fn handshake(
    mut stream: TcpStream,
    registry: InspectorRegistry,
) -> io::Result<Option<Connection>> {
    // Use tungstenite's HTTP parser for discovery and upgrades, preserving any
    // WebSocket bytes already read past the header.
    let mut bytes = Vec::new();
    let mut chunk = [0; 2048];
    let (end, request) = loop {
        let read = stream.read(&mut chunk).await?;
        if read == 0 {
            return Ok(None);
        }
        bytes.extend_from_slice(&chunk[..read]);
        match Request::try_parse(&bytes) {
            Ok(Some((end, request))) if end <= MAX_HEADER => break (end, request),
            Ok(None) if bytes.len() < MAX_HEADER => continue,
            _ => return http_reply(&mut stream, 400, Value::Null).await,
        }
    };
    if !allowed(&request, registry.addr) {
        return http_reply(&mut stream, 403, Value::Null).await;
    }
    let path = request.uri().path();
    match path {
        "/json/version" => {
            let version = json!({
                "Browser": concat!("Oxreact/", env!("CARGO_PKG_VERSION")),
                "Protocol-Version": "1.3",
                "V8-Version": v8::V8::get_version(),
            });
            return http_reply(&mut stream, 200, version).await;
        }
        "/json" | "/json/list" => return http_reply(&mut stream, 200, registry.list()).await,
        _ => {}
    }
    let Some(id) = path
        .strip_prefix('/')
        .filter(|id| id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit()))
    else {
        return http_reply(&mut stream, 404, Value::Null).await;
    };
    let Ok(response) = create_response(&request) else {
        return http_reply(&mut stream, 400, Value::Null).await;
    };
    let session = match registry.attach(id) {
        Ok(session) => session,
        Err(status) => return http_reply(&mut stream, status, Value::Null).await,
    };
    let mut header = Vec::new();
    write_response(&mut header, &response).map_err(io::Error::other)?;
    stream.write_all(&header).await?;
    let config = WebSocketConfig::default()
        .max_frame_size(Some(MAX_MESSAGE))
        .max_message_size(Some(MAX_MESSAGE));
    let socket = WebSocketStream::from_partially_read(
        stream,
        bytes.split_off(end),
        Role::Server,
        Some(config),
    )
    .await;
    Ok(Some((socket, session)))
}

fn allowed(request: &Request, addr: SocketAddr) -> bool {
    let mut hosts = request.headers().get_all("host").iter();
    let Some(host) = hosts.next().and_then(|h| h.to_str().ok()) else {
        return false;
    };
    if hosts.next().is_some()
        || !(host == addr.to_string()
            || host.eq_ignore_ascii_case(&format!("localhost:{}", addr.port())))
    {
        return false;
    }
    let mut origins = request.headers().get_all("origin").iter();
    match origins.next() {
        None => true,
        Some(origin) => origins.next().is_none() && origin == "devtools://devtools",
    }
}

async fn http_reply(
    stream: &mut TcpStream,
    status: u16,
    body: Value,
) -> io::Result<Option<Connection>> {
    let code = tokio_tungstenite::tungstenite::http::StatusCode::from_u16(status).unwrap();
    let body = body.to_string();
    let header = format!(
        "HTTP/1.1 {code}\r\nContent-Type: application/json\r\nCache-Control: no-store\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(header.as_bytes()).await?;
    stream.write_all(body.as_bytes()).await?;
    Ok(None)
}

async fn exchange(mut socket: WebSocketStream<TcpStream>, mut session: SocketSession) {
    let mut cancelled = session.cancelled.clone();
    let work = async {
        loop {
            tokio::select! {
                frame = socket.next() => match frame {
                    Some(Ok(Message::Text(text))) => {
                        if !session.incoming.send(text.to_string()) { break; }
                        session.target.notify();
                    }
                    Some(Ok(Message::Ping(_))) => if socket.flush().await.is_err() { break; },
                    Some(Ok(Message::Pong(_))) => {},
                    Some(Ok(Message::Close(_))) => {
                        let _ = socket.flush().await;
                        break;
                    }
                    _ => break,
                },
                reply = session.replies.recv() => {
                    let Some(reply) = reply else { break };
                    if socket.send(Message::Text(reply.text.into())).await.is_err() { break; }
                }
            }
        }
    };
    tokio::select! {
        _ = cancelled.wait_for(|closed| *closed) => {}
        _ = work => {}
    }
}
