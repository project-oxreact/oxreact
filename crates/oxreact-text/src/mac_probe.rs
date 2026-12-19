// SPDX-License-Identifier: MIT
//! Native-only investigation of Core Graphics grayscale mask generation.
use crate::{FontInstance, Synthesis};
use core_foundation::{dictionary::CFDictionary, number::CFNumber, string::CFString};
use core_graphics::{
    base::{kCGBitmapByteOrder32Host, kCGImageAlphaNoneSkipFirst},
    color_space::CGColorSpace,
    context::CGContext,
    data_provider::CGDataProvider,
    font::CGFont,
    geometry::CGPoint,
};
use oxreact_types::render::{FontInstanceId, GlyphKey};
use skrifa::{
    FontRef, GlyphId, MetadataProvider,
    instance::{NormalizedCoord, Size},
    string::StringId,
};
use std::{cell::RefCell, collections::HashMap, sync::Arc};
use swash::{
    scale::{
        Source,
        image::{Content, Image},
    },
    zeno::{Placement, Vector},
};

thread_local! {
    static FONTS: RefCell<HashMap<(u64, FontInstanceId), CGFont>> = RefCell::new(HashMap::new());
}

fn face(instance: &FontInstance, font: &FontRef<'_>) -> Option<CGFont> {
    let postscript = font
        .localized_strings(StringId::POSTSCRIPT_NAME)
        .english_or_first()?
        .chars()
        .collect::<String>();
    let bytes: &[u8] = instance.font.data.as_ref();
    let base = if bytes.starts_with(b"ttcf") {
        CGFont::from_name(&CFString::new(&postscript)).ok()?
    } else {
        CGFont::from_data_provider(CGDataProvider::from_buffer(Arc::new(
            instance.font.data.clone(),
        )))
        .ok()?
    };
    let axes = font.axes();
    let mut variations = Vec::new();
    for axis in axes.iter() {
        let target = *instance.coords.get(axis.index()).unwrap_or(&0);
        if target == 0 {
            continue;
        }
        // Invert the actual font's fvar + avar mapping, including nonlinear axes.
        let (mut lo, mut hi) = (axis.min_value(), axis.max_value());
        for _ in 0..22 {
            let mid = (lo + hi) * 0.5;
            let normalized = axes.location([(axis.tag(), mid)]);
            let actual = normalized.coords()[axis.index()].to_bits();
            if actual == target {
                lo = mid;
                hi = mid;
                break;
            }
            if actual < target {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        let name = font
            .localized_strings(axis.name_id())
            .english_or_first()?
            .chars()
            .collect::<String>();
        let value = (lo + hi) * 0.5;
        eprintln!("mac-text {postscript} {name}={value} normalized={target}");
        variations.push((CFString::new(&name), CFNumber::from(f64::from(value))));
    }
    if variations.is_empty() {
        Some(base)
    } else {
        base.create_copy_from_variations(&CFDictionary::from_CFType_pairs(&variations))
            .ok()
    }
}

pub(crate) fn render(key: GlyphKey, instance: &FontInstance, offset: Vector) -> Option<Image> {
    let mode = std::env::var("OXREACT_MAC_TEXT").ok()?;
    if !mode.starts_with("core") || instance.synthesis != Synthesis::default() {
        return None;
    }
    let font = FontRef::from_index(instance.font.data.as_ref(), instance.font.index).ok()?;
    let size = instance.size * key.raster_scale();
    if !(1.0..=512.0).contains(&size) {
        return None;
    }
    let coords = instance
        .coords
        .iter()
        .copied()
        .map(NormalizedCoord::from_bits)
        .collect::<Vec<_>>();
    let bounds = font
        .glyph_metrics(Size::new(size), coords.as_slice())
        .bounds(GlyphId::new(key.glyph_id))?;
    let left = (bounds.x_min + offset.x).floor() as i32 - 3;
    let top = (bounds.y_max + offset.y).ceil() as i32 + 3;
    let width = (bounds.x_max + offset.x).ceil() as i32 - left + 3;
    let height = top - (bounds.y_min + offset.y).floor() as i32 + 3;
    if !(1..=1024).contains(&width) || !(1..=1024).contains(&height) {
        return None;
    }
    let cg = FONTS.with(|slot| {
        let mut fonts = slot.borrow_mut();
        let id = (instance.font.data.id(), key.font);
        if let Some(f) = fonts.get(&id) {
            return Some(f.clone());
        }
        let cg = face(instance, &font)?;
        if fonts.len() >= 16 {
            fonts.clear();
        }
        fonts.insert(id, cg.clone());
        Some(cg)
    })?;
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
    ctx.set_should_antialias(true);
    ctx.set_allows_font_smoothing(true);
    ctx.set_should_smooth_fonts(mode != "core-unsmoothed");
    ctx.set_font(&cg);
    ctx.set_font_size(f64::from(size));
    let pos = CGPoint::new(
        f64::from(offset.x) - f64::from(left),
        f64::from(height - top) + f64::from(offset.y),
    );
    ctx.show_glyphs_at_positions(&[u16::try_from(key.glyph_id).ok()?], &[pos]);
    ctx.flush();
    let data = ctx
        .data()
        .chunks_exact(4)
        .map(|p| {
            let light = u32::from(p[1]);
            if mode == "core-raw" || mode == "core-unsmoothed" {
                255 - p[1]
            } else {
                255 - ((light * light + 127) / 255) as u8
            }
        })
        .collect();
    Some(Image {
        source: Source::Outline,
        content: Content::Mask,
        data,
        placement: Placement {
            left,
            top,
            width: width as u32,
            height: height as u32,
        },
    })
}
