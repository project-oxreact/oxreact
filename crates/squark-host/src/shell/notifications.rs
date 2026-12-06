// SPDX-License-Identifier: MIT
//! Freedesktop desktop notifications. All bus traffic runs on the shared I/O
//! pool. Discovery runs concurrently with window startup.

use std::{
    collections::HashMap,
    io::Cursor,
    pin::Pin,
    sync::{Arc, Mutex, Weak, mpsc},
    time::Duration,
};

use futures_util::{FutureExt, StreamExt, future::join_all, stream::Peekable};
use ordered_stream::{IntoStream, Join, OrderedStreamExt};
use squark_assets::Pack;
use squark_types::{
    host::{DesktopNotificationReceiver, DesktopNotificationUpdate, DesktopNotifications},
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

#[derive(Default)]
struct Watchers {
    permission: Option<NotificationPermission>,
    receivers: Vec<Weak<DesktopNotificationReceiver>>,
}

pub(crate) struct Desktop {
    sender: channel::WeakSender<Command>,
    watchers: Mutex<Watchers>,
}

impl Desktop {
    fn publish(&self, update: DesktopNotificationUpdate, state: Option<NotificationPermission>) {
        let mut watchers = self.watchers.lock().unwrap();
        if matches!(update, DesktopNotificationUpdate::PermissionChanged) {
            if watchers.permission == state {
                return;
            }
            watchers.permission = state;
        }
        let receivers: Vec<_> = watchers
            .receivers
            .iter()
            .filter_map(Weak::upgrade)
            .collect();
        watchers.receivers.retain(|r| r.strong_count() > 0);
        drop(watchers);
        for receive in receivers {
            receive(update);
        }
    }

    fn available(&self, granted: bool) {
        self.publish(
            DesktopNotificationUpdate::PermissionChanged,
            granted.then_some(NotificationPermission::Granted),
        );
    }
}

impl DesktopNotifications for Desktop {
    fn permission(&self) -> Option<NotificationPermission> {
        self.watchers.lock().unwrap().permission
    }
    fn watch(&self, receiver: Weak<DesktopNotificationReceiver>) {
        let mut watchers = self.watchers.lock().unwrap();
        watchers.receivers.retain(|r| r.strong_count() > 0);
        watchers.receivers.push(receiver);
    }
    fn request(&self, request: Request, reply: ShellReply) {
        let Some(sender) = self.sender.upgrade() else {
            reply(Err(ShellError::Unsupported));
            return;
        };
        if let Err(error) = sender.try_send((request, reply)) {
            let (_, reply) = error.into_inner();
            reply(Err(failed("notification worker unavailable or busy")));
        }
    }
    fn release(&self, ids: Vec<u64>) {
        // A closing document may own more objects than the bounded request
        // queue can hold. Wait for capacity off the document thread.
        if ids.is_empty() {
            return;
        }
        if let Some(runtime) = squark_native::shared_runtime() {
            let sender = self.sender.clone();
            runtime.spawn(async move {
                for id in ids {
                    let Some(sender) = sender.upgrade() else {
                        break;
                    };
                    if sender
                        .send((Request::Close(id), Box::new(|_| {})))
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
            });
        }
    }
}

pub(crate) struct Service {
    pub(crate) desktop: Arc<Desktop>,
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
        let (sender, receiver) = channel::channel(64);
        let desktop = Arc::new(Desktop {
            sender: sender.downgrade(),
            watchers: Mutex::default(),
        });
        let worker = squark_native::shared_runtime().map(|runtime| {
            let app = Arc::new(AppInfo {
                name,
                desktop_entry,
                pack,
                entry,
            });
            let (finished, done) = mpsc::channel();
            let pages = desktop.clone();
            let event_pages = pages.clone();
            let emit: Emit = Arc::new(move |event| {
                event_pages.publish(DesktopNotificationUpdate::Event(event), None);
                emit(event);
            });
            runtime.spawn(async move {
                run(receiver, app, emit, pages).await;
                let _ = finished.send(());
            });
            (sender, done)
        });
        Self { desktop, worker }
    }

    pub(crate) fn request(&self, request: Request, reply: ShellReply) {
        self.desktop.request(request, reply);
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
    probe_needed: bool,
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
            probe_needed: false,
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
            if let Ok((NAME, old, new)) = msg.body().deserialize::<(&str, &str, &str)>() {
                if !old.is_empty() && old == self.owner {
                    self.clear(emit);
                }
                self.probe_needed = !new.is_empty() && new != self.owner;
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

async fn run(
    mut commands: channel::Receiver<Command>,
    app: Arc<AppInfo>,
    emit: Emit,
    desktop: Arc<Desktop>,
) {
    let mut bus: Option<Bus> = None;
    let mut next_id = 0;
    let probe = || -> Option<Command> { Some((Request::Permission, Box::new(|_| {}))) };
    let mut first = true;
    while !commands.is_closed() {
        let command = if first {
            first = false;
            probe()
        } else if let Some(b) = &mut bus {
            if std::mem::take(&mut b.probe_needed) {
                probe()
            } else {
                tokio::select! {
                    cmd = commands.recv() => cmd,
                    msg = b.signals.next() => {
                        if let Some(Ok(msg)) = msg {
                            b.signal(msg, &emit);
                            if b.owner.is_empty() { desktop.available(false); }
                        } else { b.clear(&emit); desktop.available(false); bus = None; }
                        continue;
                    }
                }
            }
        } else {
            tokio::select! {
                cmd = commands.recv() => cmd,
                _ = tokio::time::sleep(Duration::from_secs(5)) => probe(),
            }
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
        let probing = matches!(request, Request::Permission | Request::RequestPermission);
        let result = b.handle(request, &app, &emit, &mut next_id).await;
        if probing {
            desktop.available(matches!(
                result,
                Ok(ShellValue::Permission(NotificationPermission::Granted))
            ));
        } else if b.owner.is_empty() {
            desktop.available(false);
        }
        reply(result);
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
