// SPDX-License-Identifier: MIT
//! macOS app bundles.
//!
//! Appending a pack to a Mach-O runtime puts bytes after its code signature,
//! so the result fails `codesign --verify --strict`, cannot be notarized,
//! and Gatekeeper blocks it once downloaded. On macOS `squark build` writes an
//! app bundle instead: the runtime's code in `Contents/MacOS`, the pack in
//! `Contents/Resources`, an `Info.plist`, and a signature over the whole
//! bundle, which replaces the runtime's own linker signature. squark-runtime
//! finds the pack there (`BUNDLE_PACK_NAME`).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use squark_types::pack::BUNDLE_PACK_NAME;

use crate::{
    error::CliError,
    installer::{FinalArtifact, InstallerOutput},
};

/// `MH_MAGIC_64`, as the little-endian bytes of a 64-bit Mach-O file.
const MACH_O_64: [u8; 4] = [0xcf, 0xfa, 0xed, 0xfe];
/// `FAT_MAGIC`, stored big-endian, for a universal binary.
const MACH_O_FAT: [u8; 4] = [0xca, 0xfe, 0xba, 0xbe];
const MACH_O_FAT64: [u8; 4] = [0xca, 0xfe, 0xba, 0xbf];

/// True when `runtime` is a 64-bit or universal Mach-O executable, so the
/// app ships as a bundle rather than a single file.
pub fn is_mach_o(runtime: &[u8]) -> bool {
    matches!(
        runtime.first_chunk::<4>(),
        Some(&MACH_O_64 | &MACH_O_FAT | &MACH_O_FAT64)
    )
}

/// What the bundle's `Info.plist` says about the app.
#[derive(Clone, Debug)]
pub struct BundleInfo<'a> {
    /// The app name from config; names the executable and the bundle ID.
    pub name: &'a str,
    /// The name Finder, the Dock and the menu bar show.
    pub display_name: &'a str,
    /// Platform registrations from the resolved shell config.
    pub shell: Option<&'a crate::config::shell::ShellConfig>,
    /// Optional `.icns` bytes written to `Contents/Resources/AppIcon.icns` and
    /// referenced by `CFBundleIconFile` before signing.
    pub icon_icns: Option<&'a [u8]>,
    pub distribution: Option<&'a crate::distribution::Distribution>,
}

/// A written bundle.
#[derive(Clone, Debug)]
pub struct AppBundle {
    /// The `.app` directory.
    pub bundle: PathBuf,
    /// `Contents/MacOS/<name>`, the file to launch directly.
    pub executable: PathBuf,
}

/// How a written bundle gets its signature.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Signing {
    /// Ad-hoc sign with `codesign` when it is available (on macOS), which
    /// seals the pack and Info.plist into the signature.
    AdHocIfAvailable,
    /// The executable was personalized and the complete bundle must be signed.
    Required,
    /// Leave the runtime's own linker signature (for tests on fake runtimes).
    Skip,
}

/// The bundle path for `out`: `out` itself when it ends in `.app`, otherwise
/// `out` with `.app` appended (`dist/my-app` becomes `dist/my-app.app`).
pub fn bundle_path(out: &Path) -> PathBuf {
    if out.extension().is_some_and(|ext| ext == "app") {
        out.to_path_buf()
    } else {
        let mut name = out.as_os_str().to_owned();
        name.push(".app");
        PathBuf::from(name)
    }
}

/// The pack inside an app bundle, for a path that is the bundle itself or
/// the executable in its `Contents/MacOS`, matching how squark-runtime finds it.
pub fn pack_in_bundle(input: &Path) -> Option<PathBuf> {
    let contents = if input.is_dir() {
        input.join("Contents")
    } else {
        input
            .parent()
            .filter(|dir| dir.file_name().is_some_and(|name| name == "MacOS"))?
            .parent()?
            .to_path_buf()
    };
    let pack = contents.join("Resources").join(BUNDLE_PACK_NAME);
    pack.is_file().then_some(pack)
}

/// Writes the bundle for `out`, replacing an earlier bundle at that path.
pub fn write_app_bundle(
    out: &Path,
    runtime: &[u8],
    sqpak: &[u8],
    info: &BundleInfo<'_>,
    signing: Signing,
) -> Result<AppBundle, CliError> {
    Ok(write_distribution_bundle(out, runtime, sqpak, info, signing, None)?.0)
}

