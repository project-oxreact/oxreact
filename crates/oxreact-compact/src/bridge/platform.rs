// SPDX-License-Identifier: MIT
//! Desktop request channel. Each service is installed only when the embedder
//! supplies it. Completion can arrive on any thread, including after teardown.
use super::*;
use oxreact_types::{
    host::{ClipboardItem, HostError, HostRequest, HostValue},
    native::WindowOp,
    render::FrameDemand,
};
use rquickjs::{Array, FromJs, function::Opt};
use std::sync::mpsc;

#[derive(Clone, Copy, Debug, Default)]
pub struct Platform {
    pub clipboard: bool,
    pub files: bool,
    pub open_external: bool,
    pub window: bool,
    pub fullscreen: bool,
}

type Outcome = Result<HostValue, HostError>;
pub type Reply = Box<dyn FnOnce(Outcome) + Send>;
type Dispatch = Rc<dyn Fn(HostRequest, Reply)>;
pub(super) type Backend = (Platform, Dispatch);

impl Bridge {
    /// Configure platform features before installing the DOM. Dispatch must
    /// return promptly and invoke the supplied reply exactly once.
    pub fn set_platform(
        &self,
        features: Platform,
        dispatch: impl Fn(HostRequest, Reply) + 'static,
    ) {
        self.0.borrow_mut().platform = Some((features, Rc::new(dispatch)));
    }
}

#[derive(Clone)]
struct Channel {
    dispatch: Dispatch,
    tx: mpsc::Sender<(u32, Outcome)>,
    demand: FrameDemand,
}
impl Channel {
    fn send(&self, id: u32, request: HostRequest) {
        let tx = self.tx.clone();
        let demand = self.demand.clone();
        (self.dispatch)(
            request,
            Box::new(move |result| {
                if tx.send((id, result)).is_ok() {
                    demand.request_frame();
                }
            }),
        );
    }
}

fn packet<'js>(ctx: &Ctx<'js>, id: u32, result: Outcome) -> JsResult<Array<'js>> {
    let reply = Array::new(ctx.clone())?;
    reply.set(0, id)?;
    reply.set(1, result.is_ok())?;
    let payload = match result {
        Err(error) => value(ctx, json!([error.name, error.message]))?,
        Ok(HostValue::Clipboard(items)) => {
            let data = Array::new(ctx.clone())?;
            for (i, item) in items.into_vec().into_iter().enumerate() {
                let pair = Array::new(ctx.clone())?;
                pair.set(0, item.mime)?;
                pair.set(1, TypedArray::<u8>::new_copy(ctx.clone(), &*item.bytes)?)?;
                data.set(i, pair)?;
            }
            data.into_value()
        }
        Ok(HostValue::Files(files)) => {
            let data = Array::new(ctx.clone())?;
            for (i, file) in files.into_vec().into_iter().enumerate() {
                let entry = Array::new(ctx.clone())?;
                entry.set(0, file.name)?;
                entry.set(1, file.mime)?;
                entry.set(2, file.last_modified_ms as f64)?;
                entry.set(3, TypedArray::<u8>::new_copy(ctx.clone(), &*file.bytes)?)?;
                data.set(i, entry)?;
            }
            data.into_value()
        }
        Ok(HostValue::Done) => Value::new_undefined(ctx.clone()),
        Ok(HostValue::Cancelled) => Value::new_null(ctx.clone()),
        Ok(HostValue::Updater(_)) => return Err(js_error(ctx, "unexpected update reply")),
    };
    reply.set(2, payload)?;
    Ok(reply)
}

