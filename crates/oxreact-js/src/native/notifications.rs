// SPDX-License-Identifier: MIT

use super::{Inbox, Message};
use crate::{
    bindings::{set, string, throw, unsigned},
    context_slots::ContextSlots,
};
use oxreact_types::{
    host::{DesktopNotificationReceiver, DesktopNotificationUpdate, DesktopNotifications},
    native::{
        NotificationEventKind, NotificationOptions, NotificationPermission,
        NotificationRequest as Request, ShellValue,
    },
};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};
use v8::{FunctionCallbackArguments, Local, Object, PinScope, ReturnValue};

pub(super) struct Page {
    desktop: Arc<dyn DesktopNotifications>,
    inbox: Arc<Inbox>,
    /// Process IDs never enter JavaScript. Each realm sees only its own tokens.
    objects: Mutex<HashMap<u64, u32>>,
    _receiver: Arc<DesktopNotificationReceiver>,
}

fn permission_name(permission: NotificationPermission) -> &'static str {
    match permission {
        NotificationPermission::Granted => "granted",
        NotificationPermission::Denied => "denied",
        NotificationPermission::Default => "default",
    }
}

impl Page {
    pub(super) fn install(
        scope: &mut PinScope<'_, '_>,
        host: Local<'_, Object>,
        desktop: Arc<dyn DesktopNotifications>,
        inbox: Arc<Inbox>,
    ) -> Option<Arc<Self>> {
        let page = Arc::new_cyclic(|weak: &std::sync::Weak<Page>| {
            let weak = weak.clone();
            let receiver: Arc<DesktopNotificationReceiver> = Arc::new(move |update| {
                if let Some(page) = weak.upgrade() {
                    page.update(update);
                }
            });
            desktop.watch(Arc::downgrade(&receiver));
            Self {
                desktop,
                inbox,
                objects: Mutex::default(),
                _receiver: receiver,
            }
        });
        let f = v8::Function::new(scope, permission)?;
        set(scope, host, "notificationPermission", f.into())?;
        let f = v8::Function::new(scope, request_permission)?;
        set(scope, host, "requestNotificationPermission", f.into())?;
        let f = v8::Function::new(scope, command)?;
        set(scope, host, "pageNotification", f.into())?;
        Some(page)
    }
    fn update(&self, update: DesktopNotificationUpdate) {
        match update {
            DesktopNotificationUpdate::PermissionChanged => {
                self.inbox.push(Message::NotificationPermission)
            }
            DesktopNotificationUpdate::Event(event) => {
                let mut objects = self.objects.lock().unwrap();
                let (token, kind) = match event.kind {
                    NotificationEventKind::Click => (objects.get(&event.id).copied(), "click"),
                    NotificationEventKind::Close => (objects.remove(&event.id), "close"),
                    NotificationEventKind::Error => (objects.remove(&event.id), "error"),
                };
                if let Some(token) = token {
                    self.inbox.push(Message::Notification(token, kind));
                }
            }
        }
    }
    fn show(self: &Arc<Self>, token: u32, options: NotificationOptions) {
        let weak = Arc::downgrade(self);
        let desktop = self.desktop.clone();
        self.desktop.request(
            Request::Show(options),
            Box::new(move |result| match (weak.upgrade(), result) {
                (Some(page), Ok(ShellValue::NotificationId(id))) => {
                    page.objects.lock().unwrap().insert(id, token);
                    page.inbox.push(Message::Notification(token, "show"));
                }
                (None, Ok(ShellValue::NotificationId(id))) => desktop.release(vec![id]),
                (Some(page), _) => page.inbox.push(Message::Notification(token, "error")),
                _ => {}
            }),
        );
    }
    fn close(self: &Arc<Self>, token: u32) {
        let id = self
            .objects
            .lock()
            .unwrap()
            .iter()
            .find_map(|(id, t)| (*t == token).then_some(*id));
        if let Some(id) = id {
            let weak = Arc::downgrade(self);
            self.desktop.request(
                Request::Close(id),
                Box::new(move |reply| {
                    if reply.is_err()
                        && let Some(page) = weak.upgrade()
                        && page.objects.lock().unwrap().remove(&id).is_some()
                    {
                        page.desktop.release(vec![id]);
                        page.inbox.push(Message::Notification(token, "error"));
                    }
                }),
            );
        }
    }
}

impl Drop for Page {
    fn drop(&mut self) {
        let ids = self
            .objects
            .get_mut()
            .unwrap()
            .drain()
            .map(|(id, _)| id)
            .collect();
        self.desktop.release(ids);
    }
}

fn current(scope: &PinScope<'_, '_>) -> Option<Arc<Page>> {
    scope.context_slot::<super::Native>()?.notifications.clone()
}

fn permission(
    scope: &mut PinScope<'_, '_>,
    _: FunctionCallbackArguments<'_>,
    mut rv: ReturnValue<'_>,
) {
    let state = current(scope).and_then(|page| page.desktop.permission());
    if let Some(state) = state {
        if let Some(value) = v8::String::new(scope, permission_name(state)) {
            rv.set(value.into());
        }
    } else {
        rv.set_null();
    }
}

fn request_permission(
    scope: &mut PinScope<'_, '_>,
    args: FunctionCallbackArguments<'_>,
    _: ReturnValue<'_>,
) {
    let Some((page, id)) = current(scope).zip(unsigned(args.get(0))) else {
        return;
    };
    let inbox = page.inbox.clone();
    page.desktop.request(
        Request::RequestPermission,
        Box::new(move |result| {
            let state = match result {
                Ok(ShellValue::Permission(p)) => permission_name(p),
                _ => "denied",
            };
            inbox.push(Message::Reply {
                id,
                result: Ok(serde_json::json!(state).to_string()),
            });
        }),
    );
}

#[derive(serde::Deserialize)]
struct Options {
    title: String,
    body: String,
    tag: String,
    icon: String,
    silent: bool,
}

fn command(scope: &mut PinScope<'_, '_>, args: FunctionCallbackArguments<'_>, _: ReturnValue<'_>) {
    let Some((page, token)) = current(scope).zip(unsigned(args.get(0))) else {
        throw(scope, "invalid notification token", false);
        return;
    };
    if args.get(1).is_null() {
        page.close(token);
        return;
    }
    let Some(o) = string(scope, args.get(1)).and_then(|s| serde_json::from_str::<Options>(&s).ok())
    else {
        throw(scope, "invalid notification options", false);
        return;
    };
    if page.desktop.permission() != Some(NotificationPermission::Granted) {
        page.inbox.push(Message::Notification(token, "error"));
        return;
    }
    page.show(
        token,
        NotificationOptions {
            title: o.title,
            body: o.body,
            tag: o.tag,
            icon: (!o.icon.is_empty()).then_some(o.icon),
            silent: o.silent,
        },
    );
}
