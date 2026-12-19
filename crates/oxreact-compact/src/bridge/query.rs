// SPDX-License-Identifier: MIT
//! Wire format used by oxreact-dom's DocumentBindings. Read JS arguments
//! before entering the engine, including properties that can invoke getters.

use super::*;
use oxreact_types::realm::{DocumentHost, HostError, ThrowAs};

fn exception(ctx: &Ctx<'_>, error: HostError) -> rquickjs::Error {
    match error.throw_as {
        ThrowAs::SyntaxError => Exception::throw_syntax(ctx, &error.message),
        ThrowAs::TypeError => js_error(ctx, error.message),
    }
}
use oxreact_types::{Rect, engine::*};
use rquickjs::{FromJs, IntoJs, function::Opt};

pub(super) fn mode(ctx: &Ctx<'_>, s: &str) -> JsResult<SelectMode> {
    match s {
        "all" => Ok(SelectMode::All),
        "first" => Ok(SelectMode::First),
        "match" => Ok(SelectMode::Match),
        "closest" => Ok(SelectMode::Closest),
        _ => Err(js_error(ctx, "invalid selector mode")),
    }
}

fn pseudo(ctx: &Ctx<'_>, name: String) -> JsResult<Pseudo> {
    Ok(match name.trim_start_matches(':') {
        "before" => Pseudo::Before,
        "after" => Pseudo::After,
        "marker" => Pseudo::Marker,
        "placeholder" => Pseudo::Placeholder,
        "first-letter" => Pseudo::FirstLetter,
        "first-line" => Pseudo::FirstLine,
        "-webkit-scrollbar" => Pseudo::WebkitScrollbar,
        "-webkit-scrollbar-track" => Pseudo::WebkitScrollbarTrack,
        "-webkit-scrollbar-thumb" => Pseudo::WebkitScrollbarThumb,
        "-webkit-scrollbar-corner" => Pseudo::WebkitScrollbarCorner,
        "-webkit-scrollbar-button" => Pseudo::WebkitScrollbarButton,
        _ => return Err(js_error(ctx, "invalid pseudo-element")),
    })
}

fn movement(node: NodeId, arg: &Object<'_>) -> JsResult<CaretMove> {
    use CaretDirection as D;
    use CaretGranularity as G;
    let invalid = || js_error(arg.ctx(), "invalid caret movement");
    let affinity = |key| -> JsResult<_> {
        Ok(if arg.get::<_, bool>(key)? {
            Affinity::Upstream
        } else {
            Affinity::Downstream
        })
    };
    let scope = NodeId::from_raw(arg.get("scope")?);
    let x_hint: Option<f32> = arg.get("xHint")?;
    if x_hint.is_some_and(|x| !x.is_finite()) {
        return Err(invalid());
    }
    Ok(CaretMove {
        anchor: CaretPosition {
            node: NodeId::from_raw(arg.get("anchor")?),
            offset: arg.get("anchorOffset")?,
            affinity: affinity("anchorUpstream")?,
        },
        from: CaretPosition {
            node,
            offset: arg.get("offset")?,
            affinity: affinity("upstream")?,
        },
        scope: (!scope.is_none()).then_some(scope),
        x_hint,
        alter: match arg.get::<_, String>("alter")?.as_str() {
            "move" => CaretAlter::Move,
            "extend" => CaretAlter::Extend,
            _ => return Err(invalid()),
        },
        direction: match arg.get::<_, String>("direction")?.as_str() {
            "forward" => D::Forward,
            "backward" => D::Backward,
            "left" => D::Left,
            "right" => D::Right,
            "up" => D::Up,
            "down" => D::Down,
            _ => return Err(invalid()),
        },
        granularity: match arg.get::<_, String>("granularity")?.as_str() {
            "character" => G::Character,
            "word" => G::Word,
            "sentence" => G::Sentence,
            "line" => G::Line,
            "paragraph" => G::Paragraph,
            "lineboundary" => G::LineBoundary,
            "sentenceboundary" => G::SentenceBoundary,
            "paragraphboundary" => G::ParagraphBoundary,
            "documentboundary" => G::DocumentBoundary,
            _ => return Err(invalid()),
        },
    })
}

