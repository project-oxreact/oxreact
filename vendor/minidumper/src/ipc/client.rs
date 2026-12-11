use super::{Header, SocketName, Stream};
use crate::Error;
use std::io::IoSlice;

/// Client side of the connection, which runs in the process that may (or has)
/// crashed to communicate with an external monitor process.
pub struct Client {
    socket: Stream,
    /// On Macos we need this additional mach port based client to send crash
    /// contexts, as, unfortunately, it's the best (though hopefully not only?)
    /// way to get the real info needed by the minidump writer to write the
    /// minidump
    #[cfg(target_os = "macos")]
    port: crash_context::ipc::Client,
}

impl Client {
    /// Creates a new client with the given name.
    ///
    /// # Errors
    ///
    /// The specified socket name is invalid, or a connection cannot be made
    /// with a server
    pub fn with_name<'scope>(sn: SocketName<'scope>) -> Result<Self, Error> {
        Self::with_deadline(sn, std::time::Instant::now() + std::time::Duration::from_secs(4))
    }

    /// On macOS, connecting, registering the PID and receiving its reply share one deadline.
    pub fn with_deadline(sn: SocketName<'_>, deadline: std::time::Instant) -> Result<Self, Error> {
        #[cfg(target_os = "macos")]
        let remaining = || deadline.checked_duration_since(std::time::Instant::now())
            .filter(|t| !t.is_zero())
            .ok_or(std::io::ErrorKind::TimedOut);
        #[cfg(not(target_os = "macos"))]
        let _ = deadline;
        cfg_if::cfg_if! {
            if #[cfg(any(target_os = "linux", target_os = "android"))] {
                let socket_addr = match sn {
                    SocketName::Path(path) => {
                        uds::UnixSocketAddr::from_path(path).map_err(|_err| Error::InvalidName)?
                    }
                    SocketName::Abstract(name) => {
                        uds::UnixSocketAddr::from_abstract(name).map_err(|_err| Error::InvalidName)?
                    }
                };

                let socket = Stream::connect_unix_addr(&socket_addr)?;
            } else if #[cfg(target_os = "windows")] {
                let SocketName::Path(path) = sn;
                let socket = Stream::connect(path)?;
            } else if #[cfg(target_os = "macos")] {
                let SocketName::Path(path) = sn;
                let socket = Stream::connect(path, remaining().map_err(std::io::Error::from)?)?;

                // Note that sun_path is limited to 108 characters including null,
                // while a mach port name is limited to 128 including null, so
                // the length is already effectively checked here
                let port_name = std::ffi::CString::new(path.to_str().ok_or(Error::InvalidPortName)?).map_err(|_err| Error::InvalidPortName)?;
                static LOOKUP: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
                let port = lookup_before(&LOOKUP, deadline, move || {
                    crash_context::ipc::Client::create(&port_name).map_err(Error::from)
                })?;
            } else {
                compile_error!("unimplemented target platform");
            }
        }

        #[cfg(not(target_os = "macos"))]
        limit_crash_io(&socket, std::time::Duration::from_secs(12))?;

        let s = Self {
            socket,
            #[cfg(target_os = "macos")]
            port,
        };

        #[cfg(target_os = "macos")]
        {
            // Since we aren't sending crash requests as id 0 like for other
            // platforms, we instead abuse it to send the pid of this process
            // so that the server can pair the port and the socket together
            let id_buf = std::process::id().to_ne_bytes();
            let socket = socket2::SockRef::from(&s.socket);
            socket.set_write_timeout(Some(remaining().map_err(std::io::Error::from)?))?;
            s.send_message_impl(0, &id_buf)?;
            socket.set_read_timeout(Some(remaining().map_err(std::io::Error::from)?))?;
            let mut ack = [0u8; 1];
            if s.socket.recv(&mut ack)? != 1 || ack != [1] {
                return Err(Error::ProtocolError("invalid registration acknowledgement"));
            }
        }

        Ok(s)
    }

    /// Requests that the server generate a minidump for the specified crash
    /// context. This blocks until the server has finished writing the minidump.
    ///
    /// # Linux
    ///
    /// This uses a [`crash_context::CrashContext`] by reference as the size of
    /// it can be larger than one would want in an alternate stack handler, the
    /// use of a reference allows the context to be stored outside of the stack
    /// and heap to avoid that complication, though you may of course generate
    /// one however you like.
    ///
    /// # Windows
    ///
    /// This uses a [`crash_context::CrashContext`] by reference, as
    /// the crash context internally contains pointers into this process'
    /// memory that need to stay valid for the duration of the mindump creation.
    ///
    /// # Macos
    ///
    /// It is _highly_ recommended that you suspend all threads in the current
    /// process (other than the thread that executes this method) via
    /// [`thread_suspend`](https://developer.apple.com/documentation/kernel/1418833-thread_suspend)
    /// (apologies for the terrible documentation, blame Apple) before calling
    /// this method
    pub fn request_dump(&self, crash_context: &crash_context::CrashContext) -> Result<(), Error> {
        self.request_dump_status(crash_context).map(|_| ())
    }

    /// Distinguish a committed dump from a minimal report and transport failure.
    pub fn request_dump_status(&self, crash_context: &crash_context::CrashContext) -> Result<crate::Publication, Error> {
        cfg_if::cfg_if! {
            if #[cfg(any(target_os = "linux", target_os = "android"))] {
                let crash_ctx_buffer = crash_context.as_bytes();
            } else if #[cfg(target_os = "windows")] {
                use scroll::Pwrite;
                let mut buf = [0u8; 24];
                let written = buf.pwrite(
                    super::DumpRequest {
                        exception_pointers: crash_context.exception_pointers as _,
                        process_id: crash_context.process_id,
                        thread_id: crash_context.thread_id,
                        exception_code: crash_context.exception_code,
                    },
                    0,
                )?;

                let crash_ctx_buffer = &buf[..written];
            } else if #[cfg(target_os = "macos")] {
                let ack = self.port.send_crash_context(
                    crash_context,
                    Some(std::time::Duration::from_secs(2)),
                    Some(std::time::Duration::from_secs(5))
                )?;
                crate::Publication::decode(ack)
            }
        }

        #[cfg(not(target_os = "macos"))]
        {
            self.send_message_impl(0, crash_ctx_buffer)?;

            // Wait for the server to send back an ack that it has finished
            // with the crash context
            let mut ack = [0u8; std::mem::size_of::<Header>()];
            #[cfg(any(target_os = "linux", target_os = "android"))]
            let result = {
                use std::os::fd::AsRawFd;
                use nix::sys::socket::{recv, MsgFlags};
                until(std::time::Instant::now() + std::time::Duration::from_secs(12), |remaining| {
                    self.socket.set_read_timeout(Some(remaining))?;
                    recv(self.socket.as_raw_fd(), &mut ack, MsgFlags::empty()).map_err(Into::into)
                })
            };
            #[cfg(target_os = "windows")]
            let result = self.socket.recv(&mut ack);
            let received = match result {
                Err(e) if matches!(e.kind(), std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock) =>
                    return Err(Error::AcknowledgementTimeout),
                result => result?,
            };
            if received != ack.len() {
                return Err(Error::ProtocolError("incomplete crash acknowledgement"));
            }
            let header = Header::from_bytes(&ack)
                .filter(|h| h.kind == super::CRASH_ACK)
                .ok_or(Error::ProtocolError("invalid crash acknowledgement"))?;
            crate::Publication::decode(Some(header.size))
        }
    }

    /// Sends a message to the server.
    ///
    /// This method is provided so that users can send their own application
    /// specific messages to the monitor process.
    ///
    /// There are no limits imposed by this method itself, but it is recommended
    /// to keep the message reasonably sized, eg. below 64KiB, as different
    /// targets will have different limits for the maximum payload that can be
    /// delivered.
    ///
    /// It is also important to note that this method can be called from multiple
    /// threads if you so choose. Each message is sent vectored and thus won't
    /// be split, but if you care about ordering you will need to handle that
    /// yourself.
    ///
    /// # Errors
    ///
    /// The send to the server fails
    #[inline]
    pub fn send_message(&self, kind: u32, buf: impl AsRef<[u8]>) -> Result<(), Error> {
        debug_assert!(kind < u32::MAX - super::USER);

        self.send_message_impl(kind + super::USER, buf.as_ref())

        // TODO: should we have an ACK? IPC is a (relatively) reliable communication
        // method, and reserving receives from the server for the exclusive
        // use of crash dumping, the main thing that users will care about, means
        // we reduce complication
        // let mut ack = [0u8; 1];
        // self.socket.recv(&mut ack)?;
    }

    /// Sends a ping to the server, to keep it from reaping connections that haven't
    /// sent a message within its keep alive window
    ///
    /// # Errors
    ///
    /// The send to the server fails
    #[inline]
    pub fn ping(&self) -> Result<(), Error> {
        self.send_message_impl(super::PING, &[])?;

        let mut pong = [0u8; std::mem::size_of::<Header>()];
        self.socket.recv(&mut pong)?;

        let header = Header::from_bytes(&pong);

        if header.filter(|hdr| hdr.kind == super::PONG).is_none() {
            Err(Error::ProtocolError("received invalid response to ping"))
        } else {
            Ok(())
        }
    }

    fn send_message_impl(&self, kind: u32, buf: &[u8]) -> Result<(), Error> {
        let header = Header {
            kind,
            size: buf.len() as u32,
        };

        let io_bufs = [IoSlice::new(header.as_bytes()), IoSlice::new(buf)];

        #[cfg(any(target_os = "linux", target_os = "android"))]
        {
            use std::os::fd::AsRawFd;
            use nix::sys::socket::{sendmsg, MsgFlags};
            until(std::time::Instant::now() + std::time::Duration::from_secs(3), |remaining| {
                self.socket.set_write_timeout(Some(remaining))?;
                sendmsg::<()>(self.socket.as_raw_fd(), &io_bufs, &[], MsgFlags::MSG_NOSIGNAL, None)
                    .map_err(Into::into)
            })?;
        }
        #[cfg(any(target_os = "macos", target_os = "windows"))]
        self.socket.send_vectored(&io_bufs)?;
        Ok(())
    }
}

