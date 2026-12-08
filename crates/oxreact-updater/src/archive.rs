// SPDX-License-Identifier: MIT
//! Deterministic creation and traversal-safe extraction of macOS `.app.tar.gz` update archives.

use std::{
    ffi::OsString,
    fs::{self, File},
    io::{self, Read},
    path::{Component, Path, PathBuf},
};

use flate2::{Compression, read::GzDecoder, write::GzEncoder};
use tar::{Archive, Builder, EntryType, Header};

use crate::UpdaterError;

/// Maximum uncompressed bytes accepted while extracting a `.app.tar.gz` archive (1 GiB).
pub const MAX_EXTRACTED_BYTES: u64 = 1024 * 1024 * 1024;

/// Maximum tar entries accepted in a single `.app.tar.gz` archive.
pub const MAX_ARCHIVE_ENTRIES: usize = 50_000;

/// Archive a macOS `.app` bundle deterministically into a `.app.tar.gz` file.
///
/// Preserves symlinks and Unix executable bits while skipping Finder metadata
/// (`.DS_Store` and AppleDouble `._*` files).
pub fn create_app_archive(app_bundle: &Path, out_archive: &Path) -> Result<(), UpdaterError> {
    if !app_bundle.is_dir() {
        return Err(UpdaterError::Archive(format!(
            "{} is not a directory",
            app_bundle.display()
        )));
    }
    let bundle_name = app_bundle
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| name.ends_with(".app") && name.len() > 4)
        .ok_or_else(|| {
            UpdaterError::Archive(format!(
                "bundle path {} must end with .app",
                app_bundle.display()
            ))
        })?;
    if !app_bundle.join("Contents").join("Info.plist").is_file() {
        return Err(UpdaterError::Archive(format!(
            "{} is missing Contents/Info.plist",
            app_bundle.display()
        )));
    }

    let parent = out_archive
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)?;

    let mut nonce = [0u8; 8];
    getrandom::fill(&mut nonce)
        .map_err(|err| UpdaterError::Io(format!("random nonce unavailable: {err}")))?;
    let temp_name = format!(".oxreact-archive-{:016x}.tmp", u64::from_le_bytes(nonce));
    let temp_path = parent.join(temp_name);

    let result = (|| -> Result<(), UpdaterError> {
        let file = File::create(&temp_path)?;
        let encoder = GzEncoder::new(file, Compression::default());
        let mut builder = Builder::new(encoder);
        builder.follow_symlinks(false);

        let mut entries = Vec::new();
        collect_sorted_entries(app_bundle, Path::new(bundle_name), &mut entries)?;

        // Always emit the root .app directory first.
        append_dir_entry(&mut builder, Path::new(bundle_name), 0o755)?;

        for (disk_path, archive_path) in entries {
            let meta = fs::symlink_metadata(&disk_path)?;
            let file_type = meta.file_type();
            if file_type.is_symlink() {
                let target = fs::read_link(&disk_path)?;
                if target.is_absolute() {
                    return Err(UpdaterError::Archive(format!(
                        "refusing to archive absolute symlink {} -> {}",
                        archive_path.display(),
                        target.display()
                    )));
                }
                let mut header = Header::new_gnu();
                header.set_entry_type(EntryType::Symlink);
                header.set_size(0);
                header.set_mode(0o777);
                header.set_mtime(0);
                header.set_uid(0);
                header.set_gid(0);
                builder
                    .append_link(&mut header, &archive_path, &target)
                    .map_err(|err| UpdaterError::Archive(err.to_string()))?;
            } else if file_type.is_dir() {
                append_dir_entry(&mut builder, &archive_path, 0o755)?;
            } else if file_type.is_file() {
                let mut input = File::open(&disk_path)?;
                let mut header = Header::new_gnu();
                header.set_entry_type(EntryType::Regular);
                header.set_size(meta.len());
                header.set_mode(file_mode(&meta));
                header.set_mtime(0);
                header.set_uid(0);
                header.set_gid(0);
                header.set_cksum();
                builder
                    .append_data(&mut header, &archive_path, &mut input)
                    .map_err(|err| UpdaterError::Archive(err.to_string()))?;
            }
        }

        let encoder = builder
            .into_inner()
            .map_err(|err| UpdaterError::Archive(err.to_string()))?;
        let file = encoder
            .finish()
            .map_err(|err| UpdaterError::Archive(err.to_string()))?;
        file.sync_all()?;
        fs::rename(&temp_path, out_archive)?;
        Ok(())
    })();

    if result.is_err() {
        let _ = fs::remove_file(&temp_path);
    }
    result
}

