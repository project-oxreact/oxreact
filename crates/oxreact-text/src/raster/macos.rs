// SPDX-License-Identifier: MIT
//! Grayscale masks for the Mac. Shaping, advances, glyph IDs and device
//! phases still come from the same font instance as on other platforms.

use std::sync::Arc;

use core_foundation::{dictionary::CFDictionary, number::CFNumber, string::CFString};
use core_graphics::{
    base::{kCGBitmapByteOrder32Host, kCGImageAlphaNoneSkipFirst},
    color_space::CGColorSpace,
    context::CGContext,
    data_provider::CGDataProvider,
    font::CGFont,
    geometry::CGPoint,
};
use oxreact_types::render::GlyphKey;
use skrifa::{
    FontRef, GlyphId, MetadataProvider,
    instance::{NormalizedCoord, Size},
    raw::types::Tag,
    string::StringId,
};
use swash::{
    scale::{
        Source,
        image::{Content, Image},
    },
    zeno::{Placement, Vector},
};

use crate::{FontInstance, FontSmoothing, Synthesis};

/// Each rasterizer keeps at most the most recent face, including a failed
/// lookup. Instance IDs are local to a document. Point size, scale and phase
/// are applied at draw time, while the optical size axis is part of coords.
#[derive(Default)]
pub(super) struct Masks {
    last: Option<Face>,
}

struct Face {
    blob: u64,
    index: u32,
    coords: Vec<i16>,
    font: Option<CGFont>,
}

impl Face {
    fn matches(&self, instance: &FontInstance) -> bool {
        self.blob == instance.font.data.id()
            && self.index == instance.font.index
            && self.coords == instance.coords
    }
}

fn load_face(instance: &FontInstance, font: &FontRef<'_>) -> Option<CGFont> {
    let bytes: &[u8] = instance.font.data.as_ref();
    let base = if bytes.starts_with(b"ttcf") {
        // The provider constructor cannot select a collection index. Resolve
        // installed faces by PostScript name, but refuse a different face
        // with the same name (e.g. a web font shadowing an installed font).
        let name = font
            .localized_strings(StringId::POSTSCRIPT_NAME)
            .english_or_first()?
            .chars()
            .collect::<String>();
        let face = CGFont::from_name(&CFString::new(&name)).ok()?;
        for tag in [b"head", b"maxp", b"cmap"] {
            let data = face.copy_table_for_tag(u32::from_be_bytes(*tag))?;
            if data.bytes() != font.table_data(Tag::new(tag))?.as_bytes() {
                return None;
            }
        }
        face
    } else {
        // In particular, use the supplied bytes for downloaded fonts.
        let provider = CGDataProvider::from_buffer(Arc::new(instance.font.data.clone()));
        CGFont::from_data_provider(provider).ok()?
    };
    let axes = font.axes();
    if instance.coords.iter().all(|&c| c == 0) {
        return Some(base);
    }
    if axes.len() != instance.coords.len() {
        return None;
    }

    // CGFont takes axis names and design-space values. Invert the font's
    // actual normalization (including avar), then check all axes together.
    // Unsupported coupled or non-monotonic mappings fall back to skrifa.
    let mut settings = Vec::new();
    let mut variations = Vec::new();
    for axis in axes.iter() {
        let target = instance.coords[axis.index()];
        if target == 0 {
            continue;
        }
        let (mut lo, mut hi) = (axis.min_value(), axis.max_value());
        let mut value = axis.default_value();
        for _ in 0..24 {
            value = (lo + hi) * 0.5;
            let normalized = axes.location([(axis.tag(), value)]);
            let actual = normalized.coords()[axis.index()].to_bits();
            if actual == target {
                break;
            }
            if actual < target {
                lo = value;
            } else {
                hi = value;
            }
        }
        let name = font
            .localized_strings(axis.name_id())
            .english_or_first()?
            .chars()
            .collect::<String>();
        settings.push((axis.tag(), value));
        variations.push((CFString::new(&name), CFNumber::from(f64::from(value))));
    }
    if !axes
        .location(settings)
        .coords()
        .iter()
        .map(|v| v.to_bits())
        .eq(instance.coords.iter().copied())
    {
        return None;
    }
    base.create_copy_from_variations(&CFDictionary::from_CFType_pairs(&variations))
        .ok()
}