// Bootstrap lookup has no timeout parameter. Admit at most one lookup even
// if launchd stops answering and the supervisor retries with fresh endpoints.
#[cfg(any(target_os = "macos", test))]
fn lookup_before<T: Send + 'static>(
    active: &'static std::sync::atomic::AtomicBool,
    deadline: std::time::Instant,
    lookup: impl FnOnce() -> Result<T, Error> + Send + 'static,
) -> Result<T, Error> {
    use std::{io, sync::{atomic::Ordering, mpsc}};
    if active.compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed).is_err() {
        return Err(io::Error::from(io::ErrorKind::WouldBlock).into());
    }
    struct Slot(&'static std::sync::atomic::AtomicBool);
    impl Drop for Slot {
        fn drop(&mut self) { self.0.store(false, Ordering::Release); }
    }
    let slot = Slot(active);
    let (tx, rx) = mpsc::sync_channel(1);
    std::thread::Builder::new().name("crash-bootstrap".into()).spawn(move || {
        let result = lookup();
        drop(slot);
        let _ = tx.send(result);
    })?;
    rx.recv_timeout(deadline.saturating_duration_since(std::time::Instant::now()))
        .map_err(|e| io::Error::from(match e {
            mpsc::RecvTimeoutError::Timeout => io::ErrorKind::TimedOut,
            mpsc::RecvTimeoutError::Disconnected => io::ErrorKind::BrokenPipe,
        }))?
}

