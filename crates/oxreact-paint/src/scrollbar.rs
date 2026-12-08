// SPDX-License-Identifier: MIT
//! Physical scrollbar geometry shared by painting and pointer input.
use std::sync::Arc;

use crate::{BorderSide, PaintColor, RoundedRect, ScrollAxis, ScrollNode, shared};
use oxreact_types::{
    Point, Rect, Size,
    engine::ScrollbarTheme,
    fragment::{
        ScrollbarAppearance, ScrollbarPart as Part, ScrollbarPartState as State, ScrollbarPartStyle,
    },
};

const BUTTONS: [Part; 4] = [
    Part::StartDecrement,
    Part::StartIncrement,
    Part::EndDecrement,
    Part::EndIncrement,
];

#[derive(Clone, Debug, PartialEq)]
pub struct Scrollbar {
    pub appearance: Arc<ScrollbarAppearance>,
    pub dark_surface: bool,
    /// The corner has no scrolling axis.
    pub axis: Option<ScrollAxis>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ScrollbarInteraction {
    pub part: Option<Part>,
    pub state: State,
    pub overlay_opacity: f32,
    pub expansion: f32,
}

/// One shape of a scrollbar's current picture, in paint order.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ScrollbarMark {
    Box {
        shape: RoundedRect,
        color: PaintColor,
        border: [BorderSide; 4],
    },
    Arrow {
        arrow: ScrollbarArrow,
        color: PaintColor,
    },
}

/// A Fluent button arrow: a triangle grown by `radius`, which rounds its
/// corners, and clipped to its button.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScrollbarArrow {
    pub button: Rect,
    pub corners: [Point; 3],
    pub radius: f32,
}

#[derive(Debug)]
pub struct ScrollbarGeometry {
    pub buttons: [Rect; 4],
    pub track: Rect,
    pub thumb: Rect,
    axis: ScrollAxis,
    limits: [f32; 2],
}

impl ScrollAxis {
    pub fn start(self, r: Rect) -> f32 {
        match self {
            Self::Horizontal => r.origin.x,
            Self::Vertical => r.origin.y,
        }
    }
    pub fn length(self, r: Rect) -> f32 {
        match self {
            Self::Horizontal => r.size.width,
            Self::Vertical => r.size.height,
        }
    }
    fn slice(self, mut r: Rect, offset: f32, length: f32) -> Rect {
        match self {
            Self::Horizontal => {
                r.origin.x += offset;
                r.size.width = length;
            }
            Self::Vertical => {
                r.origin.y += offset;
                r.size.height = length;
            }
        }
        r
    }
}

impl ScrollbarGeometry {
    /// Invert the thumb mapping with a grab distance measured from its leading edge.
    pub fn drag_offset(&self, position: f32, grab: f32) -> f32 {
        let travel = self.axis.length(self.track) - self.axis.length(self.thumb);
        let [min, max] = self.limits;
        if travel <= 0.0 {
            return min;
        }
        min + ((position - grab - self.axis.start(self.track)) / travel).clamp(0.0, 1.0)
            * (max - min)
    }

    pub fn hit(&self, point: Point) -> Option<Part> {
        for (rect, part) in self.buttons.iter().zip(BUTTONS) {
            if rect.contains(point) {
                return Some(part);
            }
        }
        if self.thumb.contains(point) {
            Some(Part::Thumb)
        } else if self.track.contains(point) {
            Some(Part::Track)
        } else {
            None
        }
    }
}

pub(crate) fn dark_background(color: PaintColor) -> bool {
    let [r, g, b, a] = color
        .dynamic()
        .convert(color::ColorSpaceTag::Srgb)
        .components;
    let lightness = (r.max(g).max(b) + r.min(g).min(b)) * 0.5;
    1. - a + a * lightness < 0.5
}

impl Scrollbar {
    pub fn slot(&self) -> usize {
        self.axis.map_or(2, |axis| axis as usize)
    }

