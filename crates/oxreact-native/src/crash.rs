// SPDX-License-Identifier: MIT
//! Local crash reports shared by native modules, V8 and the desktop host.

use serde::{Deserialize, Serialize};
use std::{
    backtrace::Backtrace,
    cell::{Cell, RefCell},
    collections::BTreeMap,
    env,
    fmt::{self, Write as _},
    fs::{self, File, TryLockError},
    io::{self, Read, Write},
    panic,
    path::{Path, PathBuf},
    process,
    sync::{
        Mutex, Once, OnceLock,
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const LIMIT: usize = 65536;
const COUNT: usize = 20;
static REPORTS: OnceLock<CrashReports> = OnceLock::new();
// Bound the wait for minimal publication. Recovery uses the same FIFO so it
// follows publication even if local I/O stalls.
const WRITE_BUDGET: Duration = Duration::from_secs(3);
type Job = Box<dyn FnOnce() + Send>;
type JobQueue = OnceLock<io::Result<mpsc::SyncSender<Job>>>;
static WRITER: JobQueue = OnceLock::new();
static SYMBOLIZER: JobQueue = OnceLock::new();

fn enqueue(
    queue: &'static JobQueue,
    name: &'static str,
    capacity: usize,
    job: Job,
) -> io::Result<()> {
    queue
        .get_or_init(|| {
            let (tx, rx) = mpsc::sync_channel::<Job>(capacity);
            thread::Builder::new().name(name.into()).spawn(move || {
                RECORDING.set(true);
                for job in rx {
                    job();
                }
            })?;
            Ok(tx)
        })
        .as_ref()
        .map_err(io::Error::other)?
        .try_send(job)
        .map_err(|_| io::Error::other("crash reporting queue unavailable"))
}

fn submit(job: impl FnOnce() -> io::Result<()> + Send + 'static) -> io::Result<()> {
    submit_until(Instant::now() + WRITE_BUDGET, job).map(|_| ())
}

fn submit_until(
    deadline: Instant,
    job: impl FnOnce() -> io::Result<()> + Send + 'static,
) -> io::Result<bool> {
    let (tx, rx) = mpsc::sync_channel(1);
    enqueue(
        &WRITER,
        "oxreact-crash-writer",
        32,
        Box::new(move || {
            let _ = tx.send(job());
        }),
    )?;
    match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
        Ok(result) => result.map(|_| true),
        // Already queued. If the app recovers, it may now mark this ID as
        // recovered before the writer has finished the original report.
        Err(mpsc::RecvTimeoutError::Timeout) => Ok(false),
        Err(mpsc::RecvTimeoutError::Disconnected) => Err(io::Error::other("crash writer stopped")),
    }
}

static SEQUENCE: AtomicU64 = AtomicU64::new(0);

thread_local! {
    static RECORDING: Cell<bool> = const { Cell::new(false) };
    static LAST: RefCell<Option<String>> = const { RefCell::new(None) };
    static WINDOW: RefCell<Option<Window>> = const { RefCell::new(None) };
    static KIND: Cell<Option<&'static str>> = const { Cell::new(None) };
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CrashApp {
    pub name: String,
    pub identifier: String,
    pub version: Option<String>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CrashRuntime {
    pub version: String,
    pub os: String,
    pub arch: String,
    pub build_id: Option<String>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CrashProcess {
    pub pid: u32,
    pub uptime_ms: u64,
    /// Together with pid identifies a producing run. Older v1 records lack this field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_started_at: Option<u64>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CrashThread {
    pub name: Option<String>,
    pub kind: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Window {
    pub id: String,
    pub url: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CrashReport {
    pub version: u8,
    pub id: String,
    pub kind: String,
    pub time: u64,
    pub app: CrashApp,
    pub runtime: CrashRuntime,
    pub process: CrashProcess,
    pub thread: CrashThread,
    pub message: String,
    pub location: Option<String>,
    pub backtrace: String,
    #[serde(default)]
    pub stack_pending: bool,
    pub window: Option<Window>,
    pub recovered: bool,
    pub extra: BTreeMap<String, String>,
    pub minidump: Option<String>,
}

// Drop the lease before removing the directory (also works on Windows).
#[derive(Debug)]
struct DumpStage {
    _lease: File,
    directory: tempfile::TempDir,
}

#[derive(Debug)]
pub struct CrashReports {
    directory: Option<PathBuf>,
    app: CrashApp,
    start: Instant,
    since: u64,
    extra: Mutex<BTreeMap<String, String>>,
    monitor_annotations: Mutex<Option<PathBuf>>,
    home: Option<String>,
    stage: OnceLock<DumpStage>,
    run_lease: OnceLock<File>,
    build_id: Option<String>,
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

fn parts(id: &str) -> Option<(u64, u32, u64)> {
    let mut fields = id.strip_prefix("crash-")?.split('-');
    let result = (
        fields.next()?.parse().ok()?,
        fields.next()?.parse().ok()?,
        fields.next()?.parse().ok()?,
    );
    (fields.next().is_none() && id == format!("crash-{}-{}-{}", result.0, result.1, result.2))
        .then_some(result)
}

fn bounded(text: &str, limit: usize) -> &str {
    &text[..text.floor_char_boundary(limit.min(text.len()))]
}

impl CrashReports {
    #[doc(hidden)]
    pub fn new(directory: Option<PathBuf>, app: CrashApp, start: Instant) -> Self {
        let build_id = directory
            .as_ref()
            .and_then(|_| runtime_build_id().map(str::to_owned));
        let mut store = Self {
            build_id,
            directory,
            app,
            start,
            since: now().saturating_sub(start.elapsed().as_millis() as u64),
            extra: Mutex::default(),
            monitor_annotations: Mutex::default(),
            stage: OnceLock::new(),
            run_lease: OnceLock::new(),
            home: env::home_dir()
                .and_then(|p| p.into_os_string().into_string().ok())
                .filter(|p| p.len() > 1),
        };
        store.app.name = store.clean(&store.app.name, 256);
        store.app.identifier = store.clean(&store.app.identifier, 256);
        store.app.version = store.app.version.as_ref().map(|s| store.clean(s, 128));
        store
    }
    pub fn directory(&self) -> Option<&Path> {
        self.directory.as_deref()
    }
    fn clean(&self, text: &str, limit: usize) -> String {
        let text = bounded(text, limit);
        self.home
            .as_ref()
            .map_or_else(|| text.to_owned(), |home| text.replace(home, "~"))
    }
    pub fn set_extra(&self, key: &str, value: &str) -> io::Result<()> {
        self.annotation(key, Some(value))
    }
    pub fn remove_extra(&self, key: &str) -> io::Result<()> {
        self.annotation(key, None)
    }
    fn annotation(&self, key: &str, value: Option<&str>) -> io::Result<()> {
        if key.is_empty() || key.len() > 64 || value.as_ref().is_some_and(|v| v.len() > 256) {
            return Err(invalid("crash annotation exceeds size limit"));
        }
        let mut extra = self.extra.lock().unwrap_or_else(|e| e.into_inner());
        let mut next = extra.clone();
        let key = self.clean(key, 64);
        if let Some(value) = value {
            if next.len() >= 16 && !next.contains_key(&key) {
                return Err(invalid("too many crash annotations"));
            }
            next.insert(key, self.clean(value, 256));
        } else {
            next.remove(&key);
        }
        if let Some(path) = self
            .monitor_annotations
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
        {
            sync_annotations(path, &next)?;
        }
        *extra = next;
        Ok(())
    }
    /// Publish a consistent annotation snapshot for the out-of-process monitor.
    #[doc(hidden)]
    pub fn monitor_annotations(&self, path: PathBuf) -> io::Result<()> {
        let dir = self.output_dir()?;
        let _lock = self.lock_store(dir)?;
        self.hold_run(dir, process::id(), self.since)?;
        let extra = self.extra.lock().unwrap_or_else(|e| e.into_inner());
        let mut endpoint = self
            .monitor_annotations
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        sync_annotations(&path, &extra)?;
        *endpoint = Some(path);
        Ok(())
    }
    #[doc(hidden)]
    pub fn clear_monitor_annotations(&self) {
        self.monitor_annotations
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
    }
    #[doc(hidden)]
    pub fn app(&self) -> &CrashApp {
        &self.app
    }
    #[doc(hidden)]
    pub fn started_at(&self) -> u64 {
        self.since
    }
    fn ids(&self) -> io::Result<Vec<String>> {
        let Some(dir) = self.directory() else {
            return Ok(Vec::new());
        };
        let entries = match fs::read_dir(dir) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            other => other?,
        };
        let mut ids = Vec::new();
        for entry in entries {
            let entry = entry?;
            let name = entry.file_name();
            if let Some(id) = name.to_str().and_then(|s| s.strip_suffix(".json"))
                && let Some(key) = parts(id)
                && entry.file_type()?.is_file()
            {
                ids.push((key, id.to_owned()));
            }
        }
        ids.sort_unstable_by_key(|a| std::cmp::Reverse(a.0));
        Ok(ids.into_iter().map(|(_, id)| id).collect())
    }
    fn read(&self, id: &str) -> io::Result<Option<CrashReport>> {
        let Some(dir) = self.directory() else {
            return Ok(None);
        };
        let file = match File::open(dir.join(format!("{id}.json"))) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            other => other?,
        };
        let mut data = Vec::new();
        file.take(LIMIT as u64 + 1).read_to_end(&mut data)?;
        if data.len() <= LIMIT {
            if let Ok(report) = serde_json::from_slice::<CrashReport>(&data)
                && report.version == 1
                && report.id == id
            {
                return Ok(Some(report));
            }
            // Leave reports from newer runtimes for a reader that knows them.
            #[derive(Deserialize)]
            struct Version {
                version: u64,
            }
            if serde_json::from_slice::<Version>(&data).is_ok_and(|v| v.version > 1) {
                return Ok(None);
            }
        }
        fs::rename(
            dir.join(format!("{id}.json")),
            dir.join(format!("{id}.invalid")),
        )?;
        Ok(None)
    }
    pub fn pending(&self) -> io::Result<Vec<CrashReport>> {
        let Some(dir) = self.directory().filter(|p| p.exists()) else {
            return Ok(Vec::new());
        };
        let _lock = self.lock_store(dir)?;
        self.reconcile(dir)?;
        let mut reports = Vec::new();
        for id in self.ids()? {
            if let Some(report) = self.read(&id)?
                && !self.is_live(dir, &report)?
            {
                reports.push(report);
                if reports.len() == COUNT {
                    break;
                }
            }
        }
        Ok(reports)
    }
    pub fn acknowledge(&self, id: &str) -> io::Result<()> {
        parts(id).ok_or_else(|| invalid("invalid crash report id"))?;
        if let Some(dir) = self.directory().filter(|p| p.exists()) {
            let _lock = self.lock_store(dir)?;
            self.acknowledge_locked(dir, id)?;
        }
        Ok(())
    }
    fn acknowledge_locked(&self, dir: &Path, id: &str) -> io::Result<()> {
        if let Some(report) = self.read(id)?
            && let Some(started) = report.process.run_started_at
            && self.is_live(dir, &report)?
        {
            let deleted = dir
                .with_added_extension("state")
                .join(format!("run-{}-{started}.deleted", report.process.pid));
            private_dir(&deleted)?;
            File::create(deleted.join(id))?;
        }
        for extension in ["json", "dmp"] {
            remove_file(&dir.join(format!("{id}.{extension}")))?;
        }
        Ok(())
    }
    fn output_dir(&self) -> io::Result<&Path> {
        self.directory()
            .ok_or_else(|| io::Error::other("crash reporting disabled"))
    }
    // A persistent lock outside the public report listing. Unlinking a lock
    // while there are waiters would let another writer lock a different inode.
    fn lock_store(&self, dir: &Path) -> io::Result<File> {
        let state = dir.with_added_extension("state");
        private_dir(&state)?;
        let lock = File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(state.join("store.lock"))?;
        // A fault can interrupt the parent while it owns this lock. The monitor
        // must be able to report failure to that parent instead of waiting on it.
        let deadline = Instant::now() + WRITE_BUDGET;
        loop {
            match lock.try_lock() {
                Ok(()) => return Ok(lock),
                Err(TryLockError::WouldBlock) if Instant::now() < deadline => {
                    thread::sleep(Duration::from_millis(5));
                }
                Err(e) => return Err(e.into()),
            }
        }
    }
    // The parent and monitor can both hold this run's shared lease. The OS
    // releases it on abrupt process exit as well as on orderly shutdown.
    fn hold_run(&self, dir: &Path, pid: u32, started: u64) -> io::Result<()> {
        if self.run_lease.get().is_none() {
            let state = dir.with_added_extension("state");
            for entry in fs::read_dir(&state)? {
                let entry = entry?;
                if entry.file_type()?.is_file()
                    && entry
                        .file_name()
                        .to_str()
                        .is_some_and(|n| n.starts_with("run-"))
                    && !leased(&entry.path())?
                {
                    let deleted = entry.path().with_added_extension("deleted");
                    if deleted.try_exists()? {
                        fs::remove_dir_all(deleted)?;
                    }
                    remove_file(&entry.path())?;
                }
            }
            let lease = File::options()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .open(state.join(format!("run-{pid}-{started}")))?;
            lease.lock_shared()?;
            self.run_lease.set(lease).expect("store locked");
        }
        Ok(())
    }
    fn is_live(&self, dir: &Path, report: &CrashReport) -> io::Result<bool> {
        match report.process.run_started_at {
            Some(started) => leased(
                &dir.with_added_extension("state")
                    .join(format!("run-{}-{started}", report.process.pid)),
            ),
            None => Ok(report.process.pid == process::id() && report.time >= self.since),
        }
    }
    // All writers hold the store lock while publishing or deleting an index.
    // The monitor holds a separate lease throughout the much longer dump write.
    fn reconcile(&self, dir: &Path) -> io::Result<()> {
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            let ty = match entry.file_type() {
                Ok(ty) => ty,
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                Err(e) => return Err(e),
            };
            let path = entry.path();
            if ty.is_file() && name.starts_with(".ox-index-") {
                remove_file(&path)?;
            } else if let Some(id) = name.strip_suffix(".json")
                && ty.is_file()
                && parts(id).is_some()
            {
                // Repair a pair interrupted by an older dump-first deletion.
                // Resolve only the canonical filename derived from the index.
                if let Some(mut report) = self.read(id)?
                    && let Some(dump) = &report.minidump
                    && (dump != &format!("{id}.dmp") || !dir.join(dump).try_exists()?)
                {
                    report.minidump = None;
                    if report.backtrace.is_empty() {
                        report.backtrace = "Dump unavailable".into();
                    }
                    self.write(&report)?;
                }
            } else if let Some(id) = name.strip_suffix(".dmp")
                && ty.is_file()
                && parts(id).is_some()
            {
                let record = self.read(id)?;
                if record
                    .as_ref()
                    .is_some_and(|r| r.minidump.as_deref() != Some(name))
                    || !dir.join(format!("{id}.json")).try_exists()?
                {
                    remove_file(&path)?;
                }
            } else if ty.is_dir() && name.starts_with(".ox-dump-") {
                match File::options()
                    .read(true)
                    .write(true)
                    .open(path.join("lease"))
                {
                    Ok(lease) => match lease.try_lock() {
                        Ok(()) => drop(lease),
                        Err(TryLockError::WouldBlock) => continue,
                        Err(TryLockError::Error(e)) => return Err(e),
                    },
                    Err(e) if e.kind() == io::ErrorKind::NotFound => (),
                    Err(e) => return Err(e),
                }
                if let Err(e) = fs::remove_dir_all(&path)
                    && e.kind() != io::ErrorKind::NotFound
                {
                    return Err(e);
                }
            }
        }
        Ok(())
    }
    /// Scratch space on the report volume for this monitor's minidump writer.
    #[doc(hidden)]
    pub fn prepare_directory(&self) -> io::Result<&Path> {
        let dir = self.output_dir()?;
        let _lock = self.lock_store(dir)?;
        private_dir(dir)?;
        if self.stage.get().is_none() {
            self.reconcile(dir)?;
            let directory = tempfile::Builder::new()
                .prefix(".ox-dump-")
                .tempdir_in(dir)?;
            let lease = File::create_new(directory.path().join("lease"))?;
            lease.lock()?;
            self.stage
                .set(DumpStage {
                    directory,
                    _lease: lease,
                })
                .expect("store locked");
        }
        Ok(self.stage.get().expect("initialized").directory.path())
    }
    fn amend(&self, id: &str, update: impl FnOnce(&mut CrashReport)) -> io::Result<()> {
        let dir = self.output_dir()?;
        let _lock = self.lock_store(dir)?;
        if let Some(mut report) = self.read(id)? {
            update(&mut report);
            self.publish_locked(&mut report, dir)?;
        }
        Ok(())
    }
    fn write(&self, report: &CrashReport) -> io::Result<()> {
        let dir = self.output_dir()?;
        let mut tmp = tempfile::Builder::new()
            .prefix(".ox-index-")
            .tempfile_in(dir)?;
        let bytes = serde_json::to_vec(report)?;
        if bytes.len() > LIMIT {
            return Err(invalid("crash report is too large"));
        }
        tmp.write_all(&bytes)?;
        tmp.persist(dir.join(format!("{}.json", report.id)))?;
        Ok(())
    }
    #[doc(hidden)]
    pub fn record(
        &'static self,
        kind: &str,
        message: &str,
        location: Option<&str>,
    ) -> io::Result<Option<String>> {
        self.record_until(Instant::now() + WRITE_BUDGET, kind, message, location)
    }
    fn record_until(
        &'static self,
        deadline: Instant,
        kind: &str,
        message: &str,
        location: Option<&str>,
    ) -> io::Result<Option<String>> {
        if self.directory.is_none() {
            return Ok(None);
        }
        let mut report = self.capture(kind, message, location);
        let id = report.id.clone();
        if submit_until(deadline, move || self.publish(&mut report))? {
            // Capture on the original thread, only AFTER the minimal index is
            // visible. A stuck unwinder or abrupt exit leaves that index intact.
            let trace = Backtrace::force_capture();
            let update_id = id.clone();
            let (done, wait) = mpsc::sync_channel(1);
            let resolve = Box::new(move || {
                let _ = done.send(self.finish(&update_id, trace));
            });
            if enqueue(&SYMBOLIZER, "oxreact-crash-symbols", 1, resolve).is_ok() {
                // Give a terminating process a chance to save its stack. A slow
                // symbolizer can still commit it later if the process survives.
                let _ = wait.recv_timeout(Duration::from_secs(1));
            } else {
                let update_id = id.clone();
                let _ = submit(move || {
                    self.amend(&update_id, |report| {
                        report.stack_pending = false;
                        report.backtrace = "Stack unavailable: symbolizer queue unavailable".into();
                    })
                });
            }
        }
        Ok(Some(id))
    }
    fn capture(&self, kind: &str, message: &str, location: Option<&str>) -> CrashReport {
        let current = thread::current();
        let name = current.name();
        let time = now();
        let pid = process::id();
        let id = format!(
            "crash-{time}-{pid}-{}",
            SEQUENCE.fetch_add(2, Ordering::Relaxed)
        );
        CrashReport {
            version: 1,
            id,
            kind: kind.into(),
            time,
            app: self.app.clone(),
            runtime: CrashRuntime {
                version: env!("CARGO_PKG_VERSION").into(),
                os: env::consts::OS.into(),
                arch: env::consts::ARCH.into(),
                build_id: self.build_id.clone(),
            },
            process: CrashProcess {
                pid,
                run_started_at: Some(self.since),
                uptime_ms: self.start.elapsed().as_millis() as u64,
            },
            thread: CrashThread {
                name: name.map(|v| self.clean(v, 128)),
                kind: KIND
                    .try_with(Cell::get)
                    .ok()
                    .flatten()
                    .unwrap_or_else(|| thread_kind(name))
                    .into(),
            },
            message: self.clean(message, 2048),
            location: location.map(|v| self.clean(v, 1024)),
            stack_pending: true,
            backtrace: "Stack unavailable: capture or symbolization did not finish".into(),
            window: WINDOW
                .try_with(|window| window.try_borrow().ok()?.clone())
                .ok()
                .flatten(),
            recovered: false,
            extra: self.extra.try_lock().map(|e| e.clone()).unwrap_or_default(),
            minidump: None,
        }
    }
    fn finish(&self, id: &str, trace: Backtrace) -> io::Result<()> {
        let mut text = LimitedText(String::new());
        let _ = write!(text, "{trace:#}");
        let backtrace = self.clean(&text.0, 24576);
        self.amend(id, |report| {
            report.stack_pending = false;
            report.backtrace = backtrace;
        })
    }
    fn publish(&self, report: &mut CrashReport) -> io::Result<()> {
        let dir = self.output_dir()?;
        let _lock = self.lock_store(dir)?;
        private_dir(dir)?;
        self.hold_run(dir, process::id(), self.since)?;
        self.reconcile(dir)?;
        self.publish_locked(report, dir)
    }
    fn publish_locked(&self, report: &mut CrashReport, dir: &Path) -> io::Result<()> {
        if let Some(started) = report.process.run_started_at
            && dir
                .with_added_extension("state")
                .join(format!("run-{}-{started}.deleted", report.process.pid))
                .join(&report.id)
                .try_exists()?
        {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "crash report was acknowledged",
            ));
        }
        // Escaped control characters can expand sixfold in JSON.
        while serde_json::to_vec(&report)?.len() > LIMIT {
            if !report.backtrace.is_empty() {
                report.backtrace.truncate(
                    report
                        .backtrace
                        .floor_char_boundary(report.backtrace.len() / 2),
                );
            } else if report.extra.pop_last().is_none() {
                return Err(invalid("crash metadata exceeds size limit"));
            }
        }
        self.write(report)?;
        // Publication has committed. Concurrent acknowledgement or a cleanup
        // failure must not roll back a minidump that a reader can already open.
        if let Ok(ids) = self.ids() {
            let mut valid = 0;
            for id in ids {
                if matches!(self.read(&id), Ok(Some(_))) {
                    valid += 1;
                    if valid > COUNT {
                        let _ = self.acknowledge_locked(dir, &id);
                    }
                }
            }
        }
        Ok(())
    }
    /// Publish the dump before its index so readers can open both. Prefer
    /// the originating V8 report when abort follows an OOM or fatal callback.
    #[doc(hidden)]
    pub fn publish_dump(
        &self,
        pid: u32,
        started_at: u64,
        thread_id: u32,
        code: u32,
        annotations: &Path,
        dump: tempfile::NamedTempFile,
    ) -> io::Result<()> {
        self.publish_fault(pid, started_at, annotations, Some((thread_id, code, dump)))
    }
    /// Publish the native fault even when the monitor cannot produce a minidump.
    #[doc(hidden)]
    pub fn publish_minimal_fault(
        &self,
        pid: u32,
        started_at: u64,
        annotations: &Path,
    ) -> io::Result<()> {
        self.publish_fault(pid, started_at, annotations, None)
    }
    fn publish_fault(
        &self,
        pid: u32,
        started_at: u64,
        annotations: &Path,
        dump: Option<(u32, u32, tempfile::NamedTempFile)>,
    ) -> io::Result<()> {
        let dir = self.output_dir()?;
        let _lock = self.lock_store(dir)?;
        private_dir(dir)?;
        self.hold_run(dir, pid, started_at)?;
        self.reconcile(dir)?;
        let time = now();
        let mut prior = None;
        for id in self.ids()? {
            let Some((when, owner, _)) = parts(&id) else {
                continue;
            };
            if when < started_at {
                break;
            }
            if owner == pid
                && let Some(report) = self.read(&id)?
                && report
                    .process
                    .run_started_at
                    .is_none_or(|start| start == started_at)
                && !report.recovered
                && matches!(report.kind.as_str(), "v8-oom" | "v8-fatal")
            {
                if dump.is_none() {
                    return Ok(());
                }
                prior = Some(report);
                break;
            }
        }
        let mut report = prior.unwrap_or_else(|| CrashReport {
            version: 1,
            id: format!(
                "crash-{time}-{pid}-{}",
                // Helpers and parent threads share the PID in the public ID.
                SEQUENCE.fetch_add(2, Ordering::Relaxed) + 1
            ),
            kind: if cfg!(target_os = "linux") {
                "signal"
            } else {
                "exception"
            }
            .into(),
            time,
            app: self.app.clone(),
            runtime: CrashRuntime {
                version: env!("CARGO_PKG_VERSION").into(),
                os: env::consts::OS.into(),
                arch: env::consts::ARCH.into(),
                build_id: self.build_id.clone(),
            },
            process: CrashProcess {
                pid,
                run_started_at: Some(started_at),
                uptime_ms: time.saturating_sub(started_at),
            },
            thread: CrashThread {
                name: None,
                kind: if cfg!(target_os = "linux")
                    && dump.as_ref().is_some_and(|(tid, _, _)| *tid == pid)
                {
                    "main"
                } else {
                    "unknown"
                }
                .into(),
            },
            message: dump.as_ref().map_or_else(
                || "Native crash".into(),
                |(tid, code, _)| format!("Native crash {code:#x} on thread {tid}"),
            ),
            location: None,
            stack_pending: false,
            backtrace: String::new(),
            window: None,
            recovered: false,
            extra: File::open(annotations)
                .ok()
                .and_then(|f| serde_json::from_reader(f.take(LIMIT as u64)).ok())
                .unwrap_or_default(),
            minidump: None,
        });
        let Some((_, _, dump)) = dump else {
            report.backtrace = "Stack unavailable: native minidump could not be saved".into();
            return self.publish_locked(&mut report, dir);
        };
        let name = format!("{}.dmp", report.id);
        let output = dir.join(&name);
        dump.persist_noclobber(&output)?;
        report.minidump = Some(name);
        if let Err(e) = self.publish_locked(&mut report, dir) {
            let _ = fs::remove_file(output);
            return Err(e);
        }
        Ok(())
    }
}

// Called under the store lock, which serializes creation and removal of leases.
fn leased(path: &Path) -> io::Result<bool> {
    let file = match File::options().read(true).write(true).open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e),
    };
    match file.try_lock() {
        Ok(()) => Ok(false),
        Err(TryLockError::WouldBlock) => Ok(true),
        Err(TryLockError::Error(e)) => Err(e),
    }
}

