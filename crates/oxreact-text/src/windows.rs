// SPDX-License-Identifier: MIT
//! Weight matching for installed Windows fonts.

use crate::TextBrush;
use parley::fontique::{Attributes, FontInfo, FontWeight, QueryFamily, SourceKind};
use parley::{FontContext, FontFamily, FontFamilyName, TextStyle};

pub(super) fn installed_style(
    context: &mut FontContext,
    text: &str,
    mut style: TextStyle<'static, 'static, TextBrush>,
) -> TextStyle<'static, 'static, TextBrush> {
    let families = match &style.font_family {
        FontFamily::Single(name) => std::slice::from_ref(name),
        FontFamily::List(names) => names.as_ref(),
        FontFamily::Source(_) => return style,
    };
    let queries = families.iter().map(|name| match name {
        FontFamilyName::Generic(family) => QueryFamily::Generic(*family),
        FontFamilyName::Named(name) => QueryFamily::Named(name),
    });
    let attributes = Attributes::new(style.font_width, style.font_style, style.font_weight);
    style.font_weight = installed_weight(context, queries, attributes, text);
    style
}

/// Between regular and bold, Chromium on Windows picks the nearer
/// installed weight and breaks a tie towards the heavier face. CSS
/// matching instead has a fixed boundary at 500. For example, a 500
/// request gets semibold in Segoe UI and regular in Arial.
pub(super) fn installed_weight<'a>(
    context: &mut FontContext,
    families: impl IntoIterator<Item = QueryFamily<'a>>,
    attributes: Attributes,
    text: &str,
) -> FontWeight {
    let Attributes {
        width,
        style,
        weight,
    } = attributes;
    if weight <= FontWeight::NORMAL || weight >= FontWeight::BOLD {
        return weight;
    }
    let collection = &mut context.collection;
    let Some(family) = families.into_iter().find_map(|family| {
        let id = match family {
            QueryFamily::Id(id) => id,
            QueryFamily::Named(name) => collection.family_id(name)?,
            QueryFamily::Generic(generic) => collection.generic_families(generic).next()?,
        };
        collection.family(id)
    }) else {
        return weight;
    };
    let mut lighter = None;
    let mut heavier = None;
    for font in family
        .fonts()
        .iter()
        .filter(|f| f.width() == width && f.style() == style)
    {
        if !matches!(font.source().kind(), SourceKind::Path(_)) || font.has_weight_axis() {
            return weight;
        }
        let w = font.weight();
        if w == weight {
            return weight;
        }
        if w < weight && lighter.is_none_or(|prev: &FontInfo| w > prev.weight()) {
            lighter = Some(font);
        }
        if w > weight && heavier.is_none_or(|prev: &FontInfo| w < prev.weight()) {
            heavier = Some(font);
        }
    }
    let (Some(lower), Some(upper)) = (lighter, heavier) else {
        return weight;
    };
    if lower.weight() < FontWeight::NORMAL || upper.weight() > FontWeight::BOLD {
        return weight;
    }
    let face = if weight.value() - lower.weight().value() < upper.weight().value() - weight.value()
    {
        lower
    } else {
        upper
    };
    // The weight of a Parley style also applies to fallback families.
    // Only change it when the selected face can render the whole run.
    if let Some(data) = face.load(Some(&mut context.source_cache))
        && let Some(map) = face.charmap_index().charmap(data.data())
        && text
            .chars()
            .all(|ch| map.map(ch).is_some_and(|glyph| glyph != 0))
    {
        return face.weight();
    }
    weight
}

#[cfg(test)]
mod tests {
    use super::*;
    use parley::fontique::{Blob, FontInfoOverride, GenericFamily};
    use std::sync::Arc;

    #[test]
    fn web_faces_keep_css_matching_even_with_an_installed_fallback() {
        let mut context = FontContext::new();
        let font = include_bytes!(
            "../../../tests/reftests/cases/r1/_assets/fonts/LiberationMono-Regular.ttf"
        );
        for weight in [FontWeight::NORMAL, FontWeight::SEMI_BOLD] {
            let registered = context.collection.register_fonts(
                Blob::new(Arc::new(font.to_vec())),
                Some(FontInfoOverride {
                    family_name: Some("Test Web Face"),
                    weight: Some(weight),
                    ..Default::default()
                }),
            );
            assert!(!registered.is_empty());
        }
        let style = TextStyle {
            font_family: FontFamily::List(
                vec![
                    FontFamilyName::named("Test Web Face"),
                    FontFamilyName::Generic(GenericFamily::SystemUi),
                ]
                .into(),
            ),
            font_weight: FontWeight::MEDIUM,
            ..TextStyle::default()
        };
        assert_eq!(
            installed_style(&mut context, "Sample", style).font_weight,
            FontWeight::MEDIUM
        );
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn installed_regular_and_bold_split_at_the_midpoint() {
        let mut context = FontContext::new();
        for (request, expected) in [(500., 400.), (501., 400.), (549., 400.), (550., 700.)] {
            let style = TextStyle {
                font_family: FontFamily::named("Arial"),
                font_weight: FontWeight::new(request),
                ..TextStyle::default()
            };
            assert_eq!(
                installed_style(&mut context, "Sample", style)
                    .font_weight
                    .value(),
                expected
            );
        }
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn system_ui_medium_uses_semibold_only_for_covered_runs() {
        let mut fonts = crate::Fonts::default();
        let mut resolve = |text, weight| {
            let style = TextStyle {
                font_family: FontFamily::List(
                    vec![
                        FontFamilyName::named("Missing UI Family"),
                        FontFamilyName::Generic(GenericFamily::SystemUi),
                    ]
                    .into(),
                ),
                font_weight: weight,
                ..TextStyle::default()
            };
            fonts.with_web_fonts(text, style).font_weight
        };
        assert_eq!(resolve("Sample", FontWeight::MEDIUM), FontWeight::SEMI_BOLD);
        assert_eq!(resolve("Sample", FontWeight::NORMAL), FontWeight::NORMAL);
        assert_eq!(
            resolve("Sample", FontWeight::new(499.0)),
            FontWeight::NORMAL
        );
        assert_eq!(
            resolve("Sample\u{10ffff}", FontWeight::MEDIUM),
            FontWeight::MEDIUM
        );
    }
}
