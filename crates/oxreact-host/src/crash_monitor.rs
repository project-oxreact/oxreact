// SPDX-License-Identifier: MIT
//! Out-of-process native dump capture. The helper owns its private IPC
//! directory. An inherited pipe ties its lifetime to the monitored process.

use crash_handler::CrashHandler;
use minidumper::{Client, LoopAction, Server, ServerHandler, SocketName};
use oxreact_native::crash::{self, CrashApp, CrashReports};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File},
    io::{self, BufRead, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, Command, Stdio},
    sync::{
        Arc, Condvar, Mutex, Once, OnceLock, Weak,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};
use tempfile::NamedTempFile;

const MAX_DUMP: u64 = 64 * 1024 * 1024;
struct Supervisor {
    stop: mpsc::Sender<()>,
    deadline: Arc<OnceLock<Instant>>,
    done: mpsc::Receiver<()>,
    worker: thread::JoinHandle<()>,
}
static SETUP: Mutex<Option<Supervisor>> = Mutex::new(None);
// Shutdown can interrupt a helper even while setup still owns its handshake.
static CHILD: Mutex<Weak<Mutex<Child>>> = Mutex::new(Weak::new());
static READY: Condvar = Condvar::new();
static MONITOR: Mutex<Option<Monitor>> = Mutex::new(None);

#[derive(Serialize, Deserialize)]
struct Parent {
    peer: Peer,
    pid: u32,
    started_at: u64,
    app: CrashApp,
    directory: PathBuf,
}

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
struct Peer {
    protocol: u32,
    image: String,
}

impl Peer {
    fn local() -> io::Result<Self> {
        // Stripped images without a linker identity use a streaming digest,
        // computed only once per process and outside the crashing thread.
        static IMAGE: OnceLock<String> = OnceLock::new();
        let image = match (crash::runtime_build_id(), IMAGE.get()) {
            (Some(id), _) => id.to_owned(),
            (_, Some(id)) => id.clone(),
            _ => {
                #[cfg(target_os = "linux")]
                let path = Path::new("/proc/self/exe");
                #[cfg(not(target_os = "linux"))]
                let path = std::env::current_exe()?;
                let mut file = File::open(path)?;
                let mut hash = ring::digest::Context::new(&ring::digest::SHA256);
                let mut block = [0; 32768];
                loop {
                    let n = file.read(&mut block)?;
                    if n == 0 {
                        break;
                    }
                    hash.update(&block[..n]);
                }
                let id: String = hash
                    .finish()
                    .as_ref()
                    .iter()
                    .map(|b| format!("{b:02x}"))
                    .collect();
                IMAGE.get_or_init(|| id).clone()
            }
        };
        Ok(Self { protocol: 1, image })
    }

    fn verify(&self, remote: &Self) -> io::Result<()> {
        if self == remote {
            Ok(())
        } else {
            Err(io::Error::other(
                "incompatible crash monitor protocol or image",
            ))
        }
    }
}

/// Inherited stdin is held open until the signal handler has detached.
struct Monitor {
    handler: Option<CrashHandler>,
    pipe: Option<ChildStdin>,
    child: Arc<Mutex<Child>>,
    _endpoint: Endpoint,
    shutdown: Arc<OnceLock<Instant>>,
    store: &'static CrashReports,
}
struct Endpoint(PathBuf);
impl Drop for Endpoint {
    fn drop(&mut self) {
        // Only remove the endpoint this parent exclusively created.
        let _ = fs::remove_file(self.0.join("server").join("ipc"));
        let _ = fs::remove_file(self.0.join("server").join("annotations.json"));
        let _ = fs::remove_file(self.0.join("server").join("ready"));
        let _ = fs::remove_dir(self.0.join("server"));
        let _ = fs::remove_dir(&self.0);
    }
}
impl Drop for Monitor {
    fn drop(&mut self) {
        drop(self.handler.take());
        self.store.clear_monitor_annotations();
        drop(self.pipe.take());
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline.min(*self.shutdown.get().unwrap_or(&deadline)) {
            if self
                .child
                .lock()
                .unwrap()
                .try_wait()
                .ok()
                .flatten()
                .is_some()
            {
                return;
            }
            thread::sleep(Duration::from_millis(10));
        }
        let _ = self.child.lock().unwrap().kill();
        // Keep the handle available to shutdown while waiting for OS teardown.
        while matches!(self.child.lock().unwrap().try_wait(), Ok(None)) {
            thread::sleep(Duration::from_millis(10));
        }
    }
}
pub(crate) struct Lifetime;
impl Drop for Lifetime {
    fn drop(&mut self) {
        if let Some(supervisor) = SETUP.lock().unwrap().take() {
            let deadline = Instant::now() + Duration::from_secs(2);
            let _ = supervisor.deadline.set(deadline);
            let _ = supervisor.stop.send(());
            // A stuck OS service or storage operation cannot hold app shutdown.
            if supervisor
                .done
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .is_ok()
            {
                let _ = supervisor.worker.join();
            } else if let Some(child) = CHILD.lock().unwrap().upgrade() {
                let _ = child.lock().unwrap().kill();
            }
        }
    }
}