impl Masks {
    pub(super) fn render(
        &mut self,
        key: GlyphKey,
        instance: &FontInstance,
        offset: Vector,
    ) -> Option<Image> {
        // Keep the existing outline synthesis for faux bold and italic.
        // Bound the temporary 32-bit surface to 4 MiB for large transforms.
        let size = instance.size * key.raster_scale();
        if instance.synthesis != Synthesis::default() || !(1.0..=512.0).contains(&size) {
            return None;
        }
        let font = FontRef::from_index(instance.font.data.as_ref(), instance.font.index).ok()?;
        if !self
            .last
            .as_ref()
            .is_some_and(|face| face.matches(instance))
        {
            self.last = Some(Face {
                blob: instance.font.data.id(),
                index: instance.font.index,
                coords: instance.coords.clone(),
                font: load_face(instance, &font),
            });
        }
        let cg = self.last.as_ref()?.font.as_ref()?;
        let coords: Vec<_> = instance
            .coords
            .iter()
            .copied()
            .map(NormalizedCoord::from_bits)
            .collect();
        let bounds = font
            .glyph_metrics(Size::new(size), coords.as_slice())
            .bounds(GlyphId::new(key.glyph_id))?;

        // Include the fractional device offset and leave room for smoothing.
        let left = (bounds.x_min + offset.x).floor() - 3.0;
        let top = (bounds.y_max + offset.y).ceil() + 3.0;
        let width = (bounds.x_max + offset.x).ceil() - left + 3.0;
        let height = top - (bounds.y_min + offset.y).floor() + 3.0;
        if !(1.0..=1024.0).contains(&width) || !(1.0..=1024.0).contains(&height) {
            return None;
        }
        let mut ctx = CGContext::create_bitmap_context(
            None,
            width as usize,
            height as usize,
            8,
            width as usize * 4,
            &CGColorSpace::create_device_rgb(),
            kCGImageAlphaNoneSkipFirst | kCGBitmapByteOrder32Host,
        );
        ctx.data().fill(255);
        ctx.set_gray_fill_color(0.0, 1.0);
        ctx.set_allows_font_subpixel_quantization(false);
        ctx.set_should_subpixel_quantize_fonts(false);
        ctx.set_allows_font_subpixel_positioning(true);
        ctx.set_should_subpixel_position_fonts(true);
        let smooth = matches!(
            instance.smoothing,
            FontSmoothing::Auto | FontSmoothing::SubpixelAntialiased
        );
        ctx.set_should_antialias(instance.smoothing != FontSmoothing::None);
        ctx.set_allows_font_smoothing(true);
        ctx.set_should_smooth_fonts(smooth);
        ctx.set_font(cg);
        ctx.set_font_size(f64::from(size));
        let pos = CGPoint::new(
            f64::from(offset.x - left),
            f64::from(height - top + offset.y),
        );
        ctx.show_glyphs_at_positions(&[u16::try_from(key.glyph_id).ok()?], &[pos]);
        ctx.flush();
        // Smoothed black on white has a 2.0 transfer curve. Store linear
        // coverage so the GPU can preblend it for each actual text color.
        let data: Vec<_> = ctx
            .data()
            .chunks_exact(4)
            .map(|p| {
                // Unsmoothed Core Graphics pixels already carry the
                // requested grayscale alpha, without outline dilation.
                if !smooth {
                    return 255 - p[1];
                }
                let light = u32::from(p[1]);
                255 - ((light * light + 127) / 255) as u8
            })
            .collect();
        if data.iter().all(|&a| a == 0) {
            return None;
        }
        Some(Image {
            source: Source::Outline,
            content: Content::Mask,
            data,
            placement: Placement {
                left: left as i32,
                top: top as i32,
                width: width as u32,
                height: height as u32,
            },
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxreact_types::render::FontInstanceId;
    use parley::{FontData, fontique::Blob};

    fn glyph() -> (FontInstance, GlyphKey) {
        let bytes =
            include_bytes!("../../../../tests/reftests/cases/r1/_assets/fonts/OxreactVar.ttf");
        let font = FontRef::new(bytes).unwrap();
        let instance = FontInstance {
            font: FontData {
                data: Blob::new(Arc::new(bytes.to_vec())),
                index: 0,
            },
            size: 32.0,
            coords: vec![0],
            synthesis: Synthesis::default(),
            smoothing: crate::FontSmoothing::Auto,
        };
        let key = GlyphKey {
            font: FontInstanceId(1),
            glyph_id: font.charmap().map('I').unwrap().to_u32(),
            phase: [0, 0],
            scale: 1024,
        };
        (instance, key)
    }

    #[test]
    fn supplied_variable_font_keeps_phase_and_does_not_reuse_another_weight() {
        let (mut instance, key) = glyph();
        let mut masks = Masks::default();
        let draw = |masks: &mut Masks, weight| {
            let mut font = instance.clone();
            let face = FontRef::new(font.font.data.as_ref()).unwrap();
            font.coords[0] = face.axes().location([("wght", weight)]).coords()[0].to_bits();
            masks.render(key, &font, Vector::ZERO).unwrap()
        };
        // Reuse one local instance ID across different normalized coordinates.
        let thin = draw(&mut masks, 100.0);
        let thick = draw(&mut masks, 900.0);
        let ink = |mask: &Image| mask.data.iter().map(|&v| u32::from(v)).sum::<u32>();
        assert!(ink(&thick) > ink(&thin));
        assert_eq!(draw(&mut masks, 100.0).data, thin.data);

        let first = masks.render(key, &instance, Vector::ZERO).unwrap();
        let shifted = masks
            .render(
                GlyphKey {
                    phase: [1, 0],
                    ..key
                },
                &instance,
                Vector::new(0.25, 0.0),
            )
            .unwrap();
        assert_ne!(first.data, shifted.data);
        assert_eq!(first.placement.top, shifted.placement.top);
        instance.font.data = Blob::new(Arc::new(instance.font.data.as_ref().to_vec()));
        assert!(!masks.last.as_ref().unwrap().matches(&instance));
        instance.font.index = 1;
        assert!(masks.render(key, &instance, Vector::ZERO).is_none());
    }

    #[test]
    fn unsmoothed_glyphs_publish_final_alpha_without_changing_default_masks() {
        use oxreact_types::render::{BitmapFormat, ResourceUpdate};

        let (mut instance, key) = glyph();
        let mut rasterizer = super::super::GlyphRasterizer::default();
        let mut draw = |smoothing| {
            instance.smoothing = smoothing;
            let ResourceUpdate::PutGlyph { bitmap, .. } = rasterizer.rasterize(key, &instance)
            else {
                panic!("expected glyph");
            };
            bitmap
        };
        let default = draw(FontSmoothing::Auto);
        assert_eq!(default.format, BitmapFormat::R8Coverage);
        let aa = draw(FontSmoothing::Antialiased);
        assert_eq!(aa.format, BitmapFormat::R8Alpha);
        assert!(aa.pixels.iter().any(|a| (1..255).contains(a)));
        let aliased = draw(FontSmoothing::None);
        assert_eq!(aliased.format, BitmapFormat::R8Alpha);
        assert!(aliased.pixels.contains(&255));
        assert!(aliased.pixels.iter().all(|&a| a == 0 || a == 255));
        assert_eq!(draw(FontSmoothing::Auto), default);
    }

    #[test]
    fn synthetic_styles_and_oversized_surfaces_defer_to_the_outline_renderer() {
        let (mut instance, key) = glyph();
        let mut masks = Masks::default();
        instance.synthesis.bold = true;
        assert!(masks.render(key, &instance, Vector::ZERO).is_none());
        instance.synthesis = Synthesis {
            bold: false,
            italic: true,
        };
        assert!(masks.render(key, &instance, Vector::ZERO).is_none());
        instance.synthesis = Synthesis::default();
        instance.size = 1024.0;
        assert!(masks.render(key, &instance, Vector::ZERO).is_none());
    }
}
