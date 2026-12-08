// SPDX-License-Identifier: MIT
//! A per-user activation channel. The listener accepts only bounded launch
//! messages. The test-control protocol is never dispatched on this channel.

use std::{
    collections::VecDeque,
    fs::TryLockError,
    io::{self, Read, Write},
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use ring::{
    digest,
    rand::{SecureRandom, SystemRandom},
};
use serde::{Deserialize, Serialize};

use super::activation::Launch;

#[cfg(windows)]
#[path = "instance/windows.rs"]
mod platform;
#[cfg(unix)]
#[path = "instance/unix.rs"]
mod platform;

const DEADLINE: Duration = Duration::from_secs(4);
const POLL: Duration = Duration::from_millis(10);
const MAX_BYTES: usize = 256 * 1024;
const MAX_RECEIPTS: usize = 1024;
const ACCEPTED: u8 = 1;
const REFUSED: u8 = 0;
const VERSION: u8 = 1;

type Nonce = [u8; 16];

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Handoff<'a> {
    id: Nonce,
    launch: std::borrow::Cow<'a, Launch>,
}

fn nonce() -> io::Result<Nonce> {
    let mut id = [0; 16];
    SystemRandom::new()
        .fill(&mut id)
        .map_err(|_| io::Error::other("OS random source failed"))?;
    Ok(id)
}

fn key(identity: impl AsRef<[u8]>) -> String {
    use std::fmt::Write;
    let digest = digest::digest(&digest::SHA256, identity.as_ref());
    let mut key = String::with_capacity(32);
    for byte in &digest.as_ref()[..16] {
        write!(key, "{byte:02x}").expect("write to string");
    }
    key
}

pub(crate) enum Election {
    Primary(Primary),
    Forwarded,
}

/// Drop the listener before releasing the lock so a replacement never loses
/// its socket to cleanup by the preceding primary.
pub(crate) struct Primary {
    listener: platform::Listener,
    _lock: std::fs::File,
    generation: Nonce,
}

pub(crate) fn elect(identity: &str, launch: &Launch) -> io::Result<Election> {
    elect_at(&platform::runtime_dir()?, identity, launch)
}

fn elect_at(dir: &Path, identity: &str, launch: &Launch) -> io::Result<Election> {
    platform::private_dir(dir)?;
    let base = dir.join(key(identity));
    let lock = platform::open_lock(&base.with_extension("lock"))?;
    let message = serde_json::to_vec(&Handoff {
        id: nonce()?,
        launch: std::borrow::Cow::Borrowed(launch),
    })?;
    if message.len() > MAX_BYTES || !launch.cwd.is_absolute() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid launch size or working directory",
        ));
    }

    let deadline = Instant::now() + DEADLINE;
    let mut sent_to = None;
    loop {
        match lock.try_lock() {
            Ok(()) => {
                if sent_to.is_some() {
                    return Err(io::Error::other(
                        "primary exited before confirming the launch",
                    ));
                }
                let generation = nonce()?;
                return Ok(Election::Primary(Primary {
                    listener: platform::listen(&base, &generation)?,
                    _lock: lock,
                    generation,
                }));
            }
            Err(TryLockError::Error(e)) => return Err(e),
            Err(TryLockError::WouldBlock) => {}
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "primary did not confirm the launch",
            ));
        }
        match platform::client(&base, remaining)
            .and_then(|stream| forward(stream, &message, &mut sent_to))
        {
            Ok(()) => return Ok(Election::Forwarded),
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::NotFound
                        | io::ErrorKind::ConnectionRefused
                        | io::ErrorKind::ConnectionReset
                        | io::ErrorKind::BrokenPipe
                        | io::ErrorKind::UnexpectedEof
                        | io::ErrorKind::WouldBlock
                        | io::ErrorKind::TimedOut
                ) =>
            {
                thread::sleep(POLL)
            }
            Err(e) => return Err(e),
        }
    }
}

fn forward(
    (mut stream, expected): (impl Read + Write, Option<Nonce>),
    message: &[u8],
    sent_to: &mut Option<Nonce>,
) -> io::Result<()> {
    let mut version = [0];
    stream.read_exact(&mut version)?;
    if version != [VERSION] {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "incompatible instance channel",
        ));
    }
    let mut generation = [0; 16];
    stream.read_exact(&mut generation)?;
    if expected.is_some_and(|expected| expected != generation) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "instance server identity mismatch",
        ));
    }
    if sent_to.is_some_and(|previous| previous != generation) {
        return Err(io::Error::other(
            "primary changed before confirming the launch",
        ));
    }
    *sent_to = Some(generation);
    stream.write_all(&(message.len() as u32).to_be_bytes())?;
    stream.write_all(message)?;
    let mut status = [0];
    stream.read_exact(&mut status)?;
    if status != [ACCEPTED] {
        return Err(io::Error::other("primary refused the launch"));
    }
    Ok(())
}