pub(crate) fn after_first_frame() {
    static FIRST: Once = Once::new();
    FIRST.call_once(|| {
        let Some(store) = crash::current().filter(|s| s.directory().is_some()) else {
            return;
        };
        let (stop, requests) = mpsc::channel();
        let (finished, done) = mpsc::channel();
        let deadline = Arc::new(OnceLock::new());
        let shutdown = deadline.clone();
        match thread::Builder::new()
            .name("oxreact-crash-supervisor".into())
            .spawn(move || {
                supervise(store, requests, shutdown);
                let _ = finished.send(());
            }) {
            Ok(worker) => {
                *SETUP.lock().unwrap() = Some(Supervisor {
                    stop,
                    worker,
                    deadline,
                    done,
                })
            }
            Err(e) => eprintln!("oxreact: crash helper setup: {e}"),
        }
    });
}

fn supervise(
    store: &'static CrashReports,
    stop: mpsc::Receiver<()>,
    shutdown: Arc<OnceLock<Instant>>,
) {
    let mut delay = Duration::from_millis(250);
    loop {
        if stop.try_recv() != Err(mpsc::TryRecvError::Empty) {
            break;
        }
        let alive = {
            let mut current = MONITOR.lock().unwrap();
            current
                .as_mut()
                .is_some_and(|monitor| matches!(monitor.child.lock().unwrap().try_wait(), Ok(None)))
        };
        if alive {
            if stop.recv_timeout(Duration::from_millis(250)) != Err(mpsc::RecvTimeoutError::Timeout)
            {
                break;
            }
            continue;
        }
        // Detach on the same thread that registered the alternate signal stack.
        let old = MONITOR.lock().unwrap().take();
        drop(old);
        let attempt = {
            let _span = oxreact_gpu::StartupSpan::new("crash-monitor-ready");
            attach(store, shutdown.clone())
        };
        match attempt {
            Ok(monitor) => {
                *MONITOR.lock().unwrap() = Some(monitor);
                READY.notify_all();
                delay = Duration::from_millis(250);
            }
            Err(e) => {
                eprintln!("oxreact: native crash monitor unavailable: {e}");
            }
        }
        if stop.recv_timeout(delay) != Err(mpsc::RecvTimeoutError::Timeout) {
            break;
        }
        delay = (delay * 2).min(Duration::from_secs(4));
    }
    let current = MONITOR.lock().unwrap().take();
    drop(current);
}

fn ipc_dir(token: &str) -> io::Result<PathBuf> {
    if token.len() != 32 || !token.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(io::Error::other("invalid crash monitor endpoint"));
    }
    #[cfg(unix)]
    let base = PathBuf::from("/tmp");
    #[cfg(windows)]
    let base = std::env::temp_dir();
    Ok(base.join(format!("oxc-{token}")))
}

