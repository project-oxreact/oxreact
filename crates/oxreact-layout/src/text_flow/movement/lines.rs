// SPDX-License-Identifier: MIT
use super::{Edge, Navigation};
use crate::{
    query::Geometry,
    text_flow::{Flow, StopKind},
};
use oxreact_types::{
    Point,
    engine::{Affinity, CaretGranularity as G, CaretMove, MovedCaret},
    fragment::FragmentId,
};

#[derive(Debug, Clone, Copy)]
pub(super) struct OnLine {
    fragment: FragmentId,
    pub line: FragmentId,
    start: Point,
    end: Point,
    trimmed: bool,
    /// Sits after the line's end: a break, or collapsible spaces before a
    /// break or at the end of the block. A soft wrap's space stays on the
    /// line, as Chromium moves End past it.
    after_end: bool,
}

impl OnLine {
    pub fn positions(flow: &Flow) -> Vec<(std::ops::Range<usize>, Self)> {
        let mut stops = Vec::new();
        for (index, (&id, line)) in flow.lines.iter().zip(flow.layout.lines()).enumerate() {
            let y = flow.origin.y + line.metrics().baseline;
            let mut line_stops = flow.stops(&line);
            line_stops.sort_by_key(|stop| stop.bytes.start);
            let mut after_end = vec![false; line_stops.len()];
            let mut trailing = index + 1 == flow.lines.len();
            for (k, stop) in line_stops.iter().enumerate().rev() {
                match stop.kind {
                    StopKind::Newline => trailing = true,
                    StopKind::Empty => continue,
                    StopKind::Text | StopKind::Hanging
                        if trailing
                            && flow.collapsible
                            && flow.text[stop.bytes.clone()]
                                .chars()
                                .all(|c| matches!(c, ' ' | '\t')) => {}
                    _ => break,
                }
                after_end[k] = true;
            }
            for (stop, after_end) in line_stops.into_iter().zip(after_end) {
                let (start, end) = if stop.rtl {
                    (stop.x.end, stop.x.start)
                } else {
                    (stop.x.start, stop.x.end)
                };
                stops.push((
                    stop.bytes,
                    Self {
                        fragment: flow.fragment,
                        line: id,
                        start: Point {
                            x: flow.origin.x + start,
                            y,
                        },
                        end: Point {
                            x: flow.origin.x + end,
                            y,
                        },
                        trimmed: stop.kind == StopKind::Newline
                            || (flow.collapsible && stop.kind == StopKind::Hanging),
                        after_end,
                    },
                ));
            }
        }
        stops.sort_by_key(|entry| entry.0.start);
        stops
    }

    /// The collapsed space where a line soft-wraps.
    pub fn wraps(&self) -> bool {
        self.trimmed && !self.after_end
    }

    pub fn through(mut self, last: Self) -> Self {
        self.end = last.end;
        self.after_end |= last.after_end;
        self
    }

    pub fn empty(fragment: FragmentId, start: Point) -> Self {
        Self {
            fragment,
            line: fragment,
            start,
            end: start,
            trimmed: false,
            after_end: false,
        }
    }

    fn x(self, geometry: &Geometry<'_>, end: bool) -> Option<f32> {
        let f = &geometry.tree.nodes[&self.fragment];
        let p = if end { self.end } else { self.start };
        let own = f.scroll.map_or(Point::default(), |s| s.offset);
        let x = geometry
            .client_plane(f)
            .transform_point2d(euclid::point2(p.x - own.x, p.y - own.y))?
            .x;
        Some(x + geometry.viewport().scroll.map_or(0., |s| s.offset.x))
    }
}