pub(crate) struct Server {
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl Primary {
    /// The callback must enqueue and return promptly. Only an accepted event
    /// receives a positive acknowledgement.
    pub(crate) fn serve(
        self,
        mut submit: impl FnMut(Launch) -> bool + Send + 'static,
    ) -> io::Result<Server> {
        let stop = Arc::new(AtomicBool::new(false));
        let stopping = stop.clone();
        let worker = thread::Builder::new()
            .name("oxreact-instance".into())
            .spawn(move || {
                // Keep the entire primary (including its lock) until the loop exits.
                let primary = self;
                let mut receipts = VecDeque::new();
                while !stopping.load(Ordering::Acquire) {
                    match primary.listener.accept() {
                        Ok(Some(stream)) => {
                            let _ = receive(
                                stream,
                                &primary.generation,
                                &stopping,
                                &mut receipts,
                                &mut submit,
                            );
                        }
                        Ok(None) => {}
                        Err(e) if e.kind() == io::ErrorKind::WouldBlock => thread::sleep(POLL),
                        Err(e) => {
                            eprintln!("oxreact-runtime: instance listener: {e}");
                            break;
                        }
                    }
                }
            })?;
        Ok(Server {
            stop,
            worker: Some(worker),
        })
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn read_until(
    stream: &mut impl Read,
    mut buf: &mut [u8],
    deadline: Instant,
    stop: &AtomicBool,
) -> io::Result<()> {
    while !buf.is_empty() {
        if stop.load(Ordering::Acquire) || Instant::now() >= deadline {
            return Err(io::ErrorKind::TimedOut.into());
        }
        match stream.read(buf) {
            Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
            Ok(n) => buf = &mut buf[n..],
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::Interrupted
                        | io::ErrorKind::WouldBlock
                        | io::ErrorKind::TimedOut
                ) => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

fn receive(
    mut stream: impl Read + Write,
    generation: &Nonce,
    stop: &AtomicBool,
    receipts: &mut VecDeque<(Instant, Nonce)>,
    submit: &mut impl FnMut(Launch) -> bool,
) -> io::Result<()> {
    stream.write_all(&[VERSION])?;
    stream.write_all(generation)?;
    let deadline = Instant::now() + DEADLINE;
    let mut length = [0; 4];
    read_until(&mut stream, &mut length, deadline, stop)?;
    let length = u32::from_be_bytes(length) as usize;
    if length > MAX_BYTES {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut body = vec![0; length];
    read_until(&mut stream, &mut body, deadline, stop)?;
    let message: Handoff = serde_json::from_slice(&body)?;
    let now = Instant::now();
    while receipts
        .front()
        .is_some_and(|(at, _)| now.duration_since(*at) > DEADLINE * 2)
    {
        receipts.pop_front();
    }
    let duplicate = receipts.iter().any(|(_, id)| id == &message.id);
    let accepted = duplicate
        || (receipts.len() < MAX_RECEIPTS
            && message.launch.cwd.is_absolute()
            && submit(message.launch.into_owned()));
    if accepted && !duplicate {
        receipts.push_back((now, message.id));
    }
    stream.write_all(&[if accepted { ACCEPTED } else { REFUSED }])
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::{
        fs,
        path::PathBuf,
        process::{Child, Command, Stdio},
        sync::mpsc,
    };

    struct Fixture(PathBuf);
    impl Fixture {
        fn new() -> Self {
            // Darwin's per-user TMPDIR can exceed sockaddr_un.sun_path.
            #[cfg(target_os = "macos")]
            let root = Path::new("/tmp").to_owned();
            #[cfg(not(target_os = "macos"))]
            let root = std::env::temp_dir();
            let dir = root.join(key(format!("{:?}", nonce().unwrap())));
            platform::private_dir(&dir).unwrap();
            Self(dir)
        }
        fn primary(&self) -> Primary {
            match elect_at(&self.0, "test", &self.launch()).unwrap() {
                Election::Primary(primary) => primary,
                Election::Forwarded => panic!("expected primary"),
            }
        }
        fn launch(&self) -> Launch {
            Launch {
                cwd: self.0.clone(),
                argv: vec!["notes://open/one".into()],
            }
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.0).unwrap();
        }
    }

    #[test]
    fn a_different_server_generation_never_receives_the_launch_body() {
        let mut greeting = vec![VERSION];
        greeting.extend_from_slice(&[3; 16]);
        let mut stream = io::Cursor::new(greeting.clone());
        let mut sent_to = None;
        let err = forward(
            (&mut stream, Some([4; 16])),
            b"private argument",
            &mut sent_to,
        )
        .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(stream.into_inner(), greeting);
        assert!(sent_to.is_none());
    }

    #[test]
    fn retry_is_acknowledged_once_and_full_queue_refuses() {
        let fixture = Fixture::new();
        let (sender, receiver) = mpsc::sync_channel(1);
        let server = fixture
            .primary()
            .serve(move |message| sender.try_send(message).is_ok())
            .unwrap();
        let base = fixture.0.join(key("test"));
        let message =
            serde_json::to_vec(&json!({"id": nonce().unwrap(), "launch": fixture.launch()}))
                .unwrap();
        let mut sent_to = None;
        for _ in 0..2 {
            let deadline = Instant::now() + DEADLINE;
            let client = loop {
                match platform::client(&base, deadline.saturating_duration_since(Instant::now())) {
                    Err(e)
                        if e.kind() == io::ErrorKind::WouldBlock && Instant::now() < deadline =>
                    {
                        thread::sleep(POLL)
                    }
                    result => break result.unwrap(),
                }
            };
            forward(client, &message, &mut sent_to).unwrap();
        }
        assert!(elect_at(&fixture.0, "test", &fixture.launch()).is_err());
        assert_eq!(receiver.try_iter().collect::<Vec<_>>(), [fixture.launch()]);
        drop(server);
        assert!(!base.with_extension(platform::ENDPOINT_EXTENSION).exists());
        drop(fixture.primary());
    }

    struct ChildGuard(Child);
    impl Drop for ChildGuard {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    #[test]
    fn simultaneous_processes_forward_and_a_crashed_owner_can_be_replaced() {
        let fixture = Fixture::new();
        let spawn = || {
            ChildGuard(
                Command::new(std::env::current_exe().unwrap())
                    .args(["--exact", "shell::instance::tests::child_process"])
                    .env("OX_TEST_INSTANCE_DIR", &fixture.0)
                    .stdout(Stdio::null())
                    .spawn()
                    .unwrap(),
            )
        };
        let children = [spawn(), spawn(), spawn()];
        let ready = fixture.0.join("received");
        let limit = Instant::now() + Duration::from_secs(12);
        while !ready.exists() && Instant::now() < limit {
            thread::sleep(POLL);
        }
        assert!(
            ready.is_file(),
            "one elected primary must receive two launches"
        );
        // The owning process remains alive with a bound socket. Kill it without running Drop.
        drop(children);
        let base = fixture.0.join(key("test"));
        assert!(base.with_extension(platform::ENDPOINT_EXTENSION).exists());
        drop(fixture.primary());
        assert!(!base.with_extension(platform::ENDPOINT_EXTENSION).exists());
    }

    #[test]
    fn child_process() {
        let Some(dir) = std::env::var_os("OX_TEST_INSTANCE_DIR").map(PathBuf::from) else {
            return;
        };
        let launch = Launch {
            cwd: dir.clone(),
            argv: vec!["notes://open/one".into()],
        };
        if let Election::Primary(primary) = elect_at(&dir, "test", &launch).unwrap() {
            let (sender, receiver) = mpsc::channel();
            let _server = primary
                .serve(move |message| sender.send(message).is_ok())
                .unwrap();
            for _ in 0..2 {
                assert_eq!(receiver.recv_timeout(DEADLINE * 2).unwrap(), launch);
            }
            fs::write(dir.join("received"), "two").unwrap();
            thread::sleep(Duration::from_secs(15)); // Parent normally kills this process.
        }
    }

    #[test]
    fn stale_cleanup_preserves_unexpected_files() {
        let fixture = Fixture::new();
        let path = fixture
            .0
            .join(key("test"))
            .with_extension(platform::ENDPOINT_EXTENSION);
        fs::write(&path, "keep").unwrap();
        assert!(elect_at(&fixture.0, "test", &fixture.launch()).is_err());
        assert_eq!(fs::read_to_string(path).unwrap(), "keep");
    }
}
