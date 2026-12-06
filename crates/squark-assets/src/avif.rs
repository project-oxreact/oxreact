// SPDX-License-Identifier: MIT
//! AVIF: the AV1 image file format.
//!
//! `avif-parse` demuxes the AV1 payloads and the premultiplied-alpha flag.
//! The container properties that decide orientation and colour (`ispe`,
//! `clap`, `irot`, `imir`, `colr`, `prem`) are read here as well. The AV1
//! payloads are decoded by rav1d through its C ABI; every call to that ABI is
//! confined to the private `ffi` module at the bottom of this file.

use std::io::Cursor;

use avif_parse::AvifData;

/// The largest decoded image we accept, in pixels. Four bytes per pixel keeps
/// the bitmap within the decoder's 512 MiB allocation budget.
pub(crate) const MAX_PIXELS: u64 = 512 * 1024 * 1024 / 4;

/// Chromium's AVIF decoder ignores the clean-aperture property: it reports
/// and shows the full `ispe` image. Keep parsing `clap` (so the container is
/// still understood) but do not crop, so dimensions and pixels match the
/// reference browser.
const APPLY_CLEAN_APERTURE: bool = false;

#[derive(Clone, Debug)]
pub(crate) struct Decoded {
    pub width: u32,
    pub height: u32,
    /// Straight RGBA8, top-down.
    pub pixels: Vec<u8>,
}

/// Whether these bytes are an AVIF file, by MIME or by `ftyp` brand.
pub(crate) fn is_avif(mime: &str, bytes: &[u8]) -> bool {
    let mime = mime.split(';').next().unwrap_or("").trim();
    if mime.eq_ignore_ascii_case("image/avif") || mime.eq_ignore_ascii_case("image/avis") {
        return true;
    }
    ftyp_has_avif_brand(bytes)
}

fn ftyp_has_avif_brand(bytes: &[u8]) -> bool {
    if bytes.get(4..8) != Some(b"ftyp".as_slice()) {
        return false;
    }
    let size = u32::from_be_bytes(bytes[0..4].try_into().unwrap()) as usize;
    let end = if size == 0 {
        bytes.len()
    } else if size >= 16 && size <= bytes.len() {
        size
    } else {
        return false;
    };
    bytes[8..end]
        .chunks_exact(4)
        .any(|brand| brand == b"avif".as_slice() || brand == b"avis".as_slice())
}

/// `avif-parse` asserts on some malformed box layouts instead of returning an
/// error. Validate the top level first, and keep a panic from escaping into a
/// render thread if a nested box still trips it.
fn parse_avif(bytes: &[u8]) -> Option<AvifData> {
    if !boxes_well_formed(bytes) {
        return None;
    }
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        AvifData::from_reader(&mut Cursor::new(bytes)).ok()
    }))
    .ok()
    .flatten()
}

fn boxes_well_formed(bytes: &[u8]) -> bool {
    let mut data = bytes;
    while !data.is_empty() {
        if data.len() < 8 {
            return false;
        }
        let size = u32::from_be_bytes(data[0..4].try_into().unwrap()) as usize;
        let (header, size) = match size {
            0 => (8, data.len()),
            1 => {
                if data.len() < 16 {
                    return false;
                }
                let size = u64::from_be_bytes(data[8..16].try_into().unwrap());
                let Ok(size) = usize::try_from(size) else {
                    return false;
                };
                (16, size)
            }
            size => (8, size),
        };
        if size < header || size > data.len() {
            return false;
        }
        data = &data[size..];
    }
    true
}

/// The displayed size, after `clap`, `irot` and `imir`, without decoding pixels.
pub(crate) fn dimensions(bytes: &[u8]) -> Option<[u32; 2]> {
    let properties = Properties::parse(bytes).unwrap_or_default();
    let (width, height) = match properties.ispe {
        Some(size) => size,
        None => {
            let data = parse_avif(bytes)?;
            let metadata = data.primary_item_metadata().ok()?;
            (
                metadata.max_frame_width.get(),
                metadata.max_frame_height.get(),
            )
        }
    };
    let (width, height) = properties.apply_size(width, height)?;
    fits(width, height).then_some([width, height])
}

/// Decode the primary image (the first frame of an animated file).
pub(crate) fn decode(bytes: &[u8]) -> Option<Decoded> {
    let properties = Properties::parse(bytes).unwrap_or_default();
    if properties.premultiplied {
        return None;
    }
    if let Some((width, height)) = properties.ispe
        && !fits(width, height)
    {
        return None;
    }
    let limit = u32::try_from(MAX_PIXELS).ok()?;

    if let Some(data) = parse_avif(bytes) {
        if data.premultiplied_alpha {
            return None;
        }
        let alpha = data.alpha_item.as_ref().map(|alpha| &alpha[..]);
        let frame = ffi::decode(&data.primary_item[..], alpha, properties.colour, limit)?;
        return finish(properties, frame);
    }

    // avif-parse refuses animated AVIF. The container still carries the first
    // frame as the primary item; read it from `iloc` so animated files show
    // their first frame, as the GIF and WebP still path does.
    let primary = first_frame(bytes)?;
    let frame = ffi::decode(&primary, None, properties.colour, limit)?;
    finish(properties, frame)
}

fn finish(properties: Properties, frame: ffi::Frame) -> Option<Decoded> {
    let (width, height, pixels) = properties.apply(frame.width, frame.height, frame.pixels)?;
    fits(width, height).then_some(Decoded {
        width,
        height,
        pixels,
    })
}

fn fits(width: u32, height: u32) -> bool {
    width > 0
        && height > 0
        && u64::from(width) * u64::from(height) <= MAX_PIXELS
        && width
            .checked_mul(height)
            .and_then(|n| n.checked_mul(4))
            .is_some()
}

// ---------------------------------------------------------------------------
// Container properties
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Default)]
struct ColourInfo {
    primaries: u16,
    transfer: u16,
    matrix: u16,
    full_range: bool,
}

#[derive(Clone, Copy, Debug)]
struct Crop {
    x: i64,
    y: i64,
    width: u32,
    height: u32,
}

#[derive(Clone, Copy, Debug)]
enum Transform {
    Crop(Crop),
    /// Anti-clockwise quarters.
    Rotate(u8),
    /// `true` mirrors left-to-right, `false` top-to-bottom.
    Mirror(bool),
}