    /// The retained item covers the maximum area an expanded overlay can paint.
    pub fn bounds(&self, port: Rect) -> Rect {
        let skin = &self.appearance;
        let [h, v] = skin.thickness.map(|n| {
            if skin.overlay && n > 0.0 {
                if skin.thin { 14.0 } else { 16.0 }
            } else {
                n
            }
        });
        let x = match (skin.left, skin.overlay) {
            (true, true) => port.origin.x,
            (true, false) => port.origin.x - v,
            (false, true) => port.max_x() - v,
            (false, false) => port.max_x(),
        };
        let y = if skin.overlay {
            port.max_y() - h
        } else {
            port.max_y()
        };
        match self.axis {
            Some(ScrollAxis::Vertical) => Rect::new(
                x,
                port.origin.y,
                v,
                (port.size.height - if skin.overlay { h } else { 0.0 }).max(0.0),
            ),
            Some(ScrollAxis::Horizontal) => Rect::new(
                port.origin.x + if skin.overlay && skin.left { v } else { 0.0 },
                y,
                (port.size.width - if skin.overlay { v } else { 0.0 }).max(0.0),
                h,
            ),
            None => Rect::new(x, y, v, h),
        }
    }

    pub fn presented_bounds(&self, mut bounds: Rect, interaction: ScrollbarInteraction) -> Rect {
        if self.appearance.overlay {
            let inset = (1.0 - interaction.expansion) * 4.0;
            match self.axis {
                Some(ScrollAxis::Vertical) => {
                    if !self.appearance.left {
                        bounds.origin.x += inset;
                    }
                    bounds.size.width = (bounds.size.width - inset).max(0.0);
                }
                Some(ScrollAxis::Horizontal) => {
                    bounds.origin.y += inset;
                    bounds.size.height = (bounds.size.height - inset).max(0.0);
                }
                None => {}
            }
        }
        bounds
    }

    fn style(&self, part: Part, interaction: ScrollbarInteraction) -> Option<&ScrollbarPartStyle> {
        let axis = self.axis.unwrap_or(ScrollAxis::Vertical) as usize;
        let state = if interaction.part == Some(part) {
            interaction.state
        } else {
            State::Rest
        };
        self.appearance.custom.as_ref()?[axis][part as usize][state as usize].as_ref()
    }

    pub fn geometry(
        &self,
        bounds: Rect,
        node: &ScrollNode,
        interaction: ScrollbarInteraction,
    ) -> Option<ScrollbarGeometry> {
        let axis = self.axis?;
        let skin = &self.appearance;
        let length = axis.length(bounds);
        let thickness = skin.thickness[axis as usize];
        let fluent = skin.theme == ScrollbarTheme::Fluent;
        let mut buttons = BUTTONS.map(|part| {
            if skin.custom.is_some() {
                self.style(part, interaction).map_or(0.0, |s| s.length)
            } else if fluent && matches!(part, Part::StartDecrement | Part::EndIncrement) {
                (thickness * 1.2).round()
            } else {
                0.0
            }
        });
        let total = buttons.iter().sum::<f32>();
        if total > length {
            if skin.custom.is_some() {
                buttons = [0.0; 4];
            } else {
                buttons = buttons.map(|n| n * length / total);
            }
        }
        let [a, b, c, d] = buttons;
        let positions = [0., a, length - d - c, length - d];
        let buttons = std::array::from_fn(|i| axis.slice(bounds, positions[i], buttons[i]));
        let track = axis.slice(bounds, a + b, (length - a - b - c - d).max(0.0));
        let track_length = axis.length(track);
        let limits = node.offset_limits()[axis as usize];
        let range = limits[1] - limits[0];
        let viewport = axis.length(node.scrollport);
        let min = self.style(Part::Thumb, interaction).map_or(
            if skin.overlay {
                26.0
            } else if fluent {
                17.0
            } else {
                20.0
            },
            |s| s.length,
        );
        let size = if range > 0.0 {
            (track_length * viewport / (viewport + range))
                .round()
                .clamp(min.min(track_length), track_length)
        } else {
            0.0
        };
        let offset = match axis {
            ScrollAxis::Horizontal => node.initial_offset.x,
            ScrollAxis::Vertical => node.initial_offset.y,
        };
        let fraction = if range > 0.0 {
            ((offset - limits[0]) / range).clamp(0., 1.)
        } else {
            0.0
        };
        let start = (track_length - size) * fraction;
        let thumb = axis.slice(
            track,
            if skin.overlay { start.floor() } else { start },
            size,
        );
        Some(ScrollbarGeometry {
            buttons,
            track,
            thumb,
            axis,
            limits,
        })
    }

