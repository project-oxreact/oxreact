// SPDX-License-Identifier: MIT

use rustix::{
    fs::OFlags,
    net::{AddressFamily, SocketAddrUnix, SocketType, connect},
    process::geteuid,
};
use std::{
    fs::{self, File, OpenOptions},
    io,
    os::unix::{
        fs::{DirBuilderExt, FileTypeExt, MetadataExt, OpenOptionsExt},
        net::UnixStream,
    },
    path::{Path, PathBuf},
    time::Duration,
};

pub(super) use crate::control::transport::Listener;

#[cfg(test)]
pub(super) const ENDPOINT_EXTENSION: &str = "sock";

pub(super) fn runtime_dir() -> io::Result<PathBuf> {
    Ok(PathBuf::from("/tmp").join(format!("strange-quark-{}", geteuid().as_raw())))
}

pub(super) fn private_dir(dir: &Path) -> io::Result<()> {
    match fs::DirBuilder::new().mode(0o700).create(dir) {
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
        result => result?,
    }
    let meta = fs::symlink_metadata(dir)?;
    if !meta.is_dir() || meta.uid() != geteuid().as_raw() || meta.mode() & 0o077 != 0 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "instance directory must be private to the current user",
        ));
    }
    Ok(())
}

pub(super) fn open_lock(path: &Path) -> io::Result<File> {
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .mode(0o600)
        .custom_flags(OFlags::NOFOLLOW.bits() as i32 | OFlags::NONBLOCK.bits() as i32)
        .open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("instance lock must be a regular file"));
    }
    Ok(file)
}

pub(super) fn listen(base: &Path, _: &super::Nonce) -> io::Result<Listener> {
    let socket = base.with_extension("sock");
    // Called only while holding this identity's kernel lock.
    match fs::symlink_metadata(&socket) {
        Ok(metadata) if metadata.file_type().is_socket() => fs::remove_file(&socket)?,
        Ok(_) => {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "unexpected file at instance socket path",
            ));
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    Listener::bind(&socket)
}

pub(super) fn client(
    base: &Path,
    timeout: Duration,
) -> io::Result<(UnixStream, Option<super::Nonce>)> {
    let address = SocketAddrUnix::new(base.with_extension("sock"))?;
    #[cfg(target_os = "linux")]
    let fd = rustix::net::socket_with(
        AddressFamily::UNIX,
        SocketType::STREAM,
        rustix::net::SocketFlags::CLOEXEC | rustix::net::SocketFlags::NONBLOCK,
        None,
    )?;
    #[cfg(target_os = "macos")]
    let fd = {
        let fd = rustix::net::socket(AddressFamily::UNIX, SocketType::STREAM, None)?;
        rustix::io::fcntl_setfd(&fd, rustix::io::FdFlags::CLOEXEC)?;
        rustix::io::ioctl_fionbio(&fd, true)?;
        fd
    };
    match connect(&fd, &address) {
        Ok(()) => {}
        #[cfg(target_os = "macos")]
        Err(rustix::io::Errno::INPROGRESS) => {
            use rustix::event::{PollFd, PollFlags, poll};
            if poll(
                &mut [PollFd::new(&fd, PollFlags::OUT)],
                Some(
                    &timeout
                        .try_into()
                        .map_err(|_| io::ErrorKind::InvalidInput)?,
                ),
            )? == 0
            {
                return Err(io::ErrorKind::TimedOut.into());
            }
            rustix::net::sockopt::socket_error(&fd)??;
        }
        Err(error) => return Err(error.into()),
    }
    let stream = UnixStream::from(fd);
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(timeout))?;
    stream.set_write_timeout(Some(timeout))?;
    Ok((stream, None))
}