fn remove_file(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

fn private_dir(path: &Path) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.recursive(true).create(path)
}

fn sync_annotations(path: &Path, extra: &BTreeMap<String, String>) -> io::Result<()> {
    let mut file = tempfile::NamedTempFile::new_in(
        path.parent()
            .ok_or_else(|| invalid("missing monitor directory"))?,
    )?;
    serde_json::to_writer(file.as_file_mut(), extra)?;
    file.persist(path)?;
    Ok(())
}

struct LimitedText(String);
impl fmt::Write for LimitedText {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        let part = bounded(s, 24576 - self.0.len());
        self.0.push_str(part);
        if part.len() == s.len() {
            Ok(())
        } else {
            Err(fmt::Error)
        }
    }
}

/// Linker identity recorded by this runtime's crash reporter.
pub fn runtime_build_id() -> Option<&'static str> {
    static ID: OnceLock<Option<String>> = OnceLock::new();
    ID.get_or_init(build_id).as_deref()
}

fn build_id() -> Option<String> {
    use object::Object;
    #[cfg(target_os = "linux")]
    let executable = Path::new("/proc/self/exe");
    #[cfg(not(target_os = "linux"))]
    let executable = env::current_exe().ok()?;
    let data = object::read::ReadCache::new(File::open(executable).ok()?);
    let obj = object::File::parse(&data).ok()?;
    let hex = |v: &[u8]| v.iter().map(|b| format!("{b:02x}")).collect::<String>();
    if let Ok(Some(id)) = obj.build_id() {
        return Some(hex(id));
    }
    if let Ok(Some(id)) = obj.mach_uuid() {
        return Some(hex(&id));
    }
    obj.pdb_info()
        .ok()
        .flatten()
        .map(|p| format!("{}-{}", hex(&p.guid()), p.age()))
}

