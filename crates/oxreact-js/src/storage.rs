// SPDX-License-Identifier: MIT

use std::{
    collections::HashMap,
    env,
    fs::{self, File, OpenOptions},
    io::{self, BufWriter, Write},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, OnceLock, Weak,
        mpsc::{self, Receiver, Sender, SyncSender},
    },
    thread,
    time::{Duration, Instant},
};

#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};

use crate::shutdown::DocumentShutdown;

#[cfg(test)]
mod slow_disk;

// Another process can hold the advisory lock indefinitely. Start this budget
// only on contention, independently of the time spent writing the snapshot.
const LOCK_WAIT: Duration = Duration::from_secs(2);

pub(crate) type Entries = oxreact_types::host::StorageEntries;

#[derive(Clone, Default, Debug)]
pub(crate) struct StorageAreas(Arc<Mutex<HashMap<String, Arc<Mutex<OriginStorage>>>>>);

impl StorageAreas {
    pub(crate) fn area(&self, origin: String) -> Arc<Mutex<OriginStorage>> {
        self.0.lock().unwrap().entry(origin).or_default().clone()
    }
}

#[derive(Default, Debug)]
pub(crate) struct OriginStorage {
    pub(crate) idb: crate::idb_coordinator::Coordinator,
    pub(crate) entries: Entries,
    pub(crate) databases: HashMap<Vec<u16>, (u32, Option<Vec<u8>>)>,
}

#[derive(Clone)]
pub(crate) struct Storage(Arc<StorageInner>);

struct StorageInner {
    root: PathBuf,
    entries: Mutex<Result<Entries, String>>,
    writer: Sender<WriterMessage>,
    pending: Arc<Mutex<PendingLocal>>,
}

static STORAGE_REGISTRY: OnceLock<Mutex<HashMap<PathBuf, Weak<StorageInner>>>> = OnceLock::new();

pub(crate) enum Change {
    Set(Vec<u16>, Vec<u16>),
    Remove(Vec<u16>),
    Clear,
}

pub(crate) enum Mutation {
    Unchanged,
    Changed { old_value: Option<Vec<u16>> },
}

#[derive(Debug, PartialEq)]
pub(crate) enum DatabaseCommit {
    Published,
    Conflict,
    /// Shutdown stopped observing an OS rename already in progress.
    Closing,
}

#[derive(Default)]
enum Publication {
    #[default]
    Preparing,
    Cancelled,
    Renaming,
    Published,
}

// A key may be edited again while an older batch is syncing.
#[derive(Default)]
struct PendingLocal {
    sequence: u64,
    keys: HashMap<Vec<u16>, u64>,
}

enum WriterMessage {
    Change {
        sequence: u64,
        change: Change,
    },
    Flush {
        deadline: Instant,
        reply: SyncSender<io::Result<()>>,
    },
}

impl Storage {
    pub(crate) fn new(app: &str, root: Option<&Path>, origin: &str) -> Option<Self> {
        let root = root.map(Path::to_owned).or_else(data_directory)?;
        let app = hex(app.as_bytes());
        // Preserve the deployed pack's existing directory and on-disk format.
        // A dev server or a different frame origin has its own storage key.
        let mut root = root.join(format!("app-{app}"));
        if origin != "http://oxreact.invalid" {
            let hash = ring::digest::digest(&ring::digest::SHA256, origin.as_bytes());
            root = root.join(format!("origin-{}", hex(hash.as_ref())));
        }
        let root = match canonical_root(&root) {
            Ok(root) => root,
            Err(error) => {
                eprintln!("oxreact localStorage root could not be canonicalized: {error}");
                return None;
            }
        };
        let registry = STORAGE_REGISTRY.get_or_init(|| Mutex::new(HashMap::new()));
        let mut registry = registry.lock().unwrap_or_else(|error| error.into_inner());
        registry.retain(|_, storage| storage.strong_count() > 0);
        if let Some(storage) = registry.get(&root).and_then(Weak::upgrade) {
            return Some(Self(storage));
        }
        let entries = read_local_storage(&root).map_err(|error| error.to_string());
        let (writer, receiver) = mpsc::channel();
        let worker_root = root.clone();
        let pending = Arc::<Mutex<PendingLocal>>::default();
        let worker_pending = pending.clone();
        if let Err(error) = thread::Builder::new()
            .name("oxreact-local-storage".into())
            .spawn(move || local_storage_writer(worker_root, worker_pending, receiver))
        {
            eprintln!("oxreact localStorage writer could not start: {error}");
            return None;
        }
        let storage = Arc::new(StorageInner {
            root,
            entries: Mutex::new(entries),
            writer,
            pending,
        });
        registry.insert(storage.root.clone(), Arc::downgrade(&storage));
        Some(Self(storage))
    }