fn attach(store: &'static CrashReports, shutdown: Arc<OnceLock<Instant>>) -> io::Result<Monitor> {
    use ring::rand::SecureRandom;
    let mut bytes = [0u8; 16];
    ring::rand::SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| io::Error::other("system randomness unavailable"))?;
    let token = bytes.iter().map(|b| format!("{b:02x}")).collect::<String>();
    let dir = ipc_dir(&token)?;
    let builder = &mut fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(&dir)?;
    let endpoint = Endpoint(dir.clone());
    #[cfg(target_os = "linux")]
    let executable = Path::new("/proc/self/exe");
    #[cfg(not(target_os = "linux"))]
    let executable = std::env::current_exe()?;
    let mut child = Command::new(executable)
        .args(["--crash-monitor", &token])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()?;
    let pipe = child.stdin.take();
    let child = Arc::new(Mutex::new(child));
    *CHILD.lock().unwrap() = Arc::downgrade(&child);
    let mut monitor = Monitor {
        handler: None,
        pipe,
        child,
        _endpoint: endpoint,
        shutdown: shutdown.clone(),
        store,
    };
    let pipe = monitor
        .pipe
        .as_mut()
        .ok_or_else(|| io::Error::other("missing helper pipe"))?;
    let peer = Peer::local()?;
    serde_json::to_writer(
        &mut *pipe,
        &Parent {
            peer: Peer {
                protocol: peer.protocol,
                image: peer.image.clone(),
            },
            pid: std::process::id(),
            started_at: store.started_at(),
            app: store.app().clone(),
            directory: store.directory().unwrap().into(),
        },
    )?;
    pipe.write_all(b"\n")?;
    let deadline = Instant::now() + Duration::from_secs(4);
    let socket = dir.join("server").join("ipc");
    let client = loop {
        if shutdown.get().is_some() {
            return Err(io::Error::from(io::ErrorKind::Interrupted));
        }
        let ready = dir.join("server").join("ready");
        match File::open(ready) {
            Ok(file) => peer.verify(&serde_json::from_reader(file.take(4096))?)?,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                if Instant::now() >= deadline || monitor.child.lock().unwrap().try_wait()?.is_some()
                {
                    return Err(io::Error::other("missing crash monitor handshake"));
                }
                thread::sleep(Duration::from_millis(5));
                continue;
            }
            Err(e) => return Err(e),
        }
        let attempt = deadline.min(Instant::now() + Duration::from_millis(250));
        match Client::with_deadline(SocketName::from(socket.as_path()), attempt) {
            Ok(client) => break client,
            Err(e)
                if Instant::now() >= deadline
                    || monitor.child.lock().unwrap().try_wait()?.is_some() =>
            {
                return Err(io::Error::other(e));
            }
            Err(_) => thread::sleep(Duration::from_millis(5)),
        }
    };
    store.monitor_annotations(dir.join("server").join("annotations.json"))?;
    if shutdown.get().is_some() {
        return Err(io::Error::from(io::ErrorKind::Interrupted));
    }
    let event = Box::new(crate::crash_signal::Event(client));
    #[cfg(target_os = "linux")]
    let handler = CrashHandler::attach_with_ptracer(event, monitor.child.lock().unwrap().id());
    #[cfg(not(target_os = "linux"))]
    let handler = CrashHandler::attach(event);
    monitor.handler = Some(handler.map_err(io::Error::other)?);
    Ok(monitor)
}

pub(crate) fn forced_fault() -> Result<serde_json::Value, crate::HostError> {
    let (monitor, _) = READY
        .wait_timeout_while(MONITOR.lock().unwrap(), Duration::from_secs(5), |monitor| {
            monitor.is_none()
        })
        .unwrap();
    let Some(_handler) = monitor.as_ref().and_then(|m| m.handler.as_ref()) else {
        return Err(crate::failure(
            "ControlError",
            "native crash capture is not ready",
        ));
    };
    #[cfg(target_os = "linux")]
    {
        rustix::process::kill_process(rustix::process::getpid(), rustix::process::Signal::SEGV)
            .map_err(|e| crate::failure("ControlError", e))?;
    }
    // macOS forwards SIGABRT through its installed Mach exception handler.
    #[cfg(target_os = "macos")]
    std::process::abort();
    #[cfg(windows)]
    {
        _handler.simulate_exception(Some(crash_handler::ExceptionCode::Segv as i32));
        std::process::exit(101);
    }
    #[cfg(target_os = "linux")]
    Ok(serde_json::json!({"ok":true}))
}

