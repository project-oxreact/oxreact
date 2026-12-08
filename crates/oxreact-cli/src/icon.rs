// SPDX-License-Identifier: MIT
//! App and window icon loading, validation, and platform format conversion.
//!
//! PNG is the primary cross-platform input (`oxreact.config`'s `icon` and
//! `window.icon`). Pre-authored `.icns` (macOS) and `.ico` (Windows) files pass
//! through unchanged for their respective platforms. SVG is intentionally
//! rejected so packaging never depends on an SVG rasterizer.

use std::collections::BTreeMap;
use std::fs;
use std::io::Cursor;
use std::path::Path;

use image::imageops::FilterType;
use image::{DynamicImage, GenericImageView, ImageFormat, RgbaImage};

use crate::error::CliError;

const PNG_MAGIC: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
const ICNS_MAGIC: [u8; 4] = *b"icns";
const ICO_PREFIX: [u8; 4] = [0x00, 0x00, 0x01, 0x00];

/// Upper bound in pixels on each side for `/__oxreact/icon.png` stored inside `.oxpak`.
const WINDOW_ICON_MAX_DIM: u32 = 256;
/// Target square dimension for the PNG written beside Linux ELF binaries.
const LINUX_ICON_DIM: u32 = 512;

/// Validated raw app icon source from `oxreact.config`'s top-level `icon`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IconSource {
    Png(Vec<u8>),
    Icns(Vec<u8>),
    Ico(Vec<u8>),
}

/// Validated icon payloads ready for packing and platform embedding.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ResolvedIcons {
    /// Normalized PNG packed at `/__oxreact/icon.png` for the runtime window icon.
    pub window_png: Option<Vec<u8>>,
    /// Source for platform app-icon embedding (`.icns`, `.ico`, Linux PNG).
    pub app_source: Option<IconSource>,
}

impl ResolvedIcons {
    pub fn is_empty(&self) -> bool {
        self.window_png.is_none() && self.app_source.is_none()
    }
}

/// Loads and validates `icon` (optional app icon: PNG, `.icns`, or `.ico`) and
/// `window.icon` (optional PNG override for the runtime window icon).
pub fn load_icons(
    app_icon: Option<&Path>,
    window_icon: Option<&Path>,
) -> Result<ResolvedIcons, CliError> {
    let app_source = match app_icon {
        Some(path) => Some(load_app_icon(path)?),
        None => None,
    };

    let window_png = if let Some(path) = window_icon {
        let bytes = read_file(path)?;
        let ext = extension_lower(path);
        if ext.as_deref() != Some("png") {
            return Err(CliError::Usage(format!(
                "unsupported window.icon format at {}: window.icon must be a PNG file",
                path.display()
            )));
        }
        let img = decode_png(&bytes, path)?;
        Some(normalize_window_png(&img)?)
    } else {
        match &app_source {
            Some(IconSource::Png(bytes)) => {
                let img = decode_png(bytes, app_icon.expect("app icon path"))?;
                Some(normalize_window_png(&img)?)
            }
            Some(IconSource::Icns(bytes)) => extract_png_from_icns(bytes)
                .and_then(|png| image::load_from_memory_with_format(&png, ImageFormat::Png).ok())
                .map(|img| normalize_window_png(&img))
                .transpose()?,
            Some(IconSource::Ico(bytes)) => extract_png_from_ico(bytes)
                .and_then(|png| image::load_from_memory_with_format(&png, ImageFormat::Png).ok())
                .map(|img| normalize_window_png(&img))
                .transpose()?,
            None => None,
        }
    };

    Ok(ResolvedIcons {
        window_png,
        app_source,
    })
}

fn load_app_icon(path: &Path) -> Result<IconSource, CliError> {
    let ext = extension_lower(path);
    match ext.as_deref() {
        Some("png") => {
            let bytes = read_file(path)?;
            let _ = decode_png(&bytes, path)?;
            Ok(IconSource::Png(bytes))
        }
        Some("icns") => {
            let bytes = read_file(path)?;
            validate_icns(&bytes, path)?;
            Ok(IconSource::Icns(bytes))
        }
        Some("ico") => {
            let bytes = read_file(path)?;
            validate_ico(&bytes, path)?;
            Ok(IconSource::Ico(bytes))
        }
        Some("svg") => Err(CliError::Usage(format!(
            "unsupported icon format .svg at {}: provide a PNG (recommended, at least 512x512), .icns, or .ico",
            path.display()
        ))),
        other => Err(CliError::Usage(format!(
            "unsupported icon format {} at {}: expected .png, .icns, or .ico",
            other.map_or_else(|| "(no extension)".to_owned(), |e| format!(".{e}")),
            path.display()
        ))),
    }
}