    pub(crate) fn read(&self) -> io::Result<Entries> {
        match &*self
            .0
            .entries
            .lock()
            .unwrap_or_else(|error| error.into_inner())
        {
            Ok(entries) => Ok(entries.clone()),
            Err(error) => Err(io::Error::other(error.clone())),
        }
    }

    pub(crate) fn commit(&self, change: Change) -> io::Result<Mutation> {
        let mut cache = self
            .0
            .entries
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let entries = cache
            .as_mut()
            .map_err(|error| io::Error::other(error.clone()))?;
        let mut pending = self.0.pending.lock().unwrap();
        let sequence = pending.sequence + 1;
        if matches!(change, Change::Clear) {
            for (key, _) in entries.iter() {
                pending.keys.insert(key.clone(), sequence);
            }
        }
        let mutation = apply_change(entries, &change);
        if matches!(mutation, Mutation::Changed { .. }) {
            if let Change::Set(key, _) | Change::Remove(key) = &change {
                pending.keys.insert(key.clone(), sequence);
            }
            pending.sequence = sequence;
            self.0
                .writer
                .send(WriterMessage::Change { sequence, change })
                .map_err(|_| io::Error::other("localStorage writer closed"))?;
        }
        Ok(mutation)
    }

    pub(crate) fn flush_on_close(&self, origin: &str, deadline: Instant) -> io::Result<()> {
        self.flush(deadline).map_err(|error| {
            let count = self.0.pending.lock().unwrap().keys.len();
            io::Error::new(
                error.kind(),
                format!(
                    "localStorage close for origin {origin}: {count} unsaved entries ({error})"
                ),
            )
        })
    }

    pub(crate) fn flush(&self, deadline: Instant) -> io::Result<()> {
        let (reply, receive) = mpsc::sync_channel(1);
        self.0
            .writer
            .send(WriterMessage::Flush { deadline, reply })
            .map_err(|_| io::Error::other("localStorage writer closed"))?;
        receive
            .recv_timeout(time_remaining(deadline)?)
            .map_err(|error| match error {
                mpsc::RecvTimeoutError::Timeout => io::Error::new(
                    io::ErrorKind::TimedOut,
                    "localStorage shutdown flush deadline expired",
                ),
                mpsc::RecvTimeoutError::Disconnected => {
                    io::Error::other("localStorage writer closed before flush")
                }
            })?
    }

    fn lock_at(root: &Path, deadline: Option<Instant>) -> io::Result<File> {
        let mut directory = fs::DirBuilder::new();
        directory.recursive(true);
        #[cfg(unix)]
        directory.mode(0o700);
        directory.create(root)?;

        let mut options = OpenOptions::new();
        options.create(true).truncate(false).write(true);
        #[cfg(unix)]
        options.mode(0o600);
        let lock = options.open(root.join("local-storage.lock"))?;
        if let Some(deadline) = deadline {
            time_remaining(deadline)?;
        }
        match lock.try_lock() {
            Ok(()) => {}
            Err(std::fs::TryLockError::Error(error)) => return Err(error),
            Err(std::fs::TryLockError::WouldBlock) => {
                // A closing document can spend the remainder of its shared
                // shutdown budget on a lock held by another slow writer.
                let deadline = deadline.unwrap_or_else(|| Instant::now() + LOCK_WAIT);
                loop {
                    let remaining = time_remaining(deadline)?;
                    thread::sleep(remaining.min(Duration::from_millis(5)));
                    time_remaining(deadline)?;
                    match lock.try_lock() {
                        Ok(()) => break,
                        Err(std::fs::TryLockError::WouldBlock) => {}
                        Err(std::fs::TryLockError::Error(error)) => return Err(error),
                    }
                }
            }
        }
        Ok(lock)
    }