pub(super) fn install<'js>(b: &Bridge, ctx: &Ctx<'js>, host: &Object<'js>) -> JsResult<()> {
    let Some((features, dispatch)) = b.0.borrow().platform.clone() else {
        return Ok(());
    };
    let (tx, rx) = mpsc::channel();
    let channel = Channel {
        dispatch,
        tx,
        demand: b.0.borrow().signal.demand.clone(),
    };
    if features.clipboard {
        let c = channel.clone();
        host.set(
            "clipboardRead",
            Function::new(ctx.clone(), move |id: u32| {
                c.send(id, HostRequest::ClipboardRead { id })
            })?,
        )?;
        let c = channel.clone();
        host.set(
            "clipboardWrite",
            Function::new(ctx.clone(), move |id: u32, data: Array<'js>| {
                let items = data
                    .iter::<Array>()
                    .map(|entry| {
                        let pair = entry?;
                        let mime = pair.get(0)?;
                        let bytes = copy_bytes(&pair.get(1)?)?.into();
                        Ok(ClipboardItem { mime, bytes })
                    })
                    .collect::<JsResult<Box<[_]>>>()?;
                c.send(id, HostRequest::ClipboardWrite { id, items });
                Ok::<_, rquickjs::Error>(())
            })?,
        )?;
    }
    if features.files {
        let c = channel.clone();
        host.set(
            "fileOpen",
            Function::new(
                ctx.clone(),
                move |id: u32, accept: Vec<String>, multiple: bool| {
                    c.send(
                        id,
                        HostRequest::FileOpen {
                            id,
                            accept: accept.into_boxed_slice(),
                            multiple,
                        },
                    )
                },
            )?,
        )?;
        let c = channel.clone();
        let blobs = b.0.borrow().blobs.clone();
        host.set(
            "fileSave",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'js>, id: u32, url: String, suggested_name: String| {
                    let key = url.split('#').next().unwrap_or_default();
                    let asset = blobs
                        .lock()
                        .ok()
                        .and_then(|registry| registry.get(key).cloned());
                    let (bytes, mime) =
                        asset.ok_or_else(|| js_error(&ctx, "download requires a live blob URL"))?;
                    c.send(
                        id,
                        HostRequest::FileSave {
                            id,
                            suggested_name,
                            mime,
                            bytes,
                        },
                    );
                    Ok::<_, rquickjs::Error>(())
                },
            )?,
        )?;
    }
    if features.open_external {
        let c = channel.clone();
        host.set(
            "openExternal",
            Function::new(ctx.clone(), move |ctx: Ctx<'js>, id: u32, url: String| {
                let url = Url::parse(&url).map_err(|e| js_error(&ctx, e))?;
                if !matches!(url.scheme(), "http" | "https" | "mailto" | "tel") {
                    return Err(js_error(&ctx, "unsupported external URL"));
                }
                c.send(
                    id,
                    HostRequest::OpenExternal {
                        id,
                        url: url.into(),
                    },
                );
                Ok(())
            })?,
        )?;
    }
    if features.fullscreen {
        let c = channel.clone();
        host.set(
            "fullscreen",
            Function::new(ctx.clone(), move |id: u32, enter: bool| {
                c.send(id, HostRequest::Fullscreen { id, enter })
            })?,
        )?;
    }
    if features.window {
        host.set(
            "windowOp",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'js>, id: u32, op: String, arg: Opt<Value<'js>>| {
                    let value = arg.0.unwrap_or_else(|| Value::new_undefined(ctx.clone()));
                    let op = match op.as_str() {
                        "focus" => WindowOp::Focus,
                        "title" => WindowOp::SetTitle(String::from_js(&ctx, value)?),
                        "zoom" => {
                            let factor = f64::from_js(&ctx, value)?;
                            if !factor.is_finite() || factor <= 0. {
                                return Err(js_error(&ctx, "invalid zoom"));
                            }
                            WindowOp::SetZoom(factor)
                        }
                        "close" => WindowOp::Close,
                        "relaunch" => WindowOp::Relaunch,
                        "exit" => WindowOp::Exit(i32::from_js(&ctx, value)?),
                        "menu" => {
                            let template = String::from_js(&ctx, value)?;
                            let menu = menu::parse_menu(&template).map_err(|error| {
                                js_error(&ctx, format!("invalid menu: {error}"))
                            })?;
                            WindowOp::SetMenu(menu)
                        }
                        _ => return Err(js_error(&ctx, "unsupported compact window operation")),
                    };
                    channel.send(id, HostRequest::Window { id, op });
                    Ok(())
                },
            )?,
        )?;
    }
    host.set(
        "platformDrain",
        Function::new(ctx.clone(), move |ctx: Ctx<'js>| {
            rx.try_iter()
                .map(|(id, result)| packet(&ctx, id, result))
                .collect::<JsResult<Vec<_>>>()
        })?,
    )
}