fn append_dir_entry<W: io::Write>(
    builder: &mut Builder<W>,
    archive_path: &Path,
    mode: u32,
) -> Result<(), UpdaterError> {
    let mut header = Header::new_gnu();
    header.set_entry_type(EntryType::Directory);
    header.set_size(0);
    header.set_mode(mode);
    header.set_mtime(0);
    header.set_uid(0);
    header.set_gid(0);
    header.set_cksum();
    builder
        .append_data(&mut header, archive_path, io::empty())
        .map_err(|err| UpdaterError::Archive(err.to_string()))
}

#[cfg(unix)]
fn file_mode(meta: &fs::Metadata) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    if meta.permissions().mode() & 0o111 != 0 {
        0o755
    } else {
        0o644
    }
}

#[cfg(not(unix))]
fn file_mode(_meta: &fs::Metadata) -> u32 {
    0o644
}

fn collect_sorted_entries(
    disk_dir: &Path,
    archive_prefix: &Path,
    out: &mut Vec<(PathBuf, PathBuf)>,
) -> Result<(), UpdaterError> {
    let mut children = Vec::new();
    for entry in fs::read_dir(disk_dir)? {
        let entry = entry?;
        let name = entry.file_name();
        if let Some(text) = name.to_str()
            && (text == ".DS_Store" || text.starts_with("._"))
        {
            continue;
        }
        children.push((name, entry.path()));
    }
    children.sort_by(|(a, _), (b, _)| a.cmp(b));

    for (name, path) in children {
        let rel = archive_prefix.join(&name);
        let meta = fs::symlink_metadata(&path)?;
        out.push((path.clone(), rel.clone()));
        if meta.file_type().is_dir() {
            collect_sorted_entries(&path, &rel, out)?;
        }
    }
    Ok(())
}

/// Extract a `.app.tar.gz` archive into `dest_dir` with strict path-traversal,
/// symlink-escape, entry-type, and uncompressed-size enforcement.
///
/// Returns the extracted `<dest_dir>/<Name>.app` path.
pub fn extract_app_archive(archive_path: &Path, dest_dir: &Path) -> Result<PathBuf, UpdaterError> {
    extract_app_archive_with_limit(archive_path, dest_dir, MAX_EXTRACTED_BYTES)
}

pub(crate) fn extract_app_archive_with_limit(
    archive_path: &Path,
    dest_dir: &Path,
    max_bytes: u64,
) -> Result<PathBuf, UpdaterError> {
    let file = File::open(archive_path)?;
    let decoder = GzDecoder::new(file);
    let mut archive = Archive::new(decoder);

    let mut bundle_root: Option<OsString> = None;
    let mut entry_count = 0usize;
    let mut total_bytes = 0u64;

    let entries = archive
        .entries()
        .map_err(|err| UpdaterError::Archive(format!("failed to read tar entries: {err}")))?;

    for entry in entries {
        entry_count += 1;
        if entry_count > MAX_ARCHIVE_ENTRIES {
            return Err(UpdaterError::Archive(format!(
                "archive exceeds maximum entry count ({MAX_ARCHIVE_ENTRIES})"
            )));
        }
        let mut entry =
            entry.map_err(|err| UpdaterError::Archive(format!("corrupt tar entry: {err}")))?;
        let entry_type = entry.header().entry_type();
        let raw_path = entry
            .path()
            .map_err(|err| UpdaterError::Archive(format!("invalid entry path: {err}")))?
            .into_owned();

        let normalized = validate_archive_path(&raw_path)?;
        let top = normalized
            .components()
            .next()
            .and_then(|c| match c {
                Component::Normal(name) => Some(name.to_os_string()),
                _ => None,
            })
            .ok_or_else(|| UpdaterError::Archive("empty entry path in archive".to_owned()))?;

        let top_str = top.to_str().ok_or_else(|| {
            UpdaterError::Archive("non-UTF-8 top-level bundle directory in archive".to_owned())
        })?;
        if !top_str.ends_with(".app") || top_str.len() <= 4 {
            return Err(UpdaterError::Archive(format!(
                "archive top-level directory {top_str:?} must be a .app bundle"
            )));
        }
        match &bundle_root {
            None => bundle_root = Some(top),
            Some(existing) if existing != &top => {
                return Err(UpdaterError::Archive(
                    "archive must contain exactly one top-level .app directory".to_owned(),
                ));
            }
            Some(_) => {}
        }

        let target_path = dest_dir.join(&normalized);
        match entry_type {
            EntryType::Directory => {
                fs::create_dir_all(&target_path)?;
            }
            EntryType::Regular => {
                if let Some(parent) = target_path.parent() {
                    fs::create_dir_all(parent)?;
                }
                let remaining = max_bytes.saturating_sub(total_bytes);
                let mut out_file = File::create(&target_path)?;
                let mut limited = (&mut entry).take(remaining.saturating_add(1));
                let copied = io::copy(&mut limited, &mut out_file)?;
                total_bytes = total_bytes.saturating_add(copied);
                if total_bytes > max_bytes {
                    return Err(UpdaterError::SizeExceeded {
                        limit: max_bytes,
                        actual: total_bytes,
                    });
                }
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    let raw_mode = entry.header().mode().unwrap_or(0o644);
                    let safe_mode = if raw_mode & 0o111 != 0 { 0o755 } else { 0o644 };
                    fs::set_permissions(&target_path, fs::Permissions::from_mode(safe_mode))?;
                }
            }
            EntryType::Symlink => {
                let link_target = entry
                    .link_name()
                    .map_err(|err| UpdaterError::Archive(format!("invalid symlink target: {err}")))?
                    .ok_or_else(|| {
                        UpdaterError::Archive("symlink entry missing target".to_owned())
                    })?
                    .into_owned();
                validate_symlink_within_root(&normalized, &link_target)?;
                if let Some(parent) = target_path.parent() {
                    fs::create_dir_all(parent)?;
                }
                create_symlink(&link_target, &target_path)?;
            }
            other => {
                return Err(UpdaterError::Archive(format!(
                    "unsupported tar entry type {other:?} for {}",
                    normalized.display()
                )));
            }
        }
    }

    let root_name = bundle_root
        .ok_or_else(|| UpdaterError::Archive("archive did not contain a .app bundle".to_owned()))?;
    let bundle_path = dest_dir.join(root_name);
    if !bundle_path.join("Contents").join("Info.plist").is_file() {
        return Err(UpdaterError::Archive(
            "extracted .app bundle is missing Contents/Info.plist".to_owned(),
        ));
    }
    Ok(bundle_path)
}

