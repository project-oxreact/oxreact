// SPDX-License-Identifier: MIT
//! `oxreact update` CLI subcommands: keygen, macOS bundle archiving, artifact signing, and manifest merging.

use std::{
    collections::BTreeMap,
    env,
    fs::{self, File, OpenOptions},
    io::Write as _,
    path::{Path, PathBuf},
};

use oxreact_updater::{
    MAX_ARTIFACT_BYTES, PlatformArtifact, ReleaseManifest, SecretKey, SignedFragment,
    SignedPayload, Target, create_app_archive, encode_sha256_hex, extract_app_archive, hash_reader,
    validate_https_url,
};
use semver::Version;
use serde::Deserialize;
use zeroize::Zeroizing;

use crate::{config::CONFIG_FILENAMES, error::CliError};

/// Environment variable holding an ML-DSA-65 private seed (`ml-dsa-65-seed:<base64>`)
/// for non-interactive CI signing.
pub const PRIVATE_KEY_ENV: &str = "OXREACT_UPDATER_PRIVATE_KEY";

#[derive(Clone, Debug)]
pub struct KeygenOptions {
    pub out: PathBuf,
    pub pub_out: Option<PathBuf>,
    pub force: bool,
}

#[derive(Clone, Debug)]
pub struct KeygenSummary {
    pub private_key_path: PathBuf,
    pub public_key_path: Option<PathBuf>,
    pub public_key: String,
}

#[derive(Clone, Debug)]
pub struct ArchiveOptions {
    pub bundle: PathBuf,
    pub out: PathBuf,
}

#[derive(Clone, Debug)]
pub struct SignOptions {
    pub artifact: PathBuf,
    pub app: String,
    pub version: String,
    pub targets: Vec<Target>,
    pub key_file: Option<PathBuf>,
    pub out: Option<PathBuf>,
}

#[derive(Clone, Debug)]
pub struct SignOutput {
    pub target: Target,
    pub fragment_path: PathBuf,
    pub fragment: SignedFragment,
}

#[derive(Clone, Debug)]
pub struct ManifestEntryInput {
    pub url: String,
    pub fragment_path: PathBuf,
}

#[derive(Clone, Debug)]
pub struct ManifestOptions {
    pub version: String,
    pub notes: Option<String>,
    pub notes_file: Option<PathBuf>,
    pub pub_date: Option<String>,
    pub entries: Vec<ManifestEntryInput>,
    pub out: PathBuf,
}

/// One installer record that `oxreact build --artifacts-json` writes, as
/// `oxreact update sign --from-artifacts` reads it back.
#[derive(Clone, Debug, Deserialize)]
pub struct ArtifactRecord {
    pub identifier: String,
    pub version: String,
    pub os: String,
    pub arch: String,
    pub kind: String,
    pub path: PathBuf,
    #[serde(default)]
    pub bundle_path: Option<PathBuf>,
}

#[derive(Clone, Debug)]
pub struct SignArtifactsOptions {
    /// The JSON file `oxreact build --artifacts-json` wrote.
    pub records: PathBuf,
    pub key_file: Option<PathBuf>,
}

/// Write a build's final installer records, with absolute paths, for
/// `oxreact update sign --from-artifacts`.
pub fn write_artifact_records(
    out: &Path,
    artifacts: &[crate::installer::FinalArtifact],
) -> Result<(), CliError> {
    let mut records = artifacts.to_vec();
    for record in &mut records {
        record.path = absolutize_path(&record.path)?;
        if let Some(bundle) = &record.bundle_path {
            record.bundle_path = Some(absolutize_path(bundle)?);
        }
    }
    if let Some(parent) = out.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(|source| CliError::Io {
            path: parent.to_path_buf(),
            source,
        })?;
    }
    let json = serde_json::to_string_pretty(&records)?;
    fs::write(out, format!("{json}\n")).map_err(|source| CliError::Io {
        path: out.to_path_buf(),
        source,
    })
}