    fn stage(
        pending: &Path,
        write: impl FnOnce(&mut dyn Write) -> io::Result<()>,
    ) -> io::Result<()> {
        let mut options = OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        options.mode(0o600);
        let file = options.open(pending)?;
        let mut writer = BufWriter::new(file);
        write(&mut writer)?;
        writer.flush()?;
        let file = writer.into_inner().map_err(|error| error.into_error())?;
        #[cfg(test)]
        slow_disk::before_sync(pending);
        file.sync_all()
    }

    fn sync_directory(root: &Path) -> io::Result<()> {
        #[cfg(test)]
        slow_disk::before_sync(root);
        #[cfg(unix)]
        File::open(root)?.sync_all()?;
        #[cfg(not(unix))]
        let _ = root;
        Ok(())
    }

    pub(crate) fn read_database(
        &self,
        name: &[u16],
        deadline: Option<Instant>,
    ) -> io::Result<(u32, Option<Vec<u8>>)> {
        let name = database_name(name);
        if let Some(deadline) = deadline {
            let storage = self.clone();
            run_before(|| Some(deadline), move || storage.database_file(&name))
        } else {
            self.database_file(&name)
        }
    }

    fn database_file(&self, name: &str) -> io::Result<(u32, Option<Vec<u8>>)> {
        match fs::read(self.0.root.join(name)) {
            Ok(bytes) => {
                let (revision, data) = bytes.split_first_chunk::<4>().ok_or_else(|| {
                    io::Error::new(io::ErrorKind::InvalidData, "invalid IndexedDB snapshot")
                })?;
                Ok((
                    u32::from_le_bytes(*revision),
                    (!data.is_empty()).then(|| data.to_vec()),
                ))
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok((0, None)),
            Err(error) => Err(error),
        }
    }

    pub(crate) fn write_database(
        &self,
        name: &[u16],
        revision: u32,
        data: Option<Vec<u8>>,
        shutdown: &DocumentShutdown,
    ) -> io::Result<DatabaseCommit> {
        let name = database_name(name);
        let storage = self.clone();
        let closing = shutdown.clone();
        let publication = Arc::new(Mutex::new(Publication::Preparing));
        let worker = publication.clone();
        let result = run_before(
            || shutdown.deadline(),
            move || {
                let root = &storage.0.root;
                let lock = Self::lock_at(root, closing.deadline())?;
                if storage.database_file(&name)?.0 != revision {
                    return Ok(DatabaseCommit::Conflict);
                }
                let next = revision
                    .checked_add(1)
                    .ok_or_else(|| io::Error::other("IndexedDB revision exhausted"))?;
                let pending = root.join(format!("{name}.pending"));
                Self::stage(&pending, |file| {
                    file.write_all(&next.to_le_bytes())?;
                    if let Some(bytes) = data {
                        file.write_all(&bytes)?;
                    }
                    Ok(())
                })?;
                {
                    let mut state = worker.lock().unwrap();
                    if matches!(*state, Publication::Cancelled) {
                        return Err(io::ErrorKind::TimedOut.into());
                    }
                    if let Some(deadline) = closing.deadline() {
                        time_remaining(deadline)?;
                    }
                    *state = Publication::Renaming;
                }
                fs::rename(pending, root.join(&name)).inspect_err(|err| {
                    if closing.is_closed() {
                        eprintln!("oxreact IndexedDB rename failed on close: {err}");
                    }
                })?;
                *worker.lock().unwrap() = Publication::Published;
                drop(lock);
                // Readers can already see the new revision. Report a durability
                // warning separately if syncing the directory fails.
                if let Err(error) = Self::sync_directory(root) {
                    eprintln!(
                        "oxreact IndexedDB published {name} but could not sync its directory: {error}"
                    );
                }
                Ok(DatabaseCommit::Published)
            },
        );
        if let Err(error) = &result
            && is_deadline_error(error)
        {
            let mut state = publication.lock().unwrap();
            match *state {
                Publication::Published => return Ok(DatabaseCommit::Published),
                Publication::Renaming => return Ok(DatabaseCommit::Closing),
                _ => *state = Publication::Cancelled,
            }
        }
        result
    }
}

fn canonical_root(path: &Path) -> io::Result<PathBuf> {
    let absolute = if path.is_absolute() {
        path.to_owned()
    } else {
        env::current_dir()?.join(path)
    };
    if let Ok(root) = fs::canonicalize(&absolute) {
        return Ok(root);
    }

    let mut ancestor = absolute.as_path();
    loop {
        match fs::canonicalize(ancestor) {
            Ok(mut root) => {
                for component in absolute
                    .strip_prefix(ancestor)
                    .map_err(io::Error::other)?
                    .components()
                {
                    match component {
                        std::path::Component::CurDir => {}
                        std::path::Component::ParentDir => {
                            root.pop();
                        }
                        std::path::Component::Normal(name) => root.push(name),
                        std::path::Component::Prefix(_) | std::path::Component::RootDir => {
                            unreachable!("suffix after canonical ancestor is relative")
                        }
                    }
                }
                return Ok(fs::canonicalize(&root).unwrap_or(root));
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                ancestor = ancestor.parent().ok_or(error)?;
            }
            Err(error) => return Err(error),
        }
    }
}

#[derive(Debug)]
struct DeadlineExpired;
impl std::fmt::Display for DeadlineExpired {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("storage deadline expired")
    }
}
impl std::error::Error for DeadlineExpired {}

