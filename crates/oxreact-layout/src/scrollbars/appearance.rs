// SPDX-License-Identifier: MIT
use oxreact_mirror::Document;
use oxreact_style::Cascade;
use oxreact_types::{
    engine::ScrollbarTheme,
    fragment::{
        BorderSide, FragmentKind, ScrollbarAppearance, ScrollbarPart as Part, ScrollbarPartStyle,
    },
};
use style::{
    selector_parser::{PseudoElement as Pseudo, ScrollbarState as State},
    values::{computed::Color, generics::ui::ScrollbarColor, specified::ui::ScrollbarWidth},
};

use super::{Candidate, constrained_size};
use crate::{BoxTree, css::stylo::Overflow, paint};

pub(super) fn resolve(
    bar: &Candidate,
    tree: &BoxTree<'_>,
    document: &Document,
    cascade: &Cascade<'_>,
    theme: ScrollbarTheme,
) -> Option<ScrollbarAppearance> {
    let node = &tree[bar.id];
    let port = node.layout.size - node.layout.border.sum_axes();
    let rect = tree.overflow_rect(bar.id);
    let needed = [
        rect.left < -0.001 || rect.right > port.width + 0.001,
        rect.top < -0.001 || rect.bottom > port.height + 0.001,
    ];
    let overlay = theme == ScrollbarTheme::MacOverlay && !bar.custom;
    let thin = *bar.css.get_scrollbar_width() == ScrollbarWidth::Thin;
    let left = node.kind != FragmentKind::Viewport && node.style.direction.is_rtl();
    let thickness = std::array::from_fn(|axis| {
        if bar.overflow[axis] != Overflow::Scroll
            && !(bar.overflow[axis] == Overflow::Auto && needed[axis])
        {
            return 0.0;
        }
        if overlay {
            if thin { 11.0 } else { 15.0 }
        } else if axis == 0 {
            node.gutter.bottom
        } else if left {
            node.gutter.left
        } else {
            node.gutter.right
        }
    });
    if thickness == [0.0; 2] {
        return None;
    }
    let colors = match bar.css.get_scrollbar_color() {
        ScrollbarColor::Auto => None,
        ScrollbarColor::Colors { thumb, track } => {
            Some([thumb, track].map(|c| paint::color(&c.resolve_to_absolute(bar.css.get_color()))))
        }
    };
    let custom = bar.custom.then(|| {
        Box::new(std::array::from_fn(|axis| {
            std::array::from_fn(|index| {
                let part = Part::ALL[index];
                std::array::from_fn(|state| {
                    if thickness[axis] == 0.0 {
                        return None;
                    }
                    let (pseudo, button) = match part {
                        Part::Base => (Pseudo::WebkitScrollbar, None),
                        Part::Track => (Pseudo::WebkitScrollbarTrack, None),
                        Part::Thumb => (Pseudo::WebkitScrollbarThumb, None),
                        Part::StartDecrement => (
                            Pseudo::WebkitScrollbarButton,
                            Some([State::Start, State::Decrement]),
                        ),
                        Part::StartIncrement => (
                            Pseudo::WebkitScrollbarButton,
                            Some([State::Start, State::Increment]),
                        ),
                        Part::EndDecrement => (
                            Pseudo::WebkitScrollbarButton,
                            Some([State::End, State::Decrement]),
                        ),
                        Part::EndIncrement => (
                            Pseudo::WebkitScrollbarButton,
                            Some([State::End, State::Increment]),
                        ),
                        Part::Corner => (Pseudo::WebkitScrollbarCorner, None),
                    };
                    let mut states = vec![
                        if axis == 0 {
                            State::Horizontal
                        } else {
                            State::Vertical
                        },
                        if needed[axis] {
                            State::Enabled
                        } else {
                            State::Disabled
                        },
                    ];
                    if let Some(position) = button {
                        states.extend(position);
                        if matches!(part, Part::StartDecrement | Part::EndIncrement)
                            && theme == ScrollbarTheme::Fluent
                        {
                            states.push(State::SingleButton);
                        }
                    }
                    if thickness.iter().all(|&n| n > 0.0) {
                        states.push(State::CornerPresent);
                    }
                    if state > 0 {
                        states.push(State::Hover);
                    }
                    if state == 2 {
                        states.push(State::Active);
                    }
                    let Some(css) = cascade.scrollbar_style(document, bar.owner, &pseudo, &states)
                    else {
                        // Blink fills an unstyled classic corner white. A matched
                        // transparent or display:none corner exposes its owner.
                        return (part == Part::Corner).then_some(ScrollbarPartStyle {
                            background: oxreact_types::fragment::PaintColor::srgb(1., 1., 1., 1.),
                            radii: Default::default(),
                            border: Default::default(),
                            widths: [0.; 4],
                            length: 0.,
                        });
                    };
                    if css.get_display().is_none() {
                        return None;
                    }
                    let platform_button = theme == ScrollbarTheme::Fluent
                        && matches!(part, Part::StartDecrement | Part::EndIncrement);
                    if button.is_some()
                        && !platform_button
                        && css.get_display().outside()
                            != style::values::specified::box_::DisplayOutside::Block
                    {
                        return None;
                    }
                    let current = css.get_color();
                    let color = |c: &Color| paint::color(&c.resolve_to_absolute(current));
                    let b = css.get_border();
                    let widths = [
                        &b.border_top_width,
                        &b.border_right_width,
                        &b.border_bottom_width,
                        &b.border_left_width,
                    ];
                    let colors = [
                        &b.border_top_color,
                        &b.border_right_color,
                        &b.border_bottom_color,
                        &b.border_left_color,
                    ];
                    let styles = [
                        b.border_top_style,
                        b.border_right_style,
                        b.border_bottom_style,
                        b.border_left_style,
                    ];
                    let pos = css.get_position();
                    let (len, min, max) = if axis == 0 {
                        (&pos.width, &pos.min_width, &pos.max_width)
                    } else {
                        (&pos.height, &pos.min_height, &pos.max_height)
                    };
                    Some(ScrollbarPartStyle {
                        background: color(css.get_background_color()),
                        border: std::array::from_fn(|i| BorderSide {
                            style: paint::border_style(styles[i]),
                            color: color(colors[i]),
                        }),
                        widths: std::array::from_fn(|i| {
                            if styles[i].none_or_hidden() {
                                0.0
                            } else {
                                widths[i].0.to_f32_px()
                            }
                        }),
                        radii: [
                            &b.border_top_left_radius,
                            &b.border_top_right_radius,
                            &b.border_bottom_right_radius,
                            &b.border_bottom_left_radius,
                        ]
                        .map(paint::radius),
                        length: constrained_size(
                            len,
                            min,
                            max,
                            Some(0.0),
                            if part == Part::Thumb {
                                match theme {
                                    ScrollbarTheme::Fluent => 17.0,
                                    ScrollbarTheme::MacLegacy => 20.0,
                                    ScrollbarTheme::MacOverlay => 26.0,
                                }
                            } else {
                                thickness[axis]
                            },
                        )
                        .trunc(),
                    })
                })
            })
        }))
    });
    Some(ScrollbarAppearance {
        theme,
        overlay,
        left,
        thin,
        thickness,
        colors,
        custom,
    })
}