/// Sign every update file a build produced. The identifier, version and
/// target come from the build's own records, so they cannot be mistyped:
/// AppImages and NSIS setup programs are signed as they are, and a macOS
/// build's signed `.app` is archived next to its disk image first. A universal
/// build's two records share one archive and get one signature each.
pub fn run_sign_from_artifacts(
    options: &SignArtifactsOptions,
) -> Result<Vec<SignOutput>, CliError> {
    let raw = fs::read(&options.records).map_err(|source| CliError::Io {
        path: options.records.clone(),
        source,
    })?;
    let records: Vec<ArtifactRecord> = serde_json::from_slice(&raw).map_err(|err| {
        CliError::Usage(format!(
            "{} is not an oxreact build artifact list: {err}",
            options.records.display()
        ))
    })?;
    if records.is_empty() {
        return Err(CliError::Usage(
            "the build produced no installers to sign (was it built with --no-installer?)"
                .to_owned(),
        ));
    }
    /// One update file, with everything that signs it, in record order.
    struct UpdateFile {
        file: PathBuf,
        /// The signed `.app` to archive into `file` first (macOS only).
        bundle: Option<PathBuf>,
        app: String,
        version: String,
        targets: Vec<Target>,
    }
    let mut files: Vec<UpdateFile> = Vec::new();
    for record in &records {
        let target = Target::from_os_arch(&record.os, &record.arch)
            .map_err(|err| CliError::Usage(err.to_string()))?;
        let (expected_os, archive_of) = match record.kind.as_str() {
            "AppImage" => ("linux", None),
            "Nsis" => ("windows", None),
            "Dmg" => {
                let bundle = record.bundle_path.clone().ok_or_else(|| {
                    CliError::Usage(format!(
                        "record for {} has no signed .app to archive",
                        record.path.display()
                    ))
                })?;
                ("darwin", Some(bundle))
            }
            other => {
                return Err(CliError::Usage(format!("unknown installer kind {other:?}")));
            }
        };
        if record.os != expected_os {
            return Err(CliError::Usage(format!(
                "{} installer {} is recorded for os {:?}",
                record.kind,
                record.path.display(),
                record.os
            )));
        }
        let file = if archive_of.is_some() {
            record.path.with_extension("app.tar.gz")
        } else {
            record.path.clone()
        };
        match files.iter_mut().find(|entry| entry.file == file) {
            Some(entry) => {
                if entry.app != record.identifier || entry.version != record.version {
                    return Err(CliError::Usage(format!(
                        "records for {} disagree on identifier or version",
                        file.display()
                    )));
                }
                if !entry.targets.contains(&target) {
                    entry.targets.push(target);
                }
            }
            None => files.push(UpdateFile {
                file,
                bundle: archive_of,
                app: record.identifier.clone(),
                version: record.version.clone(),
                targets: vec![target],
            }),
        }
    }
    let mut outputs = Vec::new();
    for entry in files {
        if let Some(bundle) = entry.bundle {
            run_archive(&ArchiveOptions {
                bundle,
                out: entry.file.clone(),
            })?;
        }
        outputs.extend(run_sign(&SignOptions {
            artifact: entry.file,
            app: entry.app,
            version: entry.version,
            targets: entry.targets,
            key_file: options.key_file.clone(),
            out: None,
        })?);
    }
    Ok(outputs)
}

/// Parse a `<https-url>=<sig-json-path>` CLI entry argument.
pub fn parse_manifest_entry(raw: &str) -> Result<ManifestEntryInput, CliError> {
    let Some((url, path)) = raw.split_once('=') else {
        return Err(CliError::Usage(format!(
            "invalid --entry {raw:?}: expected <https-url>=<path-to-sig.json>"
        )));
    };
    if url.trim().is_empty() || path.trim().is_empty() {
        return Err(CliError::Usage(format!(
            "invalid --entry {raw:?}: both URL and signature file path must be non-empty"
        )));
    }
    Ok(ManifestEntryInput {
        url: url.trim().to_owned(),
        fragment_path: PathBuf::from(path.trim()),
    })
}

/// Generate an ML-DSA-65 updater keypair.
///
/// Refuses to write the private key inside a project directory or git worktree
/// (or to overwrite an existing key file) unless `options.force` is set.
pub fn run_keygen(options: &KeygenOptions) -> Result<KeygenSummary, CliError> {
    let abs_out = absolutize_path(&options.out)?;
    if !options.force {
        if abs_out.exists() {
            return Err(CliError::Usage(format!(
                "refusing to overwrite existing private key {} (pass --force to overwrite)",
                abs_out.display()
            )));
        }
        if let Some(reason) = unsafe_private_key_location(&abs_out) {
            return Err(CliError::Usage(format!(
                "refusing to write private key inside {reason} ({}); choose a path outside the repository/project or pass --force",
                abs_out.display()
            )));
        }
    }

    let secret = SecretKey::generate().map_err(|err| CliError::Usage(err.to_string()))?;
    let public = secret.public_key().encode();
    let encoded_secret = secret.encode();

    if let Some(parent) = abs_out.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(|source| CliError::Io {
            path: parent.to_path_buf(),
            source,
        })?;
    }
    write_private_key_file(&abs_out, encoded_secret.as_bytes(), options.force)?;

    if let Some(pub_out) = &options.pub_out {
        if let Some(parent) = pub_out.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent).map_err(|source| CliError::Io {
                path: parent.to_path_buf(),
                source,
            })?;
        }
        fs::write(pub_out, format!("{public}\n")).map_err(|source| CliError::Io {
            path: pub_out.clone(),
            source,
        })?;
    }

    Ok(KeygenSummary {
        private_key_path: abs_out,
        public_key_path: options.pub_out.clone(),
        public_key: public,
    })
}

