// SPDX-License-Identifier: MIT
//! Reserve physical scrollbar gutters before fragments are emitted.
use std::rc::Rc;

use squark_mirror::Document;
use squark_style::Cascade;
use squark_types::{Size, engine::ScrollbarTheme, fragment::Edges};
use style::{
    selector_parser::{PseudoElement, ScrollbarState},
    values::{
        generics::ui::ScrollbarColor,
        specified::{box_::ScrollbarGutter, ui::ScrollbarWidth},
    },
};
use taffy::{
    AvailableSpace, BoxSizing, Dimension, LengthPercentage, ResolveOrZero,
    style::ExpandedLengthPercentage,
};

use crate::{
    BoxNode, BoxTree, Content, Id,
    css::stylo::{CSSPixelLength, FlexBasis, MaxSize, Overflow, Size as CssSize},
};

fn constrained_size(
    size: &CssSize,
    min: &CssSize,
    max: &MaxSize,
    basis: Option<f32>,
    auto: f32,
) -> f32 {
    let resolve = |value: &crate::css::stylo::LengthPercentage| {
        value
            .to_length()
            .map(|px| px.px())
            .or_else(|| basis.map(|basis| value.resolve(CSSPixelLength::new(basis)).px()))
    };
    let length = |size: &CssSize| match size {
        CssSize::LengthPercentage(value) => resolve(&value.0),
        _ => None,
    };
    let max = match max {
        MaxSize::LengthPercentage(value) => resolve(&value.0),
        _ => None,
    };
    length(size)
        .unwrap_or(auto)
        .min(max.unwrap_or(f32::INFINITY))
        .max(length(min).unwrap_or(0.0))
}

struct Candidate {
    id: Id,
    border: taffy::Rect<LengthPercentage>,
    row_flex_item: bool,
    vertical: f32,
    horizontal: f32,
    both_edges: bool,
}

impl Candidate {
    fn new(
        id: Id,
        node: &BoxNode,
        document: &Document,
        cascade: &Cascade<'_>,
        theme: ScrollbarTheme,
        row_flex_item: bool,
    ) -> Option<Self> {
        let css = node.css.as_ref()?;
        if !matches!(node.content, Content::Container) || node.anonymous {
            return None;
        }
        let x = *css.get_overflow_x();
        let y = *css.get_overflow_y();
        let stable = css.get_scrollbar_gutter().contains(ScrollbarGutter::STABLE);
        let eligible = |axis| matches!(axis, Overflow::Auto | Overflow::Scroll);
        if !(eligible(x) || eligible(y) || stable && y == Overflow::Hidden) {
            return None;
        }
        // The viewport consumes propagated overflow in a separate layout path.
        if document.parent(node.owner) == Some(document.root())
            || (document.html_element(node.owner) == Some("body")
                && document
                    .parent(node.owner)
                    .and_then(|parent| document.computed_style(parent))
                    .is_some_and(|root| {
                        *root.get_overflow_x() == Overflow::Visible
                            && *root.get_overflow_y() == Overflow::Visible
                    }))
        {
            return None;
        }
        let width = *css.get_scrollbar_width();
        if width == ScrollbarWidth::None {
            return None;
        }
        let standard = theme.gutter(width == ScrollbarWidth::Thin);
        // Chromium selects custom scrollbars from rules matching the base
        // part before it instantiates either axis or gives it state.
        let custom = width == ScrollbarWidth::Auto
            && matches!(css.get_scrollbar_color(), ScrollbarColor::Auto)
            && cascade
                .scrollbar_style(document, node.owner, &PseudoElement::WebkitScrollbar, &[])
                .is_some();
        let thickness = |axis| {
            if !custom {
                return standard;
            }
            let Some(part) = cascade.scrollbar_style(
                document,
                node.owner,
                &PseudoElement::WebkitScrollbar,
                &[axis, ScrollbarState::Enabled],
            ) else {
                return standard;
            };
            if part.get_display().is_none() {
                return 0.0;
            }
            let pos = part.get_position();
            let (size, min, max) = if axis == ScrollbarState::Vertical {
                (&pos.width, &pos.min_width, &pos.max_width)
            } else {
                (&pos.height, &pos.min_height, &pos.max_height)
            };
            // Blink resolves scrollbar part percentages with a zero basis.
            let auto = if theme == ScrollbarTheme::MacOverlay {
                16.0
            } else {
                standard
            };
            constrained_size(size, min, max, Some(0.0), auto).trunc()
        };
        let vertical = thickness(ScrollbarState::Vertical);
        let horizontal = thickness(ScrollbarState::Horizontal);
        (vertical > 0.0 || horizontal > 0.0).then(|| Self {
            id,
            border: node.style.border,
            row_flex_item,
            vertical,
            horizontal,
            both_edges: css
                .get_scrollbar_gutter()
                .contains(ScrollbarGutter::BOTH_EDGES),
        })
    }

