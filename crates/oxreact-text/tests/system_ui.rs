// SPDX-License-Identifier: MIT
//! Print the actual Parley face for comparison with the Chromium font probe.
//! Run with --ignored --nocapture on hosts with desktop fonts installed.

use std::borrow::Cow;

use oxreact_text::Fonts;
use parley::{
    FontFamily, FontFamilyName, FontVariation, FontVariations, FontWeight, GenericFamily,
    TextStyle, setting::Tag,
};
use skrifa::{FontRef, MetadataProvider, string::StringId};

#[test]
#[ignore = "diagnostic requiring a host system-ui font and Latin glyphs"]
fn system_ui_faces() {
    let mut fonts = Fonts::default();
    let ids: Vec<_> = fonts
        .context
        .collection
        .generic_families(GenericFamily::SystemUi)
        .take(4)
        .collect();
    let names: Vec<_> = ids
        .iter()
        .filter_map(|id| fonts.context.collection.family_name(*id).map(str::to_owned))
        .collect();
    println!("system-ui candidates {names:?}");
    assert!(!names.is_empty(), "no system-ui family mapping");
    for (size, weight, text) in [
        (11., 600., "DEBUG INFO WARN"),
        (12., 400., "14:22:00"),
        (12., 600., "scheduler"),
        (13., 400., "Compacted segment #9951"),
        (18., 700., "System Logs"),
    ] {
        let style = TextStyle {
            font_family: FontFamily::Single(FontFamilyName::Generic(GenericFamily::SystemUi)),
            font_size: size,
            font_weight: FontWeight::new(weight),
            font_variations: FontVariations::List(Cow::Owned(vec![FontVariation {
                tag: Tag::new(b"opsz"),
                value: size,
            }])),
            ..TextStyle::default()
        };
        let mut builder = fonts
            .layout
            .style_run_builder(&mut fonts.context, text, 1., false);
        let id = builder.push_style(style);
        builder.push_style_run(id, 0..text.len());
        let mut layout = builder.build(text);
        layout.break_all_lines(None);
        let width = layout.full_width();
        assert!(width.is_finite() && width > 0.);
        let line = layout.lines().next().unwrap();
        let mut runs = 0;
        for run in line.runs() {
            let data = run.font();
            let font = FontRef::from_index(data.data.as_ref(), data.index).unwrap();
            let name: String = font
                .localized_strings(StringId::POSTSCRIPT_NAME)
                .english_or_first()
                .expect("missing PostScript name")
                .chars()
                .collect();
            println!(
                "{weight} {size}px {text:?} width={width} face={name:?} coords={:?} synthesis={:?}",
                run.normalized_coords(),
                run.synthesis()
            );
            runs += 1;
        }
        assert!(runs > 0, "no shaped run for {text:?}");
    }
}
