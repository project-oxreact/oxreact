// SPDX-License-Identifier: MIT
//! DirectWrite outline masks. The shaper supplies the exact face and glyph
//! index. Resolve neither a family name nor a character through the OS.

use std::sync::Arc;

use oxreact_types::render::GlyphKey;
use skrifa::{
    FontRef,
    raw::{TableProvider, tables::gasp::GaspRangeBehavior},
};
use swash::{
    scale::{
        Source,
        image::{Content, Image},
    },
    zeno::{Placement, Vector},
};
use webrender_api::{
    FontInstanceFlags, FontInstanceKey, FontInstanceOptions, FontInstancePlatformOptions, FontKey,
    FontRenderMode, IdNamespace, units::DevicePoint,
};
use wr_glyph_rasterizer::{
    BaseFontInstance, FONT_SIZE_LIMIT, FontInstance as RasterFont, GlyphKey as RasterKey,
    SubpixelDirection, platform::font::FontContext,
};

use crate::{FontInstance, Synthesis};

// This context belongs to one rasterization task. Keep at most the last
// face, never a process-wide cache of web fonts. A private context only
// needs one key. Replacing it drops the previous DirectWrite file stream.
const FACE: FontKey = FontKey(IdNamespace(0), 0);

pub(super) struct Masks {
    context: FontContext,
    last: Option<(u64, u32)>,
    loaded: bool,
    font: Option<RasterFont>,
}

impl Default for Masks {
    fn default() -> Self {
        Self {
            context: FontContext::new(),
            last: None,
            loaded: false,
            font: None,
        }
    }
}

// As in Skia's DirectWrite scaler, let a version 1 gasp range choose
// symmetric smoothing. For older fonts, preserve vertical grid fitting
// at small sizes when the font has hint instructions.
fn symmetric(font: &FontRef<'_>, size: f32) -> bool {
    let ppem = ((size * 64.0).round() / 64.0).round() as u16;
    if let Ok(table) = font.gasp()
        && table.version() == 1
        && table.gasp_ranges().len() <= 1024
        && let Some(range) = table
            .gasp_ranges()
            .iter()
            .find(|r| ppem <= r.range_max_ppem())
    {
        return range
            .range_gasp_behavior()
            .contains(GaspRangeBehavior::GASP_SYMMETRIC_SMOOTHING);
    }
    size > 20.0
        || font
            .maxp()
            .ok()
            .and_then(|t| t.max_size_of_instructions())
            .unwrap_or(0)
            == 0
}

fn raster_font(source: &FontRef<'_>, size: f32) -> RasterFont {
    let smoothing = if symmetric(source, size) {
        FontInstanceFlags::FORCE_SYMMETRIC
    } else {
        FontInstanceFlags::NO_SYMMETRIC
    };
    // Request 3x1 samples with identity transfer. The atlas
    // stores their neutral average. The GPU preblends for the paint.
    let base = BaseFontInstance::new(
        FontInstanceKey(IdNamespace(0), 0),
        FACE,
        size,
        Some(FontInstanceOptions {
            flags: smoothing | FontInstanceFlags::SUBPIXEL_POSITION,
            render_mode: FontRenderMode::Subpixel,
            ..Default::default()
        }),
        Some(FontInstancePlatformOptions {
            gamma: 100,
            contrast: 0,
            cleartype_level: 100,
        }),
        Vec::new(),
    );
    RasterFont::from_base(Arc::new(base))
}

impl Masks {
    fn load(&mut self, data: Arc<Vec<u8>>, index: u32) -> bool {
        self.font = None;
        self.context.delete_font(&FACE);
        // WebRender substitutes Arial on failure without returning an
        // error. Only a face backed by our stream owns this private copy.
        let stream = Arc::downgrade(&data);
        self.context.add_raw_font(&FACE, data, index);
        if stream.strong_count() == 0 {
            self.context.delete_font(&FACE);
            return false;
        }
        true
    }

