// SPDX-License-Identifier: MIT
//! Host services for one document. Threaded producers send data, never JS
//! values. The desktop may attach its event-loop wake callback after startup.

use super::*;
mod data;
mod network;
pub(super) use network::Net;
mod storage;
use oxreact_types::{
    native::{NativeCall, NativeEvents},
    render::FrameDemand,
};
use rquickjs::function::Opt;
use std::sync::{
    Mutex, OnceLock,
    atomic::{AtomicBool, Ordering},
    mpsc,
};
#[cfg(feature = "app-runtime")]
pub(crate) use storage::crash_directory;
pub(super) use storage::{Storage, root as storage_root};
use url::quirks;

pub(super) type Blobs = Arc<Mutex<BTreeMap<String, (Arc<[u8]>, String)>>>;
type Waker = Arc<OnceLock<Box<dyn Fn() + Send + Sync>>>;
#[derive(Clone)]
pub(super) struct Signal {
    callback: Waker,
    pending: Arc<AtomicBool>,
    pub demand: FrameDemand,
}
impl Signal {
    pub fn new() -> Self {
        Self::with_callback(Waker::default())
    }
    pub fn child(&self) -> Self {
        Self::with_callback(self.callback.clone())
    }
    fn with_callback(callback: Waker) -> Self {
        let pending = Arc::new(AtomicBool::new(false));
        let wake = callback.clone();
        let ready = pending.clone();
        let demand = FrameDemand::new(move || {
            ready.store(true, Ordering::Release);
            if let Some(w) = wake.get() {
                w();
            }
        });
        Self {
            callback,
            pending,
            demand,
        }
    }
    fn reset(&self) {
        self.pending.store(false, Ordering::Release);
        self.demand.begin_tick();
    }
}

impl Bridge {
    pub fn set_waker(&self, wake: impl Fn() + Send + Sync + 'static) {
        let signal = self.0.borrow().signal.clone();
        let _ = signal.callback.set(Box::new(wake));
        if self.pending_work()
            && let Some(wake) = signal.callback.get()
        {
            wake();
        }
    }
    pub fn pending_work(&self) -> bool {
        let state = self.0.borrow();
        state.signal.pending.load(Ordering::Acquire)
            || state.frame.children.values().any(Self::pending_work)
    }
}

struct NativeQueue(mpsc::Sender<Json>, FrameDemand);
impl NativeQueue {
    fn push(&self, event: Json) {
        if self.0.send(event).is_ok() {
            self.1.request_frame();
        }
    }
}
impl NativeEvents for NativeQueue {
    fn emit(&self, event: &str, payload: String) {
        self.push(json!(["event", event, payload]));
    }
}

struct Attachment(Arc<dyn NativeDispatcher>);
impl Drop for Attachment {
    fn drop(&mut self) {
        self.0.detach();
    }
}

fn parsed<'js>(ctx: &Ctx<'js>, url: Url) -> JsResult<Value<'js>> {
    value(
        ctx,
        json!({"href":url.as_str(),"origin":quirks::origin(&url),"protocol":quirks::protocol(&url),
        "host":quirks::host(&url),"hostname":quirks::hostname(&url),"port":quirks::port(&url),
        "pathname":quirks::pathname(&url),"search":quirks::search(&url),"hash":quirks::hash(&url),
        "username":url.username(),"password":url.password().unwrap_or_default()}),
    )
}