fn validate_archive_path(path: &Path) -> Result<PathBuf, UpdaterError> {
    let mut clean = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Normal(part) => clean.push(part),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(UpdaterError::Archive(format!(
                    "unsafe path in archive: {}",
                    path.display()
                )));
            }
        }
    }
    if clean.as_os_str().is_empty() {
        return Err(UpdaterError::Archive("empty path in archive".to_owned()));
    }
    Ok(clean)
}

/// Ensure a symlink inside the archive is relative and stays inside the top-level `.app` root.
fn validate_symlink_within_root(entry_rel: &Path, link_target: &Path) -> Result<(), UpdaterError> {
    if link_target.is_absolute() {
        return Err(UpdaterError::Archive(format!(
            "refusing absolute symlink {} -> {}",
            entry_rel.display(),
            link_target.display()
        )));
    }
    let mut stack: Vec<OsString> = entry_rel
        .parent()
        .into_iter()
        .flat_map(Path::components)
        .filter_map(|c| match c {
            Component::Normal(part) => Some(part.to_os_string()),
            _ => None,
        })
        .collect();
    if stack.is_empty() {
        return Err(UpdaterError::Archive(format!(
            "refusing top-level symlink {}",
            entry_rel.display()
        )));
    }
    let root = stack[0].clone();
    for component in link_target.components() {
        match component {
            Component::CurDir => {}
            Component::Normal(part) => stack.push(part.to_os_string()),
            Component::ParentDir => {
                if stack.len() <= 1 {
                    return Err(UpdaterError::Archive(format!(
                        "symlink {} -> {} escapes bundle root",
                        entry_rel.display(),
                        link_target.display()
                    )));
                }
                stack.pop();
            }
            Component::RootDir | Component::Prefix(_) => {
                return Err(UpdaterError::Archive(format!(
                    "refusing absolute symlink {} -> {}",
                    entry_rel.display(),
                    link_target.display()
                )));
            }
        }
    }
    if stack.first() != Some(&root) {
        return Err(UpdaterError::Archive(format!(
            "symlink {} -> {} escapes bundle root",
            entry_rel.display(),
            link_target.display()
        )));
    }
    Ok(())
}

#[cfg(unix)]
fn create_symlink(original: &Path, link: &Path) -> Result<(), UpdaterError> {
    std::os::unix::fs::symlink(original, link)?;
    Ok(())
}

#[cfg(windows)]
fn create_symlink(_original: &Path, _link: &Path) -> Result<(), UpdaterError> {
    Err(UpdaterError::Archive(
        "macOS .app symlink extraction is not supported on Windows".to_owned(),
    ))
}

#[cfg(test)]
mod tests {
    use std::io::Write as _;

    use super::*;

