// SPDX-License-Identifier: MIT
//! Output paths and update targets for desktop installers.
use std::{
    fs,
    path::{Path, PathBuf},
};

use object::read::macho::{FatArch, MachOFatFile32, MachOFatFile64};
use object::{Architecture, BinaryFormat, FileKind, Object};
use serde::Serialize;

use crate::{distribution::AppIdentity, error::CliError};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum InstallerKind {
    AppImage,
    Dmg,
    Nsis,
}

/// A physical installer can serve several update targets (a universal DMG).
#[derive(Debug, Clone, Serialize)]
pub struct InstallerOutput {
    pub identifier: String,
    pub version: String,
    pub os: &'static str,
    pub architectures: Vec<&'static str>,
    pub kind: InstallerKind,
    pub path: PathBuf,
    pub bundle_path: Option<PathBuf>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub commands: Vec<Vec<String>>,
}

/// One record per updater target, created only after the installer is finalized.
#[derive(Debug, Clone, Serialize)]
pub struct FinalArtifact {
    pub identifier: String,
    pub version: String,
    pub os: &'static str,
    pub arch: &'static str,
    pub kind: InstallerKind,
    pub path: PathBuf,
    pub bytes: u64,
    pub signed: bool,
    pub bundle_path: Option<PathBuf>,
}

fn invalid(reason: impl std::fmt::Display) -> CliError {
    CliError::Usage(format!("unsupported distribution target: {reason}"))
}

fn thin(bytes: &[u8]) -> Result<(&'static str, &'static str), CliError> {
    let binary = object::File::parse(bytes).map_err(invalid)?;
    let os = match binary.format() {
        BinaryFormat::Elf => "linux",
        BinaryFormat::MachO => "darwin",
        BinaryFormat::Pe => "windows",
        other => return Err(invalid(format!("{other:?}"))),
    };
    let arch = match binary.architecture() {
        Architecture::Aarch64 => "aarch64",
        Architecture::X86_64 => "x86_64",
        other => return Err(invalid(format!("{other:?}"))),
    };
    Ok((os, arch))
}

fn fat(bytes: &[u8], arches: &[impl FatArch]) -> Result<Vec<&'static str>, CliError> {
    let mut targets = Vec::new();
    for slice in arches {
        let (os, arch) = thin(slice.data(bytes).map_err(invalid)?)?;
        let expected = match arch {
            "aarch64" => object::macho::CPU_TYPE_ARM64,
            _ => object::macho::CPU_TYPE_X86_64,
        };
        if os != "darwin" || slice.cputype() != expected || targets.contains(&arch) {
            return Err(invalid("inconsistent or duplicate universal slice"));
        }
        targets.push(arch);
    }
    if targets.is_empty() {
        return Err(invalid("empty universal image"));
    }
    targets.sort_unstable();
    Ok(targets)
}

pub(crate) fn runtime_targets(bytes: &[u8]) -> Result<(&'static str, Vec<&'static str>), CliError> {
    Ok(match FileKind::parse(bytes).map_err(invalid)? {
        FileKind::MachOFat32 => (
            "darwin",
            fat(
                bytes,
                MachOFatFile32::parse(bytes).map_err(invalid)?.arches(),
            )?,
        ),
        FileKind::MachOFat64 => (
            "darwin",
            fat(
                bytes,
                MachOFatFile64::parse(bytes).map_err(invalid)?.arches(),
            )?,
        ),
        _ => {
            let (os, arch) = thin(bytes)?;
            (os, vec![arch])
        }
    })
}

impl InstallerOutput {
    pub fn for_runtime(
        bytes: &[u8],
        out: &Path,
        name: &str,
        id: &AppIdentity,
    ) -> Result<Self, CliError> {
        let (os, arches) = runtime_targets(bytes)?;
        Self::new(os, arches, out, name, id)
    }

    pub fn for_host(out: &Path, name: &str, id: &AppIdentity) -> Result<Self, CliError> {
        let os = if cfg!(target_os = "macos") {
            "darwin"
        } else {
            std::env::consts::OS
        };
        Self::new(os, vec![std::env::consts::ARCH], out, name, id)
    }

    fn new(
        os: &'static str,
        architectures: Vec<&'static str>,
        out: &Path,
        name: &str,
        id: &AppIdentity,
    ) -> Result<Self, CliError> {
        let (kind, suffix) = match os {
            "linux" => (InstallerKind::AppImage, ".AppImage"),
            "darwin" => (InstallerKind::Dmg, ".dmg"),
            "windows" => (InstallerKind::Nsis, "-setup.exe"),
            _ => return Err(invalid(os)),
        };
        let arch = if architectures.len() > 1 {
            "universal"
        } else {
            architectures[0]
        };
        let path = out
            .with_file_name("installers")
            .join(format!("{name}-{}-{arch}{suffix}", id.version));
        Ok(Self {
            identifier: id.identifier.clone(),
            version: id.version.clone(),
            os,
            architectures,
            kind,
            path,
            commands: Vec::new(),
            bundle_path: (os == "darwin").then(|| crate::bundle::bundle_path(out)),
        })
    }

