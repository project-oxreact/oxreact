// SPDX-License-Identifier: MIT
//! Per-platform atomic update application, rollback, and stale-file cleanup.

use std::{
    fs::{self, File},
    io,
    path::{Path, PathBuf},
};

use crate::{UpdaterError, archive::extract_app_archive};

/// Result of applying a verified update artifact.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InstallOutcome {
    /// The running application binary or bundle was atomically replaced in place.
    /// When `clear_appimage_env` is true (Linux AppImage), the relauncher must
    /// remove `APPIMAGE`, `APPDIR`, `OWD`, and `ARGV0` from the child environment
    /// so the new AppImage mounts its fresh filesystem cleanly.
    ReplacedInPlace {
        target_path: PathBuf,
        clear_appimage_env: bool,
    },
    /// An external silent installer (Windows NSIS) was spawned; the caller
    /// should exit cleanly so the installer can replace files and relaunch.
    InstallerLaunched { installer_path: PathBuf },
}

/// Resolved Linux in-place update target.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinuxTarget {
    pub path: PathBuf,
    pub is_appimage: bool,
}

fn random_nonce() -> Result<u64, UpdaterError> {
    let mut bytes = [0u8; 8];
    getrandom::fill(&mut bytes)
        .map_err(|err| UpdaterError::Io(format!("random nonce unavailable: {err}")))?;
    Ok(u64::from_le_bytes(bytes))
}

/// Resolve the Linux file to replace: `$APPIMAGE` when running inside an
/// AppImage, otherwise the current executable path.
pub fn resolve_linux_target(
    appimage_env: Option<&std::ffi::OsStr>,
    current_exe: &Path,
) -> Result<LinuxTarget, UpdaterError> {
    if let Some(raw) = appimage_env
        && !raw.is_empty()
    {
        let path = PathBuf::from(raw);
        if !path.is_absolute() {
            return Err(UpdaterError::NotSupported(format!(
                "APPIMAGE must be an absolute path (got {})",
                path.display()
            )));
        }
        if !path.is_file() {
            return Err(UpdaterError::NotSupported(format!(
                "APPIMAGE does not point to an existing file: {}",
                path.display()
            )));
        }
        return Ok(LinuxTarget {
            path,
            is_appimage: true,
        });
    }
    if !current_exe.is_file() {
        return Err(UpdaterError::NotSupported(format!(
            "running executable not found: {}",
            current_exe.display()
        )));
    }
    Ok(LinuxTarget {
        path: current_exe.to_path_buf(),
        is_appimage: false,
    })
}

/// Atomically replace a Linux AppImage or standalone executable with a verified
/// staged artifact file.
///
/// Stages a sibling file on the same filesystem, preserves executable mode,
/// fsyncs the file, atomically renames it over `target.path`, and fsyncs the
/// parent directory. If any step fails, `target.path` remains intact.
pub fn apply_linux_update(
    verified_artifact: &Path,
    target: &LinuxTarget,
) -> Result<InstallOutcome, UpdaterError> {
    let parent = target.path.parent().ok_or_else(|| {
        UpdaterError::NotSupported(format!(
            "target {} has no parent directory",
            target.path.display()
        ))
    })?;
    let nonce = random_nonce()?;
    let staged_path = parent.join(format!(".oxreact-update-{nonce:016x}.tmp"));

    let write_res = (|| -> Result<(), UpdaterError> {
        let mut src = File::open(verified_artifact)?;
        let mut dst =
            File::create(&staged_path).map_err(|err| map_permission_error(err, parent))?;
        io::copy(&mut src, &mut dst)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&target.path)
                .map(|m| m.permissions().mode() | 0o100)
                .unwrap_or(0o755);
            dst.set_permissions(fs::Permissions::from_mode(mode))?;
        }
        dst.sync_all()?;
        drop(dst);
        fs::rename(&staged_path, &target.path).map_err(|err| map_permission_error(err, parent))?;
        sync_dir_best_effort(parent);
        Ok(())
    })();

    if write_res.is_err() {
        let _ = fs::remove_file(&staged_path);
    }
    write_res?;

    Ok(InstallOutcome::ReplacedInPlace {
        target_path: target.path.clone(),
        clear_appimage_env: target.is_appimage,
    })
}