#[derive(Clone, Debug, Default)]
struct Properties {
    ispe: Option<(u32, u32)>,
    transforms: Vec<Transform>,
    colour: Option<ColourInfo>,
    premultiplied: bool,
}

impl Properties {
    fn parse(bytes: &[u8]) -> Option<Self> {
        let meta = child_boxes(bytes).find(|(kind, _)| kind == b"meta")?.1;
        let meta = full_box(meta)?;

        let mut primary = None;
        let mut iprp = None;
        for (kind, payload) in child_boxes(meta) {
            match kind {
                b"pitm" => primary = parse_pitm(payload),
                b"iprp" => iprp = Some(payload),
                _ => {}
            }
        }
        let primary = primary?;
        let iprp = iprp?;

        let mut ipco = None;
        let mut ipma = None;
        for (kind, payload) in child_boxes(iprp) {
            match kind {
                b"ipco" => ipco = Some(payload),
                b"ipma" => ipma = Some(payload),
                _ => {}
            }
        }
        let ipco = ipco?;
        let ipma = ipma?;

        let mut properties: Vec<Option<Property>> = vec![None];
        for (kind, payload) in child_boxes(ipco) {
            properties.push(Some(Property::parse(kind, payload)));
        }
        let associations = primary_associations(ipma, primary)?;

        let mut result = Self::default();
        for index in associations {
            let Some(Some(property)) = properties.get(usize::from(index)) else {
                continue;
            };
            match *property {
                Property::Ispe(width, height) => result.ispe = Some((width, height)),
                Property::Crop(crop) => {
                    if APPLY_CLEAN_APERTURE {
                        result.transforms.push(Transform::Crop(crop));
                    }
                }
                Property::Rotate(angle) => result.transforms.push(Transform::Rotate(angle)),
                Property::Mirror(axis) => result.transforms.push(Transform::Mirror(axis)),
                Property::Colour(colour) => result.colour = Some(colour),
                Property::Premultiplied => result.premultiplied = true,
                Property::Other => {}
            }
        }
        Some(result)
    }

    /// Apply the transformative properties to a size, in association order.
    fn apply_size(&self, mut width: u32, mut height: u32) -> Option<(u32, u32)> {
        for transform in &self.transforms {
            match *transform {
                Transform::Crop(crop) => {
                    if crop.width == 0 || crop.height == 0 {
                        return None;
                    }
                    width = crop.width;
                    height = crop.height;
                }
                Transform::Rotate(angle) => {
                    if angle % 2 == 1 {
                        std::mem::swap(&mut width, &mut height);
                    }
                }
                Transform::Mirror(_) => {}
            }
            if !fits(width, height) {
                return None;
            }
        }
        Some((width, height))
    }

    fn apply(&self, width: u32, height: u32, mut pixels: Vec<u8>) -> Option<(u32, u32, Vec<u8>)> {
        if !fits(width, height)
            || pixels.len() != usize::try_from(width).ok()? * usize::try_from(height).ok()? * 4
        {
            return None;
        }
        let (mut width, mut height) = (width, height);
        for transform in &self.transforms {
            match *transform {
                Transform::Crop(crop) => {
                    let (_, new_pixels) = crop_rgba(&pixels, width, height, crop)?;
                    width = crop.width;
                    height = crop.height;
                    pixels = new_pixels;
                }
                Transform::Rotate(angle) => {
                    let (new_width, new_height, new_pixels) =
                        rotate_rgba(&pixels, width, height, angle)?;
                    width = new_width;
                    height = new_height;
                    pixels = new_pixels;
                }
                Transform::Mirror(axis) => {
                    pixels = mirror_rgba(&pixels, width, height, axis)?;
                }
            }
            if !fits(width, height) {
                return None;
            }
        }
        Some((width, height, pixels))
    }
}

enum Property {
    Ispe(u32, u32),
    Crop(Crop),
    Rotate(u8),
    Mirror(bool),
    Colour(ColourInfo),
    Premultiplied,
    Other,
}

impl Property {
    fn parse(kind: &[u8], payload: &[u8]) -> Self {
        match kind {
            b"ispe" => {
                let Some(payload) = full_box(payload) else {
                    return Self::Other;
                };
                let Some(width) = be_u32(payload, 0) else {
                    return Self::Other;
                };
                let Some(height) = be_u32(payload, 4) else {
                    return Self::Other;
                };
                Self::Ispe(width, height)
            }
            b"irot" => payload
                .first()
                .map_or(Self::Other, |byte| Self::Rotate(*byte & 3)),
            b"imir" => payload
                .first()
                .map_or(Self::Other, |byte| Self::Mirror(*byte & 1 == 1)),
            b"clap" => parse_clap(payload).map_or(Self::Other, Self::Crop),
            b"colr" => parse_colour(payload).map_or(Self::Other, Self::Colour),
            b"prem" => Self::Premultiplied,
            _ => Self::Other,
        }
    }
}

fn parse_clap(payload: &[u8]) -> Option<Crop> {
    let width_n = be_u32(payload, 0)?;
    let width_d = be_u32(payload, 4)?;
    let height_n = be_u32(payload, 8)?;
    let height_d = be_u32(payload, 12)?;
    let horizontal_n = be_u32(payload, 16)? as i64;
    let horizontal_d = be_u32(payload, 20)?;
    let vertical_n = be_u32(payload, 24)? as i64;
    let vertical_d = be_u32(payload, 28)?;
    if width_d == 0 || height_d == 0 || horizontal_d == 0 || vertical_d == 0 {
        return None;
    }
    let width = (u64::from(width_n) + u64::from(width_d) / 2) / u64::from(width_d);
    let height = (u64::from(height_n) + u64::from(height_d) / 2) / u64::from(height_d);
    let horizontal = (horizontal_n + i64::from(horizontal_d) / 2) / i64::from(horizontal_d);
    let vertical = (vertical_n + i64::from(vertical_d) / 2) / i64::from(vertical_d);
    Some(Crop {
        x: horizontal,
        y: vertical,
        width: u32::try_from(width).ok()?,
        height: u32::try_from(height).ok()?,
    })
}

