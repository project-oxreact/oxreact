// SPDX-License-Identifier: MIT
//! Produce a type-2 AppImage with a pinned native launcher and deterministic AppDir.
use std::collections::BTreeMap;
use std::fs;
use std::io::{BufReader, Cursor, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use backhand::{
    FilesystemCompressor, FilesystemReader, FilesystemWriter, InnerNode, NodeHeader,
    compression::Compressor,
};
use object::{Architecture, Object};
use ring::digest::{SHA256, digest};

use crate::{
    config::shell::ShellConfig, distribution::Distribution, error::CliError,
    installer::InstallerOutput,
};

fn error(reason: impl std::fmt::Display) -> CliError {
    CliError::Usage(format!("cannot build AppImage: {reason}"))
}

fn template(bytes: &mut [u8], pin: &str, arch: &str) -> Result<(), CliError> {
    let hash = digest(&SHA256, bytes);
    let actual: String = hash.as_ref().iter().map(|b| format!("{b:02x}")).collect();
    if actual != pin {
        return Err(error(
            "launcher SHA-256 mismatch; reinstall the matching Linux CLI package",
        ));
    }
    let elf = object::File::parse(&*bytes).map_err(error)?;
    if elf.format() != object::BinaryFormat::Elf
        || !elf.is_64()
        || !elf.is_little_endian()
        || !matches!(
            (arch, elf.architecture()),
            ("aarch64", Architecture::Aarch64) | ("x86_64", Architecture::X86_64)
        )
    {
        return Err(error("launcher architecture does not match the runtime"));
    }
    let table = u64::from_le_bytes(bytes[40..48].try_into().unwrap());
    let entry = u16::from_le_bytes(bytes[58..60].try_into().unwrap());
    let count = u16::from_le_bytes(bytes[60..62].try_into().unwrap());
    if entry != 64
        || count == 0
        || table.checked_add(64 * u64::from(count)) != Some(bytes.len() as u64)
    {
        return Err(error(
            "launcher section table must end at the SquashFS offset",
        ));
    }
    bytes[8..11].copy_from_slice(b"AI\x02");
    Ok(())
}

fn xml(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn desktop(d: &Distribution, shell: Option<&ShellConfig>) -> (String, Option<String>) {
    let id = &d.identity.identifier;
    let name = d.display_name.replace('\\', "\\\\");
    let mut entry = format!(
        "[Desktop Entry]\nType=Application\nName={name}\nExec=AppRun -- %U\nIcon={id}\nStartupWMClass={id}\nCategories={};\nTerminal=false\n",
        d.categories.join(";")
    );
    let mut mimes = std::collections::BTreeSet::new();
    let mut types = BTreeMap::new();
    if let Some(shell) = shell {
        for scheme in &shell.url_schemes {
            mimes.insert(format!("x-scheme-handler/{scheme}"));
        }
        for a in &shell.file_associations {
            mimes.insert(a.mime_type.clone());
            let (_, extensions) = types
                .entry(&a.mime_type)
                .or_insert_with(|| (&a.name, Vec::<&String>::new()));
            extensions.extend(&a.extensions);
        }
    }
    if !mimes.is_empty() {
        entry.push_str(&format!(
            "MimeType={};\n",
            mimes.into_iter().collect::<Vec<_>>().join(";")
        ));
    }
    let definitions = (!types.is_empty()).then(|| {
        let mut out = String::from(
            "<mime-info xmlns=\"http://www.freedesktop.org/standards/shared-mime-info\">\n",
        );
        for (mime, (name, exts)) in types {
            out.push_str(&format!(
                "<mime-type type=\"{}\"><comment>{}</comment>",
                xml(mime),
                xml(name)
            ));
            for ext in exts {
                out.push_str(&format!("<glob pattern=\"*.{}\"/>", xml(ext)));
            }
            out.push_str("</mime-type>\n");
        }
        out.push_str("</mime-info>\n");
        out
    });
    (entry, definitions)
}

pub(crate) fn stage(
    plan: &InstallerOutput,
    name: &str,
    sealed: &[u8],
    icons: Option<&crate::icon::ResolvedIcons>,
    distribution: &Distribution,
    shell: Option<&ShellConfig>,
) -> Result<tempfile::NamedTempFile, CliError> {
    let mut output = plan.stage()?;
    let pin = option_env!("OXREACT_APPIMAGE_LAUNCHER_SHA256").ok_or_else(|| error(
        "CLI has no launcher digest; build the Linux tools with scripts/build-linux-tools.sh or pass --no-installer"))?;
    let path = std::env::current_exe()
        .map_err(error)?
        .with_file_name("oxreact-appimage");
    let mut launcher = fs::read(&path).map_err(|source| CliError::Io { path, source })?;
    template(&mut launcher, pin, plan.architectures[0])?;
    let offset = launcher.len() as u64;
    let id = &distribution.identity.identifier;
    let (desktop, mime) = desktop(distribution, shell);
    let icon = crate::icon::appimage_png(icons)?;
    let app = format!("usr/bin/{name}");
    let icon_file = format!("{id}.png");
    let doc = format!("usr/share/doc/{id}");
    let data = NodeHeader::new(0o644, 0, 0, 0);
    let executable = NodeHeader::new(0o755, 0, 0, 0);
    let mut image = FilesystemWriter::default();
    image.set_time(0);
    image.set_root_mode(0o755);
    image.set_compressor(FilesystemCompressor::new(Compressor::Gzip, None).map_err(error)?);
    for dir in [
        "usr/bin",
        "usr/share/applications",
        "usr/share/icons/hicolor/256x256/apps",
        &doc,
    ] {
        image.push_dir_all(dir, executable).map_err(error)?;
    }
    image.push_file(sealed, &app, executable).map_err(error)?;
    image
        .push_symlink(&app, "AppRun", executable)
        .map_err(error)?;
    image
        .push_file(
            Cursor::new(icon),
            format!("usr/share/icons/hicolor/256x256/apps/{icon_file}"),
            data,
        )
        .map_err(error)?;
    for link in [&icon_file, ".DirIcon"] {
        image
            .push_symlink(
                format!("usr/share/icons/hicolor/256x256/apps/{icon_file}"),
                link,
                executable,
            )
            .map_err(error)?;
    }
    let desktop_path = format!("usr/share/applications/{id}.desktop");
    image
        .push_file(Cursor::new(desktop), &desktop_path, data)
        .map_err(error)?;
    image
        .push_symlink(desktop_path, format!("{id}.desktop"), executable)
        .map_err(error)?;
    image
        .push_file(
            include_bytes!("../../../THIRD_PARTY_NOTICES.txt").as_slice(),
            format!("{doc}/THIRD_PARTY_NOTICES.txt"),
            data,
        )
        .map_err(error)?;
    if let Some(path) = &distribution.license_file {
        image
            .push_file(
                fs::File::open(path).map_err(error)?,
                format!("{doc}/LICENSE"),
                data,
            )
            .map_err(error)?;
    }
    if let Some(mime) = mime {
        image
            .push_dir_all("usr/share/mime/packages", executable)
            .map_err(error)?;
        image
            .push_file(
                Cursor::new(mime),
                format!("usr/share/mime/packages/{id}.xml"),
                data,
            )
            .map_err(error)?;
    }
    output.write_all(&launcher).map_err(error)?;
    image
        .write_with_offset(output.as_file_mut(), offset)
        .map_err(error)?;
    let check = FilesystemReader::from_reader_with_offset(
        BufReader::new(output.reopen().map_err(error)?),
        offset,
    )
    .map_err(error)?;
    if !check.files().any(|n| {
        n.fullpath == Path::new("/").join(&app)
            && matches!(&n.inner, InnerNode::File(f) if f.file_len() == sealed.len())
    }) {
        return Err(error("finished image is missing the packed runtime"));
    }
    output
        .as_file()
        .set_permissions(fs::Permissions::from_mode(0o755))
        .map_err(error)?;
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn launcher_digest_and_architecture_are_both_checked_before_personalizing() {
        let mut bytes = std::fs::read("/bin/sh").unwrap();
        let pin: String = digest(&SHA256, &bytes)
            .as_ref()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let arch = std::env::consts::ARCH;
        let other = if arch == "x86_64" {
            "aarch64"
        } else {
            "x86_64"
        };
        assert!(
            template(&mut bytes, &pin, other)
                .unwrap_err()
                .to_string()
                .contains("architecture")
        );
        assert!(
            template(&mut bytes, "bad pin", arch)
                .unwrap_err()
                .to_string()
                .contains("SHA-256")
        );
    }
}
