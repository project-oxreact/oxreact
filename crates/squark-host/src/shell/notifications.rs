// SPDX-License-Identifier: MIT
//! Freedesktop desktop notifications. All bus traffic runs on the shared I/O
//! pool. Only the first notification request connects to the session bus.

use std::{
    collections::HashMap,
    io::Cursor,
    pin::Pin,
    sync::{Arc, mpsc},
    time::Duration,
};

use futures_util::{FutureExt, StreamExt, future::join_all, stream::Peekable};
use ordered_stream::{IntoStream, Join, OrderedStreamExt};
use squark_assets::Pack;
use squark_types::{
    native::{
        NotificationEvent, NotificationEventKind as Kind, NotificationOptions,
        NotificationPermission, NotificationRequest as Request, ShellError, ShellReply, ShellValue,
    },
    pack::{ICON_PATH, is_valid_pack_path},
};
use tokio::{sync::mpsc as channel, time::timeout};
use url::Url;
use zbus::{Connection, MatchRule, Message, MessageStream, message::Type, zvariant::Value};

const NAME: &str = "org.freedesktop.Notifications";
const PATH: &str = "/org/freedesktop/Notifications";
const LIMIT: Duration = Duration::from_secs(3);
type Command = (Request, ShellReply);
type Emit = Arc<dyn Fn(NotificationEvent) + Send + Sync>;

struct AppInfo {
    name: String,
    desktop_entry: Option<String>,
    pack: Arc<Pack>,
    entry: Url,
}

impl AppInfo {
    fn image(&self, icon: Option<&str>) -> Option<Value<'static>> {
        let requested = icon
            .filter(|s| !s.is_empty())
            .and_then(|s| self.entry.join(s).ok())
            .filter(|url| url.origin() == self.entry.origin())
            .and_then(|url| {
                percent_encoding::percent_decode_str(url.path())
                    .decode_utf8()
                    .ok()
                    .map(|p| p.into_owned())
            })
            .filter(|path| is_valid_pack_path(path));
        let decode = |path: &str| {
            let asset = self.pack.entry(path)?;
            let mut reader = image::ImageReader::new(Cursor::new(asset.bytes))
                .with_guessed_format()
                .ok()?;
            let mut limits = image::Limits::default();
            limits.max_image_width = Some(1024);
            limits.max_image_height = Some(1024);
            limits.max_alloc = Some(16 * 1024 * 1024);
            reader.limits(limits);
            let rgba = reader.decode().ok()?.to_rgba8();
            let (w, h) = (rgba.width() as i32, rgba.height() as i32);
            Some(Value::from((
                w,
                h,
                w * 4,
                true,
                8i32,
                4i32,
                rgba.into_raw(),
            )))
        };
        requested
            .as_deref()
            .and_then(decode)
            .or_else(|| decode(ICON_PATH))
    }
}

pub(crate) struct Service {
    app: Arc<AppInfo>,
    emit: Emit,
    worker: Option<(channel::Sender<Command>, mpsc::Receiver<()>)>,
}

impl Service {
    pub(crate) fn new(
        name: String,
        desktop_entry: Option<String>,
        pack: Arc<Pack>,
        entry: Url,
        emit: impl Fn(NotificationEvent) + Send + Sync + 'static,
    ) -> Self {
        Self {
            app: Arc::new(AppInfo {
                name,
                desktop_entry,
                pack,
                entry,
            }),
            emit: Arc::new(emit),
            worker: None,
        }
    }

    pub(crate) fn request(&mut self, request: Request, reply: ShellReply) {
        if self.worker.is_none() {
            let Some(runtime) = squark_native::shared_runtime() else {
                reply(Err(ShellError::Unsupported));
                return;
            };
            let (sender, receiver) = channel::channel(64);
            let (finished, done) = mpsc::channel();
            let app = self.app.clone();
            let emit = self.emit.clone();
            runtime.spawn(async move {
                run(receiver, app, emit).await;
                let _ = finished.send(());
            });
            self.worker = Some((sender, done));
        }
        if let Some((sender, _)) = &self.worker
            && let Err(error) = sender.try_send((request, reply))
        {
            let (_, reply) = error.into_inner();
            reply(Err(ShellError::Failed(
                "notification worker unavailable or busy".into(),
            )));
        }
    }
}

impl Drop for Service {
    fn drop(&mut self) {
        if let Some((sender, done)) = self.worker.take() {
            drop(sender);
            // Allow one in-flight operation and a bounded parallel close on exit.
            let _ = done.recv_timeout(LIMIT * 3);
        }
    }
}