    fn edges(&self, tree: &BoxTree<'_>, parent: Option<usize>, measure: bool) -> Edges<f32> {
        let node = &tree[self.id];
        let css = node.css.as_ref().unwrap();
        let (x, y) = (*css.get_overflow_x(), *css.get_overflow_y());
        let layout = &node.layout;
        let rect = tree.overflow_rect(self.id);
        let port = layout.size - layout.border.sum_axes();
        let stable = css.get_scrollbar_gutter().contains(ScrollbarGutter::STABLE);
        let vertical = y == Overflow::Scroll
            || stable && y.is_scrollable()
            || measure
                && y == Overflow::Auto
                && (rect.top < 0.0 || rect.bottom > port.height + 0.001);
        let horizontal = x == Overflow::Scroll
            || measure
                && x == Overflow::Auto
                && (rect.left < -0.001 || rect.right > port.width + 0.001);
        let rtl = node.style.direction == taffy::Direction::Rtl;
        let mut edges = node.gutter;
        if vertical {
            if rtl || self.both_edges {
                edges.left = self.vertical;
            }
            if !rtl || self.both_edges {
                edges.right = self.vertical;
            }
        }
        if horizontal {
            edges.bottom = self.horizontal;
        }
        // A specified box can be narrower than its scrollbar. Preserve its
        // authored padding and share any remaining inline space between gutters.
        let basis = parent.filter(|_| measure).map(|index| {
            let l = &tree.boxes[index].layout;
            l.size - l.padding.sum_axes() - l.border.sum_axes()
        });
        let pos = css.get_position();
        let extra = if node.style.box_sizing == BoxSizing::BorderBox {
            let resolve = |handle, basis| tree.calcs.resolve(handle, basis);
            let inline = basis.map(|size| size.width);
            node.style
                .padding
                .resolve_or_zero(inline, resolve)
                .sum_axes()
                + self.border.resolve_or_zero(inline, resolve).sum_axes()
        } else {
            taffy::Size::ZERO
        };
        // A flexible item may receive more space than its specified size.
        let content = port - layout.padding.sum_axes();
        let allocated = |free, reserved| {
            if measure && free > 0.0 {
                free + reserved
            } else {
                0.0
            }
        };
        let limit_x = constrained_size(
            &pos.width,
            &pos.min_width,
            &pos.max_width,
            basis.map(|size| size.width),
            f32::INFINITY,
        ) - extra.width;
        let limit_y = constrained_size(
            &pos.height,
            &pos.min_height,
            &pos.max_height,
            basis.map(|size| size.height),
            f32::INFINITY,
        ) - extra.height;
        let limit_x = limit_x.max(allocated(
            content.width,
            node.gutter.left + node.gutter.right,
        ));
        let limit_y = limit_y.max(allocated(content.height, node.gutter.bottom));
        let per_edge = limit_x.max(0.0) / if self.both_edges { 2.0 } else { 1.0 };
        edges.left = edges.left.min(per_edge);
        edges.right = edges.right.min(per_edge);
        edges.bottom = edges.bottom.min(limit_y.max(0.0));
        edges
    }

