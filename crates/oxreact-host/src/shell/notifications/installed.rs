// SPDX-License-Identifier: MIT
//! Per-user NSIS installation and its registered Start-menu shortcut.
#[cfg(windows)]
pub(super) fn available(identifier: &str) -> bool {
    use known_folders::{KnownFolder, get_known_folder_path};
    let (Ok(exe), Some(local), Some(programs)) = (
        std::env::current_exe(),
        get_known_folder_path(KnownFolder::LocalAppData),
        get_known_folder_path(KnownFolder::Programs),
    ) else {
        return false;
    };
    installed_at(identifier, &exe, &local, &programs)
}

fn single_name(name: &str) -> bool {
    !name.is_empty()
        && !name.ends_with(['.', ' '])
        && !name
            .chars()
            .any(|c| c.is_control() || r#"<>:"/\|?*"#.contains(c))
}

// metadata.ini stores NSIS strings as UTF-16 LE with a BOM. Read only the
// app section and the two fields used by the installer to name the link.
fn shortcut_name(bytes: &[u8], identifier: &str) -> Option<String> {
    let bytes = bytes.strip_prefix(&[0xff, 0xfe])?;
    let (pairs, trailing) = bytes.as_chunks::<2>();
    if !trailing.is_empty() {
        return None;
    }
    let units: Vec<_> = pairs.iter().copied().map(u16::from_le_bytes).collect();
    let text = String::from_utf16(&units).ok()?;
    let mut lines = text.lines();
    if lines.next()? != "[app]" {
        return None;
    }
    let mut matches_id = false;
    let mut link = None;
    for line in lines.take_while(|line| !line.starts_with('[')) {
        if let Some(value) = line.strip_prefix("identifier=") {
            matches_id = value == identifier;
        }
        if let Some(value) = line.strip_prefix("link=") {
            let value = value.strip_prefix('"')?.strip_suffix('"')?;
            if single_name(value) {
                link = Some(format!("{value}.lnk"));
            }
        }
    }
    matches_id.then_some(link).flatten()
}

// Explorer can update the target's cached metadata when it opens a shortcut.
// Compare the installer's AppUserModel.ID value independently of those bytes.
// MS-PROPSTORE §2.2 and §2.3.2 define the storage and value lengths.
fn app_id_value(link: &[u8]) -> Option<&[u8]> {
    // Serialized property storage version followed by PKEY_AppUserModel's GUID.
    const HEADER: &[u8] = b"1SPS\x55\x28\x4c\x9f\x79\x9f\x39\x4b\xa8\xd0\xe1\xd4\x2d\xe1\xd5\xf3";
    let version = link
        .windows(HEADER.len())
        .position(|bytes| bytes == HEADER)?;
    let start = version.checked_sub(4)?;
    let storage = link.get(start..)?;
    let mut values = storage.get(4 + HEADER.len()..length(storage)?)?;
    while !values.is_empty() {
        let size = length(values)?;
        let record = values.get(9..size)?;
        if values.get(4..9)? == [5, 0, 0, 0, 0] {
            return Some(record);
        }
        values = values.get(size..)?;
    }
    None
}

fn length(bytes: &[u8]) -> Option<usize> {
    Some(u32::from_le_bytes(bytes.get(..4)?.try_into().ok()?) as usize)
}

fn read_bounded(file: &std::path::Path) -> Option<Vec<u8>> {
    use std::io::Read;
    let mut bytes = Vec::new();
    std::fs::File::open(file)
        .ok()?
        .take(1024 * 1024 + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    (!bytes.is_empty() && bytes.len() <= 1024 * 1024).then_some(bytes)
}

fn installed_at(
    identifier: &str,
    exe: &std::path::Path,
    local: &std::path::Path,
    programs: &std::path::Path,
) -> bool {
    use std::fs;
    if !single_name(identifier) {
        return false;
    }
    let dir = local.join("Programs").join(identifier).join("current");
    let Ok(expected) = fs::canonicalize(dir.join("app.exe")) else {
        return false;
    };
    if fs::canonicalize(exe).ok().as_ref() != Some(&expected) {
        return false;
    }
    let Some(name) =
        read_bounded(&dir.join("metadata.ini")).and_then(|bytes| shortcut_name(&bytes, identifier))
    else {
        return false;
    };
    let (Some(original), Some(published)) = (
        read_bounded(&dir.join("start.lnk")),
        read_bounded(&programs.join(identifier).join(name)),
    ) else {
        return false;
    };
    original == published
        || app_id_value(&original).is_some_and(|id| Some(id) == app_id_value(&published))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn ini(id: &str, link: &str) -> Vec<u8> {
        std::iter::once(0xfeff)
            .chain(
                format!(
                    "[app]\r\nidentifier={id}\r\nlink=\"{link}\"\r\n[schemes]\r\nlink=\"wrong\""
                )
                .encode_utf16(),
            )
            .flat_map(u16::to_le_bytes)
            .collect()
    }
    #[test]
    fn installer_metadata_uses_the_exact_identifier_and_a_single_link_name() {
        let id = "org.example.App";
        assert_eq!(
            shortcut_name(&ini(id, "Résumé 手帳"), id).as_deref(),
            Some("Résumé 手帳.lnk")
        );
        assert_eq!(shortcut_name(&ini(id, "App"), "org.example.app"), None);
        let mut odd = ini(id, "App");
        odd.push(0);
        assert_eq!(shortcut_name(&odd, id), None);
        for name in ["", "..", "A/B", r"..\App", r"C:\Other", "name."] {
            assert_eq!(shortcut_name(&ini(id, name), id), None);
        }
    }
    #[test]
    fn shell_metadata_changes_preserve_the_stamped_identity() {
        // One property in the AppUserModel set, with a UTF-16 LPWSTR value.
        let mut storage =
            b"1SPS\x55\x28\x4c\x9f\x79\x9f\x39\x4b\xa8\xd0\xe1\xd4\x2d\xe1\xd5\xf3".to_vec();
        let value = [31, 0, 0, 0, 2, 0, 0, 0, b'X', 0, 0, 0];
        storage.extend_from_slice(&21_u32.to_le_bytes());
        storage.extend_from_slice(&[5, 0, 0, 0, 0]);
        storage.extend_from_slice(&value);
        storage.extend_from_slice(&[0; 4]);
        let mut link = (storage.len() as u32 + 4).to_le_bytes().to_vec();
        link.extend(storage);
        let mut updated = vec![0xa5; 76];
        updated.extend_from_slice(&link);
        assert_eq!(app_id_value(&updated), Some(value.as_slice()));
        assert_eq!(app_id_value(&link), app_id_value(&updated));
        for prefix in 0..link.len() {
            assert_eq!(app_id_value(&link[..prefix]), None);
        }
    }

    #[test]
    fn only_the_installed_binary_and_its_matching_shortcut_enable_toasts() {
        use std::fs;
        use std::path::PathBuf;
        let root = std::env::temp_dir().join(format!("ox-toast-layout-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        struct Cleanup(PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let _cleanup = Cleanup(root.clone());
        let local = root.join("Local App Data");
        let programs = root.join("Redirected Programs");
        let id = "org.example.App";
        let install = local.join("Programs").join(id).join("current");
        let menu = programs.join(id);
        fs::create_dir_all(&install).unwrap();
        fs::create_dir_all(&menu).unwrap();
        let exe = install.join("app.exe");
        let bare = root.join("bare.exe");
        for path in [&exe, &bare] {
            fs::write(path, b"binary").unwrap();
        }
        fs::write(install.join("metadata.ini"), ini(id, "Demo")).unwrap();
        fs::write(install.join("start.lnk"), b"stamped link").unwrap();
        let published = menu.join("Demo.lnk");
        assert!(!installed_at(id, &exe, &local, &programs));
        fs::write(&published, b"foreign shortcut").unwrap();
        assert!(!installed_at(id, &exe, &local, &programs));
        fs::write(&published, b"stamped link").unwrap();
        assert!(installed_at(id, &exe, &local, &programs));
        assert!(!installed_at(id, &bare, &local, &programs));
        assert!(!installed_at("../outside", &exe, &local, &programs));
        fs::remove_file(published).unwrap();
        assert!(!installed_at(id, &exe, &local, &programs));
    }
}
