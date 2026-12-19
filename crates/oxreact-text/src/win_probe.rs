// SPDX-License-Identifier: MIT
//! Isolated Windows experiment. Keep production shaping and atlas placement.
use crate::{FontInstance, Synthesis};
use font_kit::{
    canvas::{Canvas, Format, RasterizationOptions},
    hinting::HintingOptions,
    loaders::directwrite::Font,
};
use oxreact_types::render::GlyphKey;
use pathfinder_geometry::{transform2d::Transform2F, vector::Vector2F};
use std::{cell::RefCell, collections::HashMap, sync::Arc};
use swash::{
    scale::{
        Source,
        image::{Content, Image},
    },
    zeno::{Placement, Vector},
};

thread_local! {
    static FACES: RefCell<HashMap<(u64, u32), Font>> = RefCell::new(HashMap::new());
}

pub(crate) fn render(
    key: GlyphKey,
    instance: &FontInstance,
    offset: Vector,
    mode: &str,
) -> Option<Image> {
    let size = instance.size * key.raster_scale();
    let bytes: &[u8] = instance.font.data.as_ref();
    // A custom DirectWrite collection enumerates by family. Do not assume a
    // collection index, variation or synthesized face has been reproduced.
    if instance.synthesis != Synthesis::default()
        || instance.coords.iter().any(|&n| n != 0)
        || instance.font.index != 0
        || bytes.starts_with(b"ttcf")
        || bytes.len() > 16 * 1024 * 1024
        || !(1.0..=512.0).contains(&size)
        || key.glyph_id > u32::from(u16::MAX)
    {
        return None;
    }
    FACES.with(|slot| {
        let mut faces = slot.borrow_mut();
        let id = (instance.font.data.id(), instance.font.index);
        if !faces.contains_key(&id) {
            if faces.len() >= 12 {
                faces.clear();
            }
            let face = Font::from_bytes(Arc::new(bytes.to_vec()), instance.font.index).ok()?;
            eprintln!("win-text {mode} DirectWrite {:?}", face.postscript_name());
            faces.insert(id, face);
        }
        let face = faces.get(&id)?;
        let hinting = HintingOptions::Vertical(size);
        let aa = RasterizationOptions::SubpixelAa;
        let dx = offset.x;
        let dy = -offset.y;
        let origin = Transform2F::from_translation(Vector2F::new(dx, dy));
        let bounds = face
            .raster_bounds(key.glyph_id, size, origin, hinting, aa)
            .ok()?;
        let (width, height) = (bounds.width(), bounds.height());
        if !(0..=1024).contains(&width) || !(0..=1024).contains(&height) {
            return None;
        }
        let left = bounds.origin().x();
        let top = bounds.origin().y().checked_neg()?;
        let shifted =
            Transform2F::from_translation(Vector2F::new(dx - left as f32, dy + top as f32));
        let mut canvas = Canvas::new(bounds.size(), Format::Rgb24);
        if width != 0 && height != 0 {
            face.rasterize_glyph(&mut canvas, key.glyph_id, size, shifted, hinting, aa)
                .ok()?;
        }
        // font-kit exposes DirectWrite NATURAL three-channel coverage.
        // Compare the center sample to a neutral average without introducing
        // any LCD color fringes into the grayscale coverage atlas.
        let data = canvas
            .pixels
            .chunks_exact(3)
            .map(|rgb| {
                if mode.starts_with("dwrite-center") {
                    rgb[1]
                } else {
                    ((u16::from(rgb[0]) + u16::from(rgb[1]) + u16::from(rgb[2]) + 1) / 3) as u8
                }
            })
            .collect();
        Some(Image {
            source: Source::Outline,
            content: Content::Mask,
            placement: Placement {
                left,
                top,
                width: width as u32,
                height: height as u32,
            },
            data,
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxreact_types::render::FontInstanceId;
    use parley::{FontData, fontique::Blob};
    use skrifa::{FontRef, MetadataProvider};

    #[test]
    fn directwrite_probe_rasterizes_bundled_outlines_at_fractional_origins() {
        let bytes = wuff::decompress_woff2(include_bytes!(
            "../../../tests/reftests/cases/r1/_assets/fonts/LiberationSans-Regular.woff2"
        ))
        .unwrap();
        let glyph_id = FontRef::new(&bytes)
            .unwrap()
            .charmap()
            .map('A')
            .unwrap()
            .to_u32();
        let instance = FontInstance {
            font: FontData {
                data: Blob::new(Arc::new(bytes)),
                index: 0,
            },
            size: 16.0,
            coords: Vec::new(),
            synthesis: Synthesis::default(),
        };
        let mut masks = Vec::new();
        for phase in [0, 2] {
            let key = GlyphKey {
                font: FontInstanceId(1),
                glyph_id,
                phase: [phase, 0],
                scale: 1024,
            };
            let offset = Vector::new(f32::from(phase) * 0.25, 0.0);
            let mask = render(key, &instance, offset, "dwrite").unwrap();
            let p = mask.placement;
            assert!(p.top > 0 && p.width > 0 && p.height > 0);
            assert_eq!(mask.data.len(), (p.width * p.height) as usize);
            assert!(mask.data.iter().any(|&alpha| alpha > 0 && alpha < 255));
            masks.push(mask.data);
        }
        assert_ne!(masks[0], masks[1]);
    }
}
