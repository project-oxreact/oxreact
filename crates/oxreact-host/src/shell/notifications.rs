// SPDX-License-Identifier: MIT
//! Desktop notification requests, permission watches and per-document delivery.

use oxreact_assets::Pack;
use oxreact_types::{
    host::{DesktopNotificationReceiver, DesktopNotificationUpdate, DesktopNotifications},
    native::{
        NotificationEvent, NotificationEventKind as Kind, NotificationOptions,
        NotificationPermission, NotificationRequest as Request, ShellError, ShellReply, ShellValue,
    },
    pack::is_valid_pack_path,
};
use std::{
    sync::{Arc, Mutex, Weak, mpsc},
    time::Duration,
};
use tokio::sync::mpsc as channel;
use url::Url;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
use linux::run;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
use self::windows::run;
#[cfg(any(target_os = "macos", windows))]
mod image;
#[cfg(any(windows, test))]
mod installed;
#[cfg(target_os = "macos")]
use macos::run;

const LIMIT: Duration = Duration::from_secs(3);
type Command = (Request, ShellReply);
type Emit = Arc<dyn Fn(NotificationEvent) + Send + Sync>;

struct AppInfo {
    #[cfg(target_os = "linux")]
    name: String,
    #[cfg(any(target_os = "linux", windows))]
    desktop_entry: Option<String>,
    pack: Arc<Pack>,
    entry: Url,
}

impl AppInfo {
    fn icon_path(&self, icon: Option<&str>) -> Option<String> {
        icon.filter(|s| !s.is_empty())
            .and_then(|s| self.entry.join(s).ok())
            .filter(|url| url.origin() == self.entry.origin())
            .and_then(|url| {
                percent_encoding::percent_decode_str(url.path())
                    .decode_utf8()
                    .ok()
                    .map(|p| p.into_owned())
            })
            .filter(|path| is_valid_pack_path(path))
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

    #[cfg(target_os = "linux")]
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
        if let Some(runtime) = oxreact_native::shared_runtime() {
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
        #[cfg(target_os = "macos")]
        let _ = desktop_entry;
        #[cfg(not(target_os = "linux"))]
        let _ = name;
        let (sender, receiver) = channel::channel(64);
        let desktop = Arc::new(Desktop {
            sender: sender.downgrade(),
            watchers: Mutex::default(),
        });
        let worker = oxreact_native::shared_runtime().map(|runtime| {
            let app = Arc::new(AppInfo {
                #[cfg(target_os = "linux")]
                name,
                #[cfg(any(target_os = "linux", windows))]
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

fn failed(error: impl std::fmt::Display) -> ShellError {
    ShellError::Failed(error.to_string())
}

#[cfg(all(test, target_os = "linux"))]
mod tests;