fn read_file(path: &Path) -> Result<Vec<u8>, CliError> {
    fs::read(path).map_err(|source| CliError::Io {
        path: path.to_path_buf(),
        source,
    })
}

fn extension_lower(path: &Path) -> Option<String> {
    path.extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| ext.to_ascii_lowercase())
}

fn decode_png(bytes: &[u8], path: &Path) -> Result<DynamicImage, CliError> {
    if !bytes.starts_with(&PNG_MAGIC) {
        return Err(CliError::Usage(format!(
            "invalid PNG icon at {}: missing PNG signature",
            path.display()
        )));
    }
    let img = image::load_from_memory_with_format(bytes, ImageFormat::Png).map_err(|error| {
        CliError::Usage(format!(
            "failed to decode PNG icon at {}: {error}",
            path.display()
        ))
    })?;
    let (w, h) = img.dimensions();
    if w == 0 || h == 0 {
        return Err(CliError::Usage(format!(
            "PNG icon at {} has zero dimensions",
            path.display()
        )));
    }
    Ok(img)
}

fn validate_icns(bytes: &[u8], path: &Path) -> Result<(), CliError> {
    if bytes.len() < 8 || !bytes.starts_with(&ICNS_MAGIC) {
        return Err(CliError::Usage(format!(
            "invalid .icns icon at {}: missing 'icns' header",
            path.display()
        )));
    }
    let declared_len = u32::from_be_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]) as usize;
    if declared_len < 8 || declared_len > bytes.len() {
        return Err(CliError::Usage(format!(
            "invalid .icns icon at {}: declared length {declared_len} exceeds file size {}",
            path.display(),
            bytes.len()
        )));
    }
    Ok(())
}

fn validate_ico(bytes: &[u8], path: &Path) -> Result<(), CliError> {
    if bytes.len() < 22 || !bytes.starts_with(&ICO_PREFIX) {
        return Err(CliError::Usage(format!(
            "invalid .ico icon at {}: missing ICO header",
            path.display()
        )));
    }
    let count = u16::from_le_bytes([bytes[4], bytes[5]]) as usize;
    if count == 0 || bytes.len() < 6 + count * 16 {
        return Err(CliError::Usage(format!(
            "invalid .ico icon at {}: truncated directory ({count} entries)",
            path.display()
        )));
    }
    for index in 0..count {
        let entry = &bytes[6 + index * 16..6 + (index + 1) * 16];
        let size = u32::from_le_bytes([entry[8], entry[9], entry[10], entry[11]]) as usize;
        let offset = u32::from_le_bytes([entry[12], entry[13], entry[14], entry[15]]) as usize;
        if size == 0 || offset.checked_add(size).is_none_or(|end| end > bytes.len()) {
            return Err(CliError::Usage(format!(
                "invalid .ico icon at {}: entry {index} out of bounds",
                path.display()
            )));
        }
    }
    Ok(())
}

fn normalize_window_png(img: &DynamicImage) -> Result<Vec<u8>, CliError> {
    let (w, h) = img.dimensions();
    let target = w.max(h).min(WINDOW_ICON_MAX_DIM);
    let fitted = square_fit(img, target);
    encode_png(&fitted)
}

/// Scales `img` into a `size x size` RGBA canvas, preserving aspect ratio and
/// centering on transparent padding when the input is non-square.
fn square_fit(img: &DynamicImage, size: u32) -> RgbaImage {
    let (w, h) = img.dimensions();
    if w == h {
        if w == size {
            return img.to_rgba8();
        }
        return img
            .resize_exact(size, size, FilterType::Lanczos3)
            .to_rgba8();
    }
    let resized = img.resize(size, size, FilterType::Lanczos3).to_rgba8();
    let (rw, rh) = resized.dimensions();
    let mut canvas = RgbaImage::new(size, size);
    let x_off = (size - rw) / 2;
    let y_off = (size - rh) / 2;
    image::imageops::overlay(&mut canvas, &resized, i64::from(x_off), i64::from(y_off));
    canvas
}