fn query<'js>(
    bridge: &Bridge,
    ctx: &Ctx<'js>,
    kind: u32,
    node: NodeId,
    arg: Value<'js>,
) -> JsResult<QueryValue> {
    let invalid = || js_error(ctx, "invalid document query");
    let object = || arg.as_object().ok_or_else(invalid);
    let array = || arg.as_array().ok_or_else(invalid);
    let point = || -> JsResult<Point> {
        Ok(Point {
            x: object()?.get("x")?,
            y: object()?.get("y")?,
        })
    };
    let text: String;
    let request = match kind {
        1 => Query::BoundingRect(node),
        2 => Query::ClientRects(node),
        3 => Query::BoxMetrics(node),
        4 => {
            text = object()?.get("property")?;
            let name: Option<String> = object()?.get("pseudo")?;
            Query::ComputedStyle {
                node,
                property: &text,
                pseudo: name.map(|s| pseudo(ctx, s)).transpose()?,
            }
        }
        5 => {
            text = object()?.get("selector")?;
            Query::Selector {
                scope: node,
                selector: &text,
                mode: mode(ctx, &object()?.get::<_, String>("mode")?)?,
            }
        }
        6 | 21 => {
            let hits = bridge.hits(point()?).map_err(|e| js_error(ctx, e))?;
            return Ok(if kind == 6 {
                QueryValue::Node(hits.into_iter().next())
            } else {
                QueryValue::Nodes(hits)
            });
        }
        7 => Query::SvgBBox(node),
        8 => Query::SvgComputedTextLength(node),
        9 => Query::FocusScroll(node),
        10 => Query::SheetRules(node),
        11 => Query::CaretRect(node, u32::from_js(ctx, arg.clone())?),
        12 => Query::OffsetFromPoint(node, point()?),
        13 => Query::SheetLoaded(node),
        14 => Query::TextRects {
            node,
            start_utf16: array()?.get(0)?,
            end_utf16: array()?.get(1)?,
        },
        15 => {
            let point = Point {
                x: array()?.get(0)?,
                y: array()?.get(1)?,
            };
            let hit = bridge
                .hit_test(point)
                .map_err(|e| js_error(ctx, e))?
                .or_else(|| {
                    bridge.with_snapshot(|tree, mirror| {
                        tree.nodes
                            .get(&tree.root)
                            .filter(|root| root.border_box.contains(point))
                            .map(|_| mirror.document())
                    })
                });
            let Some(hit) = hit else {
                return Ok(QueryValue::Caret(None));
            };
            Query::CaretAtHit { hit, point }
        }
        16 => Query::Scrollport(node),
        17 => Query::RevealCaret {
            host: node,
            focus: (NodeId::from_raw(array()?.get(0)?), array()?.get(1)?),
        },
        18 => Query::SelectionText {
            anchor: (node, array()?.get(0)?),
            focus: (NodeId::from_raw(array()?.get(1)?), array()?.get(2)?),
        },
        19 => Query::CaretMove(movement(node, object()?)?),
        20 => {
            let unit = match object()?.get::<_, u32>("clickCount")? {
                0 | 1 => PointerUnit::Character,
                2 => PointerUnit::Word,
                _ => PointerUnit::Paragraph,
            };
            let anchor = NodeId::from_raw(object()?.get("anchor")?);
            Query::SelectionAtHit {
                hit: node,
                point: point()?,
                unit,
                anchor: (!anchor.is_none()).then_some((anchor, object()?.get("anchorOffset")?)),
            }
        }
        _ => return Err(invalid()),
    };
    bridge.clone().query(request).map_err(|e| exception(ctx, e))
}

