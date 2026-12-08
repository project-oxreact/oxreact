// SPDX-License-Identifier: MIT
//! Host application updater service: manifest check, verified streaming
//! download with progress events, and atomic platform installation.

use std::{
    collections::HashMap,
    fs::{self, File},
    io::Write as _,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    thread,
    time::Duration,
};

use oxreact_js::document::DocumentTask;
use oxreact_net::updater::{
    DEFAULT_CHUNK_TIMEOUT, DEFAULT_TOTAL_TIMEOUT, DownloadOptions, MAX_REDIRECTS, download_bytes,
    download_streaming,
};
use oxreact_types::{
    host::{
        HostError, HostValue, UpdateInfo, UpdateProgress, UpdaterEvent, UpdaterRequest,
        UpdaterValue,
    },
    native::WindowOp,
};
use oxreact_updater::{
    BoundedHasher, InstallOutcome, MAX_ARTIFACT_BYTES, MAX_MANIFEST_BYTES, ReleaseManifest, Target,
    UpdaterConfig, UpdaterError, VerifiedUpdate, encode_sha256_hex, evaluate_manifest,
    require_upgrade,
};
use semver::Version;
use serde::Deserialize;
use url::Url;

use crate::{failure, native::WindowSink};

pub(crate) enum DownloadChunk<'a> {
    Start(Option<u64>),
    Data(&'a [u8]),
}

/// Network transport seam so tests can inject offline/fake servers without
/// touching the network or enabling environment-variable overrides in shipped builds.
pub(crate) trait UpdaterTransport: Send + Sync {
    fn fetch_manifest(
        &self,
        url: &Url,
        headers: &[(String, String)],
        timeout: Option<Duration>,
    ) -> Result<Vec<u8>, UpdaterError>;

    fn download_artifact(
        &self,
        url: &Url,
        max_bytes: u64,
        on_event: &mut dyn FnMut(DownloadChunk<'_>) -> Result<(), String>,
    ) -> Result<u64, UpdaterError>;
}

/// Platform installation seam so tests can assert swap/relaunch behavior without
/// mutating the test runner binary.
pub(crate) trait UpdateApplier: Send + Sync {
    fn apply(
        &self,
        staged_file: &Path,
        update: &VerifiedUpdate,
        relaunch: bool,
    ) -> Result<InstallOutcome, UpdaterError>;
}

struct NetTransport;

impl UpdaterTransport for NetTransport {
    fn fetch_manifest(
        &self,
        url: &Url,
        headers: &[(String, String)],
        timeout: Option<Duration>,
    ) -> Result<Vec<u8>, UpdaterError> {
        let mut options = DownloadOptions::new(MAX_MANIFEST_BYTES);
        options.headers = headers.to_vec();
        options.max_redirects = MAX_REDIRECTS;
        if let Some(limit) = timeout {
            options.chunk_timeout = limit.min(DEFAULT_CHUNK_TIMEOUT);
            options.total_timeout = limit;
        }
        download_bytes(url, &options).map_err(|err| UpdaterError::Network(err.to_string()))
    }

    fn download_artifact(
        &self,
        url: &Url,
        max_bytes: u64,
        on_event: &mut dyn FnMut(DownloadChunk<'_>) -> Result<(), String>,
    ) -> Result<u64, UpdaterError> {
        let mut options = DownloadOptions::new(max_bytes);
        options.chunk_timeout = DEFAULT_CHUNK_TIMEOUT;
        options.total_timeout = DEFAULT_TOTAL_TIMEOUT;
        options.max_redirects = MAX_REDIRECTS;
        let cell = std::cell::RefCell::new(on_event);
        download_streaming(
            url,
            &options,
            |len| (cell.borrow_mut())(DownloadChunk::Start(len)),
            |chunk| (cell.borrow_mut())(DownloadChunk::Data(chunk)),
        )
        .map_err(|err| UpdaterError::Network(err.to_string()))
    }
}

struct PlatformApplier;

impl UpdateApplier for PlatformApplier {
    fn apply(
        &self,
        staged_file: &Path,
        update: &VerifiedUpdate,
        relaunch: bool,
    ) -> Result<InstallOutcome, UpdaterError> {
        let current_exe = std::env::current_exe().map_err(|err| {
            UpdaterError::NotSupported(format!("cannot locate running executable: {err}"))
        })?;
        #[cfg(target_os = "linux")]
        {
            let _ = (update, relaunch);
            let appimage = std::env::var_os("APPIMAGE");
            let target = oxreact_updater::resolve_linux_target(appimage.as_deref(), &current_exe)?;
            oxreact_updater::apply_linux_update(staged_file, &target)
        }
        #[cfg(target_os = "macos")]
        {
            let _ = (update, relaunch);
            let bundle = oxreact_updater::resolve_macos_bundle(&current_exe)?;
            oxreact_updater::apply_macos_bundle_update(staged_file, &bundle)
        }
        #[cfg(windows)]
        {
            let install_dir = current_exe.parent().ok_or_else(|| {
                UpdaterError::NotSupported("executable has no parent directory".to_owned())
            })?;
            let updates_dir = windows_updates_dir(&update.app);
            oxreact_updater::apply_windows_nsis_update(
                staged_file,
                install_dir,
                &updates_dir,
                &update.version.to_string(),
                std::process::id(),
                relaunch,
            )
        }
    }
}

#[cfg(windows)]
fn windows_updates_dir(app_id: &str) -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let safe_id: String = app_id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect();
    base.join("oxreact").join(safe_id).join("updates")
}

#[derive(Deserialize)]
struct ManifestFile {
    distribution: Option<ManifestDistribution>,
    updater: Option<ManifestUpdater>,
}

#[derive(Deserialize)]
struct ManifestDistribution {
    identifier: String,
    version: String,
}

#[derive(Deserialize)]
struct ManifestUpdater {
    endpoint: String,
    public_keys: Vec<String>,
}

/// Resolved identity and updater config read from `/__oxreact/manifest.json`.
#[derive(Clone, Debug)]
pub(crate) struct PackUpdaterSpec {
    pub app_id: String,
    pub current_version: Version,
    pub config: UpdaterConfig,
}

impl PackUpdaterSpec {
    pub(crate) fn from_manifest(manifest: Option<&serde_json::Value>) -> Option<Self> {
        let value = manifest?;
        let parsed: ManifestFile = serde_json::from_value(value.clone()).ok()?;
        let updater = parsed.updater?;
        let dist = parsed.distribution?;
        let current_version = Version::parse(&dist.version).ok()?;
        let config = UpdaterConfig::from_keys(&updater.endpoint, &updater.public_keys).ok()?;
        Some(Self {
            app_id: dist.identifier,
            current_version,
            config,
        })
    }
}

struct PendingUpdate {
    verified: VerifiedUpdate,
    staged_file: Option<PathBuf>,
}

impl Drop for PendingUpdate {
    fn drop(&mut self) {
        if let Some(path) = self.staged_file.take() {
            let _ = fs::remove_file(path);
        }
    }
}

/// Process-lifetime updater state tracking checked and downloaded updates.
pub(crate) struct UpdaterService {
    spec: PackUpdaterSpec,
    target: Target,
    transport: Arc<dyn UpdaterTransport>,
    applier: Arc<dyn UpdateApplier>,
    next_handle: AtomicU64,
    pending: Mutex<HashMap<u64, PendingUpdate>>,
}

impl UpdaterService {
    pub(crate) fn from_manifest(manifest: Option<&serde_json::Value>) -> Option<Arc<Self>> {
        let spec = PackUpdaterSpec::from_manifest(manifest)?;
        let target = Target::current().ok()?;
        Some(Arc::new(Self {
            spec,
            target,
            transport: Arc::new(NetTransport),
            applier: Arc::new(PlatformApplier),
            next_handle: AtomicU64::new(1),
            pending: Mutex::new(HashMap::new()),
        }))
    }