fn parse_colour(payload: &[u8]) -> Option<ColourInfo> {
    if payload.get(0..4)? != b"nclx".as_slice() || payload.len() < 11 {
        return None;
    }
    Some(ColourInfo {
        primaries: be_u16(payload, 4)?,
        transfer: be_u16(payload, 6)?,
        matrix: be_u16(payload, 8)?,
        full_range: payload[10] & 0x80 != 0,
    })
}

fn parse_pitm(payload: &[u8]) -> Option<u32> {
    let (version, payload) = full_box_version(payload)?;
    if version == 0 {
        Some(u32::from(be_u16(payload, 0)?))
    } else {
        be_u32(payload, 0)
    }
}

/// The property indices associated with `item`, in file order.
fn primary_associations(payload: &[u8], item: u32) -> Option<Vec<u16>> {
    let (version, flags, payload) = full_box_with_flags(payload)?;
    let count = be_u32(payload, 0)? as usize;
    let mut offset = 4;
    let mut associated = Vec::new();
    for _ in 0..count {
        let item_id = if version == 0 {
            let value = u32::from(be_u16(payload, offset)?);
            offset += 2;
            value
        } else {
            let value = be_u32(payload, offset)?;
            offset += 4;
            value
        };
        let associations = usize::from(*payload.get(offset)?);
        offset += 1;
        let (bytes, mask) = if flags & 1 != 0 {
            (2, 0x7fff)
        } else {
            (1, 0x7f)
        };
        for _ in 0..associations {
            let index = if bytes == 2 {
                (u16::from(*payload.get(offset)?) << 8) | u16::from(*payload.get(offset + 1)?)
            } else {
                u16::from(*payload.get(offset)?)
            };
            offset += bytes;
            if item_id == item {
                associated.push(index & mask);
            }
        }
    }
    Some(associated)
}

/// The primary item's coded data, for files `avif-parse` refuses (animated
/// AVIF). Only single-extent `mdat` items are read; an external or `idat`
/// extent fails instead of guessing.
fn first_frame(bytes: &[u8]) -> Option<Vec<u8>> {
    let meta = child_boxes(bytes).find(|(kind, _)| kind == b"meta")?.1;
    let meta = full_box(meta)?;
    let mut primary = None;
    let mut iloc = None;
    for (kind, payload) in child_boxes(meta) {
        match kind {
            b"pitm" => primary = parse_pitm(payload),
            b"iloc" => iloc = Some(payload),
            _ => {}
        }
    }
    read_item(iloc?, primary?, bytes)
}

fn read_item(payload: &[u8], item: u32, file: &[u8]) -> Option<Vec<u8>> {
    let (version, _, payload) = full_box_with_flags(payload)?;
    let sizes = payload.get(0..2)?;
    let offset_size = usize::from(sizes[0] >> 4);
    let length_size = usize::from(sizes[0] & 0xf);
    let base_offset_size = usize::from(sizes[1] >> 4);
    let index_size = if version == 1 || version == 2 {
        usize::from(sizes[1] & 0xf)
    } else {
        0
    };
    if ![0, 1, 2, 4, 8].contains(&offset_size)
        || ![0, 1, 2, 4, 8].contains(&length_size)
        || ![0, 1, 2, 4, 8].contains(&base_offset_size)
        || ![0, 1, 2, 4, 8].contains(&index_size)
    {
        return None;
    }
    let count = usize::from(be_u16(payload, 2)?);
    let mut at = 4;
    let mut result = Vec::new();
    let mut found = false;
    for _ in 0..count {
        let item_id = if version < 2 {
            let value = u32::from(be_u16(payload, at)?);
            at += 2;
            value
        } else {
            let value = be_u32(payload, at)?;
            at += 4;
            value
        };
        let construction_method = if version == 1 || version == 2 {
            let value = be_u16(payload, at)?;
            at += 2;
            value & 0xf
        } else {
            0
        };
        let data_reference = be_u16(payload, at)?;
        at += 2;
        let target = item_id == item;
        let unsupported = data_reference != 0 || construction_method != 0;
        let base_offset = read_sized(payload, &mut at, base_offset_size)?;
        let extent_count = usize::from(be_u16(payload, at)?);
        at += 2;
        let mut item_data = Vec::new();
        for _ in 0..extent_count {
            if index_size != 0 {
                read_sized(payload, &mut at, index_size)?;
            }
            let extent_offset = read_sized(payload, &mut at, offset_size)?;
            let extent_length = read_sized(payload, &mut at, length_size)?;
            if target && !unsupported {
                let start = usize::try_from(base_offset.checked_add(extent_offset)?).ok()?;
                let length = usize::try_from(extent_length).ok()?;
                let end = start.checked_add(length)?;
                item_data.extend_from_slice(file.get(start..end)?);
            }
        }
        if target {
            if unsupported {
                // External data and `idat` construction are not read.
                return None;
            }
            found = true;
            result = item_data;
        }
    }
    (found && !result.is_empty()).then_some(result)
}

fn read_sized(payload: &[u8], at: &mut usize, size: usize) -> Option<u64> {
    let bytes = payload.get(*at..at.checked_add(size)?)?;
    *at += size;
    let mut value = 0u64;
    for byte in bytes {
        value = (value << 8) | u64::from(*byte);
    }
    Some(value)
}

fn child_boxes<'a>(mut data: &'a [u8]) -> impl Iterator<Item = (&'a [u8], &'a [u8])> + 'a {
    std::iter::from_fn(move || {
        if data.len() < 8 {
            return None;
        }
        let size = u32::from_be_bytes(data[0..4].try_into().unwrap()) as usize;
        let kind = &data[4..8];
        let (header, size) = match size {
            0 => (8, data.len()),
            1 => {
                if data.len() < 16 {
                    return None;
                }
                let size = u64::from_be_bytes(data[8..16].try_into().unwrap());
                (16, usize::try_from(size).ok()?)
            }
            size => (8, size),
        };
        if size < header || size > data.len() {
            return None;
        }
        let payload = &data[header..size];
        data = &data[size..];
        Some((kind, payload))
    })
}

fn full_box(payload: &[u8]) -> Option<&[u8]> {
    payload.get(4..)
}

fn full_box_version(payload: &[u8]) -> Option<(u8, &[u8])> {
    Some((*payload.first()?, payload.get(4..)?))
}

fn full_box_with_flags(payload: &[u8]) -> Option<(u8, u32, &[u8])> {
    let version = *payload.first()?;
    let flags = u32::from_be_bytes([0, *payload.get(1)?, *payload.get(2)?, *payload.get(3)?]);
    Some((version, flags, payload.get(4..)?))
}