pub(super) fn install<'js>(bridge: &Bridge, ctx: &Ctx<'js>, host: &Object<'js>) -> JsResult<()> {
    host.set(
        "parseURL",
        Function::new(
            ctx.clone(),
            |ctx: Ctx<'js>, input: String, base: Opt<Option<String>>| {
                let url = match base.0.flatten() {
                    Some(base) => Url::parse(&base).and_then(|u| u.join(&input)),
                    None => Url::parse(&input),
                };
                url.ok().map(|u| parsed(&ctx, u)).transpose()
            },
        )?,
    )?;
    host.set(
        "updateURL",
        Function::new(
            ctx.clone(),
            |ctx: Ctx<'js>, href: String, field: String, s: String| {
                let mut u = Url::parse(&href).map_err(|e| js_error(&ctx, e))?;
                match field.as_str() {
                    "protocol" => _ = quirks::set_protocol(&mut u, &s),
                    "username" => _ = quirks::set_username(&mut u, &s),
                    "password" => _ = quirks::set_password(&mut u, &s),
                    "hostname" => _ = quirks::set_hostname(&mut u, &s),
                    "host" => _ = quirks::set_host(&mut u, &s),
                    "port" => _ = quirks::set_port(&mut u, &s),
                    "pathname" => quirks::set_pathname(&mut u, &s),
                    "search" => quirks::set_search(&mut u, &s),
                    "hash" => quirks::set_hash(&mut u, &s),
                    _ => return Err(js_error(&ctx, "invalid URL field")),
                }
                parsed(&ctx, u)
            },
        )?,
    )?;
    let b = bridge.clone();
    host.set(
        "documentBaseChanged",
        Function::new(ctx.clone(), move |ctx: Ctx, url: String| {
            b.js_engine(&ctx, |e| {
                e.set_document_fallback_base(&url);
            })
        })?,
    )?;
    host.set(
        "navigationWarning",
        Function::new(ctx.clone(), |s: String| eprintln!("Navigation: {s}"))?,
    )?;
    data::install(bridge, ctx, host)?;
    network::install(bridge, ctx, host)?;
    let signal = bridge.0.borrow().signal.clone();
    let tick = signal.clone();
    let b = bridge.clone();
    host.set(
        "beginDelivery",
        Function::new(ctx.clone(), move |ctx: Ctx| {
            tick.reset();
            // Finalizers enqueue ordinary journal releases at the next
            // checkpoint. Never run GC inside a flush or a State borrow.
            let collect = b.0.borrow_mut().staging.bitmaps.due(Instant::now());
            if collect {
                ctx.run_gc();
            }
        })?,
    )?;
    storage::install(bridge, ctx, host)?;
    host.set(
        "utf8Encode",
        Function::new(ctx.clone(), |ctx: Ctx<'js>, text: String| {
            TypedArray::new(ctx, text.into_bytes())
        })?,
    )?;
    host.set(
        "utf8Decode",
        Function::new(ctx.clone(), |v: TypedArray<'js, u8>| {
            copy_bytes(&v).map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
        })?,
    )?;
    if let Some(dispatcher) = bridge.0.borrow().native.clone() {
        let (tx, rx) = mpsc::channel();
        let queue = Arc::new(NativeQueue(tx, signal.demand.clone()));
        host.set("nativeModules", dispatcher.modules())?;
        dispatcher.attach(queue.clone());
        let attachment = Attachment(dispatcher);
        host.set(
            "nativeInvoke",
            Function::new(
                ctx.clone(),
                move |id: u32, module: String, command: String, args: String| {
                    let q = queue.clone();
                    attachment.0.invoke(
                        NativeCall {
                            module,
                            command,
                            args,
                        },
                        Box::new(move |result| {
                            let ok = result.is_ok();
                            q.push(json!(["reply", id, ok, result.unwrap_or_else(|s| s)]));
                        }),
                    );
                },
            )?,
        )?;
        host.set(
            "deliverNative",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'js>, dispatch: Function<'js>| {
                    // A native event or reply is a task. Its promise jobs must run
                    // before the next message. Leave the rest on the channel if a
                    // callback fails or a busy producer fills this turn's budget.
                    const LIMIT: usize = 128;
                    for _ in 0..LIMIT {
                        let Ok(event) = rx.try_recv() else {
                            return Ok(());
                        };
                        let result = value(&ctx, event)
                            .and_then(|message| dispatch.call::<_, ()>((message,)))
                            .and_then(|()| crate::drain(&ctx));
                        if let Err(error) = result {
                            signal.demand.request_frame();
                            return Err(error);
                        }
                    }
                    signal.demand.request_frame();
                    Ok(())
                },
            )?,
        )?;
    }
    Ok(())
}