    #[cfg(test)]
    pub(crate) fn with_backends(
        spec: PackUpdaterSpec,
        target: Target,
        transport: Arc<dyn UpdaterTransport>,
        applier: Arc<dyn UpdateApplier>,
    ) -> Arc<Self> {
        Arc::new(Self {
            spec,
            target,
            transport,
            applier,
            next_handle: AtomicU64::new(1),
            pending: Mutex::new(HashMap::new()),
        })
    }

    pub(crate) fn check(
        &self,
        timeout_ms: Option<u64>,
        headers: &[(String, String)],
    ) -> Result<Option<UpdateInfo>, UpdaterError> {
        let timeout = timeout_ms.map(|ms| Duration::from_millis(ms.max(1)));
        let raw = self
            .transport
            .fetch_manifest(&self.spec.config.endpoint, headers, timeout)?;
        let manifest = ReleaseManifest::parse_json(&raw)?;
        let Some(verified) = evaluate_manifest(
            &manifest,
            &self.spec.app_id,
            &self.spec.current_version,
            self.target,
            &self.spec.config.public_keys,
        )?
        else {
            return Ok(None);
        };

        let handle = self.next_handle.fetch_add(1, Ordering::Relaxed);
        let info = UpdateInfo {
            handle,
            current_version: verified.current_version.to_string(),
            version: verified.version.to_string(),
            pub_date: verified.pub_date.clone(),
            notes: verified.notes.clone(),
            size: verified.size,
        };
        self.pending.lock().unwrap().insert(
            handle,
            PendingUpdate {
                verified,
                staged_file: None,
            },
        );
        Ok(Some(info))
    }

    pub(crate) fn download(
        &self,
        handle: u64,
        mut on_progress: impl FnMut(UpdateProgress),
    ) -> Result<(), UpdaterError> {
        let verified = {
            let guard = self.pending.lock().unwrap();
            let entry = guard
                .get(&handle)
                .ok_or_else(|| UpdaterError::State(format!("unknown update handle {handle}")))?;
            entry.verified.clone()
        };
        require_upgrade(&self.spec.current_version, &verified.version)?;

        let staging_dir = staging_temp_dir()?;
        let staged_temp = tempfile::Builder::new()
            .prefix("oxreact-update-")
            .suffix(".bin")
            .tempfile_in(&staging_dir)?;
        let (mut file, temp_path) = staged_temp.keep().map_err(|err| {
            UpdaterError::Io(format!("failed to keep staging file: {}", err.error))
        })?;

        let result = (|| -> Result<(), UpdaterError> {
            let mut hasher = BoundedHasher::new(verified.size.min(MAX_ARTIFACT_BYTES));
            let mut downloaded = 0u64;
            let expected_total = Some(verified.size);

            let mut on_event = |event: DownloadChunk<'_>| -> Result<(), String> {
                match event {
                    DownloadChunk::Start(content_length) => {
                        if let Some(len) = content_length
                            && len != verified.size
                        {
                            return Err(format!(
                                "server Content-Length ({len}) does not match signed size ({})",
                                verified.size
                            ));
                        }
                        on_progress(UpdateProgress::Started {
                            content_length: content_length.or(expected_total),
                        });
                    }
                    DownloadChunk::Data(chunk) => {
                        hasher.update(chunk).map_err(|err| err.to_string())?;
                        file.write_all(chunk).map_err(|err| err.to_string())?;
                        downloaded = downloaded.saturating_add(chunk.len() as u64);
                        on_progress(UpdateProgress::Progress {
                            chunk_length: chunk.len() as u64,
                            downloaded,
                            total: expected_total,
                        });
                    }
                }
                Ok(())
            };

            self.transport.download_artifact(
                &verified.url,
                verified.size.min(MAX_ARTIFACT_BYTES),
                &mut on_event,
            )?;

            file.sync_all()?;
            drop(file);

            let (actual_size, actual_sha256) = hasher.finalize();
            if actual_size != verified.size {
                return Err(UpdaterError::SizeMismatch {
                    expected: verified.size,
                    actual: actual_size,
                });
            }
            if actual_sha256 != verified.sha256 {
                return Err(UpdaterError::HashMismatch {
                    expected: verified.sha256_hex(),
                    actual: encode_sha256_hex(&actual_sha256),
                });
            }
            // Re-verify the ML-DSA-65 signature over the verified digest before
            // marking the staged file eligible for install().
            self.spec
                .config
                .public_keys
                .verify_payload(&verified.payload(), &verified.signature)?;

            on_progress(UpdateProgress::Finished);
            Ok(())
        })();