pub(crate) fn write_distribution_bundle(
    out: &Path,
    runtime: &[u8],
    sqpak: &[u8],
    info: &BundleInfo<'_>,
    signing: Signing,
    installer: Option<&InstallerOutput>,
) -> Result<(AppBundle, Vec<FinalArtifact>), CliError> {
    if let Some(plan) = installer
        && !plan.host_compatible()
    {
        return Err(CliError::Usage("building a DMG requires a matching macOS host; pass --no-installer to cross-pack the .app".into()));
    }
    let bundle = bundle_path(out);
    let executable_name = executable_name(&bundle)?;
    if bundle.exists() && !bundle.join("Contents/Info.plist").is_file() {
        return Err(CliError::Usage(format!(
            "{} exists and is not an app bundle; refusing to replace it",
            bundle.display()
        )));
    }
    let parent = bundle
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    fs::create_dir_all(parent).map_err(|source| io(parent, source))?;
    let staging = tempfile::tempdir_in(parent).map_err(|source| io(parent, source))?;
    let image_root = staging.path().join("image");
    fs::create_dir(&image_root).map_err(|source| io(&image_root, source))?;
    let staged_bundle = image_root.join(bundle.file_name().expect("bundle has a name"));
    let contents = staged_bundle.join("Contents");
    let macos = contents.join("MacOS");
    let resources = contents.join("Resources");
    for dir in [&macos, &resources] {
        fs::create_dir_all(dir).map_err(|source| io(dir, source))?;
    }

    let executable = macos.join(&executable_name);
    write(&executable, runtime)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o755))
            .map_err(|source| io(&executable, source))?;
    }
    write(&resources.join(BUNDLE_PACK_NAME), sqpak)?;
    if let Some(icns) = info.icon_icns {
        write(&resources.join("AppIcon.icns"), icns)?;
    }
    write(
        &contents.join("Info.plist"),
        info_plist(info, &executable_name).as_bytes(),
    )?;
    write(&contents.join("PkgInfo"), b"APPL????")?;

    let mut disk = installer.map(InstallerOutput::stage).transpose()?;
    let mut publisher_signed = false;
    if let Some(distribution) = info.distribution {
        write(
            &resources.join("THIRD_PARTY_NOTICES.txt"),
            include_bytes!("../../../THIRD_PARTY_NOTICES.txt"),
        )?;
        if let Some(path) = &distribution.license_file {
            fs::copy(path, resources.join("LICENSE")).map_err(|source| io(path, source))?;
        }
        let settings = distribution.macos_signing.resolved()?;
        publisher_signed = settings.identity.is_some();
        if cfg!(target_os = "macos") {
            #[cfg(unix)]
            if disk.is_some() {
                let link = image_root.join("Applications");
                std::os::unix::fs::symlink("/Applications", &link)
                    .map_err(|source| io(&link, source))?;
            }
            crate::dmg::finalize(
                &settings,
                &distribution.identity.identifier,
                &crate::installer::runtime_targets(runtime)?.1,
                &staged_bundle,
                disk.as_ref().map(|d| d.path()),
                staging.path(),
            )?;
        } else if publisher_signed {
            return Err(CliError::Usage(
                "Developer ID signing requires macOS".into(),
            ));
        } else {
            sign_ad_hoc(&staged_bundle, signing)?;
        }
    } else if signing != Signing::Skip {
        sign_ad_hoc(&staged_bundle, signing)?;
    }
    // hdiutil and codesign can replace their output inode. Keep the handle
    // used for the artifact record on the final, verified container.
    if let Some(file) = disk.take() {
        let path = file.into_temp_path();
        let handle = fs::File::open(&path).map_err(|source| io(&path, source))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            handle
                .set_permissions(fs::Permissions::from_mode(0o644))
                .map_err(|source| io(&path, source))?;
        }
        disk = Some(tempfile::NamedTempFile::from_parts(handle, path));
    }
    let backup = staging.path().join("previous");
    if bundle.exists() {
        fs::rename(&bundle, &backup).map_err(|source| io(&bundle, source))?;
    }
    if let Err(source) = fs::rename(&staged_bundle, &bundle) {
        if backup.exists() && fs::rename(&backup, &bundle).is_err() {
            let retained = staging.keep().join("previous");
            return Err(CliError::Usage(format!(
                "could not replace {} ({source}); previous bundle saved at {}",
                bundle.display(),
                retained.display()
            )));
        }
        return Err(io(&bundle, source));
    }
    let executable = bundle.join("Contents/MacOS").join(executable_name);
    let artifacts = if let (Some(plan), Some(file)) = (installer, disk) {
        match plan.publish(file, publisher_signed) {
            Ok(records) => records,
            Err(error) => {
                if fs::rename(&bundle, &staged_bundle).is_err()
                    || (backup.exists() && fs::rename(&backup, &bundle).is_err())
                {
                    let retained = staging.keep();
                    return Err(CliError::Usage(format!(
                        "{error}; could not restore the bundle, retained files at {}",
                        retained.display()
                    )));
                }
                return Err(error);
            }
        }
    } else {
        Vec::new()
    };
    Ok((AppBundle { bundle, executable }, artifacts))
}