    /// Expand one retained item at the presented scroll offset.
    pub fn paint(
        &self,
        bounds: Rect,
        node: &ScrollNode,
        interaction: ScrollbarInteraction,
        scale: f32,
        mut draw: impl FnMut(ScrollbarMark),
    ) {
        let skin = &self.appearance;
        if skin.overlay && interaction.overlay_opacity <= 0.0 {
            return;
        }
        let blank = [BorderSide::default(); 4];
        let gray = |shade: u8| {
            let v = f32::from(shade) / 255.;
            PaintColor::srgb([v, v, v, 1.])
        };
        let plain = |rect| RoundedRect::new(rect, Default::default());
        let mut part = |kind: Part, rect: Rect| {
            if let Some(style) = self.style(kind, interaction) {
                let radii = style.radii.map(|r| {
                    let p = shared::resolve_position(r, rect.size);
                    Size {
                        width: p.x,
                        height: p.y,
                    }
                });
                let border =
                    std::array::from_fn(|i| shared::border_side(style.border[i], style.widths[i]));
                draw(ScrollbarMark::Box {
                    shape: RoundedRect::new(rect, radii),
                    color: shared::color(style.background),
                    border,
                });
            }
        };
        let bounds = self.presented_bounds(bounds, interaction);
        let geometry = self.geometry(bounds, node, interaction);
        if skin.custom.is_some() {
            if let Some(g) = geometry {
                part(Part::Base, bounds);
                part(Part::Track, g.track);
                for (button, rect) in BUTTONS.into_iter().zip(g.buttons) {
                    part(button, rect);
                }
                if g.axis.length(g.thumb) > 0.0 {
                    part(Part::Thumb, g.thumb);
                }
            } else {
                part(Part::Corner, bounds);
            }
            return;
        }
        let fluent = skin.theme == ScrollbarTheme::Fluent;
        let [mut thumb, mut track] = skin.colors.map(|c| c.map(shared::color)).unwrap_or([
            gray(if fluent { 139 } else { 193 }),
            gray(if fluent { 252 } else { 250 }),
        ]);
        if skin.overlay {
            if skin.colors.is_none() {
                thumb = gray(if self.dark_surface { 255 } else { 0 });
                thumb.rgba[3] = 128. / 255.;
                track = gray(if self.dark_surface { 48 } else { 248 });
                track.rgba[3] = 2. / 3.;
            }
            track.rgba[3] *= interaction.overlay_opacity * interaction.expansion;
        }
        let fill = |shape, color| ScrollbarMark::Box {
            shape,
            color,
            border: blank,
        };
        if track.rgba[3] > 0.0 {
            draw(fill(plain(bounds), track));
        }
        let Some(g) = geometry else { return };
        if !fluent && track.rgba[3] > 0. && skin.colors.is_none() {
            let edge = match g.axis {
                ScrollAxis::Horizontal => {
                    Rect::new(bounds.origin.x, bounds.origin.y, bounds.size.width, 1.)
                }
                ScrollAxis::Vertical => {
                    Rect::new(bounds.origin.x, bounds.origin.y, 1., bounds.size.height)
                }
            };
            let far = match g.axis {
                ScrollAxis::Horizontal => {
                    Rect::new(bounds.origin.x, bounds.max_y() - 1., bounds.size.width, 1.)
                }
                ScrollAxis::Vertical => {
                    Rect::new(bounds.max_x() - 1., bounds.origin.y, 1., bounds.size.height)
                }
            };
            let (near_color, far_color) = if skin.overlay {
                let mut edge = gray(if self.dark_surface { 255 } else { 0 });
                let mut far = edge;
                let opacity = interaction.overlay_opacity * interaction.expansion;
                edge.rgba[3] = opacity * if self.dark_surface { 0.17 } else { 0.10 };
                far.rgba[3] = opacity * if self.dark_surface { 0.13 } else { 0.055 };
                (edge, far)
            } else {
                (gray(232), gray(237))
            };
            draw(fill(plain(edge), near_color));
            draw(fill(plain(far), far_color));
        }
        if fluent {
            for (index, rect) in g
                .buttons
                .into_iter()
                .enumerate()
                .filter(|(_, r)| g.axis.length(*r) > 0.)
            {
                let offset = if g.axis == ScrollAxis::Horizontal {
                    node.initial_offset.x
                } else {
                    node.initial_offset.y
                };
                let enabled = if index == 3 {
                    offset < g.limits[1]
                } else {
                    offset > g.limits[0]
                };
                let active = enabled
                    && interaction.part == Some(BUTTONS[index])
                    && interaction.state != State::Rest;
                let color = if active {
                    highlighted(thumb, track, skin.colors.is_some())
                } else {
                    thumb
                };
                let pressed = active && interaction.state == State::Pressed;
                let arrow = arrow(g.axis, rect, index == 3, pressed, scale);
                draw(ScrollbarMark::Arrow { arrow, color });
            }
        }
        if g.axis.length(g.thumb) <= 0.0 {
            return;
        }
        let (near, far) = if skin.overlay {
            let inset = if skin.thin { 1. } else { 3. };
            if g.axis == ScrollAxis::Vertical && skin.left {
                (2., inset)
            } else {
                (inset, 2.)
            }
        } else if fluent {
            if skin.thin { (2., 2.) } else { (3., 3.) }
        } else if skin.thin {
            (3., 2.)
        } else {
            (4., 3.)
        };
        let insets = match g.axis {
            ScrollAxis::Vertical => [0., far, 0., near],
            ScrollAxis::Horizontal => [near, 0., far, 0.],
        };
        let mut thumb_rect = plain(g.thumb).inset(insets).rect;
        if !fluent {
            // AppKit insets the drawn knob inside the draggable thumb, up
            // to three pixels at each end, keeping an 18px minimum knob.
            let length = g.axis.length(thumb_rect);
            let inset = (length - 18.).clamp(0., if skin.overlay { 4. } else { 6. });
            thumb_rect = g
                .axis
                .slice(thumb_rect, (inset / 2.).round(), length - inset);
        }
        let radius = 0.5 * thumb_rect.size.width.min(thumb_rect.size.height);
        if !skin.overlay
            && interaction.part == Some(Part::Thumb)
            && interaction.state != State::Rest
        {
            thumb = if fluent {
                highlighted(thumb, track, skin.colors.is_some())
            } else {
                gray(128)
            };
        }
        if skin.overlay {
            thumb.rgba[3] *= interaction.overlay_opacity;
        }
        draw(fill(
            RoundedRect::new(
                thumb_rect,
                [Size {
                    width: radius,
                    height: radius,
                }; 4],
            ),
            thumb,
        ));
    }
}