/// Package a macOS `.app` bundle into a deterministic `.app.tar.gz` and verify
/// round-trip extraction.
pub fn run_archive(options: &ArchiveOptions) -> Result<u64, CliError> {
    create_app_archive(&options.bundle, &options.out)
        .map_err(|err| CliError::Usage(err.to_string()))?;
    let verify_dir = tempfile::tempdir().map_err(|source| CliError::Io {
        path: env::temp_dir(),
        source,
    })?;
    extract_app_archive(&options.out, verify_dir.path())
        .map_err(|err| CliError::Usage(format!("archive verification failed: {err}")))?;
    let bytes = fs::metadata(&options.out)
        .map_err(|source| CliError::Io {
            path: options.out.clone(),
            source,
        })?
        .len();
    Ok(bytes)
}

/// Sign an update artifact with ML-DSA-65 for one or more targets.
///
/// For universal macOS builds (`darwin-aarch64` and `darwin-x86_64`), pass both
/// targets over the same `.app.tar.gz` archive so each target gets its own
/// signature over the target-bound canonical payload.
pub fn run_sign(options: &SignOptions) -> Result<Vec<SignOutput>, CliError> {
    if options.app.trim().is_empty() {
        return Err(CliError::Usage("--app must be non-empty".to_owned()));
    }
    if options.targets.is_empty() {
        return Err(CliError::Usage(
            "specify at least one --target (e.g. linux-x86_64, darwin-aarch64, windows-x86_64)"
                .to_owned(),
        ));
    }
    if options.targets.len() > 1 && options.out.is_some() {
        return Err(CliError::Usage(
            "--out cannot be used when signing multiple targets; omit --out to write <artifact>.<target>.sig.json"
                .to_owned(),
        ));
    }
    let version = Version::parse(&options.version).map_err(|err| {
        CliError::Usage(format!(
            "invalid SemVer --version {:?}: {err}",
            options.version
        ))
    })?;
    let secret = load_private_key(options.key_file.as_deref())?;
    let public = secret.public_key();

    if !options.artifact.is_file() {
        return Err(CliError::Usage(format!(
            "artifact {} is not a regular file (for macOS .app bundles, run `oxreact update archive` first)",
            options.artifact.display()
        )));
    }
    let file = File::open(&options.artifact).map_err(|source| CliError::Io {
        path: options.artifact.clone(),
        source,
    })?;
    let (size, sha256) =
        hash_reader(file, MAX_ARTIFACT_BYTES).map_err(|err| CliError::Usage(err.to_string()))?;
    if size == 0 {
        return Err(CliError::Usage("cannot sign an empty artifact".to_owned()));
    }

    let mut outputs = Vec::with_capacity(options.targets.len());
    for &target in &options.targets {
        let payload = SignedPayload {
            app: options.app.clone(),
            target,
            version: version.clone(),
            size,
            sha256,
        };
        let signature = secret
            .sign_payload(&payload)
            .map_err(|err| CliError::Usage(err.to_string()))?;
        public
            .verify_payload(&payload, &signature)
            .map_err(|err| CliError::Usage(format!("signature self-check failed: {err}")))?;

        let fragment = SignedFragment {
            app: options.app.clone(),
            version: version.to_string(),
            target,
            size,
            sha256: encode_sha256_hex(&sha256),
            signature: signature.encode(),
        };
        let fragment_path = match &options.out {
            Some(path) => path.clone(),
            None if options.targets.len() == 1 => {
                let mut name = options.artifact.as_os_str().to_os_string();
                name.push(".sig.json");
                PathBuf::from(name)
            }
            None => {
                let mut name = options.artifact.as_os_str().to_os_string();
                name.push(format!(".{}.sig.json", target.as_str()));
                PathBuf::from(name)
            }
        };
        if let Some(parent) = fragment_path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent).map_err(|source| CliError::Io {
                path: parent.to_path_buf(),
                source,
            })?;
        }
        let json = serde_json::to_string_pretty(&fragment)?;
        fs::write(&fragment_path, format!("{json}\n")).map_err(|source| CliError::Io {
            path: fragment_path.clone(),
            source,
        })?;
        outputs.push(SignOutput {
            target,
            fragment_path,
            fragment,
        });
    }
    Ok(outputs)
}