fn be_u16(payload: &[u8], offset: usize) -> Option<u16> {
    Some(u16::from_be_bytes(
        payload.get(offset..offset + 2)?.try_into().ok()?,
    ))
}

fn be_u32(payload: &[u8], offset: usize) -> Option<u32> {
    Some(u32::from_be_bytes(
        payload.get(offset..offset + 4)?.try_into().ok()?,
    ))
}

fn crop_rgba(pixels: &[u8], width: u32, height: u32, crop: Crop) -> Option<(u32, Vec<u8>)> {
    let x = (i64::from(width) - i64::from(crop.width)) / 2 + crop.x;
    let y = (i64::from(height) - i64::from(crop.height)) / 2 + crop.y;
    let crop_width = usize::try_from(crop.width).ok()?;
    let crop_height = usize::try_from(crop.height).ok()?;
    if crop_width == 0
        || crop_height == 0
        || x < 0
        || y < 0
        || x + i64::from(crop.width) > i64::from(width)
        || y + i64::from(crop.height) > i64::from(height)
    {
        return None;
    }
    let x = usize::try_from(x).ok()?;
    let y = usize::try_from(y).ok()?;
    let row = usize::try_from(width).ok()? * 4;
    let mut out = Vec::with_capacity(crop_width * crop_height * 4);
    for row_index in 0..crop_height {
        let start = (y + row_index) * row + x * 4;
        out.extend_from_slice(&pixels[start..start + crop_width * 4]);
    }
    Some((crop.width, out))
}

fn rotate_rgba(pixels: &[u8], width: u32, height: u32, angle: u8) -> Option<(u32, u32, Vec<u8>)> {
    let width = usize::try_from(width).ok()?;
    let height = usize::try_from(height).ok()?;
    let rotation = angle & 3;
    let (new_width, new_height) = if rotation % 2 == 0 {
        (width, height)
    } else {
        (height, width)
    };
    let mut out = vec![0u8; new_width * new_height * 4];
    for y in 0..height {
        for x in 0..width {
            let source = (y * width + x) * 4;
            let (dx, dy) = match rotation {
                1 => (y, width - 1 - x),
                2 => (width - 1 - x, height - 1 - y),
                3 => (height - 1 - y, x),
                _ => (x, y),
            };
            let target = (dy * new_width + dx) * 4;
            out[target..target + 4].copy_from_slice(&pixels[source..source + 4]);
        }
    }
    Some((
        u32::try_from(new_width).ok()?,
        u32::try_from(new_height).ok()?,
        out,
    ))
}

fn mirror_rgba(pixels: &[u8], width: u32, height: u32, left_to_right: bool) -> Option<Vec<u8>> {
    let width = usize::try_from(width).ok()?;
    let height = usize::try_from(height).ok()?;
    let mut out = vec![0u8; pixels.len()];
    for y in 0..height {
        for x in 0..width {
            let source = (y * width + x) * 4;
            let (dx, dy) = if left_to_right {
                (width - 1 - x, y)
            } else {
                (x, height - 1 - y)
            };
            let target = (dy * width + dx) * 4;
            out[target..target + 4].copy_from_slice(&pixels[source..source + 4]);
        }
    }
    Some(out)
}

// ---------------------------------------------------------------------------
// rav1d's C ABI
// ---------------------------------------------------------------------------

/// Every call to rav1d's C ABI lives in this module. The pointer reads,
/// picture lifetime and context/decoder teardown are kept here; safe code only
/// sees owned pixels and plain colour numbers.
#[allow(unsafe_code)]
mod ffi {
    use std::{
        ffi::{c_uint, c_void},
        mem::MaybeUninit,
        ptr::{self, NonNull},
        slice,
    };

    use rav1d::Dav1dResult;
    use rav1d::include::dav1d::{
        data::Dav1dData,
        dav1d::{Dav1dContext, Dav1dLogger, Dav1dSettings},
        headers::Rav1dPixelLayout,
        picture::Dav1dPicture,
    };
    use rav1d::src::lib::{
        dav1d_close, dav1d_data_create, dav1d_data_unref, dav1d_default_settings,
        dav1d_get_picture, dav1d_open, dav1d_picture_unref, dav1d_send_data,
    };

    use super::{ColourInfo, MAX_PIXELS};

    pub(super) struct Frame {
        pub width: u32,
        pub height: u32,
        /// Straight RGBA8.
        pub pixels: Vec<u8>,
    }

    #[derive(Clone, Copy)]
    enum Plane<'a> {
        U8 { data: &'a [u8], stride: usize },
        U16 { data: &'a [u16], stride: usize },
    }

    impl Plane<'_> {
        fn sample(self, x: usize, y: usize) -> u32 {
            match self {
                Self::U8 { data, stride } => u32::from(data[y * stride + x]),
                Self::U16 { data, stride } => u32::from(data[y * stride + x]),
            }
        }
    }