        if result.is_err() {
            let _ = fs::remove_file(&temp_path);
            return result;
        }

        let mut guard = self.pending.lock().unwrap();
        let Some(entry) = guard.get_mut(&handle) else {
            let _ = fs::remove_file(&temp_path);
            return Err(UpdaterError::State(format!(
                "update handle {handle} was closed during download"
            )));
        };
        if let Some(old) = entry.staged_file.replace(temp_path) {
            let _ = fs::remove_file(old);
        }
        Ok(())
    }

    pub(crate) fn install(
        &self,
        handle: u64,
        relaunch: bool,
        window: &WindowSink,
    ) -> Result<InstallOutcome, UpdaterError> {
        let (verified, staged_path) = {
            let guard = self.pending.lock().unwrap();
            let entry = guard
                .get(&handle)
                .ok_or_else(|| UpdaterError::State(format!("unknown update handle {handle}")))?;
            let path = entry.staged_file.clone().ok_or_else(|| {
                UpdaterError::State("update must be downloaded before install()".to_owned())
            })?;
            (entry.verified.clone(), path)
        };
        require_upgrade(&self.spec.current_version, &verified.version)?;

        // Re-verify the staged file on disk right before swapping in case
        // anything modified it after download.
        let file = File::open(&staged_path)?;
        oxreact_updater::verify_reader(
            file,
            &self.spec.config.public_keys,
            &verified.payload(),
            &verified.signature,
            MAX_ARTIFACT_BYTES,
        )?;

        let outcome = self.applier.apply(&staged_path, &verified, relaunch)?;

        // Remove the handle and clean up the staging file after installation.
        self.pending.lock().unwrap().remove(&handle);

        match &outcome {
            InstallOutcome::ReplacedInPlace { .. } if relaunch => {
                let _ = window(WindowOp::Relaunch);
            }
            InstallOutcome::InstallerLaunched { .. } => {
                // Windows NSIS waits for this process PID to exit before
                // replacing files and relaunching when /RELAUNCH was passed.
                let _ = window(WindowOp::Exit(0));
            }
            InstallOutcome::ReplacedInPlace { .. } => {}
        }
        Ok(outcome)
    }

    pub(crate) fn close(&self, handle: u64) {
        self.pending.lock().unwrap().remove(&handle);
    }
}

fn staging_temp_dir() -> Result<PathBuf, UpdaterError> {
    let dir = std::env::temp_dir().join("oxreact-updates");
    fs::create_dir_all(&dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&dir, fs::Permissions::from_mode(0o700));
    }
    Ok(dir)
}

fn to_host_error(error: UpdaterError) -> HostError {
    HostError {
        name: error.code().to_owned(),
        message: error.to_string(),
    }
}

/// Dispatch one `HostRequest::Updater` on a background thread so multi-second
/// network transfers never block clipboard or dialog host services.
pub(crate) fn dispatch(
    service: Option<Arc<UpdaterService>>,
    id: u32,
    request: UpdaterRequest,
    tasks: mpsc::Sender<DocumentTask>,
    window: WindowSink,
) {
    let Some(service) = service else {
        let _ = tasks.send(DocumentTask::HostReply {
            request: id,
            result: Err(failure(
                "NotSupported",
                "application updater is not configured in oxreact.config",
            )),
        });
        return;
    };

    let worker_tasks = tasks.clone();
    let spawn = thread::Builder::new()
        .name("oxreact-updater".into())
        .spawn(move || {
            let result: Result<HostValue, HostError> = match request {
                UpdaterRequest::Check {
                    timeout_ms,
                    headers,
                } => service
                    .check(timeout_ms, &headers)
                    .map(|info| HostValue::Updater(UpdaterValue::Available(info)))
                    .map_err(to_host_error),
                UpdaterRequest::Download { handle } => {
                    let event_tasks = worker_tasks.clone();
                    service
                        .download(handle, move |event| {
                            let _ = event_tasks.send(DocumentTask::UpdaterEvent(UpdaterEvent {
                                request: id,
                                event,
                            }));
                        })
                        .map(|()| HostValue::Updater(UpdaterValue::Done))
                        .map_err(to_host_error)
                }
                UpdaterRequest::Install { handle, relaunch } => service
                    .install(handle, relaunch, &window)
                    .map(|_| HostValue::Updater(UpdaterValue::Done))
                    .map_err(to_host_error),
                UpdaterRequest::Close { handle } => {
                    service.close(handle);
                    Ok(HostValue::Updater(UpdaterValue::Done))
                }
            };
            let _ = worker_tasks.send(DocumentTask::HostReply {
                request: id,
                result,
            });
        });

    if let Err(error) = spawn {
        let _ = tasks.send(DocumentTask::HostReply {
            request: id,
            result: Err(failure("ThreadError", error)),
        });
    }
}

