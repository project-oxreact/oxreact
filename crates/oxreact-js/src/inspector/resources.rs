// SPDX-License-Identifier: MIT

//! Chrome reads external development source maps and their sources through
//! Network.loadNetworkResource and IO.read. Each stream belongs to one session.

use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    sync::{Arc, mpsc},
    time::Duration,
};

use base64::{Engine, engine::general_purpose::STANDARD};
use oxreact_net::{Allowlist, Event, Redirect, Request, Transport};
use serde_json::{Value, json};
use tokio::sync::{Notify, Semaphore, mpsc as channel};
use url::Url;

use super::{Link, MAX_MESSAGE};

const MAX_STREAMS: usize = 16;
const CHUNK: usize = 64 * 1024;
const IO_TIMEOUT: Duration = Duration::from_secs(10);

pub(super) struct Resources {
    allow: Allowlist,
    next: Cell<u64>,
    capacity: Arc<Semaphore>,
    streams: RefCell<BTreeMap<String, channel::Sender<Read>>>,
}

struct Read {
    id: i64,
    size: usize,
}

impl Resources {
    pub fn new(origin: Url) -> Self {
        Self {
            allow: Allowlist::new(&[], Some(origin)),
            next: Cell::new(0),
            capacity: Arc::new(Semaphore::new(MAX_STREAMS)),
            streams: Default::default(),
        }
    }

    pub fn dispatch(&self, command: &Value, link: &Arc<Link>) -> bool {
        let Some(id) = command["id"].as_i64() else {
            return false;
        };
        let params = &command["params"];
        match command["method"].as_str() {
            Some("Network.loadNetworkResource") => self.open(id, params, link),
            Some("IO.read") => {
                let streams = self.streams.borrow();
                let stream = params["handle"].as_str().and_then(|s| streams.get(s));
                let size = params.get("size").map_or(Some(CHUNK as u64), Value::as_u64);
                match (stream, size) {
                    (Some(stream), Some(size)) if params.get("offset").is_none() && size > 0 => {
                        let size = size.min(CHUNK as u64) as usize;
                        if stream.try_send(Read { id, size }).is_err() {
                            error(link, id, "stream closed or busy");
                        }
                    }
                    _ => error(
                        link,
                        id,
                        "expected an open sequential stream and a positive read size",
                    ),
                }
            }
            Some("IO.close") => {
                if params["handle"]
                    .as_str()
                    .and_then(|h| self.streams.borrow_mut().remove(h))
                    .is_some()
                {
                    reply(link, id, json!({}));
                } else {
                    error(link, id, "unknown stream");
                }
            }
            _ => return false,
        }
        true
    }

    fn open(&self, id: i64, params: &Value, link: &Arc<Link>) {
        let url = params["url"].as_str().and_then(|s| Url::parse(s).ok());
        let Some(url) =
            url.filter(|u| matches!(u.scheme(), "http" | "https") && self.allow.permits(u))
        else {
            failed(link, id, "resource outside the development origin", None);
            return;
        };
        let mut streams = self.streams.borrow_mut();
        streams.retain(|_, tx| !tx.is_closed());
        let Some(runtime) = oxreact_net::shared_runtime() else {
            failed(link, id, "network unavailable", None);
            return;
        };
        let Ok(permit) = self.capacity.clone().try_acquire_owned() else {
            failed(link, id, "too many open streams", None);
            return;
        };
        let serial = self.next.get();
        self.next.set(serial + 1);
        let handle = format!("source-{serial}");
        let (tx, reads) = channel::channel(1);
        streams.insert(handle.clone(), tx);
        let link = link.clone();
        let policy = self.allow.clone();
        runtime.spawn(async move {
            let _permit = permit;
            let mut cancel = link.cancel.subscribe();
            tokio::select! {
                _ = cancel.wait_for(|closed| *closed) => {}
                _ = serve(&link, id, handle, url, policy, reads) => {}
            }
        });
    }
}

fn reply(link: &Link, id: i64, result: Value) {
    link.reply(json!({"id":id, "result":result}).to_string());
}
fn failed(link: &Link, id: i64, reason: &str, status: Option<u16>) {
    let mut resource = json!({"success":false, "netErrorName":reason});
    if let Some(status) = status {
        resource["httpStatusCode"] = status.into();
    }
    reply(link, id, json!({"resource":resource}));
}
fn error(link: &Link, id: i64, message: &str) {
    link.reply(json!({"id":id, "error":{"code":-32602,"message":message}}).to_string());
}

async fn next(events: &mut mpsc::Receiver<(u32, Event)>, ready: &Notify) -> Option<Event> {
    let deadline = tokio::time::Instant::now() + IO_TIMEOUT;
    loop {
        match events.try_recv() {
            Ok((_, event)) => return Some(event),
            Err(mpsc::TryRecvError::Empty) => tokio::time::timeout_at(deadline, ready.notified())
                .await
                .ok()?,
            Err(mpsc::TryRecvError::Disconnected) => return None,
        }
    }
}

async fn serve(
    link: &Link,
    id: i64,
    handle: String,
    url: Url,
    policy: Allowlist,
    mut reads: channel::Receiver<Read>,
) {
    let (tx, mut events) = mpsc::channel();
    let mut transport = Transport::new(policy, tx);
    let ready = Arc::new(Notify::new());
    transport.set_waker({
        let ready = ready.clone();
        move || ready.notify_one()
    });
    transport.fetch(
        1,
        Request {
            url,
            method: "GET".into(),
            headers: vec![],
            body: None,
            redirect: Redirect::SameOrigin,
        },
    );
    let Some(Event::Headers(response)) = next(&mut events, &ready).await else {
        failed(link, id, "resource request failed", None);
        return;
    };
    if !(200..300).contains(&response.status) {
        failed(link, id, "HTTP error", Some(response.status));
        return;
    }
    reply(
        link,
        id,
        json!({"resource":{"success":true,"httpStatusCode":response.status,"stream":handle}}),
    );
    let mut remaining = MAX_MESSAGE;
    let mut eof = false;
    while let Some(read) = reads.recv().await {
        if !eof {
            transport.credit(1, read.size);
            match next(&mut events, &ready).await {
                Some(Event::Chunk(bytes)) if bytes.len() <= remaining => {
                    remaining -= bytes.len();
                    reply(
                        link,
                        read.id,
                        json!({"base64Encoded":true,"data":STANDARD.encode(bytes),"eof":false}),
                    );
                    continue;
                }
                Some(Event::End) => eof = true,
                _ => {
                    error(
                        link,
                        read.id,
                        "resource read failed or exceeded its size limit",
                    );
                    return;
                }
            }
        }
        reply(link, read.id, json!({"data":"","eof":true}));
    }
}