    struct View<'a> {
        width: u32,
        height: u32,
        bpc: u8,
        layout: u32,
        colour: ColourInfo,
        y: Plane<'a>,
        u: Option<Plane<'a>>,
        v: Option<Plane<'a>>,
    }

    pub(super) fn decode(
        primary: &[u8],
        alpha: Option<&[u8]>,
        container_colour: Option<ColourInfo>,
        frame_size_limit: u32,
    ) -> Option<Frame> {
        with_picture(primary, frame_size_limit, |view| {
            let alpha = match alpha {
                Some(bytes) => Some(with_picture(bytes, frame_size_limit, |alpha| {
                    Some(alpha.alpha())
                })?),
                None => None,
            };
            view.to_rgba(container_colour, alpha.as_deref())
        })
    }

    fn with_picture<T>(
        payload: &[u8],
        frame_size_limit: u32,
        f: impl FnOnce(View<'_>) -> Option<T>,
    ) -> Option<T> {
        if payload.is_empty() || payload.len() > 512 * 1024 * 1024 {
            return None;
        }
        let mut settings = MaybeUninit::<Dav1dSettings>::uninit();
        // SAFETY: the pointer is valid for writing, and dav1d_default_settings
        // writes a fully initialized settings value.
        unsafe {
            dav1d_default_settings(NonNull::new_unchecked(settings.as_mut_ptr()));
        }
        // SAFETY: dav1d_default_settings initialized `settings`.
        let mut settings = unsafe { settings.assume_init() };
        settings.n_threads = 1;
        settings.max_frame_delay = 1;
        settings.frame_size_limit = frame_size_limit;
        // Corrupt input is an expected, image-local failure; its warnings must
        // not reach the application's stderr.
        // SAFETY: both fields are null, which `Dav1dLogger` accepts.
        settings.logger = unsafe { Dav1dLogger::new(None, None) };

        let mut context = Context(None);
        // SAFETY: `context.0` and `settings` are valid to write/read for the
        // duration of the call; the settings came from dav1d_default_settings.
        let opened = unsafe {
            dav1d_open(
                Some(NonNull::from(&mut context.0)),
                Some(NonNull::from(&mut settings)),
            )
        };
        if opened != Dav1dResult(0) {
            return None;
        }

        let mut data = Data(Dav1dData::default());
        // SAFETY: `data.0` is a valid, default-initialized Dav1dData.
        let target = unsafe { dav1d_data_create(Some(NonNull::from(&mut data.0)), payload.len()) };
        if target.is_null() {
            return None;
        }
        // SAFETY: dav1d_data_create allocated `payload.len()` bytes at `target`.
        unsafe { ptr::copy_nonoverlapping(payload.as_ptr(), target, payload.len()) };

        // SAFETY: `context.0` came from dav1d_open; `data.0` owns the payload.
        let sent = unsafe { dav1d_send_data(context.0, Some(NonNull::from(&mut data.0))) };
        if sent != Dav1dResult(0) {
            return None;
        }

        let mut picture = Picture(Dav1dPicture::default());
        // SAFETY: `context.0` came from dav1d_open and `picture.0` is valid to write.
        let mut result =
            unsafe { dav1d_get_picture(context.0, Some(NonNull::from(&mut picture.0))) };
        if result != Dav1dResult(0) {
            let mut empty = Data(Dav1dData::default());
            // SAFETY: an empty packet flushes the decoder; both pointers are valid.
            unsafe {
                dav1d_send_data(context.0, Some(NonNull::from(&mut empty.0)));
            }
            // SAFETY: as above.
            result = unsafe { dav1d_get_picture(context.0, Some(NonNull::from(&mut picture.0))) };
        }
        if result != Dav1dResult(0) {
            return None;
        }

        // SAFETY: dav1d_get_picture filled `picture.0` with a decoded picture.
        let view = unsafe { picture.view() }?;
        f(view)
    }

    struct Context(Option<Dav1dContext>);
    impl Drop for Context {
        fn drop(&mut self) {
            // SAFETY: `self.0` is either the context from dav1d_open or None,
            // and it is closed exactly once here.
            unsafe { dav1d_close(Some(NonNull::from(&mut self.0))) };
        }
    }

    struct Data(Dav1dData);
    impl Drop for Data {
        fn drop(&mut self) {
            // SAFETY: `self.0` is a valid Dav1dData, owned by this guard.
            unsafe { dav1d_data_unref(Some(NonNull::from(&mut self.0))) };
        }
    }

    struct Picture(Dav1dPicture);
    impl Drop for Picture {
        fn drop(&mut self) {
            // SAFETY: `self.0` is a valid Dav1dPicture, owned by this guard.
            unsafe { dav1d_picture_unref(Some(NonNull::from(&mut self.0))) };
        }
    }

    impl Picture {
        /// Build borrowed planes over the decoded picture. The caller drops
        /// the `Picture` only after the borrowed view is gone.
        unsafe fn view(&self) -> Option<View<'_>> {
            let width = u32::try_from(self.0.p.w).ok()?;
            let height = u32::try_from(self.0.p.h).ok()?;
            let bpc = u8::try_from(self.0.p.bpc).ok()?;
            if !(8..=12).contains(&bpc) || width == 0 || height == 0 {
                return None;
            }
            let layout = self.0.p.layout;
            let (ss_hor, ss_ver) = match layout {
                x if x == Rav1dPixelLayout::I400 as c_uint => (0, 0),
                x if x == Rav1dPixelLayout::I420 as c_uint => (1, 1),
                x if x == Rav1dPixelLayout::I422 as c_uint => (1, 0),
                x if x == Rav1dPixelLayout::I444 as c_uint => (0, 0),
                _ => return None,
            };
            let chroma_width = (width + ss_hor) >> ss_hor;
            let chroma_height = (height + ss_ver) >> ss_ver;
            let stride0 = usize::try_from(self.0.stride[0]).ok()?;
            let stride1 = usize::try_from(self.0.stride[1]).ok()?;
            if stride0 < width as usize
                || (layout != Rav1dPixelLayout::I400 as c_uint && stride1 < chroma_width as usize)
            {
                return None;
            }

            // SAFETY: dav1d guarantees the plane pointers are valid for the
            // dimensions declared in `p` and for `stride` bytes per row. The
            // slices live as long as this `Picture`.
            let y = unsafe { plane(self.0.data[0], stride0, bpc, width, height)? };
            let u = if layout == Rav1dPixelLayout::I400 as c_uint {
                None
            } else {
                // SAFETY: as above.
                Some(unsafe { plane(self.0.data[1], stride1, bpc, chroma_width, chroma_height)? })
            };
            let v = if layout == Rav1dPixelLayout::I400 as c_uint {
                None
            } else {
                // SAFETY: as above.
                Some(unsafe { plane(self.0.data[2], stride1, bpc, chroma_width, chroma_height)? })
            };

            let sequence = self.0.seq_hdr?;
            // SAFETY: dav1d owns the sequence header for the life of the picture.
            let sequence = unsafe { sequence.as_ref() };
            Some(View {
                width,
                height,
                bpc,
                layout,
                colour: ColourInfo {
                    primaries: u16::try_from(sequence.pri).unwrap_or(1),
                    transfer: u16::try_from(sequence.trc).unwrap_or(1),
                    matrix: u16::try_from(sequence.mtrx).unwrap_or(1),
                    full_range: sequence.color_range != 0,
                },
                y,
                u,
                v,
            })
        }
    }

    unsafe fn plane<'a>(
        data: Option<NonNull<c_void>>,
        stride: usize,
        bpc: u8,
        width: u32,
        height: u32,
    ) -> Option<Plane<'a>> {
        let data = data?;
        let width = usize::try_from(width).ok()?;
        let height = usize::try_from(height).ok()?;
        let limit = usize::try_from(MAX_PIXELS).ok()?.checked_mul(4)?;
        if bpc > 8 {
            if !stride.is_multiple_of(2) {
                return None;
            }
            let stride = stride / 2;
            if stride < width {
                return None;
            }
            let samples = stride.checked_mul(height)?;
            if samples > limit {
                return None;
            }
            // SAFETY: the plane pointer is aligned for u16 samples, covers
            // height rows of at least width samples each, and `samples` was
            // checked against the allocation limit.
            let data = unsafe { slice::from_raw_parts(data.as_ptr().cast::<u16>(), samples) };
            Some(Plane::U16 { data, stride })
        } else {
            let samples = stride.checked_mul(height)?;
            if samples > limit {
                return None;
            }
            // SAFETY: the plane pointer covers height rows of at least width
            // bytes each, and `samples` was checked against the allocation
            // limit.
            let data = unsafe { slice::from_raw_parts(data.as_ptr().cast::<u8>(), samples) };
            Some(Plane::U8 { data, stride })
        }
    }

    impl View<'_> {
        fn alpha(&self) -> Vec<u8> {
            let Some(len) = (self.width as usize).checked_mul(self.height as usize) else {
                return Vec::new();
            };
            let mut out = vec![255u8; len];
            let max = ((1u32 << self.bpc) - 1).max(1);
            for y in 0..self.height as usize {
                for x in 0..self.width as usize {
                    let sample = self.y.sample(x, y).min(max);
                    out[y * self.width as usize + x] = ((sample * 255 + max / 2) / max) as u8;
                }
            }
            out
        }

        fn to_rgba(&self, container: Option<ColourInfo>, alpha: Option<&[u8]>) -> Option<Frame> {
            let width = self.width as usize;
            let height = self.height as usize;
            if u64::from(self.width) * u64::from(self.height) > MAX_PIXELS {
                return None;
            }
            if let Some(alpha) = alpha
                && alpha.len() != width * height
            {
                return None;
            }
            let colour = container.unwrap_or(self.colour);
            let Some(len) = width.checked_mul(height).and_then(|n| n.checked_mul(4)) else {
                return None;
            };
            let mut out = vec![0u8; len];
            let (ss_hor, ss_ver) = match self.layout {
                x if x == Rav1dPixelLayout::I400 as c_uint => (0, 0),
                x if x == Rav1dPixelLayout::I420 as c_uint => (1, 1),
                x if x == Rav1dPixelLayout::I422 as c_uint => (1, 0),
                _ => (0, 0),
            };
            let max = (1u32 << self.bpc) - 1;
            let scale = max / 255;
            for y in 0..height {
                for x in 0..width {
                    let (r, g, b) = if self.u.is_none() {
                        // Monochrome: the luma plane is the grey value.
                        let y = sample_unit(self.y.sample(x, y), max, colour.full_range, false)?;
                        (y, y, y)
                    } else {
                        match colour.matrix {
                            0 => {
                                // Identity: Y is green, Cb is blue, Cr is red.
                                let g = sample_unit(
                                    self.y.sample(x, y),
                                    max,
                                    colour.full_range,
                                    false,
                                )?;
                                let b =
                                    self.u?.sample(x >> ss_hor, y >> ss_ver) as f32 / max as f32;
                                let r =
                                    self.v?.sample(x >> ss_hor, y >> ss_ver) as f32 / max as f32;
                                (r, g, b)
                            }
                            matrix => {
                                let y_sample = self.y.sample(x, y);
                                let cb_sample = self.u?.sample(x >> ss_hor, y >> ss_ver);
                                let cr_sample = self.v?.sample(x >> ss_hor, y >> ss_ver);
                                let y = sample_unit(y_sample, max, colour.full_range, false)?;
                                let cb = chroma_unit(cb_sample, max, scale, colour.full_range)?;
                                let cr = chroma_unit(cr_sample, max, scale, colour.full_range)?;
                                matrix_to_rgb(y, cb, cr, matrix)
                            }
                        }
                    };
                    let (r, g, b) = transfer_to_srgb(r, g, b, colour.primaries, colour.transfer)?;
                    let index = (y * width + x) * 4;
                    out[index] = r;
                    out[index + 1] = g;
                    out[index + 2] = b;
                    out[index + 3] = alpha.map_or(255, |alpha| alpha[y * width + x]);
                }
            }
            Some(Frame {
                width: self.width,
                height: self.height,
                pixels: out,
            })
        }
    }

    fn sample_unit(sample: u32, max: u32, full_range: bool, chroma: bool) -> Option<f32> {
        let value = if full_range {
            sample as f32 / max as f32
        } else if chroma {
            let scale = max / 255;
            let min = 16 * scale;
            let range = 224 * scale;
            (sample.saturating_sub(min)) as f32 / range as f32
        } else {
            let scale = max / 255;
            let min = 16 * scale;
            let range = 219 * scale;
            (sample.saturating_sub(min)) as f32 / range as f32
        };
        Some(value.clamp(0.0, 1.0))
    }

    fn chroma_unit(sample: u32, max: u32, scale: u32, full_range: bool) -> Option<f32> {
        let value = if full_range {
            (sample as f32 - (max as f32 + 1.0) / 2.0) / max as f32
        } else {
            let min = 16 * scale;
            let range = 224 * scale;
            (sample.saturating_sub(min)) as f32 / range as f32 - 0.5
        };
        Some(value.clamp(-0.5, 0.5))
    }

    fn matrix_to_rgb(y: f32, cb: f32, cr: f32, matrix: u16) -> (f32, f32, f32) {
        let (kr, kb) = match matrix {
            1 => (0.2126, 0.0722),
            5 | 6 => (0.299, 0.114),
            9 | 10 => (0.2627, 0.0593),
            _ => (0.2126, 0.0722),
        };
        let kg = 1.0 - kr - kb;
        let r = y + 2.0 * (1.0 - kr) * cr;
        let b = y + 2.0 * (1.0 - kb) * cb;
        let g = y - (2.0 * kr * (1.0 - kr) / kg) * cr - (2.0 * kb * (1.0 - kb) / kg) * cb;
        (r, g, b)
    }

    fn transfer_to_srgb(
        r: f32,
        g: f32,
        b: f32,
        primaries: u16,
        transfer: u16,
    ) -> Option<(u8, u8, u8)> {
        // Chromium treats BT.601 and BT.709 samples as display-referred and
        // does not recolour them; matching that keeps our pixels close to its
        // baselines for ordinary SDR AVIF. BT.2020 samples are converted from
        // their wider primaries, and PQ/HLG are decoded to linear light.
        if transfer == 16 || transfer == 18 || primaries == 9 {
            let (r, g, b) = (
                transfer_eotf(r, transfer)?,
                transfer_eotf(g, transfer)?,
                transfer_eotf(b, transfer)?,
            );
            let (r, g, b) = primaries_to_srgb(r, g, b, primaries);
            return Some((srgb_encode(r), srgb_encode(g), srgb_encode(b)));
        }
        if transfer == 8 {
            return Some((srgb_encode(r), srgb_encode(g), srgb_encode(b)));
        }
        Some((
            (r.clamp(0.0, 1.0) * 255.0).round() as u8,
            (g.clamp(0.0, 1.0) * 255.0).round() as u8,
            (b.clamp(0.0, 1.0) * 255.0).round() as u8,
        ))
    }

    /// Decode a transfer-coded channel to linear light.
    fn transfer_eotf(value: f32, transfer: u16) -> Option<f32> {
        let value = value.clamp(0.0, 1.0);
        Some(match transfer {
            8 => value,
            13 => {
                if value <= 0.04045 {
                    value / 12.92
                } else {
                    ((value + 0.055) / 1.055).powf(2.4)
                }
            }
            16 => pq_eotf(value),
            18 => hlg_eotf(value),
            // BT.601, BT.709 and BT.2020 share the same 10/12-bit OETF.
            _ => {
                if value < 0.081 {
                    value / 4.5
                } else {
                    ((value + 0.099) / 1.099).powf(1.0 / 0.45)
                }
            }
        })
    }

    fn pq_eotf(value: f32) -> f32 {
        let m1 = 0.1593017578125;
        let m2 = 78.84375;
        let c1 = 0.8359375;
        let c2 = 18.8515625;
        let c3 = 18.6875;
        let value = value.powf(1.0 / m2);
        let numerator = (value - c1).max(0.0);
        let denominator = c2 - c3 * value;
        if denominator <= 0.0 {
            0.0
        } else {
            (numerator / denominator).powf(1.0 / m1)
        }
    }

    fn hlg_eotf(value: f32) -> f32 {
        let a: f32 = 0.17883277;
        let b: f32 = 1.0 - 4.0 * a;
        let c: f32 = 0.5 - a * (4.0 * a).ln();
        if value <= 0.5 {
            value * value / 3.0
        } else {
            (((value - c) / a).exp() + b) / 12.0
        }
    }

    /// Convert linear RGB from the coded primaries to linear sRGB.
    fn primaries_to_srgb(r: f32, g: f32, b: f32, primaries: u16) -> (f32, f32, f32) {
        match primaries {
            // BT.601 625 (PAL/SECAM) and 525 (SMPTE-C): close enough to sRGB
            // after the transfer conversion; Chromium's colour management
            // differences for these primaries are at the rounding level.
            5 | 6 => (r, g, b),
            // BT.2020 -> sRGB (linear).
            9 => (
                1.660_491 * r - 0.587_641 * g - 0.072_849 * b,
                -0.124_550 * r + 1.132_900 * g - 0.008_349 * b,
                -0.018_150 * r - 0.100_579 * g + 1.118_729 * b,
            ),
            _ => (r, g, b),
        }
    }

    fn srgb_encode(value: f32) -> u8 {
        let value = value.clamp(0.0, 1.0);
        let encoded = if value <= 0.003_130_8 {
            12.92 * value
        } else {
            1.055 * value.powf(1.0 / 2.4) - 0.055
        };
        (encoded * 255.0).round().clamp(0.0, 255.0) as u8
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> &'static [u8] {
        match name {
            "lossless444" => include_bytes!("../tests/fixtures/avif/lossless444.avif"),
            "lossy420-bt601" => include_bytes!("../tests/fixtures/avif/lossy420-bt601.avif"),
            "tenbit-709" => include_bytes!("../tests/fixtures/avif/tenbit-709.avif"),
            "tenbit-422-limited" => {
                include_bytes!("../tests/fixtures/avif/tenbit-422-limited.avif")
            }
            "twelvebit-709" => include_bytes!("../tests/fixtures/avif/twelvebit-709.avif"),
            "oriented" => include_bytes!("../tests/fixtures/avif/oriented.avif"),
            "alpha" => include_bytes!("../tests/fixtures/avif/alpha.avif"),
            "premultiplied" => include_bytes!("../tests/fixtures/avif/premultiplied.avif"),
            "anim" => include_bytes!("../tests/fixtures/avif/anim.avif"),
            "gray" => include_bytes!("../tests/fixtures/avif/gray.avif"),
            "clap" => include_bytes!("../tests/fixtures/avif/clap.avif"),
            "pq2020" => include_bytes!("../tests/fixtures/avif/pq2020.avif"),
            _ => panic!("unknown fixture"),
        }
    }

    fn corners(decoded: &Decoded) -> [[u8; 4]; 4] {
        let w = decoded.width as usize;
        let h = decoded.height as usize;
        let at = |x: usize, y: usize| {
            let i = (y * w + x) * 4;
            [
                decoded.pixels[i],
                decoded.pixels[i + 1],
                decoded.pixels[i + 2],
                decoded.pixels[i + 3],
            ]
        };
        [
            at(w / 4, h / 4),
            at(3 * w / 4, h / 4),
            at(w / 4, 3 * h / 4),
            at(3 * w / 4, 3 * h / 4),
        ]
    }

    const SOURCE: [[u8; 4]; 4] = [
        [225, 29, 72, 255],
        [22, 163, 74, 255],
        [37, 99, 235, 255],
        [248, 250, 252, 255],
    ];

    #[test]
    fn decodes_8_bit_lossless_exactly() {
        let decoded = decode(fixture("lossless444")).expect("lossless 4:4:4");
        assert_eq!((decoded.width, decoded.height), (64, 48));
        assert_eq!(corners(&decoded), SOURCE);
    }

    #[test]
    fn decodes_10_and_12_bit_sdr() {
        for name in ["tenbit-709", "tenbit-422-limited", "twelvebit-709"] {
            let decoded = decode(fixture(name)).unwrap_or_else(|| panic!("{name}"));
            assert_eq!((decoded.width, decoded.height), (64, 48));
            assert_eq!(corners(&decoded), SOURCE, "{name}");
        }
    }

    #[test]
    fn decodes_lossy_420_bt601_close_to_the_source() {
        let decoded = decode(fixture("lossy420-bt601")).expect("lossy 4:2:0");
        for (actual, expected) in corners(&decoded).into_iter().zip(SOURCE) {
            for channel in 0..3 {
                assert!(
                    actual[channel].abs_diff(expected[channel]) <= 4,
                    "{actual:?} is not within 4 of {expected:?}"
                );
            }
        }
    }

    #[test]
    fn applies_irot_then_imir() {
        let decoded = decode(fixture("oriented")).expect("oriented");
        assert_eq!((decoded.width, decoded.height), (48, 64));
        assert_eq!(
            corners(&decoded),
            [
                [248, 250, 252, 255],
                [22, 163, 74, 255],
                [37, 99, 235, 255],
                [225, 29, 72, 255],
            ]
        );
    }

    #[test]
    fn decodes_alpha_and_monochrome() {
        let alpha = decode(fixture("alpha")).expect("alpha");
        assert_eq!(
            corners(&alpha),
            [
                [225, 29, 72, 128],
                [22, 163, 74, 255],
                [37, 99, 235, 128],
                [248, 250, 252, 255],
            ]
        );
        let gray = decode(fixture("gray")).expect("monochrome");
        assert_eq!(
            corners(&gray),
            [
                [74, 74, 74, 255],
                [127, 127, 127, 255],
                [96, 96, 96, 255],
                [250, 250, 250, 255],
            ]
        );
    }

    #[test]
    fn decodes_the_first_frame_of_an_animated_avif() {
        let decoded = decode(fixture("anim")).expect("animated first frame");
        assert_eq!((decoded.width, decoded.height), (64, 48));
        assert_eq!(corners(&decoded), [[255, 0, 0, 255]; 4]);
        assert_eq!(dimensions(fixture("anim")), Some([64, 48]));
    }

    #[test]
    fn rejects_premultiplied_alpha() {
        assert!(decode(fixture("premultiplied")).is_none());
    }

    #[test]
    fn ignores_clean_aperture_like_chromium() {
        assert_eq!(dimensions(fixture("clap")), Some([64, 48]));
        let decoded = decode(fixture("clap")).expect("clap");
        assert_eq!((decoded.width, decoded.height), (64, 48));
    }

    #[test]
    fn decodes_pq_without_gating_its_pixels() {
        let decoded = decode(fixture("pq2020")).expect("PQ BT.2020");
        assert_eq!((decoded.width, decoded.height), (64, 48));
    }

    /// Truncations, byte flips, OBU-size changes and swapped chunks across
    /// every fixture. Malformed input must return `None`, never abort and
    /// never take an unbounded amount of time.
    #[test]
    fn corrupted_avif_never_panics() {
        let names = [
            "lossless444",
            "lossy420-bt601",
            "tenbit-709",
            "tenbit-422-limited",
            "twelvebit-709",
            "oriented",
            "alpha",
            "premultiplied",
            "anim",
            "gray",
            "clap",
            "pq2020",
        ];
        let start = std::time::Instant::now();
        let mut inputs = 0usize;
        let mut worst = std::time::Duration::ZERO;
        let mut state = std::env::var("SQUARK_AVIF_FUZZ_SEED")
            .ok()
            .and_then(|seed| seed.parse().ok())
            .unwrap_or(0x9e37_79b9_u32);
        let iterations = std::env::var("SQUARK_AVIF_FUZZ_ITERATIONS")
            .ok()
            .and_then(|count| count.parse().ok())
            .unwrap_or(192usize);
        let mut next = || {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            state
        };
        macro_rules! check {
            ($bytes:expr) => {{
                let began = std::time::Instant::now();
                let _ = decode($bytes);
                worst = worst.max(began.elapsed());
                inputs += 1;
            }};
        }
        for name in names {
            let data = fixture(name);
            for length in (0..data.len()).step_by(13) {
                check!(&data[..length]);
            }
            // Corrupt the first OBU's length bytes directly.
            if let Some(mdat) = data.windows(4).position(|window| window == b"mdat") {
                let payload = mdat + 4;
                for shift in 1..=8 {
                    if payload + shift < data.len() {
                        let mut bytes = data.to_vec();
                        bytes[payload + shift] ^= 0xff;
                        check!(&bytes);
                    }
                }
                for value in [0x00, 0x7f, 0x80, 0xff] {
                    if payload + 1 < data.len() {
                        let mut bytes = data.to_vec();
                        bytes[payload + 1] = value;
                        check!(&bytes);
                    }
                }
            }
            for _ in 0..iterations {
                let mut bytes = data.to_vec();
                let flips = 1 + (next() as usize % 4);
                for _ in 0..flips {
                    let index = (next() as usize) % bytes.len();
                    bytes[index] ^= (next() >> 16) as u8 | 1;
                }
                check!(&bytes);
            }
            // Swap two payload-sized chunks, as a cheap "swapped tiles" case.
            for _ in 0..32 {
                if data.len() < 64 {
                    break;
                }
                let mut bytes = data.to_vec();
                let first = (next() as usize) % (bytes.len() - 16);
                let second = (next() as usize) % (bytes.len() - 16);
                for offset in 0..16 {
                    bytes.swap(first + offset, second + offset);
                }
                check!(&bytes);
            }
        }
        let elapsed = start.elapsed();
        eprintln!("{inputs} corrupted AVIF inputs in {elapsed:?} (worst {worst:?})");
        assert!(
            worst < std::time::Duration::from_secs(2),
            "one corrupted input took {worst:?}"
        );
        assert!(
            elapsed
                < std::time::Duration::from_secs(30)
                    + std::time::Duration::from_millis(
                        u64::try_from(iterations)
                            .unwrap_or(u64::MAX)
                            .saturating_mul(10)
                    ),
            "corrupted inputs took {elapsed:?}"
        );
    }
}