pub(super) fn rect(r: Rect) -> Json {
    json!({"x":r.origin.x,"y":r.origin.y,"width":r.size.width,"height":r.size.height})
}
fn caret(c: CaretPosition) -> Json {
    json!({"node":c.node.raw(),"offset":c.offset,"upstream":c.affinity==Affinity::Upstream})
}
pub(super) fn response<'js>(ctx: &Ctx<'js>, data: QueryValue) -> JsResult<Value<'js>> {
    let data = match data {
        QueryValue::Number(n) => return n.into_js(ctx),
        QueryValue::Void => return Ok(Value::new_undefined(ctx.clone())),
        QueryValue::Bool(v) => return v.into_js(ctx),
        QueryValue::String(v) => return v.into_js(ctx),
        QueryValue::Strings(v) => return v.into_js(ctx),
        QueryValue::Node(v) => json!(v.map(NodeId::raw)),
        QueryValue::Nodes(v) => {
            return v
                .into_iter()
                .map(NodeId::raw)
                .collect::<Vec<_>>()
                .into_js(ctx);
        }
        QueryValue::Rect(v) => rect(v),
        QueryValue::Rects(v) => Json::Array(v.into_iter().map(rect).collect()),
        QueryValue::BoxMetrics(m) => json!({"offsetParent":m.offset_parent.map(NodeId::raw),
            "offsetLeft":m.offset_left,"offsetTop":m.offset_top,"offsetWidth":m.offset_width,"offsetHeight":m.offset_height,
            "clientLeft":m.client_left,"clientTop":m.client_top,"clientWidth":m.client_width,"clientHeight":m.client_height,
            "scrollWidth":m.scroll_width,"scrollHeight":m.scroll_height}),
        QueryValue::Caret(v) => json!(v.map(|(n, o)| [n.raw(), o])),
        QueryValue::CaretMove(Some(m)) => {
            let mut focus = caret(m.focus);
            focus["xHint"] = json!(m.x_hint);
            if let Some(anchor) = m.canonical_anchor {
                focus["canonicalAnchor"] = caret(anchor);
            }
            focus
        }
        QueryValue::HitSelection(Some(hit)) => json!([hit.start, hit.end].map(|p| json!([
            p.node.raw(),
            p.offset,
            p.affinity == Affinity::Upstream
        ]))),
        QueryValue::CaretMove(None) | QueryValue::HitSelection(None) => Json::Null,
    };
    value(ctx, data)
}

fn name(n: ParsedName) -> Json {
    json!({
        "namespace": (!n.namespace.is_empty()).then_some(n.namespace),
        "localName": n.local,
        "prefix": n.prefix
    })
}

fn parsed_node(node: ParsedNode) -> Json {
    match node {
        ParsedNode::Text(text) => json!({
            "kind": "text", "value": String::from_utf16_lossy(&text)
        }),
        ParsedNode::Comment(text) => json!({
            "kind": "comment", "value": String::from_utf16_lossy(&text)
        }),
        ParsedNode::Doctype {
            name,
            public_id,
            system_id,
        } => json!({
            "kind": "doctype",
            "name": String::from_utf16_lossy(&name),
            "publicId": String::from_utf16_lossy(&public_id),
            "systemId": String::from_utf16_lossy(&system_id)
        }),
        ParsedNode::Element {
            name: tag,
            attrs,
            children,
        } => {
            let mut element = name(tag);
            element["kind"] = json!("element");
            element["attrs"] = Json::Array(
                attrs
                    .into_iter()
                    .map(|(n, v)| {
                        let mut attr = name(n);
                        attr["value"] = json!(String::from_utf16_lossy(&v));
                        attr
                    })
                    .collect(),
            );
            element["children"] = nodes(children);
            element
        }
    }
}

fn nodes(input: Vec<ParsedNode>) -> Json {
    Json::Array(input.into_iter().map(parsed_node).collect())
}