impl Navigation {
    pub(super) fn structural(
        &self,
        geometry: &Geometry<'_>,
        req: CaretMove,
        current: Edge,
        forward: bool,
        limits: std::ops::Range<usize>,
        allowed: impl Fn(usize) -> bool,
    ) -> Option<MovedCaret> {
        let u = &self.units[current.index];
        let traversal = InDirection {
            start: limits.start,
            end: limits.end,
            forward,
        };
        let boundary = |i, end| self.position(Edge { index: i, end });
        let on_line = |i: usize| self.units[i].visual.line == u.visual.line;
        let in_paragraph = |i: usize| self.units[i].block == u.block;
        let in_sentence =
            |i: usize| self.units[i].flow == u.flow && self.units[i].sentence == u.sentence;
        let adjacent = || traversal.from(current.index).filter(|&i| allowed(i));
        let mut hint = None;
        let focus = match req.granularity {
            G::Line | G::Paragraph => {
                let x = req
                    .x_hint
                    .filter(|v| v.is_finite())
                    .or_else(|| u.visual.x(geometry, current.end))?;
                hint = Some(x);
                let target = adjacent().find(|&i| {
                    if req.granularity == G::Line {
                        !on_line(i)
                    } else {
                        !in_paragraph(i)
                    }
                });
                if let Some(first) = target {
                    let line = self.units[first].visual.line;
                    let mut best = None;
                    for i in traversal
                        .from(first)
                        .take_while(|&i| self.units[i].visual.line == line)
                        .filter(|&i| allowed(i))
                    {
                        let pos = self.units[i].visual;
                        for end in [false, true] {
                            if end && pos.trimmed {
                                continue;
                            }
                            let Some(candidate) = pos.x(geometry, end) else {
                                continue;
                            };
                            let distance = (candidate - x).abs();
                            if best.is_none_or(|(d, _)| distance < d) {
                                best = Some((distance, Edge { index: i, end }));
                            }
                        }
                    }
                    self.position(best?.1)
                } else {
                    let i = adjacent().last().unwrap_or(current.index);
                    boundary(i, forward && !self.units[i].visual.trimmed)
                }
            }
            G::LineBoundary if forward => {
                let after_end = |i: usize| self.units[i].visual.after_end;
                let back = InDirection {
                    forward: false,
                    ..traversal
                };
                let behind = || {
                    back.from(current.index)
                        .filter(|&i| allowed(i))
                        .take_while(|&i| on_line(i))
                };
                // The line ends after its last content; from a break or a
                // collapsed space, that content is behind the caret.
                let content = adjacent()
                    .take_while(|&i| on_line(i))
                    .filter(|&i| !after_end(i))
                    .last()
                    .or_else(|| behind().find(|&i| !after_end(i)));
                let mut point = match content {
                    Some(i) => boundary(i, true),
                    None => boundary(behind().last().unwrap_or(current.index), false),
                };
                point.affinity = Affinity::Upstream;
                point
            }
            G::LineBoundary => {
                let i = adjacent()
                    .take_while(|&i| on_line(i))
                    .last()
                    .unwrap_or(current.index);
                boundary(i, false)
            }
            G::ParagraphBoundary => {
                // A line break, a BR or a preserved line feed, ends a
                // paragraph too. A caret beside one stays on its own side.
                let breaks = |i: usize| self.units[i].newline;
                let passed = breaks(current.index) && current.end == forward;
                let Some(i) = adjacent()
                    .skip(usize::from(passed))
                    .take_while(|&i| in_paragraph(i) && !breaks(i))
                    .last()
                else {
                    return Some(MovedCaret {
                        canonical_anchor: None,
                        focus: req.from,
                        x_hint: None,
                    });
                };
                boundary(i, forward && !self.units[i].visual.trimmed)
            }
            G::DocumentBoundary => {
                let i = adjacent().last().unwrap_or(current.index);
                boundary(i, forward && !self.units[i].visual.trimmed)
            }
            G::Sentence | G::SentenceBoundary => {
                let i = adjacent()
                    .take_while(|&i| in_sentence(i))
                    .last()
                    .unwrap_or(current.index);
                let pt = boundary(i, forward);
                if pt.node == req.from.node
                    && pt.offset == req.from.offset
                    && req.granularity == G::Sentence
                {
                    let first = adjacent().find(|&i| !in_sentence(i));
                    if let Some(first) = first {
                        if self.units[first].block != u.block {
                            boundary(first, !forward)
                        } else {
                            let sentence = self.units[first].sentence;
                            let i = traversal
                                .from(first)
                                .take_while(|&i| {
                                    self.units[i].block == u.block
                                        && self.units[i].sentence == sentence
                                })
                                .last()
                                .unwrap_or(first);
                            boundary(i, forward)
                        }
                    } else {
                        pt
                    }
                } else {
                    pt
                }
            }
            _ => return None,
        };
        Some(MovedCaret {
            canonical_anchor: None,
            focus,
            x_hint: hint,
        })
    }
}

struct InDirection {
    start: usize,
    end: usize,
    forward: bool,
}
impl InDirection {
    fn from(&self, at: usize) -> impl Iterator<Item = usize> + '_ {
        std::iter::successors(Some(at), |&i| {
            if self.forward {
                i.checked_add(1)
            } else {
                i.checked_sub(1)
            }
        })
        .take_while(|&i| i >= self.start && i < self.end)
    }
}