    fn make_sample_bundle(root: &Path) -> PathBuf {
        let app = root.join("Notes.app");
        fs::create_dir_all(app.join("Contents/MacOS")).unwrap();
        fs::create_dir_all(app.join("Contents/Resources")).unwrap();
        fs::write(app.join("Contents/Info.plist"), "<plist/>").unwrap();
        fs::write(app.join("Contents/MacOS/notes"), b"#!/bin/sh\necho v2\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(
                app.join("Contents/MacOS/notes"),
                fs::Permissions::from_mode(0o755),
            )
            .unwrap();
            std::os::unix::fs::symlink("../Info.plist", app.join("Contents/Resources/info-link"))
                .unwrap();
        }
        // AppleDouble sidecar must be skipped when creating archives.
        fs::write(app.join("Contents/._Info.plist"), b"junk").unwrap();
        app
    }

    #[test]
    fn creates_and_extracts_app_archive_preserving_structure_and_skipping_appledouble() {
        let dir = tempfile::tempdir().unwrap();
        let app = make_sample_bundle(dir.path());
        let archive = dir.path().join("Notes-2.0.0-arm64.app.tar.gz");
        create_app_archive(&app, &archive).unwrap();

        let extract_dir = dir.path().join("extracted");
        fs::create_dir_all(&extract_dir).unwrap();
        let extracted = extract_app_archive(&archive, &extract_dir).unwrap();
        assert_eq!(extracted, extract_dir.join("Notes.app"));
        assert_eq!(
            fs::read_to_string(extracted.join("Contents/Info.plist")).unwrap(),
            "<plist/>"
        );
        assert!(!extracted.join("Contents/._Info.plist").exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(extracted.join("Contents/MacOS/notes"))
                .unwrap()
                .permissions()
                .mode();
            assert_ne!(mode & 0o111, 0, "executable bit must be preserved");
            assert_eq!(
                fs::read_link(extracted.join("Contents/Resources/info-link")).unwrap(),
                PathBuf::from("../Info.plist")
            );
        }
    }

    #[test]
    fn rejects_path_traversal_symlink_escape_and_oversized_archive() {
        let dir = tempfile::tempdir().unwrap();

        // 1. Path traversal with `..`.
        let traversal = dir.path().join("traversal.tar.gz");
        {
            let file = File::create(&traversal).unwrap();
            let mut builder = Builder::new(GzEncoder::new(file, Compression::default()));
            let mut header = Header::new_gnu();
            header.set_size(4);
            header.set_mode(0o644);
            header.set_path("Notes.app/Contents/Info.plist").unwrap();
            // Craft a header containing `..` by writing raw GNU header bytes.
            let name_bytes = b"Notes.app/../../evil.txt";
            header.as_gnu_mut().unwrap().name[..name_bytes.len()].copy_from_slice(name_bytes);
            header.as_gnu_mut().unwrap().name[name_bytes.len()] = 0;
            header.set_cksum();
            builder.append(&header, &b"evil"[..]).unwrap();
            builder.into_inner().unwrap().finish().unwrap();
        }
        let dst = dir.path().join("out1");
        fs::create_dir_all(&dst).unwrap();
        assert!(matches!(
            extract_app_archive(&traversal, &dst),
            Err(UpdaterError::Archive(_))
        ));

        // 2. Symlink escaping bundle root.
        let escape = dir.path().join("escape.tar.gz");
        {
            let file = File::create(&escape).unwrap();
            let mut builder = Builder::new(GzEncoder::new(file, Compression::default()));
            let mut header = Header::new_gnu();
            header.set_entry_type(EntryType::Symlink);
            header.set_size(0);
            header.set_mode(0o777);
            builder
                .append_link(&mut header, "Notes.app/Contents/evil", "../../etc/passwd")
                .unwrap();
            builder.into_inner().unwrap().finish().unwrap();
        }
        let dst2 = dir.path().join("out2");
        fs::create_dir_all(&dst2).unwrap();
        assert!(matches!(
            extract_app_archive(&escape, &dst2),
            Err(UpdaterError::Archive(_))
        ));

        // 3. Uncompressed size limit exceeded.
        let app = make_sample_bundle(dir.path());
        let mut big = File::create(app.join("Contents/Resources/blob.bin")).unwrap();
        big.write_all(&vec![0x55u8; 4096]).unwrap();
        let archive = dir.path().join("big.app.tar.gz");
        create_app_archive(&app, &archive).unwrap();
        let dst3 = dir.path().join("out3");
        fs::create_dir_all(&dst3).unwrap();
        assert!(matches!(
            extract_app_archive_with_limit(&archive, &dst3, 1024),
            Err(UpdaterError::SizeExceeded { limit: 1024, .. })
        ));
    }
}