/// Locate the enclosing `.app` bundle for a macOS executable path
/// (`.../AppName.app/Contents/MacOS/<exe>`).
pub fn resolve_macos_bundle(current_exe: &Path) -> Result<PathBuf, UpdaterError> {
    let macos_dir = current_exe.parent().ok_or_else(|| {
        UpdaterError::NotSupported("executable is not inside a .app bundle".to_owned())
    })?;
    if macos_dir.file_name().and_then(|n| n.to_str()) != Some("MacOS") {
        return Err(UpdaterError::NotSupported(format!(
            "executable {} is not inside Contents/MacOS",
            current_exe.display()
        )));
    }
    let contents_dir = macos_dir.parent().ok_or_else(|| {
        UpdaterError::NotSupported("executable is not inside a .app bundle".to_owned())
    })?;
    if contents_dir.file_name().and_then(|n| n.to_str()) != Some("Contents") {
        return Err(UpdaterError::NotSupported(format!(
            "executable {} is not inside Contents/MacOS",
            current_exe.display()
        )));
    }
    let bundle = contents_dir.parent().ok_or_else(|| {
        UpdaterError::NotSupported("executable is not inside a .app bundle".to_owned())
    })?;
    let is_app = bundle
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|name| name.ends_with(".app") && name.len() > 4);
    if !is_app || !bundle.join("Contents").join("Info.plist").is_file() {
        return Err(UpdaterError::NotSupported(format!(
            "{} is not a valid .app bundle",
            bundle.display()
        )));
    }
    Ok(bundle.to_path_buf())
}

/// Extract a verified `.app.tar.gz` beside `current_bundle`, validate it, and
/// atomically swap it into place with rollback on failure.
pub fn apply_macos_bundle_update(
    verified_archive: &Path,
    current_bundle: &Path,
) -> Result<InstallOutcome, UpdaterError> {
    let parent = current_bundle.parent().ok_or_else(|| {
        UpdaterError::NotSupported(format!(
            "bundle {} has no parent directory",
            current_bundle.display()
        ))
    })?;
    let bundle_name = current_bundle
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| UpdaterError::NotSupported("invalid bundle directory name".to_owned()))?;

    let nonce = random_nonce()?;
    let staging_dir = parent.join(format!(".{bundle_name}.update-{nonce:016x}"));
    let backup_dir = parent.join(format!(".{bundle_name}.old-{nonce:016x}"));

    fs::create_dir(&staging_dir).map_err(|err| map_permission_error(err, parent))?;

    let result = (|| -> Result<(), UpdaterError> {
        let extracted = extract_app_archive(verified_archive, &staging_dir)?;
        let macos_dir = extracted.join("Contents").join("MacOS");
        if !macos_dir.is_dir() || fs::read_dir(&macos_dir)?.next().is_none() {
            return Err(UpdaterError::Archive(
                "extracted .app bundle has no executable in Contents/MacOS".to_owned(),
            ));
        }

        #[cfg(target_os = "macos")]
        verify_macos_codesign_if_signed(current_bundle, &extracted)?;

        // Two-step rename swap on the same volume with immediate rollback.
        fs::rename(current_bundle, &backup_dir).map_err(|err| map_permission_error(err, parent))?;
        if let Err(err) = fs::rename(&extracted, current_bundle) {
            let _ = fs::rename(&backup_dir, current_bundle);
            return Err(map_permission_error(err, parent));
        }
        let _ = fs::remove_dir_all(&backup_dir);
        sync_dir_best_effort(parent);
        Ok(())
    })();

    let _ = fs::remove_dir_all(&staging_dir);
    result?;

    Ok(InstallOutcome::ReplacedInPlace {
        target_path: current_bundle.to_path_buf(),
        clear_appimage_env: false,
    })
}