    pub(super) fn render(
        &mut self,
        key: GlyphKey,
        instance: &FontInstance,
        offset: Vector,
    ) -> Option<Image> {
        let size = instance.size * key.raster_scale();
        let bytes: &[u8] = instance.font.data.as_ref();
        // WebRender exposes one axis of fractional positioning at a time.
        // Preserve the existing path for mixed phases, variation instances,
        // synthetic styles and fonts beyond the temporary allocation limits.
        if instance.synthesis != Synthesis::default()
            || instance.coords.iter().any(|&n| n != 0)
            || !(1.0..=FONT_SIZE_LIMIT).contains(&size)
            || bytes.len() > 16 * 1024 * 1024
            || key.glyph_id > u32::from(u16::MAX)
            || (offset.x != 0.0 && offset.y != 0.0)
        {
            return None;
        }

        let id = (instance.font.data.id(), instance.font.index);
        if self.last != Some(id) {
            self.loaded = self.load(Arc::new(bytes.to_vec()), instance.font.index);
            self.last = Some(id);
        }
        if !self.loaded {
            return None;
        }

        if self
            .font
            .as_ref()
            .is_none_or(|font| font.size.to_f32_px() != size)
        {
            let source = FontRef::from_index(bytes, instance.font.index).ok()?;
            self.font = Some(raster_font(&source, size));
        }
        let font = self.font.as_ref()?;
        let direction = if offset.y == 0.0 {
            SubpixelDirection::Horizontal
        } else {
            SubpixelDirection::Vertical
        };
        let glyph = RasterKey::new(
            key.glyph_id,
            DevicePoint::new(offset.x, -offset.y),
            direction,
        );
        let bounds = self.context.get_glyph_dimensions(font, &glyph)?;
        if !(1..=1024).contains(&bounds.width) || !(1..=1024).contains(&bounds.height) {
            return None;
        }
        let mask = self.context.rasterize_glyph(font, &glyph).ok()?;
        if mask.width != bounds.width
            || mask.height != bounds.height
            || mask.bytes.len() != (mask.width * mask.height * 4) as usize
        {
            return None;
        }
        let data = mask
            .bytes
            .as_chunks::<4>()
            .0
            .iter()
            .map(|p| ((u16::from(p[0]) + u16::from(p[1]) + u16::from(p[2]) + 1) / 3) as u8)
            .collect();
        Some(Image {
            source: Source::Outline,
            content: Content::Mask,
            placement: Placement {
                left: bounds.left,
                top: bounds.top,
                width: bounds.width as u32,
                height: bounds.height as u32,
            },
            data,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxreact_types::render::FontInstanceId;
    use parley::{FontData, fontique::Blob};
    use skrifa::MetadataProvider;

    fn bytes() -> Vec<u8> {
        wuff::decompress_woff2(include_bytes!(
            "../../../../tests/reftests/cases/r1/_assets/fonts/LiberationSans-Regular.woff2"
        ))
        .unwrap()
    }

    #[test]
    fn directwrite_selects_smoothing_from_ranges_and_hint_instructions() {
        use skrifa::raw::types::Tag;

        let mut data = include_bytes!(
            "../../../../tests/reftests/cases/r1/_assets/fonts/LiberationMono-Regular.ttf"
        )
        .to_vec();
        let font = FontRef::new(&data).unwrap();
        // This TrueType font has hints and a version 0 gasp table.
        assert!(!symmetric(&font, 20.0));
        assert!(symmetric(&font, 21.0));
        let start = font
            .table_directory()
            .table_records()
            .iter()
            .find(|record| record.tag() == Tag::new(b"gasp"))
            .unwrap()
            .offset() as usize;
        // Supply two version 1 ranges in memory. The first requests
        // symmetric smoothing up through 12 ppem, the second opts out.
        data[start..start + 12].copy_from_slice(&[0, 1, 0, 2, 0, 12, 0, 8, 255, 255, 0, 0]);
        let font = FontRef::new(&data).unwrap();
        assert!(symmetric(&font, 12.0));
        assert!(!symmetric(&font, 13.0));
        assert!(!symmetric(&font, 21.0));

        let unhinted = FontRef::new(include_bytes!(
            "../../../../tests/reftests/cases/r1/_assets/fonts/OxreactVar.ttf"
        ))
        .unwrap();
        assert!(symmetric(&unhinted, 12.0));
    }

    #[test]
    fn directwrite_releases_streams_and_rejects_substitutions() {
        let mut masks = Masks::default();
        let data = Arc::new(bytes());
        let first = Arc::downgrade(&data);
        assert!(masks.load(data, 0));
        assert!(first.upgrade().is_some());
        assert!(!masks.load(Arc::new(vec![0; 32]), 0));
        assert!(first.upgrade().is_none());
        let data = Arc::new(bytes());
        let last = Arc::downgrade(&data);
        assert!(masks.load(data, 0));
        drop(masks);
        assert!(last.upgrade().is_none());
    }

    #[test]
    fn directwrite_masks_follow_phase_and_yield_to_outline_synthesis() {
        let bytes = bytes();
        let glyph_id = FontRef::new(&bytes)
            .unwrap()
            .charmap()
            .map('A')
            .unwrap()
            .to_u32();
        let mut instance = FontInstance {
            font: FontData {
                data: Blob::new(Arc::new(bytes)),
                index: 0,
            },
            size: 16.0,
            coords: Vec::new(),
            synthesis: Synthesis::default(),
            smoothing: crate::FontSmoothing::Auto,
        };
        let mut masks = Masks::default();
        let mut samples = Vec::new();
        for phase in [0, 2] {
            let key = GlyphKey {
                font: FontInstanceId(1),
                glyph_id,
                phase: [phase, 0],
                scale: 1024,
            };
            let offset = Vector::new(f32::from(phase) * 0.25, 0.0);
            let mask = masks.render(key, &instance, offset).unwrap();
            let p = mask.placement;
            assert!(p.top > 0 && p.width > 0 && p.height > 0);
            assert_eq!(mask.data.len(), (p.width * p.height) as usize);
            assert!(mask.data.iter().any(|&alpha| alpha > 0 && alpha < 255));
            assert_eq!(masks.context.get_glyph_index(FACE, 'A'), Some(glyph_id));
            samples.push(mask.data);
            instance.synthesis.bold = true;
            assert!(masks.render(key, &instance, offset).is_none());
            instance.synthesis.bold = false;
            instance.coords.push(1);
            assert!(masks.render(key, &instance, offset).is_none());
            instance.coords.clear();
            let mixed = GlyphKey {
                phase: [1, 2],
                ..key
            };
            assert!(
                masks
                    .render(mixed, &instance, Vector::new(0.25, -0.5))
                    .is_none()
            );
        }
        assert_ne!(samples[0], samples[1]);
    }
}