/// Merge signed target fragments into a validated `latest.json` release manifest.
pub fn run_manifest(options: &ManifestOptions) -> Result<ReleaseManifest, CliError> {
    let expected_version = Version::parse(&options.version).map_err(|err| {
        CliError::Usage(format!(
            "invalid SemVer --version {:?}: {err}",
            options.version
        ))
    })?;
    if options.entries.is_empty() {
        return Err(CliError::Usage(
            "specify at least one --entry <https-url>=<sig.json>".to_owned(),
        ));
    }
    if options.notes.is_some() && options.notes_file.is_some() {
        return Err(CliError::Usage(
            "specify at most one of --notes and --notes-file".to_owned(),
        ));
    }
    let notes = match (&options.notes, &options.notes_file) {
        (Some(text), None) => Some(text.clone()),
        (None, Some(path)) => Some(fs::read_to_string(path).map_err(|source| CliError::Io {
            path: path.clone(),
            source,
        })?),
        (None, None) => None,
        (Some(_), Some(_)) => unreachable!(),
    };

    let mut platforms = BTreeMap::new();
    let mut expected_app: Option<String> = None;

    for entry in &options.entries {
        validate_https_url(&entry.url).map_err(|err| CliError::Usage(err.to_string()))?;
        let raw = fs::read_to_string(&entry.fragment_path).map_err(|source| CliError::Io {
            path: entry.fragment_path.clone(),
            source,
        })?;
        let fragment: SignedFragment = serde_json::from_str(&raw)?;
        let (payload, _) = fragment
            .to_payload()
            .map_err(|err| CliError::Usage(format!("{}: {err}", entry.fragment_path.display())))?;
        if payload.version != expected_version {
            return Err(CliError::Usage(format!(
                "fragment {} has version {}, expected {}",
                entry.fragment_path.display(),
                payload.version,
                expected_version
            )));
        }
        if let Some(app) = &expected_app {
            if app != &payload.app {
                return Err(CliError::Usage(format!(
                    "fragment {} has app {:?}, expected {:?}",
                    entry.fragment_path.display(),
                    payload.app,
                    app
                )));
            }
        } else {
            expected_app = Some(payload.app.clone());
        }
        let target_key = payload.target.as_str().to_owned();
        if platforms.contains_key(&target_key) {
            return Err(CliError::Usage(format!(
                "duplicate target {target_key:?} in manifest entries"
            )));
        }
        platforms.insert(
            target_key,
            PlatformArtifact {
                url: entry.url.clone(),
                sha256: fragment.sha256,
                size: fragment.size,
                signature: fragment.signature,
            },
        );
    }

    let manifest = ReleaseManifest {
        version: expected_version.to_string(),
        pub_date: options.pub_date.clone(),
        notes,
        platforms,
    };
    let json = manifest
        .to_json_pretty()
        .map_err(|err| CliError::Usage(err.to_string()))?;
    // Re-parse to enforce MAX_MANIFEST_BYTES and schema invariants.
    ReleaseManifest::parse_json(json.as_bytes()).map_err(|err| CliError::Usage(err.to_string()))?;

    if let Some(parent) = options.out.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(|source| CliError::Io {
            path: parent.to_path_buf(),
            source,
        })?;
    }
    fs::write(&options.out, format!("{json}\n")).map_err(|source| CliError::Io {
        path: options.out.clone(),
        source,
    })?;
    Ok(manifest)
}

fn load_private_key(key_file: Option<&Path>) -> Result<SecretKey, CliError> {
    let raw = if let Some(path) = key_file {
        Zeroizing::new(fs::read_to_string(path).map_err(|source| CliError::Io {
            path: path.to_path_buf(),
            source,
        })?)
    } else if let Ok(value) = env::var(PRIVATE_KEY_ENV) {
        if value.trim().is_empty() {
            return Err(CliError::Usage(format!("{PRIVATE_KEY_ENV} is empty")));
        }
        Zeroizing::new(value)
    } else {
        return Err(CliError::Usage(format!(
            "provide a signing key with --key <file> or {PRIVATE_KEY_ENV}"
        )));
    };
    SecretKey::parse(&raw).map_err(|err| CliError::Usage(err.to_string()))
}

