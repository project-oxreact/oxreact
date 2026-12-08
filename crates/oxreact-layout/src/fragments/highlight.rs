// SPDX-License-Identifier: MIT
//! Project the committed document range into the existing line paint order.
use std::{
    collections::{BTreeMap, HashMap},
    sync::Arc,
};

use oxreact_mirror::Document;
use oxreact_types::{
    NodeId, Rect,
    fragment::{
        Clip, ClipShape, Edges, Fragment, FragmentContent, FragmentId, FragmentKind, GeometryBox,
        LengthPercentage, PaintColor,
    },
};
use style::{
    properties::{LonghandId, PropertyDeclarationId},
    selector_parser::PseudoElement,
    stylesheets::Origin,
};

use super::Emitter;
use crate::paint;

#[derive(Clone, Copy)]
pub(super) struct Colors {
    pub ink: PaintColor,
    pub background: PaintColor,
    pub inactive_ink: Option<PaintColor>,
    pub inactive_background: Option<PaintColor>,
}

/// Highlight inheritance is per property. An author-set foreground on a
/// nested mark can inherit the parent's highlight background (and vice versa).
pub(super) fn colors(document: &Document, owner: NodeId) -> Colors {
    let mut ink = None;
    let mut background = None;
    let mut authored = false;
    let guard = document.style_lock().read();
    for node in std::iter::successors(Some(owner), |&node| document.flat_parent(node)) {
        let Some(css) = document.pseudo_style(node, PseudoElement::Selection) else {
            continue;
        };
        for rule in css.rules().self_and_ancestors() {
            if rule.cascade_level().origin().origin() != Origin::Author {
                continue;
            }
            let Some(source) = rule.style_source() else {
                continue;
            };
            for decl in source.read(&guard).declarations() {
                match decl.id() {
                    PropertyDeclarationId::Longhand(LonghandId::Color) => {
                        ink.get_or_insert_with(|| paint::color(css.get_color()));
                        authored = true;
                    }
                    PropertyDeclarationId::Longhand(LonghandId::BackgroundColor) => {
                        background.get_or_insert_with(|| {
                            paint::color(
                                &css.get_background()
                                    .background_color
                                    .resolve_to_absolute(css.get_color()),
                            )
                        });
                        authored = true;
                    }
                    _ => {}
                }
            }
        }
        if ink.is_some() && background.is_some() {
            break;
        }
    }
    let normal = document
        .computed_style(owner)
        .map_or(PaintColor::BLACK, |s| paint::color(s.get_color()));
    if authored {
        Colors {
            inactive_ink: None,
            inactive_background: None,
            ink: ink.unwrap_or(normal),
            background: background.unwrap_or(PaintColor::TRANSPARENT),
        }
    } else {
        system_colors(crate::EditingPlatform::default(), normal)
    }
}

fn system_colors(platform: crate::EditingPlatform, normal: PaintColor) -> Colors {
    if platform == crate::EditingPlatform::Mac {
        Colors {
            inactive_ink: None,
            inactive_background: Some(PaintColor::srgb(220. / 255., 220. / 255., 220. / 255., 1.)),
            ink: normal,
            background: PaintColor::srgb(179. / 255., 215. / 255., 254. / 255., 1.),
        }
    } else {
        Colors {
            inactive_ink: Some(PaintColor::srgb(50. / 255., 50. / 255., 50. / 255., 1.)),
            inactive_background: Some(PaintColor::srgb(200. / 255., 200. / 255., 200. / 255., 1.)),
            ink: PaintColor::srgb(1., 1., 1., 1.),
            background: PaintColor::srgb(51. / 255., 103. / 255., 209. / 255., 1.),
        }
    }
}

struct Piece {
    node: NodeId,
    rect: Rect,
    colors: Colors,
}

