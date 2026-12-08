// SPDX-License-Identifier: MIT
//! Select the developer policy in the executable's read-only data before
//! attaching any application data and before platform code signing.

use crate::error::CliError;
use object::read::macho::{FatArch, MachOFatFile32, MachOFatFile64};
use object::{FileKind, Object, ObjectSection, SectionKind};
use oxreact_types::pack::runtime_hooks::{RUNTIME_HOOK_TEMPLATE, RuntimeHooks};

fn incompatible(reason: impl std::fmt::Display) -> CliError {
    CliError::Usage(format!(
        "incompatible runtime ({reason}); use an unmodified oxreact-runtime matching this CLI"
    ))
}

/// Locate every marker before editing any slice of a universal runtime.
pub(crate) fn seal(binary: &mut [u8], enabled: bool) -> Result<(), CliError> {
    let markers = template_markers(&*binary)?;
    let record = if enabled {
        RuntimeHooks::Enabled
    } else {
        RuntimeHooks::Disabled
    }
    .record();
    for marker in markers {
        let offset = marker.offset;
        binary[offset..offset + record.len()].copy_from_slice(&record);
    }
    Ok(())
}

/// Every slice must advertise the v2 reader. Raw or older templates get v1.
pub(crate) fn supports_lazy_pack<'a>(binary: impl object::read::ReadRef<'a>) -> bool {
    template_markers(binary).is_ok_and(|markers| markers.iter().all(|marker| marker.lazy))
}

struct Marker {
    offset: usize,
    lazy: bool,
}

fn template_markers<'a>(binary: impl object::read::ReadRef<'a>) -> Result<Vec<Marker>, CliError> {
    Ok(match FileKind::parse(binary).map_err(incompatible)? {
        FileKind::MachOFat32 => fat_offsets(
            binary,
            MachOFatFile32::parse(binary)
                .map_err(incompatible)?
                .arches(),
        )?,
        FileKind::MachOFat64 => fat_offsets(
            binary,
            MachOFatFile64::parse(binary)
                .map_err(incompatible)?
                .arches(),
        )?,
        _ => vec![marker_offset(binary)?],
    })
}

fn fat_offsets<'a>(
    binary: impl object::read::ReadRef<'a>,
    arches: &[impl FatArch],
) -> Result<Vec<Marker>, CliError> {
    if arches.is_empty() {
        return Err(incompatible("empty universal binary"));
    }
    let mut offsets = Vec::new();
    for arch in arches {
        let slice = arch.data(binary).map_err(incompatible)?;
        if FileKind::parse(slice).map_err(incompatible)? != FileKind::MachO64 {
            return Err(incompatible("invalid universal slice"));
        }
        let (base, _) = arch.file_range();
        let mut marker = marker_offset(slice)?;
        marker.offset += base as usize;
        offsets.push(marker);
    }
    Ok(offsets)
}

fn marker_offset<'a>(bytes: impl object::read::ReadRef<'a>) -> Result<Marker, CliError> {
    let image = object::File::parse(bytes).map_err(incompatible)?;
    if !matches!(
        image.kind(),
        object::ObjectKind::Executable | object::ObjectKind::Dynamic
    ) {
        return Err(incompatible("expected an executable image"));
    }
    let mut offset = None;
    for section in image.sections() {
        if !matches!(
            section.kind(),
            SectionKind::ReadOnlyData | SectionKind::ReadOnlyString
        ) {
            continue;
        }
        let Some((start, _)) = section.file_range() else {
            continue;
        };
        let data = section.data().map_err(incompatible)?;
        for pos in memchr::memmem::find_iter(data, &RUNTIME_HOOK_TEMPLATE[..31]) {
            if data.get(pos..pos + 32) != Some(&RUNTIME_HOOK_TEMPLATE) {
                // The reader can also contain the 31-byte comparison constant.
                if matches!(data.get(pos + 31), Some(b'0' | b'1')) {
                    return Err(incompatible("already personalized"));
                }
                continue;
            }
            let marker = Marker {
                offset: start as usize + pos,
                lazy: data.get(pos + 32..pos + 40) == Some(oxreact_types::pack::v2::CAPABILITY),
            };
            if offset.replace(marker).is_some() {
                return Err(incompatible("duplicate developer hook marker"));
            }
        }
    }
    offset.ok_or_else(|| incompatible("missing developer hook marker"))
}

#[cfg(test)]
mod tests {
    use super::*;

    // One 64-bit Mach-O __TEXT segment with a file-backed __const section.
    fn macho(cpu: u32, record: &[u8]) -> Vec<u8> {
        let mut image = vec![0; 184];
        image[..4].copy_from_slice(&0xfeedfacfu32.to_le_bytes());
        image[4..8].copy_from_slice(&cpu.to_le_bytes());
        image[12] = 2; // MH_EXECUTE
        image[16] = 1;
        image[20] = 152;
        image[32] = 0x19; // LC_SEGMENT_64
        image[36] = 152;
        image[40..46].copy_from_slice(b"__TEXT");
        image[88] = 5;
        image[92] = 5;
        image[96] = 1;
        let section = 104;
        image[section..section + 7].copy_from_slice(b"__const");
        image[section + 16..section + 22].copy_from_slice(b"__TEXT");
        image[section + 40..section + 48].copy_from_slice(&(record.len() as u64).to_le_bytes());
        image[section + 48] = 184;
        image.extend_from_slice(record);
        image
    }