fn is_deadline_error(error: &io::Error) -> bool {
    error
        .get_ref()
        .is_some_and(|cause| cause.is::<DeadlineExpired>())
}

fn time_remaining(deadline: Instant) -> io::Result<Duration> {
    deadline
        .checked_duration_since(Instant::now())
        .filter(|duration| !duration.is_zero())
        .ok_or_else(|| io::Error::new(io::ErrorKind::TimedOut, DeadlineExpired))
}

const LOCAL_STORAGE_DEBOUNCE: Duration = Duration::from_millis(75);
const LOCAL_STORAGE_MAX_DELAY: Duration = Duration::from_secs(1);

fn read_local_storage(root: &Path) -> io::Result<Entries> {
    match File::open(root.join("local-storage.json")) {
        Ok(file) => serde_json::from_reader(io::BufReader::new(file)).map_err(io::Error::from),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(error),
    }
}

pub(crate) fn apply_change(entries: &mut Entries, change: &Change) -> Mutation {
    let old_value = match change {
        Change::Set(key, value) => {
            if let Some((_, old)) = entries.iter_mut().find(|(name, _)| name == key) {
                if old == value {
                    return Mutation::Unchanged;
                }
                Some(std::mem::replace(old, value.clone()))
            } else {
                entries.push((key.clone(), value.clone()));
                None
            }
        }
        Change::Remove(key) => {
            let Some(index) = entries.iter().position(|(name, _)| name == key) else {
                return Mutation::Unchanged;
            };
            Some(entries.remove(index).1)
        }
        Change::Clear => {
            if entries.is_empty() {
                return Mutation::Unchanged;
            }
            entries.clear();
            None
        }
    };
    Mutation::Changed { old_value }
}

