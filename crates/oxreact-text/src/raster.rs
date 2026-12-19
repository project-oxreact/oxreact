// SPDX-License-Identifier: MIT

use oxreact_types::render::{Bitmap, BitmapFormat, GlyphKey, ResourceUpdate};
use swash::{
    FontRef,
    scale::{Render, ScaleContext, Source, StrikeWith, image::Content},
    zeno::{Format, Transform, Vector},
};

use crate::{FontInstance, FontSmoothing, Synthesis, outline::GrayOutlines};

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "windows")]
mod windows;

#[derive(Default)]
pub struct GlyphRasterizer {
    context: ScaleContext,
    outlines: GrayOutlines,
    #[cfg(target_os = "macos")]
    masks: macos::Masks,
    #[cfg(target_os = "windows")]
    masks: windows::Masks,
}

impl std::fmt::Debug for GlyphRasterizer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GlyphRasterizer").finish_non_exhaustive()
    }
}

impl GlyphRasterizer {
    pub fn rasterize(&mut self, key: GlyphKey, instance: &FontInstance) -> ResourceUpdate {
        let image = u16::try_from(key.glyph_id)
            .ok()
            .and_then(|glyph| {
                let font =
                    FontRef::from_index(instance.font.data.as_ref(), instance.font.index as usize)?;
                let size = instance.size * key.raster_scale();
                let mut scaler = self
                    .context
                    .builder(font)
                    .size(size)
                    .hint(true)
                    .normalized_coords(instance.coords.iter().copied())
                    .build();
                // Swash's outline y axis points up. The device y axis points down.
                let offset = Vector::new(
                    f32::from(key.phase[0]) * 0.25,
                    f32::from(key.phase[1]) * -0.25,
                );
                Render::new(&[
                    Source::ColorOutline(0),
                    Source::ColorBitmap(StrikeWith::BestFit),
                ])
                .offset(offset)
                .render(&mut scaler, glyph)
                .or_else(|| {
                    #[cfg(any(target_os = "macos", target_os = "windows"))]
                    if let Some(mask) = self.masks.render(key, instance, offset) {
                        return Some(mask);
                    }
                    self.outlines.render(key, instance, offset)
                })
                .or_else(|| {
                    // Swash emboldens as FreeType does, growing the outline
                    // up and to the right by twice the strength; shift it
                    // back to grow it evenly, as Skia's fake bold does. It
                    // slants after emboldening, a little unlike Chromium.
                    let synthesis = instance.synthesis;
                    let half = if synthesis.bold {
                        crate::outline::fake_bold_width(instance.size) * key.raster_scale() / 2.0
                    } else {
                        0.0
                    };
                    let skew = if synthesis.italic {
                        crate::outline::FAKE_ITALIC_SKEW
                    } else {
                        0.0
                    };
                    Render::new(&[Source::Outline, Source::Bitmap(StrikeWith::BestFit)])
                        .format(Format::Alpha)
                        .embolden(half)
                        .transform((synthesis != Synthesis::default()).then(|| {
                            Transform::new(1.0, 0.0, skew, 1.0, -half - skew * half, -half)
                        }))
                        .offset(offset)
                        .render(&mut scaler, glyph)
                })
            })
            .unwrap_or_default();
        let placement = image.placement;
        let mask_format = if cfg!(target_os = "macos")
            && matches!(
                instance.smoothing,
                FontSmoothing::Antialiased | FontSmoothing::None
            ) {
            BitmapFormat::R8Alpha
        } else {
            BitmapFormat::R8Coverage
        };
        let (format, channels, mut data) = match image.content {
            Content::Color => (BitmapFormat::Rgba8SrgbPremultiplied, 4, image.data),
            Content::Mask => (mask_format, 1, image.data),
            Content::SubpixelMask => (
                mask_format,
                1,
                image
                    .data
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .map(|pixel| pixel[3])
                    .collect(),
            ),
        };
        // The portable outline fallback still produces fractional alpha.
        if format == BitmapFormat::R8Alpha && instance.smoothing == FontSmoothing::None {
            for alpha in &mut data {
                *alpha = if *alpha >= 128 { 255 } else { 0 };
            }
        }
        // Color bitmaps can have RGB in transparent pixels. Normalize their RGBA
        // to the premultiplied representation expected by the resource stream.
        if matches!(image.source, Source::ColorBitmap(_)) {
            oxreact_assets::premultiply_rgba(&mut data);
        }
        ResourceUpdate::PutGlyph {
            key,
            bitmap: Bitmap {
                size: [placement.width, placement.height],
                stride: placement.width * channels,
                format,
                pixels: data.into(),
            },
            bearing: [placement.left, placement.top],
        }
    }
}