#[test]
fn stalled_lookup_releases_caller_and_limits_workers() {
    use std::{sync::{atomic::AtomicBool, mpsc}, time::{Duration, Instant}};
    static ACTIVE: AtomicBool = AtomicBool::new(false);
    let (finish, wait) = mpsc::channel();
    let expired = lookup_before(&ACTIVE, Instant::now() + Duration::from_millis(20), move || {
        wait.recv().unwrap();
        Ok(())
    });
    assert!(matches!(expired, Err(Error::Io(e)) if e.kind() == std::io::ErrorKind::TimedOut));
    let busy = lookup_before(&ACTIVE, Instant::now(), || Ok(()));
    assert!(matches!(busy, Err(Error::Io(e)) if e.kind() == std::io::ErrorKind::WouldBlock));
    finish.send(()).unwrap();
}

fn until<T>(
    deadline: std::time::Instant,
    mut op: impl FnMut(std::time::Duration) -> std::io::Result<T>,
) -> std::io::Result<T> {
    loop {
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        if left.is_zero() { return Err(std::io::ErrorKind::TimedOut.into()); }
        match op(left) {
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            result => return result,
        }
    }
}

/// Install kernel deadlines before entering the faulting thread.
#[cfg(not(target_os = "macos"))]
fn limit_crash_io(socket: &Stream, publication_timeout: std::time::Duration) -> std::io::Result<()> {
    #[cfg(target_os = "windows")]
    let socket = socket2::SockRef::from(socket);
    socket.set_write_timeout(Some(std::time::Duration::from_secs(3)))?;
    socket.set_read_timeout(Some(publication_timeout))
}

