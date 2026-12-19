// SPDX-License-Identifier: MIT
//! Canvas commands use the ordinary journal. Only reads cross to the
//! renderer, at the precise resource watermark after the DOM's flush.

use super::{Bridge, NodeId, js_error, json, units, value};
use oxreact_gpu::CanvasPixels;
use oxreact_types::{DocumentId, render::ResourceSeq};
use rquickjs::{ArrayBuffer, Ctx, Function, Object, Result as JsResult, TypedArray, U8Clamped};
use std::rc::Rc;

type Region = ([i32; 2], [u32; 2]);
pub type Reader = Box<dyn Fn(NodeId, ResourceSeq, Option<Region>) -> Result<CanvasPixels, String>>;

pub type DocumentReader =
    Box<dyn Fn(DocumentId, NodeId, ResourceSeq, Option<Region>) -> Result<CanvasPixels, String>>;
pub(super) type Capture =
    Rc<dyn Fn(DocumentId, NodeId, ResourceSeq, Option<Region>) -> Result<CanvasPixels, String>>;

impl Bridge {
    pub fn set_canvas_reader(&self, reader: Reader) {
        self.set_document_canvas_reader(Box::new(move |doc, id, seq, region| {
            if doc != DocumentId::ROOT {
                return Err("renderer supports only the main document".into());
            }
            reader(id, seq, region)
        }));
    }

    pub fn set_document_canvas_reader(&self, reader: DocumentReader) {
        self.0.borrow_mut().canvas = Some(reader.into());
    }

    fn capture(&self, id: u32, region: Option<Region>) -> Result<CanvasPixels, String> {
        let state = self.0.borrow();
        let reader = state
            .canvas
            .as_ref()
            .ok_or("canvas readback requires a renderer")?;
        let sender = state
            .resources
            .as_ref()
            .ok_or("document has been removed")?;
        reader(
            sender.document(),
            NodeId::from_raw(id),
            sender.watermark(),
            region,
        )
    }
}

pub(super) fn install<'js>(bridge: &Bridge, ctx: &Ctx<'js>, host: &Object<'js>) -> JsResult<()> {
    host.set(
        "prepareImageBitmap",
        Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>, pixels: TypedArray<'js, u8>, request: String| {
                let bytes = super::copy_bytes(&pixels)?;
                value(
                    &ctx,
                    json!(oxreact_assets::prepare_image_bitmap(bytes, &request)),
                )
            },
        )?,
    )?;
    let b = bridge.clone();
    host.set(
        "cssParseColor",
        Function::new(ctx.clone(), move |ctx: Ctx<'js>, css: String, id: u32| {
            let color = b.js_engine(&ctx, |e| e.parse_color(NodeId::from_raw(id), &units(&css)))?;
            value(&ctx, json!(color))
        })?,
    )?;
    let b = bridge.clone();
    host.set(
        "cssValidateFilter",
        Function::new(ctx.clone(), move |ctx: Ctx, css: String| {
            b.js_engine(&ctx, |e| e.validate_filter(&units(&css)))
        })?,
    )?;
    let b = bridge.clone();
    host.set(
        "cssParseCanvasFont",
        Function::new(ctx.clone(), move |ctx: Ctx<'js>, css: String, id: u32| {
            let font = b.js_engine(&ctx, |e| {
                e.parse_canvas_font(NodeId::from_raw(id), &units(&css))
            })?;
            value(
                &ctx,
                json!(font.map(|text| String::from_utf16_lossy(&text))),
            )
        })?,
    )?;
    // Like the reference backend, defer image dimensions to the DOM's
    // naturalWidth and naturalHeight from the last committed load event.
    host.set(
        "canvasImageSize",
        Function::new(ctx.clone(), |_id: u32| rquickjs::Null)?,
    )?;
    let b = bridge.clone();
    host.set(
        "canvasReadback",
        Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>, id: u32, x: i32, y: i32, w: u32, h: u32| {
                let pixels = b
                    .capture(id, Some(([x, y], [w, h])))
                    .map_err(|e| js_error(&ctx, e))?;
                let bytes = ArrayBuffer::new(ctx, pixels.rgba)?;
                TypedArray::<U8Clamped>::from_arraybuffer(bytes)
            },
        )?,
    )?;
    let b = bridge.clone();
    host.set(
        "canvasEncodeSync",
        Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>, id: u32, mime: String, quality: Option<f64>| {
                let bytes = b
                    .capture(id, None)
                    .and_then(|p| p.encode(&mime, quality))
                    .map_err(|e| js_error(&ctx, e))?;
                ArrayBuffer::new(ctx, bytes)
            },
        )?,
    )?;
    // Capture synchronously at toBlob's call site. Return a rejected promise
    // on failure, so the DOM posts the null callback in the usual task.
    let wrap: Function =
        ctx.eval("(encode) => async (id, mime, quality) => encode(id, mime, quality)")?;
    let encode: Function = wrap.call((host.get::<_, Function>("canvasEncodeSync")?,))?;
    host.set("canvasEncode", encode)
}