struct Handler {
    store: CrashReports,
    pid: u32,
    started_at: u64,
    annotations: PathBuf,
    pending: Mutex<Option<NamedTempFile>>,
}
impl ServerHandler for Handler {
    fn create_minidump_file(&self) -> io::Result<(File, PathBuf)> {
        let tmp = NamedTempFile::new_in(self.store.prepare_directory()?)?;
        let out = (tmp.reopen()?, tmp.path().to_owned());
        *self.pending.lock().unwrap() = Some(tmp);
        Ok(out)
    }
    fn on_minidump_created(
        &self,
        result: Result<minidumper::MinidumpBinary, minidumper::Error>,
    ) -> LoopAction {
        self.publish(result).0
    }
    fn publish(
        &self,
        result: Result<minidumper::MinidumpBinary, minidumper::Error>,
    ) -> (LoopAction, minidumper::Publication) {
        let result = (|| {
            let mut dump = result.map_err(io::Error::other)?;
            if dump.file.metadata()?.len() > MAX_DUMP {
                return Err(io::Error::other("minidump exceeds 64 MiB"));
            }
            let (tid, code) = exception(&mut dump.file)?;
            drop(dump);
            let file = self
                .pending
                .lock()
                .unwrap()
                .take()
                .ok_or_else(|| io::Error::other("missing minidump"))?;
            self.store.publish_dump(
                self.pid,
                self.started_at,
                tid,
                code,
                &self.annotations,
                file,
            )
        })();
        let status = match result {
            Ok(()) => minidumper::Publication::Dump,
            Err(e) => {
                eprintln!("oxreact: could not save native dump: {e}");
                drop(self.pending.lock().unwrap().take());
                match self
                    .store
                    .publish_minimal_fault(self.pid, self.started_at, &self.annotations)
                {
                    Ok(()) => minidumper::Publication::Minimal,
                    Err(error) => {
                        eprintln!("oxreact: could not publish minimal native report: {error}");
                        minidumper::Publication::Failed
                    }
                }
            }
        };
        (LoopAction::Exit, status)
    }
    fn on_message(&self, _: u32, _: Vec<u8>) {}
    fn on_client_disconnected(&self, n: usize) -> LoopAction {
        if n == 0 {
            LoopAction::Exit
        } else {
            LoopAction::Continue
        }
    }
}

// MINIDUMP_HEADER points to 12-byte MINIDUMP_DIRECTORY entries. The exception
// stream starts with the faulting thread ID, alignment, then the exception code.
fn exception(file: &mut File) -> io::Result<(u32, u32)> {
    fn word(b: &[u8]) -> u32 {
        u32::from_le_bytes(b[..4].try_into().unwrap())
    }
    file.rewind()?;
    let mut header = [0; 32];
    file.read_exact(&mut header)?;
    if &header[..4] != b"MDMP" {
        return Err(io::Error::other("invalid dump header"));
    }
    file.seek(SeekFrom::Start(word(&header[12..]) as u64))?;
    let mut entry = [0; 12];
    for _ in 0..word(&header[8..]).min(256) {
        file.read_exact(&mut entry)?;
        if word(&entry) == 6 && word(&entry[4..]) >= 12 {
            file.seek(SeekFrom::Start(word(&entry[8..]) as u64))?;
            file.read_exact(&mut entry)?;
            return Ok((word(&entry), word(&entry[8..])));
        }
    }
    Err(io::Error::other("missing minidump exception stream"))
}

