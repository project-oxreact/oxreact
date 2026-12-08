// SPDX-License-Identifier: MIT
use oxreact_types::{
    NodeId, Rect,
    fragment::{FragmentId, FragmentKind, PaintColor},
};
use style::{
    computed_values::direction,
    values::{generics::color::ColorOrAuto, specified::text::TextAlignKeyword},
};

use super::Emitter;
use crate::{Affinity, Css, paint};

pub(super) fn color(css: &Css) -> PaintColor {
    match &css.get_caret_color().0 {
        ColorOrAuto::Auto => paint::color(css.get_color()),
        ColorOrAuto::Color(value) => paint::color(&value.resolve_to_absolute(css.get_color())),
    }
}

impl Emitter<'_, '_> {
    pub(super) fn paint_document_caret(&mut self) -> Option<(FragmentId, Rect)> {
        let selection = self.document.document_selection()?;
        let host = selection.host?;
        if self.document.focused() != Some(host) || self.editing.contains_key(&host) {
            return None;
        }
        let (node, _) = selection.focus;
        let owner = if self.document.is_text(node) {
            self.document.flat_parent(node)?
        } else {
            node
        };
        let css = self.document.computed_style(owner)?;
        let affinity = if selection.upstream {
            Affinity::Upstream
        } else {
            Affinity::Downstream
        };
        let (fragment, mut rect) = self
            .flows
            .inline_caret(self.document, selection.focus, affinity)
            .or_else(|| self.empty_caret(owner, &css))?;
        rect.size.width = 1.;
        if !selection.caret {
            return Some((fragment, rect));
        }
        let caret = self.edit_rectangle(owner, fragment, rect, color(&css), None, &css);
        self.caret = Some(oxreact_types::fragment::InsertionCaret {
            fragment: caret,
            host,
            focus: selection.focus,
            upstream: selection.upstream,
            edit_revision: 0,
        });
        let parent = self.nodes.get_mut(&fragment)?;
        let mut children = std::mem::take(&mut parent.children).into_vec();
        children.push(caret);
        parent.children = children.into_boxed_slice();
        Some((fragment, rect))
    }

    fn empty_caret(&mut self, owner: NodeId, css: &Css) -> Option<(FragmentId, Rect)> {
        let fragment = self.nodes.values().find(|f| {
            f.owner == owner && f.kind == FragmentKind::Box && !self.anonymous.contains(&f.id)
        })?;
        let (leading, height) = self.tree.fonts.empty_line_caret(css)?;
        let left = fragment.border_box.origin.x + fragment.border.left + fragment.padding.left;
        let right = fragment.border_box.max_x() - fragment.border.right - fragment.padding.right;
        let rtl = *css.get_direction() == direction::T::Rtl;
        let x = match css.get_text_align() {
            TextAlignKeyword::Center | TextAlignKeyword::MozCenter => (left + right) * 0.5,
            TextAlignKeyword::Right | TextAlignKeyword::MozRight => right - 1.,
            TextAlignKeyword::End if !rtl => right - 1.,
            TextAlignKeyword::Start | TextAlignKeyword::Justify if rtl => right - 1.,
            _ => left,
        };
        let top = fragment.border_box.origin.y + fragment.border.top + fragment.padding.top;
        Some((fragment.id, Rect::new(x, top + leading, 1., height)))
    }
}
