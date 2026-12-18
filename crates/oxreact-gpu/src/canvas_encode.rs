// SPDX-License-Identifier: MIT
//! Encode the same straight RGBA snapshot for either JavaScript engine.

use crate::CanvasPixels;
use image::{
    ExtendedColorType, ImageEncoder,
    codecs::{jpeg::JpegEncoder, png::PngEncoder, webp::WebPEncoder},
};

impl CanvasPixels {
    /// JPEG flattens transparent pixels onto black. PNG and WebP preserve alpha.
    pub fn encode(self, mime: &str, quality: Option<f64>) -> Result<Vec<u8>, String> {
        let Self {
            size: [width, height],
            rgba,
        } = self;
        let expected = (width as usize)
            .checked_mul(height as usize)
            .and_then(|n| n.checked_mul(4));
        if expected != Some(rgba.len()) {
            return Err("invalid canvas pixel buffer length".into());
        }
        if width == 0 || height == 0 {
            return Err("cannot encode an empty canvas".into());
        }
        let mut bytes = Vec::new();
        match mime {
            "image/jpeg" => {
                let quality = quality
                    .filter(|value| (0.0..=1.0).contains(value))
                    .unwrap_or(0.92);
                let rgb: Vec<_> = rgba
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .flat_map(|&[red, green, blue, alpha]| {
                        [red, green, blue].map(|channel| {
                            ((u16::from(channel) * u16::from(alpha) + 127) / 255) as u8
                        })
                    })
                    .collect();
                JpegEncoder::new_with_quality(&mut bytes, (quality * 100.0).round() as u8).encode(
                    &rgb,
                    width,
                    height,
                    ExtendedColorType::Rgb8,
                )
            }
            "image/webp" => WebPEncoder::new_lossless(&mut bytes).write_image(
                &rgba,
                width,
                height,
                ExtendedColorType::Rgba8,
            ),
            _ => PngEncoder::new(&mut bytes).write_image(
                &rgba,
                width,
                height,
                ExtendedColorType::Rgba8,
            ),
        }
        .map_err(|error| format!("canvas encode: {error}"))?;
        Ok(bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_malformed_readback_before_encoding() {
        for size in [[2, 2], [u32::MAX, u32::MAX], [0, 0]] {
            assert!(
                CanvasPixels { size, rgba: vec![] }
                    .encode("image/png", None)
                    .is_err()
            );
        }
    }
}