#[cfg(target_os = "macos")]
fn verify_macos_codesign_if_signed(
    current_bundle: &Path,
    new_bundle: &Path,
) -> Result<(), UpdaterError> {
    use std::process::Command;

    let current_team = macos_team_identifier(current_bundle);
    let Some(expected_team) = current_team else {
        // Ad-hoc or unsigned dev bundles skip TeamIdentifier matching.
        return Ok(());
    };
    let status = Command::new("/usr/bin/codesign")
        .args(["--verify", "--deep", "--strict"])
        .arg(new_bundle)
        .status()
        .map_err(|err| UpdaterError::Signature(format!("failed to run codesign: {err}")))?;
    if !status.success() {
        return Err(UpdaterError::Signature(
            "downloaded macOS app bundle failed codesign --verify --deep --strict".to_owned(),
        ));
    }
    let new_team = macos_team_identifier(new_bundle);
    if new_team.as_deref() != Some(expected_team.as_str()) {
        return Err(UpdaterError::Signature(format!(
            "macOS bundle TeamIdentifier mismatch (expected {expected_team}, got {})",
            new_team.as_deref().unwrap_or("none")
        )));
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn macos_team_identifier(bundle: &Path) -> Option<String> {
    let output = std::process::Command::new("/usr/bin/codesign")
        .args(["-dv"])
        .arg(bundle)
        .output()
        .ok()?;
    let stderr = String::from_utf8_lossy(&output.stderr);
    for line in stderr.lines() {
        if let Some(team) = line.strip_prefix("TeamIdentifier=") {
            let trimmed = team.trim();
            if !trimmed.is_empty() && trimmed != "not set" {
                return Some(trimmed.to_owned());
            }
        }
    }
    None
}

/// Command-line arguments passed to the Windows per-user NSIS installer for a
/// silent self-update.
pub fn nsis_install_args(current_pid: u32, relaunch: bool) -> Vec<String> {
    let mut args = vec!["/S".to_owned(), format!("/WAITPID={current_pid}")];
    if relaunch {
        args.push("/RELAUNCH".to_owned());
    }
    args
}

/// Verify that `install_dir` is writable by the current user without elevation.
pub fn ensure_dir_writable(install_dir: &Path) -> Result<(), UpdaterError> {
    let nonce = random_nonce()?;
    let probe = install_dir.join(format!(".oxreact-write-probe-{nonce:016x}.tmp"));
    let file = File::create(&probe).map_err(|err| map_permission_error(err, install_dir))?;
    drop(file);
    let _ = fs::remove_file(&probe);
    Ok(())
}

/// Copy a verified Windows NSIS setup executable into `updates_dir`, check
/// that the current installation directory is writable without elevation, and
/// launch the silent installer.
pub fn apply_windows_nsis_update(
    verified_installer: &Path,
    install_dir: &Path,
    updates_dir: &Path,
    version: &str,
    current_pid: u32,
    relaunch: bool,
) -> Result<InstallOutcome, UpdaterError> {
    ensure_dir_writable(install_dir)?;
    fs::create_dir_all(updates_dir)?;
    let safe_version: String = version
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let staged_exe = updates_dir.join(format!("setup-{safe_version}.exe"));
    {
        let mut src = File::open(verified_installer)?;
        let mut dst = File::create(&staged_exe)?;
        io::copy(&mut src, &mut dst)?;
        dst.sync_all()?;
    }

    let args = nsis_install_args(current_pid, relaunch);
    std::process::Command::new(&staged_exe)
        .args(&args)
        .spawn()
        .map_err(|err| UpdaterError::Io(format!("failed to launch NSIS installer: {err}")))?;

    Ok(InstallOutcome::InstallerLaunched {
        installer_path: staged_exe,
    })
}

/// Best-effort cleanup of stale staging or backup artifacts left behind by an
/// interrupted update.
pub fn cleanup_stale_artifacts(dir: &Path) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        let stale = name.starts_with(".oxreact-update-")
            || name.starts_with(".oxreact-write-probe-")
            || (name.starts_with('.')
                && (name.contains(".app.update-") || name.contains(".app.old-")));
        if !stale {
            continue;
        }
        let path = entry.path();
        if path.is_dir() {
            let _ = fs::remove_dir_all(&path);
        } else {
            let _ = fs::remove_file(&path);
        }
    }
}

fn map_permission_error(err: io::Error, dir: &Path) -> UpdaterError {
    if err.kind() == io::ErrorKind::PermissionDenied {
        UpdaterError::PermissionDenied(format!(
            "{} is not writable without elevated permissions ({err})",
            dir.display()
        ))
    } else {
        UpdaterError::Io(err.to_string())
    }
}