fn encode_png(rgba: &RgbaImage) -> Result<Vec<u8>, CliError> {
    let mut out = Vec::new();
    DynamicImage::ImageRgba8(rgba.clone())
        .write_to(&mut Cursor::new(&mut out), ImageFormat::Png)
        .map_err(|error| CliError::Usage(format!("failed to encode PNG icon: {error}")))?;
    Ok(out)
}

/// Builds a macOS `.icns` payload from `source` (passing `.icns` through verbatim
/// and synthesizing PNG-in-ICNS sizes from `.png`).
pub fn build_icns(source: &IconSource) -> Result<Option<Vec<u8>>, CliError> {
    match source {
        IconSource::Icns(bytes) => Ok(Some(bytes.clone())),
        IconSource::Ico(_) => Ok(None),
        IconSource::Png(bytes) => {
            let img = image::load_from_memory_with_format(bytes, ImageFormat::Png)
                .map_err(|error| CliError::Usage(format!("failed to decode PNG icon: {error}")))?;
            // Standard macOS PNG-in-ICNS icon types (1x and 2x Retina).
            const CHUNKS: [([u8; 4], u32); 11] = [
                (*b"icp4", 16),
                (*b"icp5", 32),
                (*b"icp6", 64),
                (*b"ic07", 128),
                (*b"ic08", 256),
                (*b"ic09", 512),
                (*b"ic10", 1024),
                (*b"ic11", 32),
                (*b"ic12", 64),
                (*b"ic13", 256),
                (*b"ic14", 512),
            ];
            let mut encoded_by_size: BTreeMap<u32, Vec<u8>> = BTreeMap::new();
            for &(_, size) in &CHUNKS {
                if let std::collections::btree_map::Entry::Vacant(slot) =
                    encoded_by_size.entry(size)
                {
                    let fitted = square_fit(&img, size);
                    slot.insert(encode_png(&fitted)?);
                }
            }

            let mut out = Vec::new();
            out.extend_from_slice(&ICNS_MAGIC);
            out.extend_from_slice(&0u32.to_be_bytes());
            for (tag, size) in CHUNKS {
                let payload = &encoded_by_size[&size];
                let chunk_len =
                    u32::try_from(8 + payload.len()).map_err(|_| CliError::SizeOverflow {
                        reason: "ICNS chunk exceeds u32::MAX",
                    })?;
                out.extend_from_slice(&tag);
                out.extend_from_slice(&chunk_len.to_be_bytes());
                out.extend_from_slice(payload);
            }
            let total_len = u32::try_from(out.len()).map_err(|_| CliError::SizeOverflow {
                reason: "ICNS file exceeds u32::MAX",
            })?;
            out[4..8].copy_from_slice(&total_len.to_be_bytes());
            Ok(Some(out))
        }
    }
}

/// Builds a Windows `.ico` payload from `source` (passing `.ico` through verbatim
/// and synthesizing 32-bit BGRA DIB entries for 16..48px plus PNG for 256px from `.png`).
pub fn build_ico(source: &IconSource) -> Result<Option<Vec<u8>>, CliError> {
    match source {
        IconSource::Ico(bytes) => Ok(Some(bytes.clone())),
        IconSource::Icns(_) => Ok(None),
        IconSource::Png(bytes) => {
            let img = image::load_from_memory_with_format(bytes, ImageFormat::Png)
                .map_err(|error| CliError::Usage(format!("failed to decode PNG icon: {error}")))?;
            const SIZES: [u32; 5] = [16, 24, 32, 48, 256];
            let mut entries: Vec<(u32, Vec<u8>)> = Vec::with_capacity(SIZES.len());
            for size in SIZES {
                let fitted = square_fit(&img, size);
                let payload = if size >= 256 {
                    encode_png(&fitted)?
                } else {
                    encode_ico_dib(&fitted)
                };
                entries.push((size, payload));
            }
            Ok(Some(assemble_ico(&entries)?))
        }
    }
}