    fn apply(&self, tree: &mut BoxTree<'_>, edges: Edges<f32>) {
        let node = &mut tree.boxes[usize::from(self.id)];
        node.gutter = edges;
        let style = &mut node.style;
        let add = |border: LengthPercentage, gutter| {
            let ExpandedLengthPercentage::Length(px) = border.expand() else {
                unreachable!("CSS borders are absolute")
            };
            LengthPercentage::length(px + gutter)
        };
        style.border.left = add(self.border.left, edges.left);
        style.border.right = add(self.border.right, edges.right);
        style.border.bottom = add(self.border.bottom, edges.bottom);
        if style.box_sizing == BoxSizing::BorderBox {
            return;
        }
        let pos = node.css.as_ref().unwrap().get_position();
        let calcs = Rc::get_mut(&mut tree.calcs).expect("between layout passes");
        let width = edges.left + edges.right;
        let height = edges.bottom;
        for (dimension, min_size, max_size, size, min, max, gutter) in [
            (
                &mut style.size.width,
                &mut style.min_size.width,
                &mut style.max_size.width,
                &pos.width,
                &pos.min_width,
                &pos.max_width,
                width,
            ),
            (
                &mut style.size.height,
                &mut style.min_size.height,
                &mut style.max_size.height,
                &pos.height,
                &pos.min_height,
                &pos.max_height,
                height,
            ),
        ] {
            // A table cell's specified dimensions are resolved by the table.
            if !dimension.is_auto()
                && let CssSize::LengthPercentage(value) = size
            {
                *dimension = Dimension::from(calcs.inset_length(&value.0, gutter));
            }
            if !min_size.is_auto()
                && let CssSize::LengthPercentage(value) = min
            {
                *min_size = calcs.inset_length(&value.0, gutter).into();
            }
            if !max_size.is_auto()
                && let MaxSize::LengthPercentage(value) = max
            {
                *max_size = calcs.inset_length(&value.0, gutter).into();
            }
        }
        if let FlexBasis::Size(CssSize::LengthPercentage(value)) = &pos.flex_basis {
            let gutter = if self.row_flex_item { width } else { height };
            style.flex_basis = calcs.inset_length(&value.0, gutter).into();
        }
    }
}

pub(crate) fn layout(
    tree: &mut BoxTree<'_>,
    root: Id,
    document: &Document,
    cascade: &Cascade<'_>,
    viewport: Size,
    theme: Option<ScrollbarTheme>,
) {
    let layout_root = |tree: &mut BoxTree<'_>| {
        taffy::compute_root_layout(
            tree,
            root,
            taffy::Size {
                width: AvailableSpace::Definite(viewport.width),
                height: AvailableSpace::Definite(viewport.height),
            },
        );
    };
    let Some(theme) = theme else {
        layout_root(tree);
        return;
    };
    let mut parents = vec![None; tree.boxes.len()];
    for (i, node) in tree.boxes.iter().enumerate() {
        for &child in &node.children {
            parents[usize::from(child)] = Some(i);
        }
    }
    let candidates: Vec<_> = tree
        .boxes
        .iter()
        .enumerate()
        .filter_map(|(i, node)| {
            let row = parents[i].is_some_and(|parent| {
                matches!(
                    tree.boxes[parent].style.flex_direction,
                    taffy::FlexDirection::Row | taffy::FlexDirection::RowReverse
                )
            });
            Candidate::new(Id::from(i), node, document, cascade, theme, row)
        })
        .collect();
    for bar in &candidates {
        let edges = bar.edges(tree, parents[usize::from(bar.id)], false);
        if edges != Edges::default() {
            bar.apply(tree, edges);
        }
    }
    // Each candidate has two axes, plus a correction when the containing
    // block first supplies a percentage basis. Cyclic intrinsic percentages
    // must not keep the document thread in layout.
    let mut remaining = candidates.len().saturating_mul(3);
    loop {
        layout_root(tree);
        if remaining == 0 {
            break;
        }
        remaining -= 1;
        // Settle inner scrollers before measuring ancestors.
        let mut dirty = vec![false; tree.boxes.len()];
        let mut changed = false;
        for bar in candidates.iter().rev() {
            if dirty[usize::from(bar.id)] {
                continue;
            }
            let edges = bar.edges(tree, parents[usize::from(bar.id)], true);
            if tree[bar.id].gutter == edges {
                continue;
            }
            bar.apply(tree, edges);
            changed = true;
            let mut parent = Some(usize::from(bar.id));
            while let Some(i) = parent {
                if dirty[i] {
                    break;
                }
                dirty[i] = true;
                parent = parents[i];
            }
        }
        if !changed {
            break;
        }
        for (node, dirty) in tree.boxes.iter_mut().zip(dirty) {
            if dirty {
                node.cache.clear();
            }
        }
    }
}