    pub fn host_compatible(&self) -> bool {
        let host_os = if cfg!(target_os = "macos") {
            "darwin"
        } else {
            std::env::consts::OS
        };
        self.os == host_os && self.architectures.contains(&std::env::consts::ARCH)
    }

    /// Allocate beside the destination so the final rename stays on its filesystem.
    pub fn stage(&self) -> Result<tempfile::NamedTempFile, CliError> {
        if !self.host_compatible() {
            return Err(CliError::Usage(format!(
                "building a {:?} installer requires a matching {} host and runtime architecture",
                self.kind, self.os
            )));
        }
        let dir = self.path.parent().unwrap();
        fs::create_dir_all(dir)
            .and_then(|()| {
                tempfile::Builder::new()
                    .suffix(if self.kind == InstallerKind::Dmg {
                        ".dmg"
                    } else {
                        ""
                    })
                    .tempfile_in(dir)
            })
            .map_err(|source| CliError::Io {
                path: dir.to_owned(),
                source,
            })
    }

    /// Promote an already verified (and, if requested, signed) installer.
    /// Capture size from its open handle so a concurrent build cannot change
    /// which bytes this build reports.
    pub fn publish(
        &self,
        file: tempfile::NamedTempFile,
        signed: bool,
    ) -> Result<Vec<FinalArtifact>, CliError> {
        let bytes = file
            .as_file()
            .metadata()
            .map_err(|source| CliError::Io {
                path: file.path().to_owned(),
                source,
            })?
            .len();
        if bytes == 0 {
            return Err(CliError::Usage("cannot publish an empty installer".into()));
        }
        // Close our staging handle before renaming so it cannot block the next
        // publisher. Windows can still deny a replace while the destination is
        // open or delete-pending. Retry the same atomic rename for up to 630 ms.
        let mut staged = file.into_temp_path();
        let mut delays_ms = [10, 20, 40, 80, 160, 320].into_iter();
        while let Err(err) = staged.persist(&self.path) {
            if cfg!(windows)
                && matches!(err.error.raw_os_error(), Some(5 | 32))
                && let Some(delay) = delays_ms.next()
            {
                staged = err.path;
                std::thread::sleep(std::time::Duration::from_millis(delay));
            } else {
                return Err(CliError::Io {
                    path: self.path.clone(),
                    source: err.error,
                });
            }
        }
        Ok(self
            .architectures
            .iter()
            .map(|arch| FinalArtifact {
                identifier: self.identifier.clone(),
                version: self.version.clone(),
                os: self.os,
                arch,
                kind: self.kind,
                path: self.path.clone(),
                bytes,
                signed,
                bundle_path: self.bundle_path.clone(),
            })
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn concurrent_publication_uses_complete_files_and_failure_preserves_the_last_installer() {
        let tmp = tempfile::tempdir().unwrap();
        let id = AppIdentity {
            identifier: "org.example.notes".into(),
            version: "2.1.0".into(),
        };
        let plan = InstallerOutput::for_host(&tmp.path().join("notes"), "notes", &id).unwrap();
        let payloads = [vec![0xa5; 1024], vec![0x5a; 2048]];
        let staged = payloads.each_ref().map(|payload| {
            let mut file = plan.stage().unwrap();
            file.write_all(payload).unwrap();
            (file, payload.len() as u64)
        });
        let ready = &std::sync::Barrier::new(staged.len());
        std::thread::scope(|scope| {
            let plan = &plan;
            for (file, size) in staged {
                scope.spawn(move || {
                    ready.wait();
                    assert_eq!(plan.publish(file, false).unwrap()[0].bytes, size);
                });
            }
        });
        let previous = fs::read(&plan.path).unwrap();
        assert!(payloads.contains(&previous));
        assert!(plan.publish(plan.stage().unwrap(), false).is_err());
        assert_eq!(fs::read(&plan.path).unwrap(), previous);
    }

    #[cfg(windows)]
    #[test]
    fn publication_succeeds_after_a_reader_releases_the_destination() {
        use std::io::Read;
        use std::os::windows::fs::OpenOptionsExt;
        use std::time::Duration;

        let tmp = tempfile::tempdir().unwrap();
        let id = AppIdentity {
            identifier: "org.example.notes".into(),
            version: "2.1.0".into(),
        };
        let plan = InstallerOutput::for_host(&tmp.path().join("notes"), "notes", &id).unwrap();
        let mut staged = plan.stage().unwrap();
        staged.write_all(b"replacement").unwrap();
        fs::write(&plan.path, b"previous").unwrap();
        let mut reader = fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&plan.path)
            .unwrap();
        let mut blocked = plan.stage().unwrap();
        blocked.write_all(b"blocked").unwrap();
        assert!(matches!(
            plan.publish(blocked, false),
            Err(CliError::Io { path, source })
                if path == plan.path && matches!(source.raw_os_error(), Some(5 | 32))
        ));
        let mut previous = String::new();
        reader.read_to_string(&mut previous).unwrap();
        assert_eq!(previous, "previous");

        std::thread::scope(|scope| {
            scope.spawn(move || {
                std::thread::sleep(Duration::from_millis(40));
                drop(reader);
            });
            plan.publish(staged, false).unwrap();
        });
        assert_eq!(fs::read(&plan.path).unwrap(), b"replacement");
    }
}