fn thread_kind(name: Option<&str>) -> &'static str {
    match name.unwrap_or("") {
        "main" => "main",
        "oxreact-document" => "document",
        "oxreact" => "render",
        "oxreact-worker" => "web-worker",
        "oxreact-net" | "oxreact-host-services" => "io",
        n if n.starts_with("oxreact-render") => "render",
        n if n.starts_with("oxreact-layout") || n.starts_with("oxreact-style") => "worker-pool",
        _ => "native",
    }
}

#[doc(hidden)]
pub fn set_window(id: String, url: &str) {
    if let Some(r) = REPORTS.get() {
        WINDOW.with_borrow_mut(|v| {
            *v = Some(Window {
                id,
                url: r.clean(url, 1024),
            })
        });
    }
}
#[doc(hidden)]
pub fn update_window_url(url: &str) {
    if let Some(reports) = current() {
        WINDOW.with_borrow_mut(|window| {
            if let Some(window) = window {
                window.url = reports.clean(url, 1024);
            }
        });
    }
}
#[doc(hidden)]
pub fn in_thread<R>(kind: &'static str, f: impl FnOnce() -> R) -> R {
    struct Reset(Option<&'static str>);
    impl Drop for Reset {
        fn drop(&mut self) {
            KIND.set(self.0);
        }
    }
    let _reset = Reset(KIND.replace(Some(kind)));
    f()
}
#[doc(hidden)]
pub fn configure(reports: CrashReports) {
    let _ = REPORTS.set(reports);
}
pub fn current() -> Option<&'static CrashReports> {
    REPORTS.get()
}
#[doc(hidden)]
pub fn install_hook() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let previous = panic::take_hook();
        panic::set_hook(Box::new(move |info| {
            if let Some(reports) = current()
                && RECORDING
                    .try_with(|flag| !flag.replace(true))
                    .unwrap_or(false)
            {
                let deadline = Instant::now() + WRITE_BUDGET;
                let message = info.payload_as_str().unwrap_or("Rust panic");
                let location = info.location().map(|v| v.to_string());
                let id = reports
                    .record_until(deadline, "panic", message, location.as_deref())
                    .ok()
                    .flatten();
                let _ = LAST.try_with(|slot| {
                    if let Ok(mut last) = slot.try_borrow_mut() {
                        *last = id;
                    }
                });
                let _ = RECORDING.try_with(|flag| flag.set(false));
            }
            previous(info);
        }));
    });
}
#[doc(hidden)]
pub fn caught<F: FnOnce() -> R + panic::UnwindSafe, R>(f: F) -> thread::Result<R> {
    let result = panic::catch_unwind(f);
    if result.is_err() {
        mark_recovered(take_panic_id());
    }
    result
}
#[doc(hidden)]
pub fn take_panic_id() -> Option<String> {
    LAST.try_with(|slot| slot.try_borrow_mut().ok()?.take())
        .ok()
        .flatten()
}
#[doc(hidden)]
pub fn mark_recovered(id: Option<String>) {
    if let Some(id) = id
        && let Some(reports) = current()
    {
        let _ = submit(move || reports.amend(&id, |report| report.recovered = true));
    }
}

