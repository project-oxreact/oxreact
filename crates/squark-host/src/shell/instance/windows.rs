// SPDX-License-Identifier: MIT

use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    os::windows::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::windows::named_pipe::{ClientOptions, NamedPipeClient},
    runtime::{Builder, Runtime},
    time::timeout_at,
};
use windows_sys::Win32::{
    Foundation::ERROR_PIPE_BUSY,
    Storage::FileSystem::{
        FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ,
        FILE_SHARE_WRITE,
    },
};

use super::{Nonce, key};
use crate::control::transport;

pub(super) const ENDPOINT_EXTENSION: &str = "endpoint";
const RECORD_MAGIC: &[u8; 4] = b"SQI1";

pub(super) fn runtime_dir() -> io::Result<PathBuf> {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .map(|path| path.join("StrangeQuark").join("instances"))
        .ok_or_else(|| {
            io::Error::other("LOCALAPPDATA must name an absolute user profile directory")
        })
}

pub(super) fn private_dir(dir: &Path) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    let metadata = fs::symlink_metadata(dir)?;
    if !metadata.is_dir() || metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(io::Error::other("invalid instance directory"));
    }
    Ok(())
}

pub(super) fn open_lock(path: &Path) -> io::Result<File> {
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(io::Error::other("invalid instance lock file"));
    }
    Ok(file)
}

fn pipe_name(generation: &Nonce) -> PathBuf {
    PathBuf::from(format!(
        r"\\.\pipe\strange-quark-launch-{}",
        key(generation)
    ))
}

// The current user's LocalAppData directory supplies the private rendezvous.
// A pipe name can be enumerated. Check the server's separate greeting against
// the profile record before sending it any arguments.
fn record(path: &Path) -> io::Result<Nonce> {
    let mut f = OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    let meta = f.metadata()?;
    let mut header = [0; RECORD_MAGIC.len()];
    let mut generation = Nonce::default();
    if !meta.is_file()
        || meta.len() != (header.len() + generation.len()) as u64
        || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    {
        return Err(io::Error::other("invalid instance endpoint record"));
    }
    f.read_exact(&mut header)?;
    if &header != RECORD_MAGIC {
        return Err(io::Error::other("unrecognized instance endpoint record"));
    }
    f.read_exact(&mut generation)?;
    Ok(generation)
}

pub(super) struct Listener {
    listener: transport::Listener,
    record: PathBuf,
}

impl Listener {
    pub(super) fn accept(&self) -> io::Result<Option<transport::Stream<'_>>> {
        self.listener.accept()
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.record);
    }
}

pub(super) fn listen(base: &Path, generation: &Nonce) -> io::Result<Listener> {
    let path = base.with_extension(ENDPOINT_EXTENSION);
    match record(&path) {
        Ok(_) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    let listener = transport::Listener::bind(&pipe_name(generation))?;
    // Only the election lock holder publishes. Recover an interrupted write
    // in this reserved staging slot before publishing the new generation.
    let temporary = base.with_extension("publishing");
    if let Err(e) = fs::remove_file(&temporary)
        && e.kind() != io::ErrorKind::NotFound
    {
        return Err(e);
    }
    let mut file = File::create_new(&temporary)?;
    let result = file
        .write_all(RECORD_MAGIC)
        .and_then(|_| file.write_all(generation));
    drop(file);
    if let Err(e) = result.and_then(|_| fs::rename(&temporary, &path)) {
        let _ = fs::remove_file(&temporary);
        return Err(e);
    }
    Ok(Listener {
        listener,
        record: path,
    })
}

pub(super) struct Client {
    pipe: NamedPipeClient,
    runtime: Runtime,
    deadline: Instant,
}

pub(super) fn client(base: &Path, timeout: Duration) -> io::Result<(Client, Option<Nonce>)> {
    let deadline = Instant::now() + timeout;
    let generation = record(&base.with_extension(ENDPOINT_EXTENSION))?;
    let runtime = Builder::new_current_thread()
        .enable_io()
        .enable_time()
        .build()?;
    let pipe = {
        let _entered = runtime.enter();
        ClientOptions::new()
            .open(pipe_name(&generation))
            .map_err(|e| {
                if e.raw_os_error() == Some(ERROR_PIPE_BUSY as i32) {
                    io::ErrorKind::WouldBlock.into()
                } else {
                    e
                }
            })?
    };
    Ok((
        Client {
            pipe,
            runtime,
            deadline,
        },
        Some(generation),
    ))
}

impl Read for Client {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.runtime
            .block_on(async { timeout_at(self.deadline.into(), self.pipe.read(buf)).await? })
    }
}

impl Write for Client {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.runtime
            .block_on(async { timeout_at(self.deadline.into(), self.pipe.write(buf)).await? })
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