/// Returns a PNG suitable for writing beside a Linux ELF binary for its `.desktop` entry.
pub fn build_linux_png(icons: &ResolvedIcons) -> Result<Option<Vec<u8>>, CliError> {
    if let Some(IconSource::Png(bytes)) = &icons.app_source {
        let img = image::load_from_memory_with_format(bytes, ImageFormat::Png)
            .map_err(|error| CliError::Usage(format!("failed to decode PNG icon: {error}")))?;
        let (w, h) = img.dimensions();
        let target = w.max(h).min(LINUX_ICON_DIM);
        return Ok(Some(encode_png(&square_fit(&img, target))?));
    }
    Ok(icons.window_png.clone())
}

/// A square hicolor icon. The built-in icon is a small three-dot quark mark.
#[cfg(target_os = "linux")]
pub(crate) fn appimage_png(icons: Option<&ResolvedIcons>) -> Result<Vec<u8>, CliError> {
    if let Some(png) = icons.map(build_linux_png).transpose()?.flatten() {
        let img = image::load_from_memory_with_format(&png, ImageFormat::Png)
            .map_err(|e| CliError::Usage(format!("invalid AppImage icon: {e}")))?;
        return encode_png(&square_fit(&img, 256));
    }
    default_icon_png()
}

pub(crate) fn default_icon_png() -> Result<Vec<u8>, CliError> {
    let mark = RgbaImage::from_fn(256, 256, |x, y| {
        let dot = [(128, 70), (80, 160), (176, 160)]
            .into_iter()
            .any(|(cx, cy)| (x as i32 - cx).pow(2) + (y as i32 - cy).pow(2) <= 30 * 30);
        image::Rgba(if dot {
            [244, 236, 255, 255]
        } else {
            [60, 42, 101, 255]
        })
    });
    encode_png(&mark)
}

/// Returns true when `runtime` starts with the ELF magic (`\x7fELF`).
pub fn is_elf(runtime: &[u8]) -> bool {
    runtime.starts_with(b"\x7fELF")
}

/// Paths of the `<binary>.png` and `<binary>.desktop` sidecar files written
/// beside a Linux ELF binary when an icon is configured.
pub fn linux_desktop_paths(out_binary: &Path) -> (std::path::PathBuf, std::path::PathBuf) {
    let mut png = out_binary.as_os_str().to_owned();
    png.push(".png");
    let mut desktop = out_binary.as_os_str().to_owned();
    desktop.push(".desktop");
    (
        std::path::PathBuf::from(png),
        std::path::PathBuf::from(desktop),
    )
}

/// Writes `<binary>.png` and `<binary>.desktop` beside `out_binary` so Wayland
/// and X11 launchers can associate the app icon via `StartupWMClass`.
pub fn write_linux_desktop_files(
    out_binary: &Path,
    app_name: &str,
    display_name: &str,
    png_bytes: &[u8],
) -> Result<(std::path::PathBuf, std::path::PathBuf), CliError> {
    let (png_path, desktop_path) = linux_desktop_paths(out_binary);
    fs::write(&png_path, png_bytes).map_err(|source| CliError::Io {
        path: png_path.clone(),
        source,
    })?;
    let abs_binary = fs::canonicalize(out_binary).unwrap_or_else(|_| out_binary.to_path_buf());
    let abs_icon = fs::canonicalize(&png_path).unwrap_or_else(|_| png_path.clone());
    let contents = format_desktop_entry(display_name, app_name, &abs_binary, &abs_icon);
    fs::write(&desktop_path, contents.as_bytes()).map_err(|source| CliError::Io {
        path: desktop_path.clone(),
        source,
    })?;
    Ok((png_path, desktop_path))
}

fn format_desktop_entry(
    display_name: &str,
    wm_class: &str,
    executable: &Path,
    icon: &Path,
) -> String {
    let name = sanitize_desktop_value(display_name);
    let wm_class = sanitize_desktop_value(wm_class);
    let exec = escape_desktop_exec(&executable.to_string_lossy());
    let icon = sanitize_desktop_value(&icon.to_string_lossy());
    format!(
        "[Desktop Entry]\n\
         Type=Application\n\
         Name={name}\n\
         Exec={exec}\n\
         Icon={icon}\n\
         StartupWMClass={wm_class}\n\
         Terminal=false\n"
    )
}

fn sanitize_desktop_value(value: &str) -> String {
    value.replace(['\r', '\n'], " ")
}