pub(super) fn install<'js>(bridge: &Bridge, ctx: &Ctx<'js>, host: &Object<'js>) -> JsResult<()> {
    let b = bridge.clone();
    host.set(
        "query",
        Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>, kind: u32, id: u32, arg: Opt<Value<'js>>| {
                let arg = arg.0.unwrap_or_else(|| Value::new_undefined(ctx.clone()));
                response(&ctx, query(&b, &ctx, kind, NodeId::from_raw(id), arg)?)
            },
        )?,
    )?;
    let b = bridge.clone();
    host.set(
        "queryNumber",
        Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>, kind: u32, id: u32, field: u32| {
                if kind == 3
                    && let QueryValue::BoxMetrics(m) = b
                        .clone()
                        .query(Query::BoxMetrics(NodeId::from_raw(id)))
                        .map_err(|e| exception(&ctx, e))?
                    && let Some(n) = m.number(field)
                {
                    return Ok(n);
                }
                Err(js_error(&ctx, "invalid numeric query"))
            },
        )?,
    )?;
    let b = bridge.clone();
    host.set(
        "layoutGeneration",
        Function::new(ctx.clone(), move || {
            b.with_snapshot(|tree, _| tree.generation as f64)
        })?,
    )?;
    let b = bridge.clone();
    host.set(
        "parseFragment",
        Function::new(ctx.clone(), move |ctx: Ctx<'js>, html: String, id: u32| {
            let parsed = b
                .engine(|e, _| e.parse_fragment(NodeId::from_raw(id), &units(&html)))
                .map_err(|e| engine_error(&ctx, e))?;
            value(&ctx, nodes(parsed))
        })?,
    )?;
    host.set(
        "parseXml",
        Function::new(ctx.clone(), move |ctx: Ctx<'js>, xml: String| {
            let parsed = match oxreact_assets::xml::parse_xml(&units(&xml)) {
                Ok(parsed) => nodes(parsed),
                Err(error) => {
                    json!({"error":error.message, "line":error.line, "column":error.column})
                }
            };
            value(&ctx, parsed)
        })?,
    )?;
    let b = bridge.clone();
    host.set(
        "parseHtml",
        Function::new(ctx.clone(), move |ctx: Ctx<'js>, html: String| {
            let parsed = b
                .engine(|e, _| e.parse_html_document(&units(&html)))
                .map_err(|e| engine_error(&ctx, e))?;
            value(
                &ctx,
                json!({"quirksMode":parsed.quirks_mode.to_flags(),"nodes":nodes(parsed.nodes)}),
            )
        })?,
    )?;
    let b = bridge.clone();
    host.set(
        "cssSpecifiedValue",
        Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>, property: String, text: String| {
                value(
                    &ctx,
                    json!(b.js_engine(&ctx, |e| e.specified_value(&property, &text))?),
                )
            },
        )?,
    )?;
    let b = bridge.clone();
    host.set(
        "cssParseRule",
        Function::new(ctx.clone(), move |ctx: Ctx<'js>, text: String| {
            value(
                &ctx,
                json!(
                    b.js_engine(&ctx, |e| e.parse_rule(&units(&text)))?
                        .map(|s| String::from_utf16_lossy(&s))
                ),
            )
        })?,
    )?;
    let b = bridge.clone();
    host.set(
        "cssSupports",
        Function::new(ctx.clone(), move |ctx: Ctx, text: String| {
            b.js_engine(&ctx, |e| e.css_supports(&units(&text)))
        })?,
    )?;
    let b = bridge.clone();
    host.set(
        "matchMedia",
        Function::new(ctx.clone(), move |ctx: Ctx<'js>, text: String| {
            let (media, matches) = b.js_engine(&ctx, |e| e.evaluate_media(&units(&text)))?;
            value(
                &ctx,
                json!({"media":String::from_utf16_lossy(&media),"matches":matches}),
            )
        })?,
    )?;
    let b = bridge.clone();
    host.set(
        "measureText",
        Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>, font: String, text: String| {
                let m = b
                    .engine(|e, _| {
                        e.measure_text(MeasureText {
                            font_css: &font,
                            text: &units(&text),
                            direction: Direction::Ltr,
                            letter_spacing: 0.,
                            word_spacing: 0.,
                            font_environment: None,
                        })
                    })
                    .map_err(|e| engine_error(&ctx, e))?;
                value(
                    &ctx,
                    json!({
                        "width": m.width,
                        "actualBoundingBoxLeft": m.actual_left,
                        "actualBoundingBoxRight": m.actual_right,
                        "actualBoundingBoxAscent": m.actual_ascent,
                        "actualBoundingBoxDescent": m.actual_descent,
                        "fontBoundingBoxAscent": m.font_ascent,
                        "fontBoundingBoxDescent": m.font_descent,
                        "emHeightAscent": m.em_ascent,
                        "emHeightDescent": m.em_descent,
                        "alphabeticBaseline": m.alphabetic_baseline,
                        "hangingBaseline": m.hanging_baseline,
                        "ideographicBaseline": m.ideographic_baseline
                    }),
                )
            },
        )?,
    )
}