fn absolutize_path(path: &Path) -> Result<PathBuf, CliError> {
    let joined = if path.is_absolute() {
        path.to_path_buf()
    } else {
        env::current_dir()
            .map_err(|source| CliError::Io {
                path: PathBuf::from("."),
                source,
            })?
            .join(path)
    };
    // Canonicalize the deepest existing ancestor so symlinks inside a git
    // worktree cannot bypass the repository safety check.
    let mut tail = Vec::new();
    let mut cur = joined.as_path();
    loop {
        if cur.exists() {
            let mut base = fs::canonicalize(cur).unwrap_or_else(|_| cur.to_path_buf());
            for part in tail.into_iter().rev() {
                base.push(part);
            }
            return Ok(base);
        }
        if let Some(name) = cur.file_name() {
            tail.push(name.to_os_string());
            match cur.parent() {
                Some(parent) => cur = parent,
                None => return Ok(joined),
            }
        } else {
            return Ok(joined);
        }
    }
}

fn unsafe_private_key_location(abs_path: &Path) -> Option<&'static str> {
    let mut cur = abs_path.parent();
    while let Some(dir) = cur {
        if dir.join(".git").exists() {
            return Some("a git worktree");
        }
        if CONFIG_FILENAMES.iter().any(|name| dir.join(name).is_file())
            || dir.join("package.json").is_file()
        {
            return Some("a project directory");
        }
        cur = dir.parent();
    }
    None
}

