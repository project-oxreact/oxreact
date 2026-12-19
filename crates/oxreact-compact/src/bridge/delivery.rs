// SPDX-License-Identifier: MIT
//! Move only plain data across the engine boundary. Delivery happens after
//! the mutable engine borrow is gone so a callback can synchronously reflow.
use super::*;
use oxreact_types::engine::{CssLength, FaceId, IntersectionOptions, LogicalSize, ResizeBox};
use rquickjs::Array;

fn sizes(list: Vec<LogicalSize>) -> Json {
    Json::Array(
        list.into_iter()
            .map(|s| json!({"inlineSize":s.inline_size,"blockSize":s.block_size}))
            .collect(),
    )
}

fn collect(b: &Bridge, depth: u32) -> Result<Json, String> {
    // Prime descendants before the realm consumes their resize flags. The
    // child delivery will update its own geometry after resize listeners run.
    b.layout_local()?;
    b.sync_children()?;
    let offsets = b.with_snapshot(|tree, _| {
        tree.nodes
            .values()
            .filter_map(|f| f.scroll.map(|s| (s.owner, s.offset)))
            .collect::<BTreeMap<_, _>>()
    });
    let previous = std::mem::replace(&mut b.0.borrow_mut().offsets, offsets.clone());
    let scroll: Vec<_> = offsets
        .iter()
        .filter(|(n, p)| previous.get(*n) != Some(*p))
        .map(|(id, p)| json!({"target":id.raw(),"x":p.x,"y":p.y}))
        .collect();
    let ancestors = if b
        .engine(|e, _| Ok(e.observes_outer_viewport()))
        .map_err(message)?
    {
        b.ancestors()?
    } else {
        Vec::new()
    };
    let origin = b.0.borrow().frame.time_origin;
    b.engine(|engine, input| {
        let delivery = engine.resize_entries(depth);
        let resize: Vec<_> = delivery
            .entries
            .into_iter()
            .map(|r| {
                json!({
                    "target": r.target.raw(),
                    "observer": r.observer,
                    "contentRect": query::rect(r.content_rect),
                    "contentBoxSize": sizes(r.content_box),
                    "borderBoxSize": sizes(r.border_box),
                    "devicePixelContentBoxSize": sizes(r.device_pixel_content_box)
                })
            })
            .collect();
        // Observer callbacks can change layout. Sample intersections only
        // after the final resize pass, when the geometry has settled.
        let intersection: Vec<_> = if resize.is_empty() {
            engine
                .embedded_intersections(origin, Instant::now(), &ancestors)
                .into_iter()
                .map(|e| {
                    json!({
                        "observer": e.observer,
                        "target": e.target.raw(),
                        "time": e.time.as_secs_f64() * 1000.,
                        "rootBounds": e.root_bounds.map(query::rect),
                        "boundingClientRect": query::rect(e.bounds),
                        "intersectionRect": query::rect(e.intersection),
                        "intersectionRatio": e.ratio,
                        "isIntersecting": e.is_intersecting
                    })
                })
                .collect()
        } else {
            Vec::new()
        };
        let images: Vec<_> = engine
            .take_image_events()
            .into_iter()
            .map(|i| json!([i.target.raw(), i.id, i.natural_size]))
            .collect();
        let started: Vec<_> = engine
            .take_font_load_starts()
            .into_iter()
            .map(|face| face.0)
            .collect();
        let finished: Vec<_> = engine
            .take_font_completions()
            .into_iter()
            .map(|f| json!([f.face.0, f.result.err()]))
            .collect();
        let animations: Vec<_> = engine
            .take_animation_events()
            .into_iter()
            .map(|a| {
                json!({
                    "target": a.target.raw(),
                    "pseudo": a.pseudo,
                    "type": format!("{:?}", a.kind).to_ascii_lowercase(),
                    "name": a.name,
                    "elapsedTime": a.elapsed_time
                })
            })
            .collect();
        Ok(json!({
            "scroll": scroll,
            "resize": resize,
            "next": delivery.next_depth,
            "skipped": delivery.skipped,
            "intersection": intersection,
            "images": images,
            "started": started,
            "finished": finished,
            "animations": animations,
            "epoch": input.tick.viewport.epoch
        }))
    })
    .map_err(message)
}