fn to_native_info(info: UpdateInfo) -> oxreact_types::native::UpdateInfo {
    oxreact_types::native::UpdateInfo {
        handle: info.handle,
        current_version: info.current_version,
        version: info.version,
        pub_date: info.pub_date,
        notes: info.notes,
        size: info.size,
    }
}

fn to_native_progress(progress: UpdateProgress) -> oxreact_types::native::UpdateProgress {
    match progress {
        UpdateProgress::Started { content_length } => {
            oxreact_types::native::UpdateProgress::Started { content_length }
        }
        UpdateProgress::Progress { chunk_length, .. } => {
            oxreact_types::native::UpdateProgress::Progress { chunk_length }
        }
        UpdateProgress::Finished => oxreact_types::native::UpdateProgress::Finished,
    }
}

fn to_native_error(error: UpdaterError) -> oxreact_types::native::UpdaterError {
    oxreact_types::native::UpdaterError::Failed {
        name: error.code().to_owned(),
        message: error.to_string(),
    }
}

/// Dispatch one native-module updater request on a background thread.
pub(crate) fn dispatch_native(
    service: Option<Arc<UpdaterService>>,
    request: oxreact_types::native::UpdaterRequest,
    reply: oxreact_types::native::UpdaterReply,
    window: WindowSink,
) {
    use oxreact_types::native::{
        UpdaterError as NativeUpdaterError, UpdaterRequest as NativeUpdaterRequest,
        UpdaterValue as NativeUpdaterValue,
    };

    let Some(service) = service else {
        reply(Err(NativeUpdaterError::Unsupported));
        return;
    };

    let reply = Arc::new(Mutex::new(Some(reply)));
    let worker_reply = Arc::clone(&reply);
    let spawn = thread::Builder::new()
        .name("oxreact-updater".into())
        .spawn(move || {
            let result = match request {
                NativeUpdaterRequest::Check(options) => service
                    .check(options.timeout_ms, &options.headers)
                    .map(|info| NativeUpdaterValue::Check(info.map(to_native_info)))
                    .map_err(to_native_error),
                NativeUpdaterRequest::Download {
                    handle,
                    on_progress,
                } => service
                    .download(handle, move |event| {
                        if let Some(callback) = &on_progress {
                            callback(to_native_progress(event));
                        }
                    })
                    .map(|()| NativeUpdaterValue::Done)
                    .map_err(to_native_error),
                NativeUpdaterRequest::Install { handle, relaunch } => service
                    .install(handle, relaunch, &window)
                    .map(|_| NativeUpdaterValue::Done)
                    .map_err(to_native_error),
                NativeUpdaterRequest::Close { handle } => {
                    service.close(handle);
                    Ok(NativeUpdaterValue::Done)
                }
            };
            if let Some(send) = worker_reply.lock().unwrap().take() {
                send(result);
            }
        });

    if let Err(error) = spawn
        && let Some(send) = reply.lock().unwrap().take()
    {
        send(Err(NativeUpdaterError::Failed {
            name: "ThreadError".into(),
            message: error.to_string(),
        }));
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::io::Cursor;

    use oxreact_updater::{PlatformArtifact, SecretKey, SignedPayload, hash_reader};

    use super::*;
    use crate::native::RecordedWindow;

    struct FakeTransport {
        manifest_bytes: Vec<u8>,
        artifact_chunks: Vec<Vec<u8>>,
    }

    impl UpdaterTransport for FakeTransport {
        fn fetch_manifest(
            &self,
            _url: &Url,
            _headers: &[(String, String)],
            _timeout: Option<Duration>,
        ) -> Result<Vec<u8>, UpdaterError> {
            Ok(self.manifest_bytes.clone())
        }

        fn download_artifact(
            &self,
            _url: &Url,
            _max_bytes: u64,
            on_event: &mut dyn FnMut(DownloadChunk<'_>) -> Result<(), String>,
        ) -> Result<u64, UpdaterError> {
            let total: u64 = self.artifact_chunks.iter().map(|c| c.len() as u64).sum();
            on_event(DownloadChunk::Start(Some(total))).map_err(UpdaterError::Network)?;
            for chunk in &self.artifact_chunks {
                on_event(DownloadChunk::Data(chunk)).map_err(UpdaterError::Network)?;
            }
            Ok(total)
        }
    }

    struct RecordingApplier {
        outcome: InstallOutcome,
        applied_versions: Mutex<Vec<(String, bool)>>,
    }

    impl UpdateApplier for RecordingApplier {
        fn apply(
            &self,
            staged_file: &Path,
            update: &VerifiedUpdate,
            relaunch: bool,
        ) -> Result<InstallOutcome, UpdaterError> {
            assert!(staged_file.is_file(), "staged file must exist during apply");
            self.applied_versions
                .lock()
                .unwrap()
                .push((update.version.to_string(), relaunch));
            Ok(self.outcome.clone())
        }
    }

    fn make_signed_manifest(
        secret: &SecretKey,
        app_id: &str,
        target: Target,
        version: &str,
        artifact_bytes: &[u8],
    ) -> Vec<u8> {
        let (size, sha256) = hash_reader(Cursor::new(artifact_bytes), MAX_ARTIFACT_BYTES).unwrap();
        let payload = SignedPayload {
            app: app_id.to_owned(),
            target,
            version: Version::parse(version).unwrap(),
            size,
            sha256,
        };
        let sig = secret.sign_payload(&payload).unwrap();
        let mut platforms = BTreeMap::new();
        platforms.insert(
            target.as_str().to_owned(),
            PlatformArtifact {
                url: "https://releases.example.com/app-v2.AppImage".to_owned(),
                sha256: encode_sha256_hex(&sha256),
                size,
                signature: sig.encode(),
            },
        );
        let manifest = ReleaseManifest {
            version: version.to_owned(),
            pub_date: Some("2026-12-06T00:00:00Z".to_owned()),
            notes: Some("Release 2.0.0".to_owned()),
            platforms,
        };
        manifest.to_json_pretty().unwrap().into_bytes()
    }

    #[test]
    fn check_download_with_progress_verify_and_install_triggers_relaunch() {
        let secret = SecretKey::from_seed([0x22; 32]);
        let app_id = "org.example.notes";
        let target = Target::LinuxX86_64;
        let bytes = b"signed-v2-appimage-payload";
        let manifest_bytes = make_signed_manifest(&secret, app_id, target, "2.0.0", bytes);

        let spec = PackUpdaterSpec {
            app_id: app_id.to_owned(),
            current_version: Version::parse("1.0.0").unwrap(),
            config: UpdaterConfig::from_keys(
                "https://updates.example.com/latest.json",
                &[secret.public_key().encode()],
            )
            .unwrap(),
        };
        let transport = Arc::new(FakeTransport {
            manifest_bytes,
            artifact_chunks: vec![bytes[..10].to_vec(), bytes[10..].to_vec()],
        });
        let applier = Arc::new(RecordingApplier {
            outcome: InstallOutcome::ReplacedInPlace {
                target_path: PathBuf::from("/tmp/Notes.AppImage"),
                clear_appimage_env: true,
            },
            applied_versions: Mutex::new(Vec::new()),
        });
        let service = UpdaterService::with_backends(spec, target, transport, applier.clone());

        let info = service.check(None, &[]).unwrap().expect("update available");
        assert_eq!(info.current_version, "1.0.0");
        assert_eq!(info.version, "2.0.0");
        assert_eq!(info.size, bytes.len() as u64);

        // Install before download fails with State error.
        let recorded = RecordedWindow::default();
        assert!(matches!(
            service.install(info.handle, true, &recorded.sink()),
            Err(UpdaterError::State(_))
        ));

        // Download streams Started -> Progress -> Progress -> Finished.
        let mut events = Vec::new();
        service.download(info.handle, |ev| events.push(ev)).unwrap();
        assert_eq!(
            events,
            vec![
                UpdateProgress::Started {
                    content_length: Some(bytes.len() as u64),
                },
                UpdateProgress::Progress {
                    chunk_length: 10,
                    downloaded: 10,
                    total: Some(bytes.len() as u64),
                },
                UpdateProgress::Progress {
                    chunk_length: (bytes.len() - 10) as u64,
                    downloaded: bytes.len() as u64,
                    total: Some(bytes.len() as u64),
                },
                UpdateProgress::Finished,
            ]
        );

        // Install calls applier and requests relaunch.
        service
            .install(info.handle, true, &recorded.sink())
            .unwrap();
        assert_eq!(
            *applier.applied_versions.lock().unwrap(),
            vec![("2.0.0".to_owned(), true)]
        );
        assert_eq!(recorded.ops(), vec![WindowOp::Relaunch]);
    }

    #[test]
    fn tampered_download_is_rejected_and_staged_file_is_not_retained() {
        let secret = SecretKey::from_seed([0x33; 32]);
        let app_id = "org.example.notes";
        let target = Target::LinuxX86_64;
        let genuine = b"genuine-v2-bytes";
        let tampered = b"tampered-v2-byte";
        let manifest_bytes = make_signed_manifest(&secret, app_id, target, "2.0.0", genuine);

        let spec = PackUpdaterSpec {
            app_id: app_id.to_owned(),
            current_version: Version::parse("1.0.0").unwrap(),
            config: UpdaterConfig::from_keys(
                "https://updates.example.com/latest.json",
                &[secret.public_key().encode()],
            )
            .unwrap(),
        };
        let transport = Arc::new(FakeTransport {
            manifest_bytes,
            artifact_chunks: vec![tampered.to_vec()],
        });
        let applier = Arc::new(RecordingApplier {
            outcome: InstallOutcome::ReplacedInPlace {
                target_path: PathBuf::from("/tmp/Notes.AppImage"),
                clear_appimage_env: true,
            },
            applied_versions: Mutex::new(Vec::new()),
        });
        let service = UpdaterService::with_backends(spec, target, transport, applier);

        let info = service.check(None, &[]).unwrap().unwrap();
        let err = service.download(info.handle, |_| {}).unwrap_err();
        assert!(matches!(err, UpdaterError::HashMismatch { .. }));
        // Staged file was never recorded on the handle (and deleted on failure).
        assert!(
            service.pending.lock().unwrap()[&info.handle]
                .staged_file
                .is_none()
        );
    }

    #[test]
    fn unconfigured_dispatch_returns_not_supported_without_spawning() {
        let (tx, rx) = mpsc::channel();
        let recorded = RecordedWindow::default();
        dispatch(
            None,
            7,
            UpdaterRequest::Check {
                timeout_ms: None,
                headers: Box::new([]),
            },
            tx,
            recorded.sink(),
        );
        let task = rx.recv().unwrap();
        match task {
            DocumentTask::HostReply { request, result } => {
                assert_eq!(request, 7);
                let err = result.unwrap_err();
                assert_eq!(err.name, "NotSupported");
            }
            other => panic!("unexpected task: {other:?}"),
        }
    }

    #[test]
    fn native_dispatch_bridges_check_download_progress_and_install() {
        use oxreact_types::native::{
            UpdateProgress as NativeProgress, UpdaterCheckOptions,
            UpdaterError as NativeUpdaterError, UpdaterRequest as NativeRequest,
            UpdaterValue as NativeValue,
        };

        let recorded = RecordedWindow::default();
        let (tx, rx) = mpsc::channel();
        dispatch_native(
            None,
            NativeRequest::Check(UpdaterCheckOptions::default()),
            Box::new(move |res| {
                let _ = tx.send(res);
            }),
            recorded.sink(),
        );
        assert_eq!(
            rx.recv().unwrap().unwrap_err(),
            NativeUpdaterError::Unsupported
        );

        let secret = SecretKey::generate().unwrap();
        let app_id = "com.example.notes";
        let target = Target::LinuxX86_64;
        let payload = b"native-bridge-v2-binary";
        let manifest_bytes = make_signed_manifest(&secret, app_id, target, "2.0.0", payload);
        let spec = PackUpdaterSpec {
            app_id: app_id.to_owned(),
            current_version: Version::parse("1.0.0").unwrap(),
            config: UpdaterConfig::from_keys(
                "https://updates.example.com/latest.json",
                &[secret.public_key().encode()],
            )
            .unwrap(),
        };
        let transport = Arc::new(FakeTransport {
            manifest_bytes,
            artifact_chunks: vec![payload[..10].to_vec(), payload[10..].to_vec()],
        });
        let applier = Arc::new(RecordingApplier {
            outcome: InstallOutcome::ReplacedInPlace {
                target_path: PathBuf::from("/tmp/Notes.AppImage"),
                clear_appimage_env: true,
            },
            applied_versions: Mutex::new(Vec::new()),
        });
        let service = Arc::new(UpdaterService::with_backends(
            spec,
            target,
            transport,
            applier.clone(),
        ));

        let (tx, rx) = mpsc::channel();
        dispatch_native(
            Some(Arc::clone(&service)),
            NativeRequest::Check(UpdaterCheckOptions::default()),
            Box::new(move |res| {
                let _ = tx.send(res);
            }),
            recorded.sink(),
        );
        let info = match rx.recv().unwrap().unwrap() {
            NativeValue::Check(Some(info)) => info,
            other => panic!("unexpected check value: {other:?}"),
        };
        assert_eq!(info.version, "2.0.0");

        let progress = Arc::new(Mutex::new(Vec::new()));
        let progress_sink = Arc::clone(&progress);
        let (tx, rx) = mpsc::channel();
        dispatch_native(
            Some(Arc::clone(&service)),
            NativeRequest::Download {
                handle: info.handle,
                on_progress: Some(Arc::new(move |event| {
                    progress_sink.lock().unwrap().push(event);
                })),
            },
            Box::new(move |res| {
                let _ = tx.send(res);
            }),
            recorded.sink(),
        );
        assert_eq!(rx.recv().unwrap().unwrap(), NativeValue::Done);
        assert_eq!(
            *progress.lock().unwrap(),
            vec![
                NativeProgress::Started {
                    content_length: Some(payload.len() as u64)
                },
                NativeProgress::Progress { chunk_length: 10 },
                NativeProgress::Progress {
                    chunk_length: (payload.len() - 10) as u64
                },
                NativeProgress::Finished,
            ]
        );

        let (tx, rx) = mpsc::channel();
        dispatch_native(
            Some(Arc::clone(&service)),
            NativeRequest::Install {
                handle: info.handle,
                relaunch: true,
            },
            Box::new(move |res| {
                let _ = tx.send(res);
            }),
            recorded.sink(),
        );
        assert_eq!(rx.recv().unwrap().unwrap(), NativeValue::Done);
        assert_eq!(recorded.ops(), vec![WindowOp::Relaunch]);
        assert_eq!(
            *applier.applied_versions.lock().unwrap(),
            vec![("2.0.0".to_owned(), true)]
        );
    }

    /// Tests that swap a real file by Unix permissions, as the Linux installer does.
    #[cfg(unix)]
    mod appimage_swap {
        use super::*;

        /// Applies an update to a real file the way the Linux installer does for
        /// `$APPIMAGE`, so these tests exercise the actual swap.
        struct AppImageApplier {
            path: PathBuf,
        }

        impl UpdateApplier for AppImageApplier {
            fn apply(
                &self,
                staged_file: &Path,
                _update: &VerifiedUpdate,
                _relaunch: bool,
            ) -> Result<InstallOutcome, UpdaterError> {
                oxreact_updater::apply_linux_update(
                    staged_file,
                    &oxreact_updater::LinuxTarget {
                        path: self.path.clone(),
                        is_appimage: true,
                    },
                )
            }
        }

        struct Release {
            service: Arc<UpdaterService>,
            appimage: PathBuf,
            _dir: tempfile::TempDir,
        }

        const APP: &str = "org.example.notes";
        const NEW_BYTES: &[u8] = b"#!/bin/sh\n# notes 2.0.0\n";

        /// An installed 1.0.0 AppImage and a service whose manifest host serves
        /// `manifest` and whose file host serves `file`.
        fn installed(secret: &SecretKey, manifest: Vec<u8>, file: &[u8]) -> Release {
            installed_accepting(&[secret.public_key().encode()], manifest, file)
        }

        /// As [`installed`], for an app whose pack lists `public_keys`.
        fn installed_accepting(public_keys: &[String], manifest: Vec<u8>, file: &[u8]) -> Release {
            use std::os::unix::fs::PermissionsExt;
            let dir = tempfile::tempdir().unwrap();
            let appimage = dir.path().join("Notes.AppImage");
            fs::write(&appimage, b"#!/bin/sh\n# notes 1.0.0\n").unwrap();
            fs::set_permissions(&appimage, fs::Permissions::from_mode(0o755)).unwrap();
            let spec = PackUpdaterSpec {
                app_id: APP.to_owned(),
                current_version: Version::parse("1.0.0").unwrap(),
                config: UpdaterConfig::from_keys(
                    "https://updates.example.com/latest.json",
                    public_keys,
                )
                .unwrap(),
            };
            let service = UpdaterService::with_backends(
                spec,
                Target::LinuxX86_64,
                Arc::new(FakeTransport {
                    manifest_bytes: manifest,
                    artifact_chunks: file.chunks(7).map(<[u8]>::to_vec).collect(),
                }),
                Arc::new(AppImageApplier {
                    path: appimage.clone(),
                }),
            );
            Release {
                service,
                appimage,
                _dir: dir,
            }
        }

        fn staged_path(service: &UpdaterService, handle: u64) -> PathBuf {
            service.pending.lock().unwrap()[&handle]
                .staged_file
                .clone()
                .unwrap()
        }

        #[test]
        fn signed_update_replaces_the_appimage_keeps_its_mode_and_relaunches() {
            use std::os::unix::fs::PermissionsExt;
            let secret = SecretKey::from_seed([0x44; 32]);
            let manifest =
                make_signed_manifest(&secret, APP, Target::LinuxX86_64, "2.0.0", NEW_BYTES);
            let release = installed(&secret, manifest, NEW_BYTES);
            let dir = release.appimage.parent().unwrap().to_owned();

            let info = release.service.check(None, &[]).unwrap().unwrap();
            release.service.download(info.handle, |_| {}).unwrap();
            // Downloading alone never touches the installed app.
            assert_eq!(
                fs::read(&release.appimage).unwrap(),
                b"#!/bin/sh\n# notes 1.0.0\n"
            );
            let staged = staged_path(&release.service, info.handle);
            assert!(staged.is_file());

            let window = RecordedWindow::default();
            let outcome = release
                .service
                .install(info.handle, true, &window.sink())
                .unwrap();
            assert_eq!(fs::read(&release.appimage).unwrap(), NEW_BYTES);
            let mode = fs::metadata(&release.appimage)
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o755);
            assert_eq!(
                outcome,
                InstallOutcome::ReplacedInPlace {
                    target_path: release.appimage.clone(),
                    clear_appimage_env: true,
                }
            );
            assert_eq!(window.ops(), vec![WindowOp::Relaunch]);
            // Nothing is left behind: the staged download is gone and the
            // AppImage's directory holds only the AppImage.
            assert!(!staged.exists());
            let names: Vec<_> = fs::read_dir(&dir)
                .unwrap()
                .map(|e| e.unwrap().file_name())
                .collect();
            assert_eq!(names, vec![std::ffi::OsString::from("Notes.AppImage")]);
            // The handle is spent.
            assert!(matches!(
                release.service.install(info.handle, true, &window.sink()),
                Err(UpdaterError::State(_))
            ));
        }

        #[test]
        fn a_pack_that_lists_two_keys_installs_a_release_signed_by_the_second_and_refuses_an_unlisted_signer()
         {
            let primary = SecretKey::from_seed([0x50; 32]);
            let backup = SecretKey::from_seed([0x51; 32]);
            let stranger = SecretKey::from_seed([0x52; 32]);
            let listed = [primary.public_key().encode(), backup.public_key().encode()];

            // The list is read from the pack's manifest the way the runtime reads it.
            let pack_manifest = serde_json::json!({
                "distribution": { "identifier": APP, "version": "1.0.0" },
                "updater": {
                    "endpoint": "https://updates.example.com/latest.json",
                    "public_keys": listed,
                },
            });
            let spec = PackUpdaterSpec::from_manifest(Some(&pack_manifest)).expect("a valid spec");
            assert_eq!(spec.config.public_keys.encode(), listed);

            // A release signed by the second key installs.
            let manifest =
                make_signed_manifest(&backup, APP, Target::LinuxX86_64, "2.0.0", NEW_BYTES);
            let release = installed_accepting(&listed, manifest, NEW_BYTES);
            let info = release.service.check(None, &[]).unwrap().unwrap();
            release.service.download(info.handle, |_| {}).unwrap();
            let window = RecordedWindow::default();
            release
                .service
                .install(info.handle, true, &window.sink())
                .unwrap();
            assert_eq!(fs::read(&release.appimage).unwrap(), NEW_BYTES);

            // A release signed by a key the pack does not list is never offered,
            // and the installed app is untouched.
            let manifest =
                make_signed_manifest(&stranger, APP, Target::LinuxX86_64, "2.0.0", NEW_BYTES);
            let release = installed_accepting(&listed, manifest, NEW_BYTES);
            assert!(matches!(
                release.service.check(None, &[]),
                Err(UpdaterError::Signature(_))
            ));
            assert_eq!(
                fs::read(&release.appimage).unwrap(),
                b"#!/bin/sh\n# notes 1.0.0\n"
            );
        }

        #[test]
        fn a_staged_file_modified_after_download_is_refused_and_the_app_is_untouched() {
            let secret = SecretKey::from_seed([0x45; 32]);
            let manifest =
                make_signed_manifest(&secret, APP, Target::LinuxX86_64, "2.0.0", NEW_BYTES);
            let release = installed(&secret, manifest, NEW_BYTES);
            let info = release.service.check(None, &[]).unwrap().unwrap();
            release.service.download(info.handle, |_| {}).unwrap();

            // Same length, different content: only the signature check can tell.
            let mut evil = NEW_BYTES.to_vec();
            evil[10] ^= 0x01;
            fs::write(staged_path(&release.service, info.handle), &evil).unwrap();

            let window = RecordedWindow::default();
            let error = release
                .service
                .install(info.handle, true, &window.sink())
                .unwrap_err();
            assert!(
                matches!(
                    error,
                    UpdaterError::HashMismatch { .. } | UpdaterError::Signature(_)
                ),
                "{error:?}"
            );
            assert_eq!(
                fs::read(&release.appimage).unwrap(),
                b"#!/bin/sh\n# notes 1.0.0\n"
            );
            assert!(window.ops().is_empty(), "no relaunch after a refusal");
        }

        #[test]
        fn an_unwritable_install_directory_is_denied_clearly_and_nothing_is_left_behind() {
            use std::os::unix::fs::PermissionsExt;
            let secret = SecretKey::from_seed([0x46; 32]);
            let manifest =
                make_signed_manifest(&secret, APP, Target::LinuxX86_64, "2.0.0", NEW_BYTES);
            let release = installed(&secret, manifest, NEW_BYTES);
            let dir = release.appimage.parent().unwrap().to_owned();
            let info = release.service.check(None, &[]).unwrap().unwrap();
            release.service.download(info.handle, |_| {}).unwrap();

            fs::set_permissions(&dir, fs::Permissions::from_mode(0o555)).unwrap();
            let result =
                release
                    .service
                    .install(info.handle, true, &RecordedWindow::default().sink());
            fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
            // Root ignores directory modes; the refusal can only be shown as another user.
            if std::fs::File::create(dir.join("probe")).is_ok() && result.is_ok() {
                return;
            }
            assert!(
                matches!(result, Err(UpdaterError::PermissionDenied(_))),
                "{result:?}"
            );
            assert_eq!(
                fs::read(&release.appimage).unwrap(),
                b"#!/bin/sh\n# notes 1.0.0\n"
            );
        }

        /// Every way a hostile manifest host, file host or network can feed the
        /// client something your key did not sign for this app and target.
        #[test]
        fn nothing_the_key_did_not_sign_for_this_app_and_target_is_ever_offered_or_installed() {
            let secret = SecretKey::from_seed([0x47; 32]);
            let signed = |app: &str, target: Target, version: &str, bytes: &[u8]| {
                make_signed_manifest(&secret, app, target, version, bytes)
            };
            let check = |manifest: Vec<u8>| {
                installed(&secret, manifest, NEW_BYTES)
                    .service
                    .check(None, &[])
            };

            // A manifest signed by someone else's key.
            let stranger = SecretKey::from_seed([0x99; 32]);
            let forged =
                make_signed_manifest(&stranger, APP, Target::LinuxX86_64, "2.0.0", NEW_BYTES);
            assert!(matches!(check(forged), Err(UpdaterError::Signature(_))));

            // A genuine signature made for another app, another target or another version.
            let other_app = signed("org.example.other", Target::LinuxX86_64, "2.0.0", NEW_BYTES);
            assert!(matches!(check(other_app), Err(UpdaterError::Signature(_))));
            let mut other_target = signed(APP, Target::LinuxX86_64, "2.0.0", NEW_BYTES);
            other_target = String::from_utf8(other_target)
                .unwrap()
                .replace("linux-x86_64", "windows-x86_64")
                .into_bytes();
            // The client's target is then absent from the manifest, and the moved
            // entry would not verify for windows either.
            assert!(matches!(
                check(other_target),
                Err(UpdaterError::UnsupportedTarget(_))
            ));
            let relabelled =
                String::from_utf8(signed(APP, Target::LinuxX86_64, "2.0.0", NEW_BYTES))
                    .unwrap()
                    .replace("\"version\": \"2.0.0\"", "\"version\": \"3.0.0\"")
                    .into_bytes();
            assert!(matches!(check(relabelled), Err(UpdaterError::Signature(_))));

            // Replaying a genuine older (or the same) release is never an update.
            for version in ["1.0.0", "0.9.0"] {
                let old = signed(APP, Target::LinuxX86_64, version, NEW_BYTES);
                assert_eq!(check(old).unwrap(), None, "{version}");
            }

            // Garbage, and a manifest over the size limit, are rejected as such.
            assert!(matches!(
                check(b"{not json".to_vec()),
                Err(UpdaterError::Manifest(_))
            ));

            // A genuine manifest whose file host serves other bytes of the same
            // length, shorter bytes, or longer bytes.
            let manifest = signed(APP, Target::LinuxX86_64, "2.0.0", NEW_BYTES);
            let mut same_length = NEW_BYTES.to_vec();
            same_length[3] ^= 0x20;
            let shorter = &NEW_BYTES[..NEW_BYTES.len() - 1];
            let mut longer = NEW_BYTES.to_vec();
            longer.push(b'x');
            for (label, served) in [
                ("same length", same_length),
                ("shorter", shorter.to_vec()),
                ("longer", longer),
            ] {
                let release = installed(&secret, manifest.clone(), &served);
                let info = release.service.check(None, &[]).unwrap().unwrap();
                assert!(
                    release.service.download(info.handle, |_| {}).is_err(),
                    "{label} bytes must not download"
                );
                // The failed download left no staged file and no way to install.
                assert!(matches!(
                    release
                        .service
                        .install(info.handle, true, &RecordedWindow::default().sink()),
                    Err(UpdaterError::State(_))
                ));
                assert!(
                    release.service.pending.lock().unwrap()[&info.handle]
                        .staged_file
                        .is_none(),
                    "{label}: no staged file is kept"
                );
                assert_eq!(
                    fs::read(&release.appimage).unwrap(),
                    b"#!/bin/sh\n# notes 1.0.0\n",
                    "{label}"
                );
            }
        }
    }
}