fn escape_desktop_exec(path: &str) -> String {
    let cleaned = sanitize_desktop_value(path).replace('%', "%%");
    let needs_quotes = cleaned.is_empty()
        || cleaned.chars().any(|c| {
            c.is_whitespace()
                || matches!(
                    c,
                    '"' | '\''
                        | '\\'
                        | '`'
                        | '$'
                        | '>'
                        | '<'
                        | '~'
                        | '|'
                        | '&'
                        | ';'
                        | '*'
                        | '?'
                        | '#'
                        | '('
                        | ')'
                )
        });
    if !needs_quotes {
        return cleaned;
    }
    let mut quoted = String::with_capacity(cleaned.len() + 2);
    quoted.push('"');
    for c in cleaned.chars() {
        if matches!(c, '"' | '`' | '$' | '\\') {
            quoted.push('\\');
        }
        quoted.push(c);
    }
    quoted.push('"');
    quoted
}

/// Encodes a square RGBA image as an uncompressed 32-bit BGRA `BITMAPINFOHEADER`
/// DIB (bottom-up XOR mask + bottom-up 1-bit AND mask) for `.ico` / `RT_ICON`.
fn encode_ico_dib(rgba: &RgbaImage) -> Vec<u8> {
    let w = rgba.width();
    let h = rgba.height();
    let xor_bytes = (w * h * 4) as usize;
    let and_row_stride = (w.div_ceil(32) * 4) as usize;
    let and_bytes = and_row_stride * h as usize;
    let image_size = (xor_bytes + and_bytes) as u32;

    let mut out = Vec::with_capacity(40 + xor_bytes + and_bytes);
    // BITMAPINFOHEADER (40 bytes)
    out.extend_from_slice(&40u32.to_le_bytes()); // biSize
    out.extend_from_slice(&(w as i32).to_le_bytes()); // biWidth
    out.extend_from_slice(&((h * 2) as i32).to_le_bytes()); // biHeight (XOR + AND)
    out.extend_from_slice(&1u16.to_le_bytes()); // biPlanes
    out.extend_from_slice(&32u16.to_le_bytes()); // biBitCount
    out.extend_from_slice(&0u32.to_le_bytes()); // biCompression (BI_RGB)
    out.extend_from_slice(&image_size.to_le_bytes()); // biSizeImage
    out.extend_from_slice(&0i32.to_le_bytes()); // biXPelsPerMeter
    out.extend_from_slice(&0i32.to_le_bytes()); // biYPelsPerMeter
    out.extend_from_slice(&0u32.to_le_bytes()); // biClrUsed
    out.extend_from_slice(&0u32.to_le_bytes()); // biClrImportant

    // Bottom-up BGRA XOR bitmap
    for y in (0..h).rev() {
        for x in 0..w {
            let [r, g, b, a] = rgba.get_pixel(x, y).0;
            out.extend_from_slice(&[b, g, r, a]);
        }
    }

    // Bottom-up 1-bit AND mask (1 = transparent, 0 = opaque)
    let mut row = vec![0u8; and_row_stride];
    for y in (0..h).rev() {
        row.fill(0);
        for x in 0..w {
            if rgba.get_pixel(x, y).0[3] == 0 {
                row[(x / 8) as usize] |= 1u8 << (7 - (x % 8));
            }
        }
        out.extend_from_slice(&row);
    }
    out
}

fn assemble_ico(entries: &[(u32, Vec<u8>)]) -> Result<Vec<u8>, CliError> {
    let count = u16::try_from(entries.len()).map_err(|_| CliError::SizeOverflow {
        reason: "ICO entry count exceeds u16::MAX",
    })?;
    let dir_bytes = 6usize + entries.len() * 16;
    let total_payload: usize = entries.iter().map(|(_, p)| p.len()).sum();
    let mut out = Vec::with_capacity(dir_bytes + total_payload);
    // ICONDIR
    out.extend_from_slice(&ICO_PREFIX);
    out.extend_from_slice(&count.to_le_bytes());
    // ICONDIRENTRY table
    let mut offset = dir_bytes;
    for (size, payload) in entries {
        let dim = if *size >= 256 { 0u8 } else { *size as u8 };
        let len_u32 = u32::try_from(payload.len()).map_err(|_| CliError::SizeOverflow {
            reason: "ICO image exceeds u32::MAX",
        })?;
        let off_u32 = u32::try_from(offset).map_err(|_| CliError::SizeOverflow {
            reason: "ICO offset exceeds u32::MAX",
        })?;
        out.push(dim); // bWidth (0 means 256)
        out.push(dim); // bHeight (0 means 256)
        out.push(0); // bColorCount
        out.push(0); // bReserved
        out.extend_from_slice(&1u16.to_le_bytes()); // wPlanes
        out.extend_from_slice(&32u16.to_le_bytes()); // wBitCount
        out.extend_from_slice(&len_u32.to_le_bytes()); // dwBytesInRes
        out.extend_from_slice(&off_u32.to_le_bytes()); // dwImageOffset
        offset += payload.len();
    }
    for (_, payload) in entries {
        out.extend_from_slice(payload);
    }
    Ok(out)
}