fn highlighted(thumb: PaintColor, track: PaintColor, authored: bool) -> PaintColor {
    if !authored {
        return PaintColor::srgb([99. / 255., 99. / 255., 99. / 255., 1.]);
    }
    let rgb = |p: PaintColor| {
        p.dynamic()
            .convert(crate::ColorSpace::Srgb.tag())
            .components
            .map(|v| (v.clamp(0., 1.) * 255.).round() as u8)
    };
    let thumb = rgb(thumb);
    if thumb[3] == 0 {
        return PaintColor::srgb([0.; 4]);
    }
    let track = rgb(track);
    let luminance = |c: [u8; 4]| {
        let linear = |v: u8| {
            let n = f32::from(v) / 255.;
            if n <= 0.04045 {
                n / 12.92
            } else {
                ((n + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * linear(c[0]) + 0.7152 * linear(c[1]) + 0.0722 * linear(c[2])
    };
    let contrast = |fg: f32, bg: f32| (fg.max(bg) + 0.05) / (fg.min(bg) + 0.05);
    // Fluent highlights must contrast with both the resting part and the track.
    let ensure = |fg: [u8; 4], bg: [u8; 4], ratio: f32| {
        let bg = luminance(bg);
        if contrast(luminance(fg), bg) >= ratio {
            return fg;
        }
        let dark = [32, 33, 36, 255];
        let end = if contrast(bg, 1.) > contrast(bg, luminance(dark)) {
            [255; 4]
        } else {
            dark
        };
        let blend = |amount: u16| {
            std::array::from_fn(|i| {
                ((u16::from(fg[i]) * (255 - amount) + u16::from(end[i]) * amount + 127) / 255) as u8
            })
        };
        let (mut low, mut high) = (0, 255);
        while low < high {
            let mid = (low + high) / 2;
            if contrast(luminance(blend(mid)), bg) >= ratio {
                high = mid;
            } else {
                low = mid + 1;
            }
        }
        blend(low)
    };
    let color = ensure(ensure(thumb, thumb, 1.8), track, 3.);
    PaintColor::srgb(color.map(|v| f32::from(v) / 255.))
}

/// The arrow Chromium's Fluent theme draws on Windows. It takes the glyph
/// from a system font; these measurements of that glyph, for an 18px button,
/// reproduce its coverage.
fn arrow(
    axis: ScrollAxis,
    rect: Rect,
    increment: bool,
    pressed: bool,
    scale: f32,
) -> ScrollbarArrow {
    const BASE: f32 = 6.12;
    const DEPTH: f32 = 4.18;
    const RADIUS: f32 = 1.42;
    /// The side of the glyph's square.
    const BOX: f32 = 9.0;
    let cross = match axis {
        ScrollAxis::Horizontal => rect.size.height,
        ScrollAxis::Vertical => rect.size.width,
    };
    let length = axis.length(rect);
    // Device pixels per measured pixel.
    let unit = length.max(cross) * scale / 18.;
    let toward = if increment { 1.0 } else { -1.0 };
    // The glyph sits one step out from the middle of its button. Text
    // baselines land on whole pixels and advances do not, so only a
    // vertical bar's arrow moves onto the grid along its axis.
    let start = axis.start(rect) * scale;
    let mut center = start + length * scale / 2. + toward * unit.round();
    if axis == ScrollAxis::Vertical {
        let half = BOX * unit / 2.;
        center = (center - half + 0.5).floor() + half;
    }
    let unit = unit * if pressed { 7. / BOX } else { 1. } / scale;
    let center = center / scale;
    let point = |along: f32, across: f32| {
        let along = center + toward * along * unit;
        let across = cross / 2. + across * unit;
        match axis {
            ScrollAxis::Horizontal => Point {
                x: along,
                y: rect.origin.y + across,
            },
            ScrollAxis::Vertical => Point {
                x: rect.origin.x + across,
                y: along,
            },
        }
    };
    ScrollbarArrow {
        button: rect,
        corners: [
            point(-DEPTH / 2., -BASE / 2.),
            point(-DEPTH / 2., BASE / 2.),
            point(DEPTH / 2., 0.),
        ],
        radius: RADIUS * unit,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ScrollId, TransformId};
    use oxreact_types::fragment::OverscrollBehavior;

    #[test]
    fn fluent_arrows_sit_where_chromium_puts_the_glyph() {
        let middle = |arrow: ScrollbarArrow, axis: ScrollAxis| {
            let [base, _, tip] = arrow.corners;
            let along = |p: Point| match axis {
                ScrollAxis::Horizontal => p.x,
                ScrollAxis::Vertical => p.y,
            };
            (along(base) + along(tip)) / 2.
        };
        // The 15px bar's 18px buttons: a vertical arrow snaps to whole pixels,
        // a horizontal one keeps its half pixel.
        let up = arrow(
            ScrollAxis::Vertical,
            Rect::new(105., 0., 15., 18.),
            false,
            false,
            1.,
        );
        let down = arrow(
            ScrollAxis::Vertical,
            Rect::new(105., 87., 15., 18.),
            true,
            false,
            1.,
        );
        let left = arrow(
            ScrollAxis::Horizontal,
            Rect::new(0., 105., 18., 15.),
            false,
            false,
            1.,
        );
        assert_eq!(middle(up, ScrollAxis::Vertical), 8.5);
        assert_eq!(middle(down, ScrollAxis::Vertical), 97.5);
        assert_eq!(middle(left, ScrollAxis::Horizontal), 8.);
        assert_eq!(up.corners[2].x, 112.5);
        assert!(up.corners[2].y < up.corners[0].y);
        // The thin bar's 12px buttons shrink the shape, not the 1px step.
        let thin = arrow(
            ScrollAxis::Vertical,
            Rect::new(110., 0., 10., 12.),
            false,
            false,
            1.,
        );
        assert_eq!(middle(thin, ScrollAxis::Vertical), 5.);
        assert!((thin.radius - up.radius * 2. / 3.).abs() < 0.0001);
    }

    #[test]
    fn thumb_drag_round_trips_fractional_negative_offsets_on_both_axes() {
        let port = Rect::new(15.5, 8.25, 103.5, 83.75);
        let mut node = ScrollNode {
            parent: ScrollId(0),
            owner: oxreact_types::DocumentId::ROOT.node(oxreact_types::NodeId::NONE),
            space: TransformId(0),
            scrollport: port,
            overflow: Rect::new(-85., 8.25, 204., 278.75),
            initial_offset: Point { x: -40.25, y: 79.5 },
            generation: 0,
            axes: [true; 2],
            overlay_scrollbars: false,
            scrollbar_interaction: Default::default(),
            wheel_axes: [true; 2],
            overscroll: [OverscrollBehavior::Auto; 2],
        };
        let appearance = Arc::new(ScrollbarAppearance {
            theme: ScrollbarTheme::Fluent,
            overlay: false,
            left: true,
            thin: false,
            thickness: [11., 15.],
            colors: None,
            custom: None,
        });
        for axis in [ScrollAxis::Horizontal, ScrollAxis::Vertical] {
            let bar = Scrollbar {
                dark_surface: false,
                appearance: appearance.clone(),
                axis: Some(axis),
            };
            let bounds = bar.bounds(port);
            if axis == ScrollAxis::Vertical {
                assert_eq!(bounds.max_x(), port.origin.x);
            } else {
                assert_eq!(bounds.origin.y, port.max_y());
            }
            let geom = bar.geometry(bounds, &node, Default::default()).unwrap();
            let grab = 3.25;
            let desired = if axis == ScrollAxis::Horizontal {
                node.initial_offset.x
            } else {
                node.initial_offset.y
            };
            assert!(
                (geom.drag_offset(axis.start(geom.thumb) + grab, grab) - desired).abs() < 0.001
            );
            assert_eq!(geom.drag_offset(-999., grab), geom.limits[0]);
            let tiny = bar
                .geometry(Rect::new(2., 2., 2., 2.), &node, Default::default())
                .unwrap();
            assert_eq!(tiny.drag_offset(200., 0.), tiny.limits[0]);
        }
        node.overflow = port;
        let bar = Scrollbar {
            dark_surface: false,
            appearance,
            axis: Some(ScrollAxis::Vertical),
        };
        let geom = bar
            .geometry(bar.bounds(port), &node, Default::default())
            .unwrap();
        assert_eq!(geom.thumb.size.height, 0.);
        assert_eq!(geom.drag_offset(40., 1.), 0.);
    }
}