fn executable_name(bundle: &Path) -> Result<String, CliError> {
    bundle
        .file_stem()
        .and_then(|stem| stem.to_str())
        .filter(|stem| !stem.is_empty())
        .map(str::to_owned)
        .ok_or_else(|| {
            CliError::Usage(format!(
                "cannot name an app bundle executable from {}",
                bundle.display()
            ))
        })
}

/// `CFBundleIdentifier` allows only letters, digits, `-` and `.`.
pub(crate) fn bundle_identifier(name: &str) -> String {
    let id: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' {
                c
            } else {
                '-'
            }
        })
        .collect();
    let id = id.trim_matches('-');
    format!(
        "app.strange-quark.{}",
        if id.is_empty() { "app" } else { id }
    )
}

fn info_plist(info: &BundleInfo<'_>, executable: &str) -> String {
    let bundle_id = bundle_identifier(info.name);
    let id = info
        .distribution
        .map_or(bundle_id.as_str(), |d| d.identity.identifier.as_str());
    let mut pairs: Vec<(&str, Value<'_>)> = vec![
        ("CFBundleDevelopmentRegion", Value::Str("en")),
        ("CFBundleDisplayName", Value::Str(info.display_name)),
        ("CFBundleExecutable", Value::Str(executable)),
        ("CFBundleIdentifier", Value::Str(id)),
        ("CFBundleInfoDictionaryVersion", Value::Str("6.0")),
        ("CFBundleName", Value::Str(info.name)),
        ("CFBundlePackageType", Value::Str("APPL")),
        (
            "CFBundleShortVersionString",
            Value::Str(info.distribution.map_or("1.0", |d| &d.short_version)),
        ),
        (
            "CFBundleVersion",
            Value::Str(info.distribution.map_or("1", |d| &d.build_number)),
        ),
        // docs/architecture.md §14: macOS 12+.
        ("LSMinimumSystemVersion", Value::Str("12.0")),
        ("NSHighResolutionCapable", Value::Bool(true)),
        // Lets dual-GPU Macs stay on the integrated GPU.
        ("NSSupportsAutomaticGraphicsSwitching", Value::Bool(true)),
    ];
    if info.icon_icns.is_some() {
        pairs.insert(3, ("CFBundleIconFile", Value::Str("AppIcon")));
    }
    if let Some(category) = info.distribution.and_then(|d| {
        d.categories.iter().find_map(|c| match c.as_str() {
            "AudioVideo" | "Video" => Some("public.app-category.video"),
            "Audio" => Some("public.app-category.music"),
            "Development" => Some("public.app-category.developer-tools"),
            "Education" => Some("public.app-category.education"),
            "Game" => Some("public.app-category.games"),
            "Graphics" => Some("public.app-category.graphics-design"),
            "Office" => Some("public.app-category.productivity"),
            "Science" => Some("public.app-category.reference"),
            "Utility" | "System" => Some("public.app-category.utilities"),
            _ => None,
        })
    }) {
        pairs.push(("LSApplicationCategoryType", Value::Str(category)));
    }
    let mut entries: String = pairs
        .into_iter()
        .map(|(key, value)| {
            let value = match value {
                Value::Str(text) => format!("<string>{}</string>", xml_escape(text)),
                Value::Bool(true) => "<true/>".to_owned(),
                Value::Bool(false) => "<false/>".to_owned(),
            };
            format!("\t<key>{key}</key>\n\t{value}\n")
        })
        .collect();
    if let Some(shell) = info.shell {
        entries.push_str(&handlers(id, shell));
    }
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \
         \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
         <plist version=\"1.0\">\n<dict>\n{entries}</dict>\n</plist>\n"
    )
}