fn persist_local_storage(
    root: &Path,
    changes: &[Change],
    deadline: Option<Instant>,
    pending_keys: &Mutex<PendingLocal>,
    sequence: u64,
) -> io::Result<()> {
    if changes.is_empty() {
        return Ok(());
    }
    let _lock = Storage::lock_at(root, deadline)?;
    let mut entries = read_local_storage(root)?;
    for change in changes {
        apply_change(&mut entries, change);
    }
    let pending = root.join("local-storage.json.pending");
    Storage::stage(&pending, |file| {
        serde_json::to_writer(file, &entries)?;
        Ok(())
    })?;
    if let Some(deadline) = deadline {
        time_remaining(deadline)?;
    }
    fs::rename(pending, root.join("local-storage.json"))?;
    pending_keys
        .lock()
        .unwrap()
        .keys
        .retain(|_, last| *last > sequence);
    if let Err(error) = Storage::sync_directory(root) {
        eprintln!(
            "oxreact localStorage published its snapshot but could not sync its directory: {error}"
        );
    }
    Ok(())
}

fn local_storage_writer(
    root: PathBuf,
    pending: Arc<Mutex<PendingLocal>>,
    receiver: Receiver<WriterMessage>,
) {
    let mut last_sequence = 0;
    let mut changes = Vec::new();
    let mut first_change: Option<Instant> = None;
    let mut last_change: Option<Instant> = None;
    loop {
        let message = if changes.is_empty() {
            receiver
                .recv()
                .map_err(|_| mpsc::RecvTimeoutError::Disconnected)
        } else {
            let now = Instant::now();
            let quiet_deadline = last_change.unwrap() + LOCAL_STORAGE_DEBOUNCE;
            let cap_deadline = first_change.unwrap() + LOCAL_STORAGE_MAX_DELAY;
            let deadline = quiet_deadline.min(cap_deadline);
            if now >= deadline {
                Err(mpsc::RecvTimeoutError::Timeout)
            } else {
                receiver.recv_timeout(deadline - now)
            }
        };
        match message {
            Ok(WriterMessage::Change { sequence, change }) => {
                last_sequence = sequence;
                let now = Instant::now();
                if changes.is_empty() {
                    first_change = Some(now);
                }
                changes.push(change);
                last_change = Some(now);
            }
            Ok(WriterMessage::Flush { deadline, reply }) => {
                let result =
                    persist_local_storage(&root, &changes, Some(deadline), &pending, last_sequence);
                if let Err(error) = &result {
                    eprintln!("oxreact localStorage persistence failed: {error}");
                } else {
                    changes.clear();
                }
                first_change = (!changes.is_empty()).then(Instant::now);
                last_change = first_change;
                let _ = reply.send(result);
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                match persist_local_storage(&root, &changes, None, &pending, last_sequence) {
                    Ok(()) => changes.clear(),
                    Err(error) => eprintln!("oxreact localStorage persistence failed: {error}"),
                }
                first_change = (!changes.is_empty()).then(Instant::now);
                last_change = first_change;
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
}

fn run_before<T: Send + 'static>(
    deadline: impl Fn() -> Option<Instant>,
    operation: impl FnOnce() -> io::Result<T> + Send + 'static,
) -> io::Result<T> {
    if let Some(deadline) = deadline() {
        time_remaining(deadline)?;
    }
    let (send, receive) = mpsc::sync_channel(1);
    thread::Builder::new()
        .name("oxreact-idb".into())
        .spawn(move || {
            let _ = send.send(operation());
        })?;
    loop {
        // A normal commit may already be syncing when another thread closes
        // the document. Observe that transition without imposing a write budget.
        let wait = match deadline() {
            Some(deadline) => time_remaining(deadline)?,
            None => Duration::from_millis(100),
        };
        match receive.recv_timeout(wait) {
            Ok(result) => return result,
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                return Err(io::Error::other("IndexedDB storage worker closed"));
            }
        }
    }
}

fn database_name(name: &[u16]) -> String {
    let mut hash = ring::digest::Context::new(&ring::digest::SHA256);
    for unit in name {
        hash.update(&unit.to_le_bytes());
    }
    format!("idb-{}", hex(hash.finish().as_ref()))
}

/// The per-app directory `<platform data dir>/oxreact/app-<hex(key)>`.
///
/// Local storage passes the app name. Window state passes the distribution
/// identifier when the app sets one, falling back to the app name, so the
/// two share a directory only when the app has no identifier.
pub fn app_data_directory(app: &str) -> Option<PathBuf> {
    app_data_directory_with(app, |name| env::var_os(name))
}

fn app_data_directory_with(
    app: &str,
    get_env: impl FnMut(&str) -> Option<std::ffi::OsString>,
) -> Option<PathBuf> {
    data_directory_with(get_env).map(|base| base.join(format!("app-{}", hex(app.as_bytes()))))
}

fn data_directory() -> Option<PathBuf> {
    data_directory_with(|name| env::var_os(name))
}

fn data_directory_with(
    mut get_env: impl FnMut(&str) -> Option<std::ffi::OsString>,
) -> Option<PathBuf> {
    let xdg = absolute_env("XDG_DATA_HOME", &mut get_env);
    #[cfg(target_os = "linux")]
    let base =
        xdg.or_else(|| absolute_env("HOME", &mut get_env).map(|home| home.join(".local/share")));
    #[cfg(target_os = "macos")]
    let base = xdg.or_else(|| {
        absolute_env("HOME", &mut get_env).map(|home| home.join("Library/Application Support"))
    });
    #[cfg(target_os = "windows")]
    let base = xdg.or_else(|| absolute_env("APPDATA", &mut get_env));
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    let base = xdg;
    base.map(|base| base.join("oxreact"))
}

fn absolute_env(
    name: &str,
    get_env: &mut impl FnMut(&str) -> Option<std::ffi::OsString>,
) -> Option<PathBuf> {
    get_env(name)
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
}

fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut output = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        output.push(char::from(DIGITS[usize::from(byte >> 4)]));
        output.push(char::from(DIGITS[usize::from(byte & 15)]));
    }
    output
}