struct Active {
    closing: bool,
    id: u64,
    tag: String,
}

struct Bus {
    connection: Connection,
    signals: Peekable<IntoStream<Join<MessageStream, MessageStream>>>,
    owner: String,
    active: HashMap<u32, Active>,
}

fn failed(error: impl std::fmt::Display) -> ShellError {
    ShellError::Failed(error.to_string())
}

fn service_error(error: zbus::Error) -> ShellError {
    match &error {
        zbus::Error::MethodError(name, _, _)
            if matches!(
                name.as_str(),
                "org.freedesktop.DBus.Error.ServiceUnknown"
                    | "org.freedesktop.DBus.Error.NameHasNoOwner"
            ) =>
        {
            ShellError::Unsupported
        }
        _ => failed(error),
    }
}

impl Bus {
    async fn connect(builder: zbus::connection::Builder<'_>) -> zbus::Result<Self> {
        let connection = builder.method_timeout(LIMIT).build().await?;
        let rule = MatchRule::builder()
            .msg_type(Type::Signal)
            .sender(NAME)?
            .interface(NAME)?
            .path(PATH)?
            .build();
        let signals = MessageStream::for_match_rule(rule, &connection, Some(256)).await?;
        let rule = MatchRule::builder()
            .msg_type(Type::Signal)
            .sender("org.freedesktop.DBus")?
            .interface("org.freedesktop.DBus")?
            .path("/org/freedesktop/DBus")?
            .member("NameOwnerChanged")?
            .arg(0, NAME)?
            .build();
        let owners = MessageStream::for_match_rule(rule, &connection, Some(64)).await?;
        Ok(Self {
            connection,
            signals: ordered_stream::join(signals, owners)
                .into_stream()
                .peekable(),
            owner: String::new(),
            active: HashMap::new(),
        })
    }

    fn clear(&mut self, emit: &Emit) {
        for (_, n) in self.active.drain() {
            emit(NotificationEvent {
                id: n.id,
                kind: Kind::Error,
            });
        }
        self.owner.clear();
    }

    fn signal(&mut self, msg: Message, emit: &Emit) {
        let header = msg.header();
        let sender = header.sender().map(|s| s.as_str());
        if sender == Some("org.freedesktop.DBus")
            && header
                .member()
                .is_some_and(|m| m.as_str() == "NameOwnerChanged")
        {
            if let Ok((NAME, old, _)) = msg.body().deserialize::<(&str, &str, &str)>()
                && !old.is_empty()
                && old == self.owner
            {
                self.clear(emit);
            }
            return;
        }
        if sender != Some(self.owner.as_str()) {
            return;
        }
        match header.member().map(|m| m.as_str()) {
            Some("NotificationClosed") => {
                if let Ok((id, _reason)) = msg.body().deserialize::<(u32, u32)>()
                    && let Some(n) = self.active.remove(&id)
                {
                    emit(NotificationEvent {
                        id: n.id,
                        kind: Kind::Close,
                    });
                }
            }
            Some("ActionInvoked") => {
                if let Ok((id, "default")) = msg.body().deserialize::<(u32, &str)>()
                    && let Some(n) = self.active.get(&id)
                {
                    emit(NotificationEvent {
                        id: n.id,
                        kind: Kind::Click,
                    });
                }
            }
            _ => {}
        }
    }

    /// A reply and earlier signals may already be queued together. Apply the
    /// earlier signals to their original handles before reusing a daemon ID.
    fn drain_before(&mut self, reply: &Message, emit: &Emit) {
        while let Some(Some(Ok(signal))) = Pin::new(&mut self.signals)
            .next_if(|msg| {
                msg.as_ref()
                    .is_ok_and(|msg| msg.recv_position() < reply.recv_position())
            })
            .now_or_never()
        {
            self.signal(signal, emit);
        }
    }

