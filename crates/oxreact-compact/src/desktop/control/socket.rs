// SPDX-License-Identifier: MIT
//! Inherited pipes or a private same-user Linux socket. The UI and document
//! threads never perform controller I/O.
#[cfg(target_os = "linux")]
use std::{
    fs::{self, DirBuilder, Permissions},
    io::BufReader,
    net::Shutdown,
    os::unix::{
        fs::{DirBuilderExt, MetadataExt, PermissionsExt},
        net::{UnixListener, UnixStream},
    },
    path::PathBuf,
};
use std::{
    io::{self, BufRead, Read, Write},
    path::Path,
    sync::{Arc, Mutex, mpsc},
    thread,
    time::{Duration, Instant},
};

use serde_json::{Value, json};

use super::{Result, message};

const MAX_REQUEST: u64 = 16 << 20;

#[cfg(target_os = "linux")]
struct Bound {
    listener: UnixListener,
    path: PathBuf,
    identity: (u64, u64),
}

#[cfg(target_os = "linux")]
impl Bound {
    fn bind(path: &Path) -> io::Result<Self> {
        // Publish an already-private socket atomically. Never unlink an
        // existing path, including a live application or a stale symlink.
        let private = path.with_file_name(format!(
            ".o{:x}",
            getrandom::u32().map_err(|e| io::Error::other(e.to_string()))?
        ));
        DirBuilder::new().mode(0o700).create(&private)?;
        let staging = private.join("s");
        let result = (|| {
            let listener = UnixListener::bind(&staging)?;
            fs::set_permissions(&staging, Permissions::from_mode(0o600))?;
            let stat = fs::symlink_metadata(&staging)?;
            fs::hard_link(&staging, path)?;
            Ok(Self {
                listener,
                path: path.into(),
                identity: (stat.dev(), stat.ino()),
            })
        })();
        let _ = fs::remove_file(staging);
        let _ = fs::remove_dir(private);
        result
    }

    fn accept(&self) -> io::Result<UnixStream> {
        loop {
            let (socket, _) = self.listener.accept()?;
            let peer = rustix::net::sockopt::socket_peercred(&socket)?;
            if peer.uid == rustix::process::geteuid() {
                return Ok(socket);
            }
        }
    }
}

#[cfg(target_os = "linux")]
impl Drop for Bound {
    fn drop(&mut self) {
        if fs::symlink_metadata(&self.path).is_ok_and(|s| (s.dev(), s.ino()) == self.identity) {
            let _ = fs::remove_file(&self.path);
        }
    }
}

pub(in crate::desktop) struct Call {
    pub method: String,
    pub params: Value,
    pub received: Instant,
    reply: Option<mpsc::Sender<Result<Value>>>,
}

impl Call {
    pub fn respond(mut self, value: Result<Value>) {
        if let Some(reply) = self.reply.take() {
            let _ = reply.send(value);
        }
    }

    pub fn acknowledge(&mut self) {
        if let Some(reply) = self.reply.take() {
            let _ = reply.send(Ok(Value::Null));
        }
    }
}

#[derive(Default)]
struct Connection {
    closed: bool,
    #[cfg(target_os = "linux")]
    reader: Option<UnixStream>,
    pending: Option<mpsc::Sender<Result<Value>>>,
}

pub(in crate::desktop) struct Server {
    #[cfg(target_os = "linux")]
    bound: Option<Arc<Bound>>,
    state: Arc<Mutex<Connection>>,
    thread: Option<thread::JoinHandle<io::Result<()>>>,
}

impl Server {
    pub fn fail(&self, error: &str) {
        if let Some(reply) = self.state.lock().unwrap().pending.take() {
            let _ = reply.send(Err(error.to_owned()));
        }
    }

    pub fn start(
        path: &Path,
        request: impl Fn(Call) -> bool + Send + 'static,
        closed: impl FnOnce() + Send + 'static,
    ) -> Result<Self> {
        #[cfg(target_os = "linux")]
        let bound = (path != Path::new("-"))
            .then(|| Bound::bind(path).map(Arc::new))
            .transpose()
            .map_err(|e| format!("test-control {}: {e}", path.display()))?;
        #[cfg(not(target_os = "linux"))]
        if path != Path::new("-") {
            return Err("only inherited pipes are supported".into());
        }
        let state = Arc::new(Mutex::new(Connection::default()));
        #[cfg(target_os = "linux")]
        let listener = bound.clone();
        let connection = state.clone();
        let thread = thread::Builder::new()
            .name("compact-control".into())
            .spawn(move || {
                #[cfg(target_os = "linux")]
                if let Some(listener) = listener {
                    let result = listener
                        .accept()
                        .and_then(|stream| serve(stream, &connection, request));
                    if let Err(error) = &result
                        && !connection.lock().unwrap().closed
                    {
                        eprintln!("oxreact-compact test control: {error}");
                    }
                    closed();
                    return result;
                }
                let result = serve_io(io::stdin().lock(), io::stdout(), &connection, request);
                closed();
                result
            })
            .map_err(message)?;
        Ok(Self {
            #[cfg(target_os = "linux")]
            bound,
            state,
            thread: Some(thread),
        })
    }