#[cfg(test)]
mod tests {
    use std::env;

    use super::{app_data_directory_with, data_directory_with, hex};

    #[test]
    fn data_directory_uses_xdg_override() {
        let xdg = env::temp_dir().join("oxreact-xdg-data");
        let root = data_directory_with(|name| match name {
            "XDG_DATA_HOME" => Some(xdg.clone().into_os_string()),
            _ => None,
        });
        assert_eq!(root, Some(xdg.join("oxreact")));
    }

    #[test]
    fn data_directory_uses_platform_default() {
        let home = env::temp_dir().join("oxreact-test-home");
        let appdata = env::temp_dir().join("oxreact-test-appdata");
        let root = data_directory_with(|name| match name {
            "HOME" => Some(home.clone().into_os_string()),
            "APPDATA" => Some(appdata.clone().into_os_string()),
            _ => None,
        });

        #[cfg(target_os = "linux")]
        let expected = home.join(".local/share/oxreact");
        #[cfg(target_os = "macos")]
        let expected = home.join("Library/Application Support/oxreact");
        #[cfg(target_os = "windows")]
        let expected = appdata.join("oxreact");

        assert_eq!(root, Some(expected));
    }

    #[test]
    fn app_data_directory_keeps_the_storage_app_key() {
        let xdg = env::temp_dir().join("oxreact-app-data");
        let root = app_data_directory_with("Notes", |name| match name {
            "XDG_DATA_HOME" => Some(xdg.clone().into_os_string()),
            _ => None,
        });
        assert_eq!(
            root,
            Some(xdg.join("oxreact").join(format!("app-{}", hex(b"Notes"))))
        );
    }
}