pub(super) fn install<'js>(bridge: &Bridge, ctx: &Ctx<'js>, host: &Object<'js>) -> JsResult<()> {
    let b = bridge.clone();
    host.set(
        "scrollOffset",
        Function::new(ctx.clone(), move |ctx: Ctx<'js>, id: u32| {
            b.layout_local().map_err(|e| js_error(&ctx, e))?;
            let p = b.with_snapshot(|tree, _| {
                tree.nodes
                    .values()
                    .filter_map(|f| f.scroll)
                    .find(|s| s.owner.raw() == id)
                    .map(|s| s.offset)
                    .unwrap_or_default()
            });
            value(&ctx, json!({"left":p.x,"top":p.y}))
        })?,
    )?;
    let b = bridge.clone();
    host.set(
        "fontLoad",
        Function::new(ctx.clone(), move |ctx: Ctx<'js>, id: u32| {
            b.engine(|e, _| e.font_load(FaceId(id)))
                .map_err(|e| engine_error(&ctx, e))
        })?,
    )?;
    let b = bridge.clone();
    host.set(
        "fontMatch",
        Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>, font: String, text: String| {
                b.engine(|e, _| e.match_font_faces(&units(&font), &units(&text)))
                    .map(|faces| faces.into_iter().map(|f| f.0).collect::<Vec<_>>())
                    .map_err(|e| engine_error(&ctx, e))
            },
        )?,
    )?;
    let b = bridge.clone();
    host.set(
        "observeResize",
        Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>, id: u32, target: u32, kind: String| {
                let kind = match kind.as_str() {
                    "content-box" => ResizeBox::ContentBox,
                    "border-box" => ResizeBox::BorderBox,
                    "device-pixel-content-box" => ResizeBox::DevicePixelContentBox,
                    _ => return Err(js_error(&ctx, "unknown resize box")),
                };
                b.js_engine(&ctx, |e| {
                    e.observe_resize(id, NodeId::from_raw(target), kind)
                })?;
                Ok(())
            },
        )?,
    )?;
    let b = bridge.clone();
    host.set(
        "observeIntersection",
        Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>, id: u32, target: u32, o: Object<'js>| {
                let root = o.get::<_, Option<u32>>("root")?.map(NodeId::from_raw);
                let thresholds: Vec<f64> = o.get("thresholds")?;
                let lengths: Array = o.get("rootMargin")?;
                let mut root_margin = [CssLength::Px(0.); 4];
                if lengths.len() != 4 || thresholds.iter().any(|t| !(0.0..=1.0).contains(t)) {
                    return Err(js_error(&ctx, "invalid intersection options"));
                }
                for (i, entry) in root_margin.iter_mut().enumerate() {
                    let l: Object = lengths.get(i)?;
                    let n: f64 = l.get("value")?;
                    *entry = match l.get::<_, String>("unit")?.as_str() {
                        "%" => CssLength::Percent(n),
                        "px" => CssLength::Px(n),
                        _ => return Err(js_error(&ctx, "invalid margin unit")),
                    };
                }
                b.js_engine(&ctx, |e| {
                    e.observe_intersection(
                        id,
                        NodeId::from_raw(target),
                        IntersectionOptions {
                            root,
                            root_margin,
                            thresholds,
                        },
                    )
                })?;
                Ok(())
            },
        )?,
    )?;
    let b = bridge.clone();
    host.set(
        "unobserveResize",
        Function::new(ctx.clone(), move |ctx: Ctx, id: u32, target: u32| {
            b.js_engine(&ctx, |e| e.unobserve_resize(id, NodeId::from_raw(target)))
        })?,
    )?;
    let b = bridge.clone();
    host.set(
        "disconnectResize",
        Function::new(ctx.clone(), move |ctx: Ctx, id: u32| {
            b.js_engine(&ctx, |e| e.disconnect_resize(id))
        })?,
    )?;
    let b = bridge.clone();
    host.set(
        "unobserveIntersection",
        Function::new(ctx.clone(), move |ctx: Ctx, id: u32, target: u32| {
            b.js_engine(&ctx, |e| {
                e.unobserve_intersection(id, NodeId::from_raw(target))
            })
        })?,
    )?;
    let b = bridge.clone();
    host.set(
        "disconnectIntersection",
        Function::new(ctx.clone(), move |ctx: Ctx, id: u32| {
            b.js_engine(&ctx, |e| e.disconnect_intersection(id))
        })?,
    )?;
    let b = bridge.clone();
    let collect = Function::new(ctx.clone(), move |ctx: Ctx<'js>, depth: u32| {
        value(&ctx, collect(&b, depth).map_err(|e| js_error(&ctx, e))?)
    })?;
    let install: Function = ctx.eval(include_str!("delivery.js"))?;
    let b = bridge.clone();
    let live = Function::new(ctx.clone(), move || b.is_live())?;
    install.call((host.clone(), collect, live))
}