#[cfg(all(test, target_os = "linux"))]
mod deadline_tests {
    use super::*;
    use std::{io::ErrorKind, time::{Duration, Instant}};

    #[test]
    fn interrupted_io_shares_one_deadline() {
        let start = Instant::now();
        let mut calls = 0;
        let result: std::io::Result<()> = until(start + Duration::from_millis(60), |_| {
            calls += 1;
            std::thread::sleep(Duration::from_millis(4));
            Err(ErrorKind::Interrupted.into())
        });
        assert_eq!(result.unwrap_err().kind(), ErrorKind::TimedOut);
        assert!(calls >= 1 && start.elapsed() < Duration::from_secs(1));
    }

    #[test]
    fn silent_peer_cannot_hold_the_ack_reader() {
        let (client, _peer) = Stream::pair().unwrap();
        limit_crash_io(&client, Duration::from_millis(30)).unwrap();
        let start = Instant::now();
        let error = client.recv(&mut [0; 8]).unwrap_err();
        assert!(matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut));
        assert!(start.elapsed() < Duration::from_secs(1));
    }

    #[test]
    fn a_slow_publication_can_acknowledge_on_the_configured_socket() {
        let name = format!("ox-slow-publication-{}", std::process::id());
        let addr = uds::UnixSocketAddr::from_abstract(&name).unwrap();
        let server = uds::UnixSeqpacketListener::bind_unix_addr(&addr).unwrap();
        let client = Client::with_name(SocketName::Abstract(&name)).unwrap();
        let (peer, _) = server.accept_unix_addr().unwrap();
        std::thread::scope(|threads| {
            threads.spawn(move || {
                std::thread::sleep(Duration::from_millis(3500));
                let ack = Header {
                    kind: crate::ipc::CRASH_ACK,
                    size: crate::Publication::Dump as u32,
                };
                peer.send(ack.as_bytes()).unwrap();
            });
            let mut reply = [0; std::mem::size_of::<Header>()];
            assert_eq!(client.socket.recv(&mut reply).unwrap(), reply.len());
            assert_eq!(Header::from_bytes(&reply).unwrap().kind, crate::ipc::CRASH_ACK);
        });
    }
}

#[cfg(all(test, target_os = "macos"))]
#[test]
fn silent_registration_expires() {
    use std::time::{Duration, Instant};
    let path = std::path::PathBuf::from(format!("/tmp/oxreg-{}", std::process::id()));
    let _silent_server = crate::Server::with_name(path.as_path().into()).unwrap();
    let now = Instant::now();
    let result = Client::with_deadline(path.as_path().into(), now + Duration::from_millis(100));
    assert!(matches!(result, Err(Error::Io(ref e)) if matches!(e.kind(),
        std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock)));
    assert!(now.elapsed() < Duration::from_secs(2));
}