    /// After EOF or app.quit, wait for the final reply before exiting.
    pub fn finish(mut self) -> Result<()> {
        if let Some(worker) = self.thread.take() {
            worker
                .join()
                .map_err(|_| "control thread panicked")?
                .map_err(message)?;
        }
        Ok(())
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        #[cfg(target_os = "linux")]
        if let Some(bound) = &self.bound {
            let _ = rustix::net::shutdown(&bound.listener, rustix::net::Shutdown::Both);
        }
        {
            let mut state = self.state.lock().unwrap();
            state.closed = true;
            if let Some(reply) = state.pending.take() {
                let _ = reply.send(Err("window closed".into()));
            }
            #[cfg(target_os = "linux")]
            if let Some(stream) = state.reader.take() {
                let _ = stream.shutdown(Shutdown::Read);
            }
        }
        // A fatal startup error can leave the inherited input pipe blocked
        // on its parent. There is no socket to interrupt on that path.
        #[cfg(target_os = "linux")]
        if self.bound.is_some()
            && let Some(thread) = self.thread.take()
        {
            let _ = thread.join();
        }
    }
}

#[cfg(target_os = "linux")]
fn serve(
    stream: UnixStream,
    state: &Mutex<Connection>,
    request: impl Fn(Call) -> bool,
) -> io::Result<()> {
    stream.set_write_timeout(Some(Duration::from_secs(3)))?;
    {
        let mut conn = state.lock().unwrap();
        if conn.closed {
            return Ok(());
        }
        conn.reader = Some(stream.try_clone()?);
    }
    serve_io(BufReader::new(stream.try_clone()?), stream, state, request)
}

