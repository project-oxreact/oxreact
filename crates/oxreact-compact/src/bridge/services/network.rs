// SPDX-License-Identifier: MIT
//! Same-origin requests read the pack. External traffic goes exclusively
//! through oxreact-net and the embedded app's allowlist.
use super::*;
use oxreact_net::{Allowlist, Data, Event, Redirect, Request, Response, Transport};
use rquickjs::{Array, IntoJs};
use std::collections::VecDeque;

pub(in crate::bridge) struct Net {
    pack: Arc<Pack>,
    url: Url,
    opaque: bool,
    entry: String,
    blobs: Blobs,
    transport: Transport,
    rx: Receiver<(u32, Event)>,
    queued: VecDeque<(u32, Event)>,
    bodies: BTreeMap<u32, (Vec<u8>, usize)>,
    demand: FrameDemand,
}

impl Net {
    fn new(s: &State) -> Self {
        let allow: Vec<String> = s
            .manifest
            .pointer("/network/allow")
            .cloned()
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default();
        let (tx, rx) = mpsc::channel();
        let transport = Transport::new(Allowlist::new(&allow, None), tx);
        let demand = s.signal.demand.clone();
        transport.set_waker(move || demand.request_frame());
        Self {
            pack: s
                .engine
                .as_ref()
                .expect("live document during install")
                .borrow_owner()
                .clone(),
            url: s.url.clone(),
            opaque: s.frame.opaque,
            entry: s.manifest["entry_html"]
                .as_str()
                .unwrap_or("/index.html")
                .into(),
            blobs: s.blobs.clone(),
            transport,
            rx,
            queued: Default::default(),
            bodies: Default::default(),
            demand: s.signal.demand.clone(),
        }
    }
    fn enqueue(&mut self, id: u32, event: Event) {
        self.queued.push_back((id, event));
        self.demand.request_frame();
    }
    fn start(&mut self, id: u32, mut request: Request) -> Result<(), ()> {
        request.url.set_fragment(None);
        let url = &request.url;
        let mut response = Response {
            url: url.to_string(),
            status: 200,
            status_text: "OK".into(),
            headers: vec![],
            redirected: false,
        };
        let asset = match url.scheme() {
            "data" => {
                let data = data_url::DataUrl::process(url.as_str()).map_err(|_| ())?;
                Some((
                    data.mime_type().to_string(),
                    data.decode_to_vec().map_err(|_| ())?.0,
                ))
            }
            "blob" => {
                if request.method != "GET" {
                    return Err(());
                }
                let registry = self.blobs.lock().map_err(|_| ())?;
                let (bytes, mime) = registry.get(url.as_str()).ok_or(())?;
                Some((mime.clone(), bytes.to_vec()))
            }
            _ if self.opaque => return Err(()),
            _ if url.origin() != self.url.origin() => {
                self.transport.fetch(id, request);
                return Ok(());
            }
            _ if !matches!(request.method.as_str(), "HEAD" | "GET") => {
                response.status = 405;
                response.status_text = "Method Not Allowed".into();
                response.headers.push(("allow".into(), "GET, HEAD".into()));
                None
            }
            _ => {
                let path = percent_encoding::percent_decode_str(url.path())
                    .decode_utf8()
                    .map_err(|_| ())?;
                let path = if path == "/" {
                    &self.entry
                } else {
                    path.as_ref()
                };
                if !is_valid_pack_path(path)
                    || path.starts_with("/__oxreact_aot/")
                    || (url.path() != "/"
                        && path.matches('/').count() != url.path().matches('/').count())
                {
                    return Err(());
                }
                self.pack
                    .read_entry(path)
                    .map_err(|_| ())?
                    .map(|a| (a.mime.to_owned(), a.bytes.to_vec()))
            }
        };
        if let Some((mime, bytes)) = asset {
            response.headers.push(("content-type".into(), mime));
            if url.scheme() != "data" {
                response
                    .headers
                    .push(("content-length".into(), bytes.len().to_string()));
            }
            if !bytes.is_empty() && request.method != "HEAD" {
                self.bodies.insert(id, (bytes, 0));
            }
        } else if response.status == 200 {
            response.status = 404;
            response.status_text = "Not Found".into();
        }
        self.enqueue(id, Event::Headers(response));
        if !self.bodies.contains_key(&id) {
            self.enqueue(id, Event::End);
        }
        Ok(())
    }
    fn credit(&mut self, id: u32, n: usize) {
        let n = n.min(64 * 1024);
        if let Some((bytes, pos)) = self.bodies.get_mut(&id) {
            let end = (*pos + n).min(bytes.len());
            let chunk = bytes[*pos..end].to_vec();
            *pos = end;
            let done = end == bytes.len();
            if !chunk.is_empty() {
                self.enqueue(id, Event::Chunk(chunk));
            }
            if done {
                self.bodies.remove(&id);
                self.enqueue(id, Event::End);
            }
        } else {
            self.transport.credit(id, n);
        }
    }
    fn cancel(&mut self, id: u32) {
        self.transport.cancel(id);
        self.bodies.remove(&id);
        self.queued.retain(|(k, _)| *k != id);
    }
    fn drain(&mut self) -> Vec<(u32, Event)> {
        let mut items: Vec<_> = self.queued.drain(..).collect();
        items.extend(self.rx.try_iter().take(128));
        if items.len() >= 128 {
            self.demand.request_frame();
        }
        for (id, event) in &items {
            if matches!(event, Event::Close { .. } | Event::End) {
                self.transport.cancel(*id);
            }
        }
        items
    }
}