pub(crate) fn serve(token: &str) -> io::Result<()> {
    let dir = ipc_dir(token)?;
    let mut line = String::new();
    io::stdin().lock().take(32 * 1024).read_line(&mut line)?;
    if !line.ends_with('\n') {
        return Err(io::Error::other("missing crash monitor owner"));
    }
    let parent: Parent = serde_json::from_str(&line)?;
    let peer = Peer::local()?;
    peer.verify(&parent.peer)?;
    // Only the first helper may bind or unlink sockets in the parent endpoint.
    fs::create_dir(dir.join("server"))?;
    let _cleanup = Cleanup(&dir);
    let socket = dir.join("server").join("ipc");
    let mut server =
        Server::with_name(SocketName::from(socket.as_path())).map_err(io::Error::other)?;
    let mut ready = NamedTempFile::new_in(dir.join("server"))?;
    serde_json::to_writer(&mut ready, &peer)?;
    ready.persist(dir.join("server").join("ready"))?;
    let shutdown = Arc::new(AtomicBool::new(false));
    let owner = shutdown.clone();
    thread::Builder::new()
        .name("oxreact-monitor-owner".into())
        .spawn(move || {
            let mut byte = [0];
            let _ = io::stdin().read(&mut byte);
            owner.store(true, Ordering::Release);
        })?;
    let handler = Handler {
        store: CrashReports::new(Some(parent.directory), parent.app, Instant::now()),
        pid: parent.pid,
        started_at: parent.started_at,
        annotations: dir.join("server").join("annotations.json"),
        pending: Mutex::default(),
    };
    server
        .run(Box::new(handler), &shutdown, None)
        .map_err(io::Error::other)
}
struct Cleanup<'a>(&'a Path);
impl Drop for Cleanup<'_> {
    fn drop(&mut self) {
        let _ = fs::remove_file(self.0.join("server").join("annotations.json"));
        let _ = fs::remove_file(self.0.join("server").join("ready"));
        let _ = fs::remove_dir(self.0.join("server"));
        let _ = fs::remove_dir(self.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn publication_requires_matching_protocol_and_image() {
        let peer = Peer::local().unwrap();
        assert!(!peer.image.is_empty());
        assert!(peer.verify(&Peer::local().unwrap()).is_ok());
        assert!(
            peer.verify(&Peer {
                protocol: peer.protocol + 1,
                image: peer.image.clone()
            })
            .is_err()
        );
        assert!(
            peer.verify(&Peer {
                protocol: peer.protocol,
                image: String::new()
            })
            .is_err()
        );
    }

    #[test]
    fn oversized_dump_is_deleted_and_acknowledged_as_a_minimal_report() {
        let root = tempfile::tempdir().unwrap();
        let app = CrashApp {
            name: "fixture".into(),
            identifier: "test.limit".into(),
            version: None,
        };
        let store = CrashReports::new(Some(root.path().to_owned()), app.clone(), Instant::now());
        let temp = NamedTempFile::new_in(store.prepare_directory().unwrap()).unwrap();
        let path = temp.path().to_owned();
        let file = temp.reopen().unwrap();
        file.set_len(MAX_DUMP + 1).unwrap();
        let handler = Handler {
            started_at: store.started_at(),
            store,
            pid: std::process::id(),
            annotations: root.path().join("annotations.json"),
            pending: Mutex::new(Some(temp)),
        };
        let (_, status) = handler.publish(Ok(minidumper::MinidumpBinary {
            file,
            path: path.clone(),
            contents: None,
        }));
        assert_eq!(status, minidumper::Publication::Minimal);
        assert!(!path.exists());
        drop(handler);
        let reader = CrashReports::new(Some(root.path().to_owned()), app, Instant::now());
        let reports = reader.pending().unwrap();
        assert_eq!(reports.len(), 1);
        assert!(reports[0].minidump.is_none());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn helper_registration_rejects_the_any_ptracer_sentinel() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ipc");
        let _server = Server::with_name(path.as_path().into()).unwrap();
        let client = Client::with_name(path.as_path().into()).unwrap();
        let event = Box::new(crate::crash_signal::Event(client));
        assert!(matches!(CrashHandler::attach_with_ptracer(event, u32::MAX),
            Err(crash_handler::Error::Io(e)) if e.kind() == io::ErrorKind::InvalidInput));
    }
}