impl Emitter<'_, '_> {
    pub(super) fn paint_document_selection(&mut self) {
        let Some(sel) = self.document.document_selection() else {
            return;
        };
        if sel.anchor == sel.focus
            || self
                .document
                .focused()
                .is_some_and(|node| self.editing.contains_key(&node))
        {
            return;
        }

        let mut lines = BTreeMap::<FragmentId, Vec<Piece>>::new();
        let mut styles = HashMap::new();
        for span in self
            .flows
            .selection_spans(self.document, sel.anchor, sel.focus)
        {
            let owner = if self.document.is_text(span.node) {
                self.document.flat_parent(span.node).unwrap_or(span.node)
            } else {
                span.node
            };
            let colors = *styles
                .entry(owner)
                .or_insert_with(|| colors(self.document, owner));
            span.pieces(&mut |line, rect| {
                if rect.size.width > 0. {
                    lines.entry(line).or_default().push(Piece {
                        node: span.node,
                        rect,
                        colors,
                    });
                }
            });
        }
        for (line, mut pieces) in lines {
            pieces.sort_by(|a, b| a.rect.origin.x.total_cmp(&b.rect.origin.x));
            let old = std::mem::take(&mut self.nodes.get_mut(&line).unwrap().children);
            let mut children = Vec::new();
            let mut backgrounds = Vec::new();
            for part in &pieces {
                if part.colors.background.alpha == 0. {
                    continue;
                }
                let owner = self.document.flat_parent(part.node).unwrap_or(part.node);
                if let Some(css) = self.document.computed_style(owner) {
                    backgrounds.push(self.edit_rectangle(
                        part.node,
                        line,
                        part.rect,
                        part.colors.background,
                        part.colors.inactive_background,
                        &css,
                    ));
                }
            }
            for &id in &old {
                // Inline background/border slices precede the line's text.
                if self.nodes[&id].kind != FragmentKind::Box {
                    children.append(&mut backgrounds);
                }
                children.push(id);
                if self.nodes[&id].kind == FragmentKind::Text {
                    self.color_selected_text(id, &pieces, &mut children);
                }
            }
            children.append(&mut backgrounds);
            self.nodes.get_mut(&line).unwrap().children = children.into_boxed_slice();
        }
    }

    fn color_selected_text(
        &mut self,
        id: FragmentId,
        pieces: &[Piece],
        children: &mut Vec<FragmentId>,
    ) {
        let text = &self.nodes[&id];
        let FragmentContent::Text(runs) = &text.content else {
            return;
        };
        let left = text.border_box.origin.x;
        let right = text.border_box.max_x();
        let normal = text.style.art.color;
        let mut bands = Vec::new();
        let mut x = left;
        for piece in pieces {
            if !runs
                .iter()
                .any(|r| r.source_ranges.iter().any(|s| s.node == piece.node))
            {
                continue;
            }
            let start = x.max(piece.rect.origin.x);
            let end = right.min(piece.rect.max_x());
            if start >= end {
                continue;
            }
            if x < start {
                bands.push((x, start, normal, None));
            }
            bands.push((start, end, piece.colors.ink, piece.colors.inactive_ink));
            x = end;
        }
        if bands.is_empty() {
            return;
        }
        if x < right {
            bands.push((x, right, normal, None));
        }

        // Clip the ink of a shared glyph (e.g. a ligature) at the selected
        // advance. Partition both colors so translucent ink is drawn once.
        if bands.len() == 1 {
            let art = &mut Arc::make_mut(&mut self.nodes.get_mut(&id).unwrap().style).art;
            art.color = bands[0].2;
            art.inactive_selection_color = bands[0].3;
            return;
        }
        let template = text.clone();
        for (index, (start, end, color, inactive)) in bands.into_iter().enumerate() {
            let mut part = template.clone();
            if index != 0 {
                part.id = self.identify(part.owner, FragmentKind::Text);
                children.push(part.id);
            }
            clip_ink(&mut part, start, end, color, inactive);
            self.nodes.insert(part.id, part);
        }
    }
}

fn clip_ink(
    part: &mut Fragment,
    start: f32,
    end: f32,
    color: PaintColor,
    inactive: Option<PaintColor>,
) {
    let style = Arc::make_mut(&mut part.style);
    style.art.color = color;
    style.art.inactive_selection_color = inactive;
    // Text hit testing remains backed by the line's original source map.
    let mut edges = Edges::<LengthPercentage>::default();
    edges.left.px = start - part.border_box.origin.x;
    edges.right.px = part.border_box.max_x() - end;
    style.properties.clip = Some(Clip {
        reference_box: GeometryBox::Border,
        shape: ClipShape::Inset {
            edges,
            radii: Default::default(),
        },
    });
}

#[cfg(test)]
mod tests {
    use super::{PaintColor, system_colors};
    use crate::EditingPlatform;

    #[test]
    fn default_highlight_uses_the_mac_text_color_and_the_unix_selection_ink() {
        let normal = PaintColor::srgb(8. / 255., 23. / 255., 36. / 255., 1.);
        let mac = system_colors(EditingPlatform::Mac, normal);
        assert_eq!(mac.ink, normal);
        assert_eq!(mac.inactive_ink, None);
        assert_eq!(
            mac.inactive_background.unwrap().components,
            [220. / 255.; 3]
        );
        assert_eq!(
            mac.background,
            PaintColor::srgb(179. / 255., 215. / 255., 254. / 255., 1.)
        );
        let unix = system_colors(EditingPlatform::Unix, normal);
        assert_eq!(unix.inactive_ink.unwrap().components, [50. / 255.; 3]);
        assert_eq!(
            unix.inactive_background.unwrap().components,
            [200. / 255.; 3]
        );
        assert_eq!(unix.ink, PaintColor::srgb(1., 1., 1., 1.));
        assert_eq!(
            unix.background,
            PaintColor::srgb(51. / 255., 103. / 255., 209. / 255., 1.)
        );
    }
}