fn strings(values: &[String]) -> String {
    values
        .iter()
        .map(|s| format!("<string>{}</string>", xml_escape(s)))
        .collect()
}

fn handlers(id: &str, shell: &crate::config::shell::ShellConfig) -> String {
    let mut entries = String::new();
    if !shell.url_schemes.is_empty() {
        entries.push_str(&format!("<key>CFBundleURLTypes</key><array><dict><key>CFBundleURLName</key><string>{id}</string><key>CFBundleURLSchemes</key><array>{}</array></dict></array>\n", strings(&shell.url_schemes)));
    }
    let mut documents = String::new();
    let mut exports = String::new();
    for association in &shell.file_associations {
        let name = xml_escape(&association.name);
        let uti = match &association.uti {
            Some(uti) => uti.clone(),
            None => {
                // Extensions are unique within an app, but can contain characters
                // outside the UTI alphabet. A stable digest also bounds its length.
                let hash = ring::digest::digest(
                    &ring::digest::SHA256,
                    association.extensions[0].as_bytes(),
                );
                let suffix: String = hash.as_ref()[..12]
                    .iter()
                    .map(|b| format!("{b:02x}"))
                    .collect();
                let uti = format!("{id}.document-{suffix}");
                exports.push_str(&format!("<dict><key>UTTypeIdentifier</key><string>{uti}</string><key>UTTypeDescription</key><string>{name}</string><key>UTTypeConformsTo</key><array><string>public.data</string></array><key>UTTypeTagSpecification</key><dict><key>public.filename-extension</key><array>{}</array><key>public.mime-type</key><string>{}</string></dict></dict>", strings(&association.extensions), xml_escape(&association.mime_type)));
                uti
            }
        };
        let role = match association.role {
            crate::config::shell::FileRole::Editor => "Editor",
            crate::config::shell::FileRole::Viewer => "Viewer",
        };
        documents.push_str(&format!("<dict><key>CFBundleTypeName</key><string>{name}</string><key>CFBundleTypeRole</key><string>{role}</string><key>LSItemContentTypes</key><array><string>{uti}</string></array></dict>"));
    }
    if !documents.is_empty() {
        entries.push_str(&format!(
            "<key>CFBundleDocumentTypes</key><array>{documents}</array>\n"
        ));
    }
    if !exports.is_empty() {
        entries.push_str(&format!(
            "<key>UTExportedTypeDeclarations</key><array>{exports}</array>\n"
        ));
    }
    entries
}

enum Value<'a> {
    Str(&'a str),
    Bool(bool),
}

fn xml_escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c => out.push(c),
        }
    }
    out
}

/// The low-level pack command keeps the existing executable intact. A build
/// changes it, which invalidates the linker signature even when cross-packing.
fn sign_ad_hoc(bundle: &Path, signing: Signing) -> Result<(), CliError> {
    let cross_sign = !cfg!(target_os = "macos") && signing == Signing::Required;
    let (tool, flags): (&str, &[&str]) = if cross_sign {
        ("rcodesign", &["sign"])
    } else {
        ("codesign", &["--force", "--sign", "-", "--"])
    };
    let status = match Command::new(tool).args(flags).arg(bundle).status() {
        Ok(status) => status,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            if cross_sign {
                return Err(CliError::Usage("cross-packing a macOS app requires rcodesign on PATH; install it with cargo install --locked apple-codesign".into()));
            }
            if signing == Signing::AdHocIfAvailable {
                eprintln!(
                    "warning: codesign not found; {} keeps the runtime's own signature",
                    bundle.display()
                );
                return Ok(());
            }
            return Err(CliError::Usage(
                "macOS app builds require Apple's codesign on PATH".into(),
            ));
        }
        Err(source) => return Err(io(bundle, source)),
    };
    if status.success() {
        Ok(())
    } else {
        Err(CliError::Usage(format!(
            "{tool} failed to sign {} ({status})",
            bundle.display()
        )))
    }
}