fn write_private_key_file(path: &Path, contents: &[u8], force: bool) -> Result<(), CliError> {
    let mut opts = OpenOptions::new();
    opts.write(true);
    if force {
        opts.create(true).truncate(true);
    } else {
        opts.create_new(true);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file = opts.open(path).map_err(|source| CliError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(fs::Permissions::from_mode(0o600))
            .map_err(|source| CliError::Io {
                path: path.to_path_buf(),
                source,
            })?;
    }
    file.write_all(contents).map_err(|source| CliError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    file.write_all(b"\n").map_err(|source| CliError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    file.sync_all().map_err(|source| CliError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keygen_refuses_git_worktree_and_project_dir_unless_forced_and_sets_0600() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        fs::create_dir_all(repo.join(".git")).unwrap();
        let in_repo = repo.join("updater.key");
        assert!(
            run_keygen(&KeygenOptions {
                out: in_repo.clone(),
                pub_out: None,
                force: false,
            })
            .is_err()
        );
        assert!(!in_repo.exists());

        let project = dir.path().join("app");
        fs::create_dir_all(&project).unwrap();
        fs::write(project.join("package.json"), "{}").unwrap();
        let in_project = project.join("updater.key");
        assert!(
            run_keygen(&KeygenOptions {
                out: in_project.clone(),
                pub_out: None,
                force: false,
            })
            .is_err()
        );

        let safe_dir = dir.path().join("keys");
        let key_path = safe_dir.join("release.key");
        let pub_path = safe_dir.join("release.pub");
        let generated = run_keygen(&KeygenOptions {
            out: key_path.clone(),
            pub_out: Some(pub_path.clone()),
            force: false,
        })
        .unwrap();
        assert!(generated.public_key.starts_with("ml-dsa-65:"));
        assert_eq!(
            fs::read_to_string(&pub_path).unwrap().trim(),
            generated.public_key
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&key_path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "private key must have 0600 permissions");
        }

        // Refuses overwrite without --force, succeeds with --force.
        assert!(
            run_keygen(&KeygenOptions {
                out: key_path.clone(),
                pub_out: None,
                force: false,
            })
            .is_err()
        );
        let forced = run_keygen(&KeygenOptions {
            out: in_repo.clone(),
            pub_out: None,
            force: true,
        })
        .unwrap();
        assert!(in_repo.is_file());
        assert_ne!(forced.public_key, generated.public_key);
    }

    #[test]
    fn archive_sign_universal_and_manifest_merge_verify_end_to_end() {
        let dir = tempfile::tempdir().unwrap();
        let key_path = dir.path().join("keys/updater.key");
        let generated = run_keygen(&KeygenOptions {
            out: key_path.clone(),
            pub_out: None,
            force: false,
        })
        .unwrap();
        let public = oxreact_updater::PublicKey::parse(&generated.public_key).unwrap();

        // Create a sample macOS .app bundle and archive it.
        let bundle = dir.path().join("Notes.app");
        fs::create_dir_all(bundle.join("Contents/MacOS")).unwrap();
        fs::write(bundle.join("Contents/Info.plist"), "<plist/>").unwrap();
        fs::write(bundle.join("Contents/MacOS/notes"), b"universal-macho").unwrap();
        let archive_path = dir.path().join("Notes-1.2.0-universal.app.tar.gz");
        let archive_bytes = run_archive(&ArchiveOptions {
            bundle,
            out: archive_path.clone(),
        })
        .unwrap();
        assert!(archive_bytes > 0);

        // Sign both macOS targets over the same universal archive.
        let signed = run_sign(&SignOptions {
            artifact: archive_path.clone(),
            app: "org.example.notes".into(),
            version: "1.2.0".into(),
            targets: vec![Target::DarwinAarch64, Target::DarwinX86_64],
            key_file: Some(key_path),
            out: None,
        })
        .unwrap();
        assert_eq!(signed.len(), 2);
        assert_ne!(signed[0].fragment.signature, signed[1].fragment.signature);

        // Merge into latest.json.
        let manifest_path = dir.path().join("latest.json");
        let manifest = run_manifest(&ManifestOptions {
            version: "1.2.0".into(),
            notes: Some("Release 1.2.0".into()),
            notes_file: None,
            pub_date: Some("2026-12-06T12:00:00Z".into()),
            entries: vec![
                ManifestEntryInput {
                    url: "https://releases.example.com/Notes-1.2.0-universal.app.tar.gz".into(),
                    fragment_path: signed[0].fragment_path.clone(),
                },
                ManifestEntryInput {
                    url: "https://releases.example.com/Notes-1.2.0-universal.app.tar.gz".into(),
                    fragment_path: signed[1].fragment_path.clone(),
                },
            ],
            out: manifest_path.clone(),
        })
        .unwrap();

        // Verify both targets evaluate cleanly against the public key.
        let parsed = ReleaseManifest::parse_json(&fs::read(&manifest_path).unwrap()).unwrap();
        assert_eq!(parsed, manifest);
        for target in [Target::DarwinAarch64, Target::DarwinX86_64] {
            let update = oxreact_updater::evaluate_manifest(
                &parsed,
                "org.example.notes",
                &Version::parse("1.1.0").unwrap(),
                target,
                &oxreact_updater::PublicKeys::single(public.clone()),
            )
            .unwrap()
            .expect("update should verify");
            let file = File::open(&archive_path).unwrap();
            oxreact_updater::verify_reader(
                file,
                &oxreact_updater::PublicKeys::single(public.clone()),
                &update.payload(),
                &update.signature,
                MAX_ARTIFACT_BYTES,
            )
            .unwrap();
        }
    }

    #[test]
    fn build_artifact_records_round_trip_into_the_signer_with_absolute_paths() {
        use crate::installer::{FinalArtifact, InstallerKind};
        let dir = tempfile::tempdir().unwrap();
        let artifact = |kind, os, arch| FinalArtifact {
            identifier: "org.example.notes".into(),
            version: "1.1.0".into(),
            os,
            arch,
            kind,
            path: PathBuf::from("rel/Notes-1.1.0.file"),
            bytes: 7,
            signed: true,
            bundle_path: (kind == InstallerKind::Dmg).then(|| PathBuf::from("rel/Notes.app")),
        };
        let out = dir.path().join("records.json");
        write_artifact_records(
            &out,
            &[
                artifact(InstallerKind::AppImage, "linux", "x86_64"),
                artifact(InstallerKind::Dmg, "darwin", "aarch64"),
                artifact(InstallerKind::Nsis, "windows", "aarch64"),
            ],
        )
        .unwrap();
        let records: Vec<ArtifactRecord> =
            serde_json::from_slice(&fs::read(&out).unwrap()).unwrap();
        let kinds: Vec<_> = records.iter().map(|r| r.kind.as_str()).collect();
        assert_eq!(kinds, ["AppImage", "Dmg", "Nsis"]);
        for record in &records {
            assert!(record.path.is_absolute(), "{:?}", record.path);
            assert_eq!(record.identifier, "org.example.notes");
            // The os and arch names are the ones the updater's targets use.
            Target::from_os_arch(&record.os, &record.arch).unwrap();
        }
        assert!(records[1].bundle_path.as_ref().unwrap().is_absolute());
        assert!(records[0].bundle_path.is_none());
    }
}