    fn universal_runtime() -> Vec<u8> {
        universal_with([&RUNTIME_HOOK_TEMPLATE, &RUNTIME_HOOK_TEMPLATE])
    }

    fn universal_with(records: [&[u8]; 2]) -> Vec<u8> {
        let mut binary = vec![0; 48];
        binary[..8].copy_from_slice(&[0xca, 0xfe, 0xba, 0xbe, 0, 0, 0, 2]);
        for (i, cpu) in [
            object::macho::CPU_TYPE_ARM64,
            object::macho::CPU_TYPE_X86_64,
        ]
        .into_iter()
        .enumerate()
        {
            let arch = 8 + i * 20;
            let slice = macho(cpu, records[i]);
            let offset = binary.len() as u32;
            binary[arch..arch + 4].copy_from_slice(&cpu.to_be_bytes());
            binary[arch + 8..arch + 12].copy_from_slice(&offset.to_be_bytes());
            binary[arch + 12..arch + 16].copy_from_slice(&(slice.len() as u32).to_be_bytes());
            binary.extend(slice);
        }
        binary
    }

    #[test]
    fn lazy_pack_requires_a_capable_template_in_every_slice() {
        let mut new = RUNTIME_HOOK_TEMPLATE.to_vec();
        new.extend_from_slice(oxreact_types::pack::v2::CAPABILITY);
        assert!(supports_lazy_pack(universal_with([&new, &new]).as_slice()));
        assert!(!supports_lazy_pack(
            universal_with([&new, &RUNTIME_HOOK_TEMPLATE]).as_slice()
        ));
        assert!(!supports_lazy_pack(new.as_slice()));
        let mut old = macho(object::macho::CPU_TYPE_ARM64, &RUNTIME_HOOK_TEMPLATE);
        old.extend_from_slice(oxreact_types::pack::v2::CAPABILITY);
        assert!(!supports_lazy_pack(old.as_slice()));
    }

    #[test]
    fn universal_installer_publishes_a_record_per_architecture() {
        let binary = universal_runtime();
        let dir = tempfile::tempdir().unwrap();
        let id = crate::distribution::AppIdentity {
            identifier: "org.example.app".into(),
            version: "2.1.0-rc.1+nightly".into(),
        };
        let plan = crate::installer::InstallerOutput::for_runtime(
            &binary,
            &dir.path().join("My App"),
            "my-app",
            &id,
        )
        .unwrap();
        assert_eq!(plan.architectures, ["aarch64", "x86_64"]);
        assert_eq!(plan.os, "darwin");
        assert!(
            plan.path
                .ends_with("installers/my-app-2.1.0-rc.1+nightly-universal.dmg")
        );
        assert_eq!(
            plan.bundle_path.as_deref(),
            Some(dir.path().join("My App.app").as_path())
        );
        // Model a signed DMG already produced by the macOS backend.
        std::fs::create_dir(plan.path.parent().unwrap()).unwrap();
        let mut dmg = tempfile::NamedTempFile::new_in(dir.path()).unwrap();
        std::io::Write::write_all(&mut dmg, b"finished DMG").unwrap();
        let records = plan.publish(dmg, true).unwrap();
        assert_eq!(records.len(), 2);
        assert_eq!([records[0].arch, records[1].arch], ["aarch64", "x86_64"]);
        for record in records {
            assert_eq!(record.path, plan.path);
            assert_eq!(record.bundle_path, plan.bundle_path);
            assert_eq!(record.bytes, 12);
            assert!(record.signed);
        }
    }

    #[test]
    fn universal_binaries_require_a_template_in_each_slice_before_sealing_either() {
        let mut binary = universal_runtime();
        let mut incompatible = binary.clone();
        *incompatible.last_mut().unwrap() = b'?';
        let original = incompatible.clone();
        assert!(seal(&mut incompatible, false).is_err());
        assert_eq!(incompatible, original);
        seal(&mut binary, false).unwrap();
        assert_eq!(
            memchr::memmem::find_iter(&binary, &RuntimeHooks::Disabled.record()).count(),
            2
        );
    }

    #[test]
    fn ignores_marker_in_overlay_and_rejects_ambiguous_templates() {
        let mut missing = macho(object::macho::CPU_TYPE_ARM64, b"older runtime");
        missing.extend(RUNTIME_HOOK_TEMPLATE);
        assert!(seal(&mut missing, false).is_err());
        let mut duplicate = macho(
            object::macho::CPU_TYPE_ARM64,
            &RUNTIME_HOOK_TEMPLATE.repeat(2),
        );
        assert!(seal(&mut duplicate, true).is_err());
    }
}
