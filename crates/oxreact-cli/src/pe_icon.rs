// SPDX-License-Identifier: MIT
//! Windows PE32/PE32+ application icon embedding (`RT_ICON` / `RT_GROUP_ICON`).
//!
//! Uses pure-Rust `editpe` to parse the runtime executable, preserve any
//! existing resources (such as manifests or version info), replace or insert
//! the main icon group from `.ico` bytes, and emit a valid PE before
//! `append_pack_to_binary` attaches the `.oxpak` archive and EOF trailer.

use editpe::Image;

use crate::error::CliError;

/// Returns true when `bytes` has both a DOS `MZ` header and a `PE\0\0` NT
/// header at `e_lfanew`.
pub fn is_pe(bytes: &[u8]) -> bool {
    if bytes.len() < 64 || !bytes.starts_with(b"MZ") {
        return false;
    }
    let lfanew = u32::from_le_bytes([bytes[60], bytes[61], bytes[62], bytes[63]]) as usize;
    bytes
        .get(lfanew..lfanew + 4)
        .is_some_and(|sig| sig == b"PE\0\0")
}

/// Embeds `ico_bytes` as the main icon (`RT_GROUP_ICON` + `RT_ICON` entries)
/// in a Windows PE executable buffer.
pub fn embed_pe_icon(runtime: &[u8], ico_bytes: &[u8]) -> Result<Vec<u8>, CliError> {
    let mut image = Image::parse(runtime).map_err(|error| {
        CliError::Usage(format!(
            "failed to parse Windows PE runtime for icon embedding: {error}"
        ))
    })?;
    let mut resources = image.resource_directory().cloned().unwrap_or_default();
    resources.set_main_icon(ico_bytes).map_err(|error| {
        CliError::Usage(format!(
            "failed to encode Windows PE icon resource: {error}"
        ))
    })?;
    image.set_resource_directory(resources).map_err(|error| {
        CliError::Usage(format!(
            "failed to update Windows PE resource section: {error}"
        ))
    })?;
    Ok(image.data().to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::icon::{IconSource, build_ico};
    use image::{ImageFormat, Rgba, RgbaImage};
    use std::io::Cursor;

    /// Builds a minimal valid PE32+ (x86_64) image with one `.text` section and
    /// no `.rsrc` section, matching what `editpe` parses on real Windows binaries.
    pub(crate) fn minimal_pe32_plus() -> Vec<u8> {
        let mut pe = vec![0u8; 0x400];
        // DOS header
        pe[0..2].copy_from_slice(b"MZ");
        pe[60..64].copy_from_slice(&0x80u32.to_le_bytes()); // e_lfanew = 0x80

        // PE signature at 0x80
        let off = 0x80usize;
        pe[off..off + 4].copy_from_slice(b"PE\0\0");

        // COFF file header (20 bytes at 0x84)
        let coff = off + 4;
        pe[coff..coff + 2].copy_from_slice(&0x8664u16.to_le_bytes()); // IMAGE_FILE_MACHINE_AMD64
        pe[coff + 2..coff + 4].copy_from_slice(&1u16.to_le_bytes()); // NumberOfSections = 1
        pe[coff + 16..coff + 18].copy_from_slice(&240u16.to_le_bytes()); // SizeOfOptionalHeader (PE32+)
        pe[coff + 18..coff + 20].copy_from_slice(&0x0022u16.to_le_bytes()); // EXECUTABLE_IMAGE | LARGE_ADDRESS_AWARE

        // Optional header PE32+ (240 bytes at 0x98)
        let opt = coff + 20;
        pe[opt..opt + 2].copy_from_slice(&0x020bu16.to_le_bytes()); // PE32+ magic
        pe[opt + 4..opt + 8].copy_from_slice(&0x200u32.to_le_bytes()); // SizeOfCode
        pe[opt + 16..opt + 20].copy_from_slice(&0x1000u32.to_le_bytes()); // AddressOfEntryPoint
        pe[opt + 20..opt + 24].copy_from_slice(&0x1000u32.to_le_bytes()); // BaseOfCode
        pe[opt + 24..opt + 32].copy_from_slice(&0x1_4000_0000u64.to_le_bytes()); // ImageBase
        pe[opt + 32..opt + 36].copy_from_slice(&0x1000u32.to_le_bytes()); // SectionAlignment
        pe[opt + 36..opt + 40].copy_from_slice(&0x200u32.to_le_bytes()); // FileAlignment
        pe[opt + 40..opt + 42].copy_from_slice(&6u16.to_le_bytes()); // MajorOperatingSystemVersion
        pe[opt + 48..opt + 50].copy_from_slice(&6u16.to_le_bytes()); // MajorSubsystemVersion
        pe[opt + 56..opt + 60].copy_from_slice(&0x2000u32.to_le_bytes()); // SizeOfImage
        pe[opt + 60..opt + 64].copy_from_slice(&0x200u32.to_le_bytes()); // SizeOfHeaders
        pe[opt + 68..opt + 70].copy_from_slice(&2u16.to_le_bytes()); // Subsystem = WINDOWS_GUI
        pe[opt + 108..opt + 112].copy_from_slice(&16u32.to_le_bytes()); // NumberOfRvaAndSizes

        // Section header #0 (40 bytes at opt + 240 = 0x188): ".text"
        let sec = opt + 240;
        pe[sec..sec + 5].copy_from_slice(b".text");
        pe[sec + 8..sec + 12].copy_from_slice(&0x100u32.to_le_bytes()); // VirtualSize
        pe[sec + 12..sec + 16].copy_from_slice(&0x1000u32.to_le_bytes()); // VirtualAddress
        pe[sec + 16..sec + 20].copy_from_slice(&0x200u32.to_le_bytes()); // SizeOfRawData
        pe[sec + 20..sec + 24].copy_from_slice(&0x200u32.to_le_bytes()); // PointerToRawData
        pe[sec + 36..sec + 40].copy_from_slice(&0x6000_0020u32.to_le_bytes()); // CODE | EXECUTE | READ

        pe[0x200] = 0xc3; // ret
        pe
    }

    #[test]
    fn embeds_multi_size_ico_into_pe32_plus_and_preserves_existing_resources() {
        let pe = minimal_pe32_plus();
        assert!(is_pe(&pe));
        assert!(!is_pe(b"MZ\x90\x00short"));
        assert!(!is_pe(b"\x7fELF\x02\x01\x01\x00"));

        let mut png = Vec::new();
        let img = RgbaImage::from_pixel(64, 64, Rgba([0x10, 0x60, 0xd0, 0xff]));
        image::DynamicImage::ImageRgba8(img)
            .write_to(&mut Cursor::new(&mut png), ImageFormat::Png)
            .unwrap();
        let ico = build_ico(&IconSource::Png(png)).unwrap().unwrap();

        let with_icon = embed_pe_icon(&pe, &ico).unwrap();
        let parsed = Image::parse(&with_icon).unwrap();
        let dir = parsed.resource_directory().expect("resource directory");
        let main_icon = dir.get_main_icon().unwrap().expect("main icon entry");
        assert!(!main_icon.is_empty());

        // Re-embedding on a PE that already has a manifest + .rsrc preserves the manifest.
        let mut with_manifest_img = Image::parse(&with_icon).unwrap();
        let mut res = with_manifest_img.resource_directory().cloned().unwrap();
        let manifest_xml = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><assembly/>"#;
        res.set_manifest(manifest_xml).unwrap();
        with_manifest_img.set_resource_directory(res).unwrap();

        let reembedded = embed_pe_icon(with_manifest_img.data(), &ico).unwrap();
        let reparsed = Image::parse(&reembedded).unwrap();
        let reparsed_dir = reparsed.resource_directory().unwrap();
        assert!(reparsed_dir.get_main_icon().unwrap().is_some());
        assert_eq!(
            reparsed_dir.get_manifest().unwrap().as_deref(),
            Some(manifest_xml)
        );
    }
}