    async fn handle(
        &mut self,
        request: Request,
        app: &AppInfo,
        emit: &Emit,
        next_id: &mut u64,
    ) -> Result<ShellValue, ShellError> {
        if let Request::Close(id) = request {
            if let Some(key) = self
                .active
                .iter()
                .find_map(|(key, n)| (n.id == id && !n.closing).then_some(*key))
            {
                self.close(key).await.map_err(service_error)?;
                if let Some(n) = self.active.get_mut(&key) {
                    n.closing = true;
                }
            }
            return Ok(ShellValue::Done);
        }
        let caps = self
            .connection
            .call_method(Some(NAME), PATH, Some(NAME), "GetCapabilities", &())
            .await
            .map_err(service_error)?;
        self.drain_before(&caps, emit);
        let owner = caps
            .header()
            .sender()
            .ok_or_else(|| failed("missing notification service identity"))?
            .to_string();
        let caps: Vec<String> = caps.body().deserialize().map_err(failed)?;
        if self.owner != owner {
            self.clear(emit);
            self.owner = owner;
        }
        let Request::Show(options) = request else {
            return Ok(ShellValue::Permission(NotificationPermission::Granted));
        };
        let id = next_id
            .checked_add(1)
            .ok_or_else(|| failed("notification IDs exhausted"))?;
        let replaces = self
            .active
            .iter()
            .find_map(|(key, n)| {
                (!n.closing && !options.tag.is_empty() && options.tag == n.tag).then_some(*key)
            })
            .unwrap_or(0);
        let response = self.notify(app, &options, &caps, replaces).await?;
        self.drain_before(&response, emit);
        if self.owner.is_empty() {
            return Err(failed("notification service changed during delivery"));
        }
        let received: u32 = response.body().deserialize().map_err(failed)?;
        if received == 0 {
            return Err(failed("notification server returned ID zero"));
        }
        if replaces != 0 && received != replaces {
            return Err(failed(
                "notification server returned an inconsistent replacement ID",
            ));
        }
        *next_id = id;
        if let Some(old) = self.active.insert(
            received,
            Active {
                closing: false,
                id,
                tag: options.tag,
            },
        ) {
            emit(NotificationEvent {
                id: old.id,
                kind: Kind::Close,
            });
        }
        Ok(ShellValue::NotificationId(id))
    }

    async fn notify(
        &self,
        app: &AppInfo,
        options: &NotificationOptions,
        caps: &[String],
        replaces: u32,
    ) -> Result<Message, ShellError> {
        let has = |cap| caps.iter().any(|c| c == cap);
        let mut hints = HashMap::new();
        hints.insert("transient", Value::from(true));
        if options.silent {
            hints.insert("suppress-sound", Value::from(true));
        }
        if let Some(id) = &app.desktop_entry {
            hints.insert("desktop-entry", Value::from(id.as_str()));
        }
        if let Some(image) = app.image(options.icon.as_deref()) {
            hints.insert("image-data", image);
        }
        let body = if has("body-markup") {
            options
                .body
                .replace('&', "&amp;")
                .replace('<', "&lt;")
                .replace('>', "&gt;")
        } else {
            options.body.clone()
        };
        let actions: &[&str] = if has("actions") {
            &["default", "Open"]
        } else {
            &[]
        };
        self.connection
            .call_method(
                Some(self.owner.as_str()),
                PATH,
                Some(NAME),
                "Notify",
                &(
                    &app.name,
                    replaces,
                    "",
                    &options.title,
                    body,
                    actions,
                    hints,
                    -1i32,
                ),
            )
            .await
            .map_err(service_error)
    }

    async fn close(&self, key: u32) -> zbus::Result<()> {
        self.connection
            .call_method(
                Some(self.owner.as_str()),
                PATH,
                Some(NAME),
                "CloseNotification",
                &(key,),
            )
            .await?;
        Ok(())
    }
}

async fn run(mut commands: channel::Receiver<Command>, app: Arc<AppInfo>, emit: Emit) {
    let mut bus: Option<Bus> = None;
    let mut next_id = 0;
    while !commands.is_closed() {
        let command = if let Some(b) = &mut bus {
            tokio::select! {
                cmd = commands.recv() => cmd,
                msg = b.signals.next() => {
                    if let Some(Ok(msg)) = msg { b.signal(msg, &emit); }
                    else { b.clear(&emit); bus = None; }
                    continue;
                }
            }
        } else {
            commands.recv().await
        };
        let Some((request, reply)) = command else {
            break;
        };
        if bus.is_none() {
            let connected = timeout(LIMIT, async {
                Bus::connect(zbus::connection::Builder::session()?).await
            })
            .await;
            if let Ok(Ok(new)) = connected {
                bus = Some(new);
            } else {
                reply(Err(ShellError::Unsupported));
                continue;
            }
        }
        if commands.is_closed() {
            reply(Err(failed("app is closing")));
            break;
        }
        let b = bus.as_mut().expect("connected bus");
        reply(b.handle(request, &app, &emit, &mut next_id).await);
    }
    while let Ok((_, reply)) = commands.try_recv() {
        reply(Err(failed("app is closing")));
    }
    if let Some(bus) = bus {
        let _ = timeout(LIMIT, join_all(bus.active.keys().map(|id| bus.close(*id)))).await;
    }
}

#[cfg(test)]
mod tests;
