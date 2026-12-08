// SPDX-License-Identifier: MIT
use std::env;
use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Write};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use fuser::MountOption;
use rustix::event::{PollFd, PollFlags, poll};
use rustix::process::{Pid, PidfdFlags, getppid, pidfd_open};
use tempfile::TempDir;

use crate::image::{Image, Result, offset};

const WORKER: &str = "[oxreact AppDir]";
const SELF: &str = "/proc/self/exe";

pub fn run() -> Result<()> {
    let mut args = env::args_os();
    let argv0 = args.next().ok_or("missing argv[0]")?;
    if argv0 == WORKER
        && let Some(pid) = args.next()
    {
        let parent = Pid::from_raw(pid.to_str().ok_or("invalid parent")?.parse()?)
            .ok_or("invalid parent")?;
        return serve(parent, args.next().is_some());
    }
    let mut args = args.peekable();
    match args.peek().and_then(|s| s.to_str()) {
        Some("--appimage-offset") => {
            println!("{}", offset(&mut File::open(SELF)?)?);
            return Ok(());
        }
        Some("--appimage-extract") => {
            let image = Image::open()?;
            let path = Path::new("squashfs-root");
            fs::DirBuilder::new().mode(0o700).create(path)?;
            if let Err(error) = image.extract(path) {
                fs::remove_dir_all(path)?;
                return Err(error);
            }
            return Ok(());
        }
        _ => {}
    }
    let force_extract = if args
        .peek()
        .is_some_and(|a| a == "--appimage-extract-and-run")
    {
        args.next();
        true
    } else {
        env::var_os("APPIMAGE_EXTRACT_AND_RUN").is_some_and(|v| v == "1")
    };
    let image_path = env::current_exe()?;
    let mut worker = Command::new(SELF);
    worker
        .arg0(WORKER)
        .arg(std::process::id().to_string())
        .process_group(0)
        .stdin(Stdio::null())
        .stdout(Stdio::piped());
    if force_extract {
        worker.arg("extract");
    }
    let mut worker = worker.spawn()?;
    let mut path = Vec::new();
    BufReader::new(worker.stdout.take().unwrap()).read_until(0, &mut path)?;
    if path.pop() != Some(0) {
        worker.wait()?;
        return Err("could not prepare the AppDir".into());
    }
    let dir = PathBuf::from(OsString::from_vec(path));
    // exec preserves the original PID, controlling terminal, native signal
    // delivery, stdio and wait status, including termination by signal.
    Err(Command::new(dir.join("AppRun"))
        .args(args)
        .env("APPIMAGE", image_path)
        .env("APPDIR", &dir)
        .env("ARGV0", argv0)
        .exec()
        .into())
}

fn private_dir(base: &Path) -> Result<TempDir> {
    Ok(tempfile::Builder::new()
        .prefix(".oxreact-")
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir_in(base.canonicalize()?)?)
}

fn noexec(path: &Path) -> Result<bool> {
    Ok(rustix::fs::statvfs(path)?
        .f_flag
        .contains(rustix::fs::StatVfsMountFlags::NOEXEC))
}

fn serve(parent: Pid, extract: bool) -> Result<()> {
    if getppid() != Some(parent) {
        return Ok(());
    }
    let parent_fd = pidfd_open(parent, PidfdFlags::empty());
    if getppid() != Some(parent) {
        return Ok(());
    }
    let base = env::var_os("XDG_RUNTIME_DIR")
        .filter(|p| !p.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(env::temp_dir);
    let mut dir = private_dir(&base)?;
    let session = if extract {
        None
    } else {
        // AutoUnmount implicitly enables allow_other in fuser. The server
        // owns the ordinary private mount until the original process exits.
        fuser::spawn_mount2(
            crate::mount::Mount::new(Image::open()?),
            dir.path(),
            &[MountOption::RO, MountOption::NoSuid, MountOption::NoDev],
        )
        .ok()
    };
    if session.is_none() {
        if noexec(dir.path())? {
            if let Some(tmp) = env::var_os("TMPDIR").filter(|p| !p.is_empty())
                && !noexec(Path::new(&tmp))?
            {
                dir = private_dir(Path::new(&tmp))?;
            } else {
                return Err("temporary directory is noexec; install fuse3 or set TMPDIR to an executable location".into());
            }
        }
        Image::open()?.extract(dir.path())?;
    }
    io::stdout()
        .lock()
        .write_all(dir.path().as_os_str().as_bytes())?;
    io::stdout().lock().write_all(&[0])?;
    io::stdout().lock().flush()?;
    // pidfd stays valid across exec and cannot refer to a reused PID.
    // On older kernels the direct parent relationship serves the same role.
    if let Ok(fd) = parent_fd {
        let mut fds = [PollFd::new(&fd, PollFlags::IN)];
        loop {
            match poll(&mut fds, None) {
                Ok(_) => break,
                Err(rustix::io::Errno::INTR) => continue,
                Err(e) => return Err(e.into()),
            }
        }
    } else {
        while getppid() == Some(parent) {
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }
    drop(session);
    dir.close()?;
    Ok(())
}