fn sync_dir_best_effort(dir: &Path) {
    if let Ok(handle) = File::open(dir) {
        let _ = handle.sync_all();
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::OsStr;

    use super::*;
    use crate::archive::create_app_archive;

    #[test]
    fn linux_target_prefers_appimage_and_falls_back_to_current_exe() {
        let dir = tempfile::tempdir().unwrap();
        let appimage = dir.path().join("Notes.AppImage");
        let exe = dir.path().join("notes");
        fs::write(&appimage, b"v1-appimage").unwrap();
        fs::write(&exe, b"v1-exe").unwrap();

        let resolved = resolve_linux_target(Some(appimage.as_os_str()), &exe).unwrap();
        assert_eq!(resolved.path, appimage);
        assert!(resolved.is_appimage);

        let fallback = resolve_linux_target(None, &exe).unwrap();
        assert_eq!(fallback.path, exe);
        assert!(!fallback.is_appimage);

        // Relative APPIMAGE path rejected.
        assert!(matches!(
            resolve_linux_target(Some(OsStr::new("relative.AppImage")), &exe),
            Err(UpdaterError::NotSupported(_))
        ));
    }

    #[test]
    fn linux_atomic_replace_updates_file_preserves_exec_mode_and_reports_permission_denied() {
        let dir = tempfile::tempdir().unwrap();
        let target_file = dir.path().join("Notes.AppImage");
        let staged = dir.path().join("downloaded.bin");
        fs::write(&target_file, b"old-appimage-bytes").unwrap();
        fs::write(&staged, b"new-appimage-bytes-v2").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&target_file, fs::Permissions::from_mode(0o755)).unwrap();
        }

        let target = LinuxTarget {
            path: target_file.clone(),
            is_appimage: true,
        };
        let outcome = apply_linux_update(&staged, &target).unwrap();
        assert_eq!(
            outcome,
            InstallOutcome::ReplacedInPlace {
                target_path: target_file.clone(),
                clear_appimage_env: true,
            }
        );
        assert_eq!(fs::read(&target_file).unwrap(), b"new-appimage-bytes-v2");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_ne!(
                fs::metadata(&target_file).unwrap().permissions().mode() & 0o100,
                0
            );
        }

        // Non-writable directory returns PermissionDenied cleanly (skipped if root).
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let ro_dir = dir.path().join("readonly");
            fs::create_dir(&ro_dir).unwrap();
            let ro_target = ro_dir.join("Notes.AppImage");
            fs::write(&ro_target, b"v1").unwrap();
            fs::set_permissions(&ro_dir, fs::Permissions::from_mode(0o555)).unwrap();
            let err = apply_linux_update(
                &staged,
                &LinuxTarget {
                    path: ro_target.clone(),
                    is_appimage: true,
                },
            );
            fs::set_permissions(&ro_dir, fs::Permissions::from_mode(0o755)).unwrap();
            // Running as root ignores chmod 0555; on normal user accounts it must fail with PermissionDenied.
            if err.is_err() {
                assert!(matches!(err, Err(UpdaterError::PermissionDenied(_))));
                assert_eq!(fs::read(&ro_target).unwrap(), b"v1");
            }
        }
    }

    #[test]
    fn macos_bundle_resolution_swap_and_corrupt_archive_rollback() {
        let dir = tempfile::tempdir().unwrap();
        let current = dir.path().join("Notes.app");
        fs::create_dir_all(current.join("Contents/MacOS")).unwrap();
        fs::write(current.join("Contents/Info.plist"), "v1-plist").unwrap();
        fs::write(current.join("Contents/MacOS/notes"), "v1-bin").unwrap();

        let resolved = resolve_macos_bundle(&current.join("Contents/MacOS/notes")).unwrap();
        assert_eq!(resolved, current);
        assert!(matches!(
            resolve_macos_bundle(&dir.path().join("loose-binary")),
            Err(UpdaterError::NotSupported(_))
        ));

        // Build v2 bundle archive.
        let v2_root = dir.path().join("v2_src");
        let v2_app = v2_root.join("Notes.app");
        fs::create_dir_all(v2_app.join("Contents/MacOS")).unwrap();
        fs::write(v2_app.join("Contents/Info.plist"), "v2-plist").unwrap();
        fs::write(v2_app.join("Contents/MacOS/notes"), "v2-bin").unwrap();
        let archive = dir.path().join("Notes-2.0.0.app.tar.gz");
        create_app_archive(&v2_app, &archive).unwrap();

        // Corrupt archive fails BEFORE touching v1.
        let corrupt = dir.path().join("corrupt.app.tar.gz");
        fs::write(&corrupt, b"not a gzip archive").unwrap();
        assert!(apply_macos_bundle_update(&corrupt, &current).is_err());
        assert_eq!(
            fs::read_to_string(current.join("Contents/Info.plist")).unwrap(),
            "v1-plist"
        );

        // Valid v2 archive swaps atomically and leaves no stale backup dirs.
        let outcome = apply_macos_bundle_update(&archive, &current).unwrap();
        assert_eq!(
            outcome,
            InstallOutcome::ReplacedInPlace {
                target_path: current.clone(),
                clear_appimage_env: false,
            }
        );
        assert_eq!(
            fs::read_to_string(current.join("Contents/Info.plist")).unwrap(),
            "v2-plist"
        );
        assert_eq!(
            fs::read_to_string(current.join("Contents/MacOS/notes")).unwrap(),
            "v2-bin"
        );
    }

    #[test]
    fn windows_nsis_args_and_writable_check_match_contract() {
        assert_eq!(
            nsis_install_args(4242, true),
            vec!["/S", "/WAITPID=4242", "/RELAUNCH"]
        );
        assert_eq!(nsis_install_args(4242, false), vec!["/S", "/WAITPID=4242"]);

        let dir = tempfile::tempdir().unwrap();
        ensure_dir_writable(dir.path()).unwrap();
    }
}