fn packet<'js>(ctx: &Ctx<'js>, (id, event): (u32, Event)) -> JsResult<Array<'js>> {
    let (kind, v) = match event {
        Event::Headers(h) => (
            "headers",
            value(
                ctx,
                json!({"url":h.url,"status":h.status,"statusText":h.status_text,"redirected":h.redirected,"headers":h.headers}),
            )?,
        ),
        Event::Chunk(bytes) => ("chunk", TypedArray::new(ctx.clone(), bytes)?.into_value()),
        Event::End => ("end", Value::new_null(ctx.clone())),
        Event::Error => ("error", Value::new_null(ctx.clone())),
        Event::Open(protocol) => ("open", protocol.into_js(ctx)?),
        Event::Message(Data::Text(s)) => ("message", s.into_js(ctx)?),
        Event::Message(Data::Binary(bytes)) => {
            ("message", TypedArray::new(ctx.clone(), bytes)?.into_value())
        }
        Event::Sent(count) => ("sent", (count as f64).into_js(ctx)?),
        Event::Close {
            code,
            reason,
            clean,
        } => (
            "close",
            value(ctx, json!({"code":code,"reason":reason,"wasClean":clean}))?,
        ),
    };
    let a = Array::new(ctx.clone())?;
    a.set(0, id)?;
    a.set(1, kind)?;
    a.set(2, v)?;
    Ok(a)
}

impl Bridge {
    fn network<R>(&self, ctx: &Ctx<'_>, call: impl FnOnce(&mut Net) -> R) -> JsResult<R> {
        let mut state = self.0.borrow_mut();
        let net = state
            .network
            .as_mut()
            .ok_or_else(|| js_error(ctx, "document has been removed"))?;
        Ok(call(net))
    }
}

pub(super) fn install<'js>(bridge: &Bridge, ctx: &Ctx<'js>, host: &Object<'js>) -> JsResult<()> {
    let net = Net::new(&bridge.0.borrow());
    bridge.0.borrow_mut().network = Some(net);
    let n = bridge.clone();
    host.set(
        "fetchStart",
        Function::new(
            ctx.clone(),
            move |id: u32,
                  url: String,
                  method: String,
                  headers: Array<'js>,
                  body: Option<TypedArray<'js, u8>>,
                  redirect: String| {
                let pairs = headers
                    .iter::<Array>()
                    .map(|pair| {
                        let pair = pair?;
                        Ok((pair.get(0)?, pair.get(1)?))
                    })
                    .collect::<JsResult<_>>()?;
                let body = body.as_ref().map(copy_bytes).transpose()?;
                n.network(headers.ctx(), |net| {
                    let result = Url::parse(&url).map_err(|_| ()).and_then(|url| {
                        let redirect = match redirect.as_str() {
                            "manual" => Redirect::Manual,
                            "follow" => Redirect::Follow,
                            "error" => Redirect::Error,
                            "same-origin" => Redirect::SameOrigin,
                            _ => return Err(()),
                        };
                        net.start(
                            id,
                            Request {
                                url,
                                method,
                                headers: pairs,
                                body,
                                redirect,
                            },
                        )
                    });
                    if result.is_err() {
                        net.enqueue(id, Event::Error);
                    }
                })
            },
        )?,
    )?;
    let n = bridge.clone();
    host.set(
        "fetchCredit",
        Function::new(ctx.clone(), move |ctx: Ctx, id: u32, bytes: u32| {
            n.network(&ctx, |net| net.credit(id, bytes as usize))
        })?,
    )?;
    let n = bridge.clone();
    host.set(
        "fetchCancel",
        Function::new(ctx.clone(), move |ctx: Ctx, id: u32| {
            n.network(&ctx, |net| net.cancel(id))
        })?,
    )?;
    let n = bridge.clone();
    host.set(
        "socketOpen",
        Function::new(
            ctx.clone(),
            move |ctx: Ctx, id: u32, url: String, protocols: Vec<String>| {
                n.network(&ctx, |net| {
                    let origin = net.url.origin().ascii_serialization();
                    match Url::parse(&url) {
                        Ok(url) if !net.opaque && matches!(url.scheme(), "ws" | "wss") => {
                            net.transport.socket(id, url, origin, protocols)
                        }
                        _ => {
                            net.enqueue(id, Event::Error);
                            net.enqueue(
                                id,
                                Event::Close {
                                    code: 1006,
                                    reason: String::new(),
                                    clean: false,
                                },
                            );
                        }
                    }
                })
            },
        )?,
    )?;
    let n = bridge.clone();
    host.set(
        "socketSend",
        Function::new(ctx.clone(), move |ctx: Ctx, id: u32, v: Value<'js>| {
            let data = if let Some(text) = v.as_string() {
                Data::Text(text.to_string()?)
            } else {
                Data::Binary(copy_bytes(&TypedArray::from_value(v)?)?)
            };
            n.network(&ctx, |net| net.transport.send(id, data))
        })?,
    )?;
    let n = bridge.clone();
    host.set(
        "socketClose",
        Function::new(
            ctx.clone(),
            move |ctx: Ctx, id: u32, code: u16, reason: String| {
                n.network(&ctx, |net| net.transport.close(id, code, reason))
            },
        )?,
    )?;
    let n = bridge.clone();
    host.set(
        "networkDrain",
        Function::new(ctx.clone(), move |ctx: Ctx<'js>| {
            let items = n.network(&ctx, Net::drain)?;
            items
                .into_iter()
                .map(|event| packet(&ctx, event))
                .collect::<JsResult<Vec<_>>>()
        })?,
    )
}