/// Exercise the real panic hook on a test-control-selected thread. Exit during
/// the unwind so a pool's catch boundary cannot keep the fixture alive.
#[doc(hidden)]
pub fn panic_for_test() -> ! {
    struct Exit;
    impl Drop for Exit {
        fn drop(&mut self) {
            std::process::exit(101)
        }
    }
    let _exit = Exit;
    panic!("panic requested by test control");
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_store(dir: &Path) -> CrashReports {
        CrashReports::new(
            Some(dir.into()),
            CrashApp {
                name: "probe".into(),
                identifier: "test.store".into(),
                version: None,
            },
            Instant::now(),
        )
    }

    #[test]
    fn minimal_record_precedes_the_standard_backtrace_lock() {
        use std::process::Stdio;
        const CHILD: &str = "OXREACT_TEST_BACKTRACE_LOCK";
        if let Some(dir) = env::var_os(CHILD) {
            let reports = Box::leak(Box::new(test_store(Path::new(&dir))));
            // The standard hook holds std's actual backtrace lock while writing
            // the panic to stderr. The parent stops reading this bounded pipe.
            drop(panic::take_hook());
            let holder = thread::spawn(|| {
                let _ = panic::catch_unwind(|| panic!("{}", "x".repeat(4 * 1024 * 1024)));
            });
            io::stdin().read_exact(&mut [0]).unwrap();
            reports
                .record("panic", "review fixture", Some("fixture.rs:3"))
                .unwrap();
            holder.join().unwrap();
            return;
        }

        for interrupt in [false, true] {
            let tmp = tempfile::tempdir().unwrap();
            let dir = tmp.path().join("reports");
            let mut child = process::Command::new(env::current_exe().unwrap())
                .args([
                    "--exact",
                    "crash::tests::minimal_record_precedes_the_standard_backtrace_lock",
                    "--nocapture",
                ])
                .env(CHILD, &dir)
                .env("RUST_BACKTRACE", "0")
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap();
            let mut stderr = child.stderr.take().unwrap();
            let (holding, started) = mpsc::channel();
            let (release, drain) = mpsc::channel::<()>();
            let reader = thread::spawn(move || {
                stderr.read_exact(&mut [0]).unwrap();
                holding.send(()).unwrap();
                let _ = drain.recv();
                io::copy(&mut stderr, &mut io::sink()).unwrap();
            });
            started.recv_timeout(Duration::from_secs(15)).unwrap();
            let deadline = Instant::now() + WRITE_BUDGET;
            child.stdin.take().unwrap().write_all(&[1]).unwrap();
            let minimal = loop {
                let record = fs::read_dir(&dir)
                    .ok()
                    .into_iter()
                    .flatten()
                    .flatten()
                    .find(|e| e.path().extension().is_some_and(|ext| ext == "json"))
                    .and_then(|e| {
                        serde_json::from_reader::<_, serde_json::Value>(File::open(e.path()).ok()?)
                            .ok()
                    });
                if record.is_some() || Instant::now() >= deadline {
                    break record;
                }
                thread::sleep(Duration::from_millis(10));
            };
            if interrupt {
                child.kill().unwrap();
            }
            drop(release);
            let status = child.wait().unwrap();
            reader.join().unwrap();
            let minimal = minimal.expect("no minimal report while std's backtrace lock was held");
            assert_eq!(minimal["stack_pending"], true);
            assert_eq!(minimal["location"], "fixture.rs:3");
            let reports = test_store(&dir).pending().unwrap();
            assert_eq!(reports.len(), 1);
            assert_eq!(reports[0].id, minimal["id"]);
            if interrupt {
                assert!(reports[0].stack_pending);
                assert!(reports[0].backtrace.contains("unavailable"));
            } else {
                assert!(status.success());
                assert!(!reports[0].stack_pending);
                assert!(reports[0].backtrace.contains("0x"));
            }
        }
    }

    #[test]
    fn minimal_native_fault_preserves_a_published_fatal_record() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("reports");
        let annotations = tmp.path().join("annotations");
        fs::write(&annotations, br#"{"tag":"native"}"#).unwrap();
        let store = test_store(&dir);
        let (pid, start) = (process::id(), store.started_at());
        store
            .publish_minimal_fault(pid, start, &annotations)
            .unwrap();
        let ids = store.ids().unwrap();
        let minimal = store.read(&ids[0]).unwrap().unwrap();
        assert_eq!(minimal.process.run_started_at, Some(start));
        assert_eq!(minimal.process.pid, pid);
        assert_eq!(minimal.thread.kind, "unknown");
        assert_eq!(minimal.extra["tag"], "native");
        assert_eq!(minimal.message, "Native crash");
        assert!(minimal.minidump.is_none());
        assert!(!minimal.stack_pending);
        store.acknowledge(&ids[0]).unwrap();
        let mut fatal = store.capture("v8-fatal", "original location", Some("v8.cc:16"));
        store.publish(&mut fatal).unwrap();
        let before = fs::read(dir.join(format!("{}.json", fatal.id))).unwrap();
        store
            .publish_minimal_fault(pid, start, &annotations)
            .unwrap();
        assert_eq!(store.ids().unwrap(), vec![fatal.id.clone()]);
        assert_eq!(
            fs::read(dir.join(format!("{}.json", fatal.id))).unwrap(),
            before
        );
    }

    #[test]
    fn a_late_writer_cannot_republish_an_acknowledged_id() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("reports");
        let writer = test_store(&dir);
        let reader = test_store(&dir);
        let mut report = writer.capture("panic", "first", None);
        writer.publish(&mut report).unwrap();
        reader.acknowledge(&report.id).unwrap();
        report.recovered = true;
        let _ = writer.publish(&mut report);
        assert!(writer.read(&report.id).unwrap().is_none());
        reader.acknowledge(&report.id).unwrap();
    }

    #[test]
    fn pending_waits_for_the_producing_run_to_end() {
        const CHILD: &str = "OXREACT_TEST_LIVE_CRASH_PRODUCER";
        if let Some(dir) = env::var_os(CHILD) {
            let dir = PathBuf::from(dir);
            let store = test_store(&dir);
            let mut report = store.capture("panic", "recoverable", None);
            store.publish(&mut report).unwrap();
            fs::write(dir.join("ready"), []).unwrap();
            io::stdin().read_to_end(&mut Vec::new()).unwrap();
            return;
        }
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("reports");
        let observer = test_store(&dir);
        let mut child = process::Command::new(env::current_exe().unwrap())
            .args([
                "--exact",
                "crash::tests::pending_waits_for_the_producing_run_to_end",
            ])
            .env(CHILD, &dir)
            .stdin(process::Stdio::piped())
            .spawn()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        while !dir.join("ready").exists() {
            assert!(Instant::now() < deadline && child.try_wait().unwrap().is_none());
            thread::sleep(Duration::from_millis(10));
        }
        let active = observer.pending().unwrap();
        drop(child.stdin.take());
        assert!(child.wait().unwrap().success());
        assert!(active.is_empty());
        assert_eq!(observer.pending().unwrap().len(), 1);
    }

    #[test]
    fn malformed_indexes_do_not_displace_readable_reports() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("reports");
        let store = test_store(&dir);
        let mut report = store.capture("panic", "test", None);
        for n in 0..COUNT {
            report.id = format!("crash-1-7-{n}");
            store.publish(&mut report).unwrap();
        }
        fs::write(dir.join("crash-3-7-0.json"), b"{").unwrap();
        report.id = "crash-4-7-0".into();
        store.publish(&mut report).unwrap();
        assert!(!dir.join("crash-3-7-0.json").exists());
        assert!(dir.join("crash-3-7-0.invalid").exists());
        assert_eq!(store.ids().unwrap().len(), COUNT);
        assert!(dir.join("crash-1-7-1.json").exists());
    }

    #[test]
    fn interrupted_dump_transactions_leave_no_visible_broken_pairs() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("crashes");
        let producer = test_store(&dir);
        let consumer = test_store(&dir);
        let live = tempfile::NamedTempFile::new_in(producer.prepare_directory().unwrap()).unwrap();
        let orphan = dir.join("crash-1-2-3.dmp");
        fs::write(&orphan, b"unfinished pair").unwrap();
        let abandoned = dir.join(".ox-dump-abandoned");
        fs::create_dir(&abandoned).unwrap();
        fs::write(abandoned.join("partial"), []).unwrap();
        consumer.pending().unwrap();
        assert!(!orphan.exists());
        assert!(!abandoned.exists());
        assert!(live.path().exists());

        // An older writer could remove the dump before removing its index.
        let old = test_store(&dir);
        let file = tempfile::NamedTempFile::new_in(old.prepare_directory().unwrap()).unwrap();
        old.publish_dump(7, 1, 7, 11, &dir.join("annotations"), file)
            .unwrap();
        drop(old);
        let report = consumer.pending().unwrap().pop().unwrap();
        fs::remove_file(dir.join(report.minidump.unwrap())).unwrap();
        let repaired = consumer.pending().unwrap().pop().unwrap();
        assert_eq!(repaired.id, report.id);
        assert!(repaired.minidump.is_none());

        // A failed dump removal must already have unpublished its index.
        fs::create_dir(&orphan).unwrap();
        let index = dir.join("crash-1-2-3.json");
        fs::write(&index, []).unwrap();
        assert!(consumer.acknowledge("crash-1-2-3").is_err());
        assert!(!index.exists());
    }

    #[test]
    fn reporting_omits_busy_thread_local_metadata() {
        let dir = tempfile::tempdir().unwrap();
        let store = test_store(dir.path());
        WINDOW.with_borrow_mut(|_| {
            let report = store.capture("panic", "cleanup", None);
            assert!(report.window.is_none());
        });
        LAST.with_borrow_mut(|_| assert!(take_panic_id().is_none()));
    }

    #[test]
    fn replaced_monitor_gets_the_current_annotations() {
        let dir = tempfile::tempdir().unwrap();
        let store = test_store(&dir.path().join("reports"));
        let first = dir.path().join("first.json");
        let second = dir.path().join("second.json");
        store.monitor_annotations(first.clone()).unwrap();
        store.set_extra("channel", "old").unwrap();
        store.monitor_annotations(second.clone()).unwrap();
        assert_eq!(fs::read(&first).unwrap(), fs::read(&second).unwrap());
        assert!(
            store
                .monitor_annotations(dir.path().join("missing/annotations"))
                .is_err()
        );
        store.set_extra("channel", "new").unwrap();
        assert_eq!(fs::read_to_string(&first).unwrap(), r#"{"channel":"old"}"#);
        assert_eq!(fs::read_to_string(&second).unwrap(), r#"{"channel":"new"}"#);
        store.clear_monitor_annotations();
        store.remove_extra("channel").unwrap();
        assert_eq!(fs::read_to_string(&second).unwrap(), r#"{"channel":"new"}"#);
    }

    #[test]
    fn failed_annotation_sync_preserves_the_previous_snapshot() {
        let dir = tempfile::tempdir().unwrap();
        let store = test_store(dir.path());
        store.set_extra("channel", "old").unwrap();
        let monitor = tempfile::tempdir().unwrap();
        store
            .monitor_annotations(monitor.path().join("annotations.json"))
            .unwrap();
        monitor.close().unwrap();
        assert!(store.set_extra("channel", "new").is_err());
        assert_eq!(store.extra.lock().unwrap()["channel"], "old");
        assert!(store.remove_extra("channel").is_err());
        assert_eq!(store.extra.lock().unwrap()["channel"], "old");
    }

    #[test]
    fn caught_hook_reports_recovery_and_chains_the_previous_hook() {
        const CHILD: &str = "OXREACT_TEST_CAUGHT_PANIC";
        if let Some(path) = env::var_os(CHILD) {
            static PREVIOUS: AtomicU64 = AtomicU64::new(0);
            panic::set_hook(Box::new(|info| {
                // Count, and say what panicked, so a failing child explains itself
                // to the parent that prints its stderr.
                eprintln!("panic in the chained hook: {info}");
                PREVIOUS.fetch_add(1, Ordering::Relaxed);
            }));
            let app = CrashApp {
                name: "test".into(),
                identifier: "test".into(),
                version: None,
            };
            configure(CrashReports::new(Some(path.into()), app, Instant::now()));
            install_hook();
            assert!(caught(|| panic!("caught inside module")).is_err());
            let store = current().unwrap();
            let ids = store.ids().unwrap();
            assert_eq!(ids.len(), 1);
            assert!(store.read(&ids[0]).unwrap().unwrap().recovered);
            RECORDING.set(true);
            assert!(caught(|| panic!("nested")).is_err());
            assert_eq!(store.ids().unwrap().len(), 1);
            assert_eq!(PREVIOUS.load(Ordering::Relaxed), 2);

            let (release, stalled) = mpsc::channel();
            let (running, started) = mpsc::channel();
            enqueue(
                &SYMBOLIZER,
                "oxreact-crash-symbols",
                1,
                Box::new(move || {
                    let _ = running.send(());
                    let _ = stalled.recv_timeout(Duration::from_secs(15));
                }),
            )
            .unwrap();
            // The queue holds one job, and try_send returns once the job is in
            // that slot, which the worker frees only when it takes the job. Wait
            // until it has, or a loaded machine can leave the slot full when the
            // report below queues its symbolization, which is then given up.
            started.recv_timeout(Duration::from_secs(10)).unwrap();
            let id = store.record("v8-oom", "exhausted", None).unwrap().unwrap();
            let saved = store.read(&id).unwrap().unwrap();
            assert_eq!(saved.kind, "v8-oom");
            assert!(saved.stack_pending);
            release.send(()).unwrap();
            let deadline = Instant::now() + Duration::from_secs(10);
            loop {
                let report = store.read(&id).unwrap().unwrap();
                if !report.stack_pending {
                    assert!(report.backtrace.contains("0x"));
                    break;
                }
                assert!(Instant::now() < deadline);
                thread::sleep(Duration::from_millis(10));
            }

            // The hook must return even when local report I/O stalls. Queue a
            // stand-in for slow I/O, release it after the hook's deadline, and
            // use a second job to verify the writer remains available.
            let (release, stalled) = mpsc::channel();
            let started = Instant::now();
            submit(move || {
                stalled
                    .recv_timeout(Duration::from_secs(15))
                    .map_err(io::Error::other)
            })
            .unwrap();
            assert!(started.elapsed() >= WRITE_BUDGET);
            release.send(()).unwrap();
            submit(|| Ok(())).unwrap();
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let started = Instant::now();
        let child = process::Command::new(env::current_exe().unwrap())
            .args([
                "--exact",
                "crash::tests::caught_hook_reports_recovery_and_chains_the_previous_hook",
                "--nocapture",
            ])
            .env(CHILD, dir.path())
            .output()
            .unwrap();
        assert!(
            child.status.success(),
            "child {} after {:?}\nstdout:\n{}\nstderr:\n{}",
            child.status,
            started.elapsed(),
            String::from_utf8_lossy(&child.stdout),
            String::from_utf8_lossy(&child.stderr),
        );
    }

    #[test]
    fn escaped_annotations_and_stack_stay_within_the_json_budget() {
        let root = tempfile::tempdir().unwrap();
        let store = CrashReports::new(
            Some(root.path().into()),
            CrashApp {
                name: "test".into(),
                identifier: "test".into(),
                version: None,
            },
            Instant::now(),
        );
        let mut report = store.capture("panic", "failure", None);
        let id = report.id.clone();
        report.backtrace = "é".repeat(12000);
        // Include an oversized annotation snapshot from a monitor so even a
        // fully trimmed stack cannot make the first serialization fit.
        for key in 0..40 {
            report.extra.insert(key.to_string(), "\0".repeat(256));
        }
        report.message = "\0".repeat(2048);
        store.publish(&mut report).unwrap();
        let saved = store.read(&id).unwrap().unwrap();
        assert_eq!(saved.message, report.message);
        assert!(saved.extra.len() < 40);
        assert!(
            root.path()
                .join(format!("{id}.json"))
                .metadata()
                .unwrap()
                .len()
                <= LIMIT as u64
        );
    }

    #[test]
    fn store_is_lazy_bounded_private_and_acknowledges_the_pair() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("crashes");
        let mut store = CrashReports::new(
            Some(root.clone()),
            CrashApp {
                name: "Photo".into(),
                identifier: "example.photo".into(),
                version: Some("1.0".into()),
            },
            Instant::now(),
        );
        store.home = Some("/home/test".into());
        store.set_extra("channel", "beta").unwrap();
        assert!(!root.exists());
        assert!(store.acknowledge("../unrelated").is_err());
        assert!(store.set_extra("big", &"x".repeat(257)).is_err());
        for _ in 0..COUNT + 1 {
            let mut report = store.capture("panic", "/home/test/image", Some("/home/test/file:2"));
            store.publish(&mut report).unwrap();
            store
                .finish(&report.id, Backtrace::force_capture())
                .unwrap();
        }
        assert!(store.pending().unwrap().is_empty());
        drop(store); // Release the older run as a real exit would.
        let store = test_store(&root);
        let reports = store.pending().unwrap();
        assert_eq!(reports.len(), COUNT);
        let r = &reports[0];
        assert_eq!(r.message, "~/image");
        assert_eq!(r.extra["channel"], "beta");
        assert!(r.backtrace.contains("0x"));
        assert!(r.runtime.build_id.is_some());
        assert!(
            root.join(format!("{}.json", r.id))
                .metadata()
                .unwrap()
                .len()
                <= LIMIT as u64
        );
        let dump = root.join(format!("{}.dmp", r.id));
        fs::write(&dump, []).unwrap();
        store.acknowledge(&r.id).unwrap();
        assert!(!dump.exists());
        assert_eq!(store.pending().unwrap().len(), COUNT - 1);
    }
}