fn extract_png_from_icns(bytes: &[u8]) -> Option<Vec<u8>> {
    if bytes.len() < 8 || !bytes.starts_with(&ICNS_MAGIC) {
        return None;
    }
    let declared = u32::from_be_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]) as usize;
    let limit = declared.min(bytes.len());
    let mut pos = 8usize;
    let mut best: Option<&[u8]> = None;
    while pos + 8 <= limit {
        let chunk_len = u32::from_be_bytes([
            bytes[pos + 4],
            bytes[pos + 5],
            bytes[pos + 6],
            bytes[pos + 7],
        ]) as usize;
        if chunk_len < 8 || pos + chunk_len > limit {
            break;
        }
        let payload = &bytes[pos + 8..pos + chunk_len];
        if payload.starts_with(&PNG_MAGIC) && best.is_none_or(|prev| payload.len() > prev.len()) {
            best = Some(payload);
        }
        pos += chunk_len;
    }
    best.map(|slice| slice.to_vec())
}

fn extract_png_from_ico(bytes: &[u8]) -> Option<Vec<u8>> {
    if bytes.len() < 22 || !bytes.starts_with(&ICO_PREFIX) {
        return None;
    }
    let count = u16::from_le_bytes([bytes[4], bytes[5]]) as usize;
    if bytes.len() < 6 + count * 16 {
        return None;
    }
    let mut best: Option<&[u8]> = None;
    for index in 0..count {
        let entry = &bytes[6 + index * 16..6 + (index + 1) * 16];
        let size = u32::from_le_bytes([entry[8], entry[9], entry[10], entry[11]]) as usize;
        let offset = u32::from_le_bytes([entry[12], entry[13], entry[14], entry[15]]) as usize;
        if let Some(end) = offset.checked_add(size)
            && end <= bytes.len()
        {
            let payload = &bytes[offset..end];
            if payload.starts_with(&PNG_MAGIC) && best.is_none_or(|prev| payload.len() > prev.len())
            {
                best = Some(payload);
            }
        }
    }
    best.map(|slice| slice.to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgba;

    fn solid_png(width: u32, height: u32, color: [u8; 4]) -> Vec<u8> {
        let img = RgbaImage::from_pixel(width, height, Rgba(color));
        encode_png(&img).unwrap()
    }

    #[test]
    fn rejects_svg_and_malformed_icons() {
        let tmp = tempfile::tempdir().unwrap();
        let svg = tmp.path().join("logo.svg");
        fs::write(&svg, "<svg></svg>").unwrap();
        let err = load_icons(Some(&svg), None).unwrap_err().to_string();
        assert!(err.contains(".svg"), "expected .svg error, got: {err}");

        let fake_png = tmp.path().join("fake.png");
        fs::write(&fake_png, b"not a png").unwrap();
        assert!(load_icons(Some(&fake_png), None).is_err());

        let win_ico = tmp.path().join("win.ico");
        fs::write(&win_ico, b"\x00\x00\x01\x00").unwrap();
        let err = load_icons(None, Some(&win_ico)).unwrap_err().to_string();
        assert!(err.contains("window.icon"), "got: {err}");
    }

    #[test]
    fn loads_png_centers_non_square_and_builds_icns_and_ico() {
        let tmp = tempfile::tempdir().unwrap();
        let app_png = tmp.path().join("app.png");
        fs::write(&app_png, solid_png(600, 300, [0x20, 0x80, 0xe0, 0xff])).unwrap();

        let icons = load_icons(Some(&app_png), None).unwrap();
        let win_png = icons.window_png.as_ref().expect("window png");
        let win_img = image::load_from_memory_with_format(win_png, ImageFormat::Png).unwrap();
        assert_eq!(win_img.dimensions(), (256, 256));
        // Top row should be transparent padding from centering 2:1 into 1:1.
        assert_eq!(win_img.to_rgba8().get_pixel(128, 0).0[3], 0);
        assert_eq!(win_img.to_rgba8().get_pixel(128, 128).0[3], 255);

        let app_source = icons.app_source.as_ref().unwrap();
        let icns = build_icns(app_source).unwrap().expect("icns generated");
        assert!(icns.starts_with(b"icns"));
        assert_eq!(
            u32::from_be_bytes([icns[4], icns[5], icns[6], icns[7]]) as usize,
            icns.len()
        );
        // Verify ic08 (256px) and ic10 (1024px) chunks exist and contain PNGs.
        let mut tags = Vec::new();
        let mut pos = 8;
        while pos + 8 <= icns.len() {
            let tag = &icns[pos..pos + 4];
            let len =
                u32::from_be_bytes([icns[pos + 4], icns[pos + 5], icns[pos + 6], icns[pos + 7]])
                    as usize;
            assert!(icns[pos + 8..pos + len].starts_with(&PNG_MAGIC));
            tags.push(std::str::from_utf8(tag).unwrap().to_owned());
            pos += len;
        }
        assert_eq!(pos, icns.len());
        assert!(tags.contains(&"ic08".to_owned()));
        assert!(tags.contains(&"ic10".to_owned()));

        let ico = build_ico(app_source).unwrap().expect("ico generated");
        assert!(ico.starts_with(&ICO_PREFIX));
        assert_eq!(u16::from_le_bytes([ico[4], ico[5]]), 5);
        // First entry is 16x16 DIB; last entry is 256x256 PNG (width byte = 0).
        assert_eq!(ico[6], 16);
        assert_eq!(ico[6 + 4 * 16], 0);
        let png_off = u32::from_le_bytes([
            ico[6 + 4 * 16 + 12],
            ico[6 + 4 * 16 + 13],
            ico[6 + 4 * 16 + 14],
            ico[6 + 4 * 16 + 15],
        ]) as usize;
        assert!(ico[png_off..].starts_with(&PNG_MAGIC));
    }

    #[test]
    fn passes_through_icns_and_ico_and_respects_window_icon_override() {
        let tmp = tempfile::tempdir().unwrap();
        let base_png = solid_png(64, 64, [255, 0, 0, 255]);
        let icns_bytes = build_icns(&IconSource::Png(base_png.clone()))
            .unwrap()
            .unwrap();
        let ico_bytes = build_ico(&IconSource::Png(base_png)).unwrap().unwrap();

        let icns_path = tmp.path().join("app.icns");
        let ico_path = tmp.path().join("app.ico");
        let win_path = tmp.path().join("win.png");
        fs::write(&icns_path, &icns_bytes).unwrap();
        fs::write(&ico_path, &ico_bytes).unwrap();
        fs::write(&win_path, solid_png(32, 32, [0, 255, 0, 255])).unwrap();

        // ICNS pass-through extracts PNG fallback when window.icon is omitted.
        let from_icns = load_icons(Some(&icns_path), None).unwrap();
        assert_eq!(
            from_icns.app_source,
            Some(IconSource::Icns(icns_bytes.clone()))
        );
        assert!(from_icns.window_png.is_some());
        assert_eq!(
            build_icns(from_icns.app_source.as_ref().unwrap()).unwrap(),
            Some(icns_bytes)
        );

        // ICO pass-through with explicit window.icon uses window.icon for window_png.
        let from_ico = load_icons(Some(&ico_path), Some(&win_path)).unwrap();
        assert_eq!(
            from_ico.app_source,
            Some(IconSource::Ico(ico_bytes.clone()))
        );
        let win_img = image::load_from_memory_with_format(
            from_ico.window_png.as_ref().unwrap(),
            ImageFormat::Png,
        )
        .unwrap();
        assert_eq!(win_img.dimensions(), (32, 32));
        assert_eq!(win_img.to_rgba8().get_pixel(0, 0).0, [0, 255, 0, 255]);
        assert_eq!(
            build_ico(from_ico.app_source.as_ref().unwrap()).unwrap(),
            Some(ico_bytes)
        );
    }
}