fn serve_io(
    mut reader: impl BufRead,
    mut stream: impl Write,
    state: &Mutex<Connection>,
    request: impl Fn(Call) -> bool,
) -> io::Result<()> {
    loop {
        let mut line = Vec::new();
        if reader
            .by_ref()
            .take(MAX_REQUEST)
            .read_until(b'\n', &mut line)?
            == 0
        {
            return Ok(());
        }
        let received = Instant::now();
        if line.last() != Some(&b'\n') {
            return Err(io::Error::other("truncated or oversized request"));
        }
        let Ok(mut rpc) = serde_json::from_slice::<Value>(&line) else {
            writeln!(
                stream,
                "{}",
                json!({"jsonrpc":"2.0","id":null,"error":{"code":-32700,"message":"invalid JSON"}})
            )?;
            stream.flush()?;
            continue;
        };
        let id = &rpc["id"];
        if rpc["jsonrpc"] != "2.0"
            || !(id.is_string() || id.is_number())
            || !rpc["method"].is_string()
            || !(rpc["params"].is_null() || rpc["params"].is_object())
            || !rpc["windowId"].is_null()
        {
            writeln!(
                stream,
                "{}",
                json!({"jsonrpc":"2.0","id":id,"error":{"code":-32600,"message":"invalid request or unsupported window"}})
            )?;
            stream.flush()?;
            continue;
        }
        let (tx, rx) = mpsc::channel();
        {
            let mut conn = state.lock().unwrap();
            if conn.closed {
                return Ok(());
            }
            conn.pending = Some(tx.clone());
        }
        let quit = rpc["method"] == "app.quit";
        let call = Call {
            received,
            method: rpc["method"].as_str().unwrap().into(),
            params: rpc["params"].take(),
            reply: Some(tx),
        };
        if !request(call) {
            return Ok(());
        }
        // Leave time to report a bounded DX12 software fence failure
        // rather than closing the pipe underneath the pending RPC.
        let timeout = if cfg!(windows) { 150 } else { 60 };
        let result = rx
            .recv_timeout(Duration::from_secs(timeout))
            .map_err(io::Error::other)?;
        state.lock().unwrap().pending = None;
        let mut response = json!({"jsonrpc":"2.0","id":rpc["id"]});
        match result {
            Ok(value) => response["result"] = value,
            Err(error) => response["error"] = json!({"code":-32000,"message":error}),
        }
        writeln!(stream, "{response}")?;
        stream.flush()?;
        if quit {
            return Ok(());
        }
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires Linux Unix-domain sockets"]
    fn publishes_once_and_never_unlinks_a_replacement() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("control");
        let server = Bound::bind(&path).unwrap();
        assert_eq!(fs::symlink_metadata(&path).unwrap().mode() & 0o777, 0o600);
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
        assert!(Bound::bind(&path).is_err());
        let stream = UnixStream::connect(&path).unwrap();
        let accepted = server.accept().unwrap();
        assert_eq!(
            rustix::net::sockopt::socket_peercred(&accepted)
                .unwrap()
                .uid,
            rustix::process::geteuid()
        );
        drop(stream);
        fs::rename(&path, dir.path().join("prior")).unwrap();
        fs::write(&path, b"replacement").unwrap();
        drop(server);
        assert_eq!(fs::read(path).unwrap(), b"replacement");
    }

    #[test]
    #[ignore = "requires Linux Unix-domain sockets"]
    fn cancellation_releases_accept_and_incomplete_requests() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("control");
        for connect in [false, true] {
            let server = Server::start(&path, |_| panic!("partial message"), || {}).unwrap();
            let mut socket = connect.then(|| UnixStream::connect(&path).unwrap());
            if let Some(s) = &mut socket {
                s.write_all(b"{").unwrap();
            }
            drop(server);
            assert!(!path.exists());
        }
    }

    #[test]
    #[ignore = "requires Linux Unix-domain sockets"]
    fn rpc_errors_are_recoverable_and_do_not_route_to_another_window() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("control");
        let _server = Server::start(
            &path,
            |call| {
                assert_eq!(call.method, "app.quit");
                call.respond(Ok(Value::Null));
                true
            },
            || {},
        )
        .unwrap();
        let mut socket = UnixStream::connect(&path).unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        let mut replies = BufReader::new(socket.try_clone().unwrap()).lines();
        writeln!(socket, "not json").unwrap();
        writeln!(
            socket,
            "{}",
            json!({"id":1,"jsonrpc":"2.0","method":"dom.eval","windowId":"2"})
        )
        .unwrap();
        writeln!(
            socket,
            "{}",
            json!({"id":2,"jsonrpc":"2.0","method":"app.quit","params":{}})
        )
        .unwrap();
        for code in [-32700, -32600] {
            let response: Value = serde_json::from_str(&replies.next().unwrap().unwrap()).unwrap();
            assert_eq!(response["error"]["code"], code);
        }
        let response: Value = serde_json::from_str(&replies.next().unwrap().unwrap()).unwrap();
        assert_eq!(response, json!({"jsonrpc":"2.0","id":2,"result":null}));
    }
}

#[cfg(test)]
mod pipe_tests {
    use super::*;

    #[test]
    fn inherited_protocol_timestamps_before_dispatch_and_flushes_quit_once() {
        let input = concat!(
            "invalid\n",
            "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"input.key\",\"windowId\":2}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"input.wheel\"}\r\n",
            "{\"jsonrpc\":\"2.0\",\"id\":\"end\",\"method\":\"app.quit\"}\n",
            "must not be read\n"
        );
        let start = Instant::now();
        let state = Mutex::new(Connection::default());
        let mut out = Vec::new();
        serve_io(input.as_bytes(), &mut out, &state, |mut call| {
            assert!((start..=Instant::now()).contains(&call.received));
            match call.method.as_str() {
                "input.wheel" => {
                    call.acknowledge();
                    call.respond(Err("already acknowledged".into()));
                }
                "app.quit" => call.respond(Ok(Value::Null)),
                method => panic!("unexpected request {method}"),
            }
            true
        })
        .unwrap();
        let replies: Vec<Value> = out
            .lines()
            .map(|line| serde_json::from_str(&line.unwrap()).unwrap())
            .collect();
        assert_eq!(replies.len(), 4);
        assert_eq!(replies[0]["error"]["code"], -32700);
        assert_eq!(replies[1]["error"]["code"], -32600);
        assert_eq!(replies[2], json!({"jsonrpc":"2.0","id":2,"result":null}));
        assert_eq!(
            replies[3],
            json!({"jsonrpc":"2.0","id":"end","result":null})
        );
        assert!(state.lock().unwrap().pending.is_none());
    }

    #[test]
    fn eof_and_truncated_input_never_enqueue_a_partial_call() {
        let state = Mutex::new(Connection::default());
        let unexpected = |_| panic!("unexpected control call");
        serve_io(&b""[..], io::sink(), &state, unexpected).unwrap();
        let err = serve_io(&b"{\"id\":1"[..], io::sink(), &state, unexpected).unwrap_err();
        assert!(err.to_string().contains("truncated"));
        assert!(state.lock().unwrap().pending.is_none());
    }
}
