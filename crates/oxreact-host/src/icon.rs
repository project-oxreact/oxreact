// SPDX-License-Identifier: MIT
//! Runtime window and taskbar icon loading from `/__oxreact/icon.png` in `.oxpak`.

use image::ImageFormat;
use oxreact_assets::Pack;
use oxreact_types::pack::ICON_PATH;
use winit::window::{Icon, WindowAttributes};

/// Decodes `/__oxreact/icon.png` from `pack` into a winit [`Icon`].
///
/// Missing icons return `None`. Corrupt icon data logs a warning and returns
/// `None` so an invalid icon never prevents the window from opening.
pub(crate) fn load_pack_icon(pack: &Pack) -> Option<Icon> {
    let entry = pack.entry(ICON_PATH)?;
    match decode_png_icon(&entry.bytes) {
        Ok(icon) => Some(icon),
        Err(error) => {
            eprintln!("oxreact-runtime: ignoring invalid {ICON_PATH}: {error}");
            None
        }
    }
}

/// Decodes PNG bytes into a winit [`Icon`].
pub(crate) fn decode_png_icon(bytes: &[u8]) -> Result<Icon, String> {
    let img = image::load_from_memory_with_format(bytes, ImageFormat::Png)
        .map_err(|error| error.to_string())?;
    let rgba = img.to_rgba8();
    let (width, height) = rgba.dimensions();
    Icon::from_rgba(rgba.into_raw(), width, height).map_err(|error| error.to_string())
}

/// Attaches the runtime window icon (and Windows taskbar icon) when present.
pub(crate) fn apply_window_icon(
    mut attrs: WindowAttributes,
    icon: Option<&Icon>,
) -> WindowAttributes {
    let Some(icon) = icon else {
        return attrs;
    };
    attrs = attrs.with_window_icon(Some(icon.clone()));
    #[cfg(windows)]
    {
        use winit::platform::windows::WindowAttributesExtWindows;
        attrs = attrs.with_taskbar_icon(Some(icon.clone()));
    }
    attrs
}

#[cfg(test)]
pub(crate) mod tests {
    use std::io::Cursor;

    use image::{DynamicImage, Rgba, RgbaImage};
    use winit::window::Window;

    use super::*;

    fn encode_test_png(width: u32, height: u32) -> Vec<u8> {
        let mut out = Vec::new();
        let img = RgbaImage::from_pixel(width, height, Rgba([0x10, 0x70, 0xe0, 0xff]));
        DynamicImage::ImageRgba8(img)
            .write_to(&mut Cursor::new(&mut out), ImageFormat::Png)
            .unwrap();
        out
    }

    #[test]
    fn decodes_valid_png_and_rejects_corrupt_bytes() {
        let png = encode_test_png(32, 32);
        let icon = decode_png_icon(&png).expect("valid PNG decodes to winit Icon");
        let _attrs = apply_window_icon(Window::default_attributes(), Some(&icon));
        let _none = apply_window_icon(Window::default_attributes(), None);

        assert!(decode_png_icon(b"not a png").is_err());
    }

    pub(crate) fn icon_pack() -> Pack {
        use oxreact_types::pack::{
            PACK_DATA_ALIGN, PACK_HEADER_SIZE, PackEntry, PackHeader, fnv1a_64,
        };

        // Build a minimal valid .oxpak containing only ICON_PATH.
        let png = encode_test_png(16, 16);
        let path_bytes = ICON_PATH.as_bytes();
        let strings_offset = (PACK_HEADER_SIZE + oxreact_types::pack::PACK_ENTRY_SIZE) as u32;
        let strings_len = path_bytes.len() as u32;
        let data_offset = ((strings_offset as usize + path_bytes.len()).div_ceil(PACK_DATA_ALIGN)
            * PACK_DATA_ALIGN) as u32;

        let header = PackHeader {
            entry_count: 1,
            index_offset: PACK_HEADER_SIZE as u32,
            strings_offset,
            strings_len,
            data_offset,
        };
        let entry = PackEntry {
            path_hash: fnv1a_64(path_bytes),
            path_off: 0,
            path_len: path_bytes.len() as u16,
            mime_id: 8,
            data_off: 0,
            data_len: png.len() as u32,
            mime_off: 0,
            mime_len: 0,
            entry_flags: 0,
        };
        let mut oxpak = Vec::new();
        oxpak.extend_from_slice(&header.encode());
        oxpak.extend_from_slice(&entry.encode());
        oxpak.extend_from_slice(path_bytes);
        oxpak.resize(data_offset as usize, 0);
        oxpak.extend_from_slice(&png);

        open_bytes("with-icon", &oxpak)
    }

    fn open_bytes(name: &str, bytes: &[u8]) -> Pack {
        let path = std::env::temp_dir().join(format!(
            "oxreact-host-icon-test-{}-{name}.oxpak",
            std::process::id()
        ));
        std::fs::write(&path, bytes).unwrap();
        let file = std::fs::File::open(&path).unwrap();
        let pack = Pack::open(&file).unwrap();
        let _ = std::fs::remove_file(&path);
        pack
    }

    #[test]
    fn loads_icon_entry_from_oxpak_and_handles_missing_entry() {
        use oxreact_types::pack::{PACK_DATA_ALIGN, PACK_HEADER_SIZE, PackHeader};
        let pack = icon_pack();
        assert!(load_pack_icon(&pack).is_some());

        // A pack without ICON_PATH returns None.
        let empty_header = PackHeader {
            entry_count: 0,
            index_offset: PACK_HEADER_SIZE as u32,
            strings_offset: PACK_HEADER_SIZE as u32,
            strings_len: 0,
            data_offset: PACK_DATA_ALIGN as u32,
        };
        let mut empty = Vec::new();
        empty.extend_from_slice(&empty_header.encode());
        empty.resize(PACK_DATA_ALIGN, 0);
        let empty_pack = open_bytes("empty", &empty);
        assert!(load_pack_icon(&empty_pack).is_none());
    }
}