fn write(path: &Path, bytes: &[u8]) -> Result<(), CliError> {
    fs::write(path, bytes).map_err(|source| io(path, source))
}

fn io(path: &Path, source: std::io::Error) -> CliError {
    CliError::Io {
        path: path.to_path_buf(),
        source,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognises_mach_o_and_universal_binaries_only() {
        assert!(is_mach_o(&[0xcf, 0xfa, 0xed, 0xfe, 0x0c, 0, 0, 1]));
        assert!(is_mach_o(&[0xca, 0xfe, 0xba, 0xbe, 0, 0, 0, 2]));
        assert!(!is_mach_o(b"\x7fELF\x02\x01\x01\x00"));
        assert!(!is_mach_o(b"MZ\x90\x00"));
        assert!(!is_mach_o(b"\xcf\xfa"));
    }

    #[test]
    fn bundle_path_appends_app_unless_present() {
        assert_eq!(
            bundle_path(Path::new("dist/my-app")),
            Path::new("dist/my-app.app")
        );
        assert_eq!(
            bundle_path(Path::new("dist/My App.app")),
            Path::new("dist/My App.app")
        );
    }

    #[test]
    fn info_plist_escapes_names_and_sanitises_the_identifier() {
        let plist = info_plist(
            &BundleInfo {
                name: "my app_1",
                display_name: "Tom & Jerry <beta>",
                shell: None,
                distribution: None,
                icon_icns: Some(b"icns\0\0\0\x08"),
            },
            "my app_1",
        );
        assert!(plist.contains("<string>Tom &amp; Jerry &lt;beta&gt;</string>"));
        assert!(plist.contains("<string>app.strange-quark.my-app-1</string>"));
        assert!(plist.contains("<key>CFBundleExecutable</key>\n\t<string>my app_1</string>"));
        assert!(plist.contains("<key>CFBundleIconFile</key>\n\t<string>AppIcon</string>"));
        assert!(plist.contains("<key>NSHighResolutionCapable</key>\n\t<true/>"));
    }

    #[test]
    fn writes_the_bundle_layout_and_replaces_only_bundles() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("dist/counter");
        let runtime = [&MACH_O_64[..], b"runtime"].concat();
        let info = BundleInfo {
            name: "counter",
            display_name: "Counter",
            shell: None,
            distribution: None,
            icon_icns: Some(b"icns\0\0\0\x08"),
        };
        let written = write_app_bundle(&out, &runtime, b"SQPK", &info, Signing::Skip).unwrap();
        assert_eq!(written.bundle, dir.path().join("dist/counter.app"));
        assert_eq!(
            written.executable,
            dir.path().join("dist/counter.app/Contents/MacOS/counter")
        );
        assert_eq!(fs::read(&written.executable).unwrap(), runtime);
        let contents = written.bundle.join("Contents");
        assert_eq!(
            fs::read(contents.join("Resources").join(BUNDLE_PACK_NAME)).unwrap(),
            b"SQPK"
        );
        assert_eq!(
            fs::read(contents.join("Resources").join("AppIcon.icns")).unwrap(),
            b"icns\0\0\0\x08"
        );
        assert_eq!(fs::read(contents.join("PkgInfo")).unwrap(), b"APPL????");
        let pack = contents.join("Resources").join(BUNDLE_PACK_NAME);
        assert_eq!(pack_in_bundle(&written.bundle), Some(pack.clone()));
        assert_eq!(pack_in_bundle(&written.executable), Some(pack));
        assert_eq!(pack_in_bundle(&contents.join("PkgInfo")), None);

        // Rebuilding replaces the old bundle and leaves no stale files.
        fs::write(contents.join("Resources/stale"), b"x").unwrap();
        write_app_bundle(&out, &runtime, b"SQPK2", &info, Signing::Skip).unwrap();
        assert!(!contents.join("Resources/stale").exists());

        // A directory that is not a bundle is never removed.
        let other = dir.path().join("dist/other.app");
        fs::create_dir_all(&other).unwrap();
        fs::write(other.join("keep"), b"x").unwrap();
        assert!(write_app_bundle(&other, &runtime, b"SQPK", &info, Signing::Skip).is_err());
        assert!(other.join("keep").exists());
    }
}
