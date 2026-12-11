// SPDX-License-Identifier: MIT

//! Native module calls and events across V8 (architecture §13).
//!
//! JavaScript calls `__oxreact.nativeInvoke(id, module, command, json)`. The
//! dispatcher runs the command off the document thread and replies from any
//! thread; replies and module events wait in an inbox until the document
//! thread drains it, woken the way oxreact-net wakes it for network events.

use std::{
    collections::VecDeque,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use oxreact_types::host::{ActivationReceiver, AppWindowId};
use oxreact_types::native::{
    Activation, ActivationSource, NativeCall, NativeDispatcher, NativeEvents, NativeResult,
    OpenTarget,
};
use v8::{FunctionCallbackArguments, Local, Object, PinScope, ReturnValue, Value};

use crate::{
    bindings::{set, string, throw, unsigned},
    context_slots::ContextSlots,
};

mod crashes;
mod notifications;
mod shortcuts;
mod tray;

enum Message {
    ShortcutAvailability,
    Shortcut(String),
    TrayAvailability,
    Tray(String),
    NotificationPermission,
    Notification(u32, &'static str),
    Activation(Arc<Activation>),
    Reply { id: u32, result: NativeResult },
    Event { name: String, payload: String },
}

type Waker = Box<dyn Fn() + Send + Sync>;

#[derive(Default)]
struct Inbox {
    queue: Mutex<VecDeque<Message>>,
    wake: Mutex<Option<Waker>>,
    closed: AtomicBool,
}

impl Inbox {
    fn push(&self, message: Message) {
        if self.closed.load(Ordering::Acquire) {
            return;
        }
        self.queue
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .push_back(message);
        if let Some(wake) = self
            .wake
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .as_ref()
        {
            wake();
        }
    }

    fn pop(&self) -> Option<Message> {
        self.queue
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .pop_front()
    }

    fn is_empty(&self) -> bool {
        self.queue
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .is_empty()
    }
}

impl NativeEvents for Inbox {
    fn emit(&self, event: &str, payload: String) {
        self.push(Message::Event {
            name: event.to_owned(),
            payload,
        });
    }
}

struct Native {
    shortcuts: Option<Arc<dyn oxreact_types::native::ShortcutClient>>,
    tray: Option<Arc<dyn oxreact_types::native::TrayClient>>,
    notifications: Option<Arc<notifications::Page>>,
    activation_receiver: Option<Arc<ActivationReceiver>>,
    dispatcher: Option<Arc<dyn NativeDispatcher>>,
    window: Option<Arc<dyn oxreact_types::host::WindowContext>>,
    inbox: Arc<Inbox>,
}

pub(crate) fn install(
    scope: &mut PinScope<'_, '_>,
    host: Local<'_, Object>,
    dispatcher: Option<Arc<dyn NativeDispatcher>>,
    window: Option<Arc<dyn oxreact_types::host::WindowContext>>,
) -> Option<()> {
    let reports = oxreact_native::crash::current().is_some();
    if reports {
        let command = v8::Function::new(scope, crashes::command)?;
        set(scope, host, "crashReportRequest", command.into())?;
    }
    if !reports && dispatcher.is_none() && window.is_none() {
        return Some(());
    }
    let inbox = Arc::new(Inbox::default());
    let shortcuts = window.as_ref().and_then(|w| w.shortcut_client());
    if let Some(client) = &shortcuts {
        shortcuts::install(scope, host, client.as_ref(), inbox.clone())?;
    }
    let tray = window.as_ref().and_then(|w| w.tray_client());
    if let Some(client) = &tray {
        tray::install(scope, host, client.as_ref(), inbox.clone())?;
    }
    let notifications = match window.as_ref().and_then(|w| w.notifications()) {
        Some(desktop) => Some(notifications::Page::install(
            scope,
            host,
            desktop,
            inbox.clone(),
        )?),
        None => None,
    };
    if let Some(window) = &window {
        if window.initial_activation().is_some() {
            let initial = v8::Function::new(scope, initial_activation)?;
            set(scope, host, "initialActivation", initial.into())?;
            let watch = v8::Function::new(scope, watch_activations)?;
            set(scope, host, "watchActivations", watch.into())?;
        }
        window.attach_events(inbox.clone());
        let label = v8::String::new(scope, window.label())?;
        set(scope, host, "windowLabel", label.into())?;
        // Which window this is, for code that must run in one window only. A
        // window's `opener` and `name` do not say: `noopener` drops both.
        let primary = v8::Boolean::new(scope, window.current().id() == AppWindowId::PRIMARY);
        set(scope, host, "primaryWindow", primary.into())?;
        let window_state = v8::Boolean::new(scope, window.window_state_enabled());
        set(scope, host, "windowState", window_state.into())?;
        let command = v8::Function::new(scope, window_command)?;
        set(scope, host, "labeledWindow", command.into())?;
    }
    if let Some(dispatcher) = &dispatcher {
        dispatcher.attach(inbox.clone());
        let modules = dispatcher.modules();
        let names = modules
            .iter()
            .map(|name| v8::String::new(scope, name).map(Into::into))
            .collect::<Option<Vec<Local<Value>>>>()?;
        let names = v8::Array::new_with_elements(scope, &names);
        set(scope, host, "nativeModules", names.into())?;
        let invoke = v8::Function::new(scope, native_invoke)?;
        set(scope, host, "nativeInvoke", invoke.into())?;
    }
    scope.set_context_slot(Native {
        shortcuts,
        tray,
        notifications,
        activation_receiver: None,
        dispatcher,
        window,
        inbox,
    });
    Some(())
}

fn activation_json(activation: &Activation) -> Result<String, &'static str> {
    use serde_json::json;
    fn text(value: &std::ffi::OsStr) -> Result<&str, &'static str> {
        value
            .to_str()
            .ok_or("desktop launch contains a non-Unicode argument or path")
    }
    let argv = activation
        .argv
        .iter()
        .map(|s| text(s))
        .collect::<Result<Vec<_>, _>>()?;
    let cwd = activation
        .cwd
        .as_ref()
        .map(|p| text(p.as_os_str()))
        .transpose()?;
    let mut targets = Vec::with_capacity(activation.targets.len());
    for target in &activation.targets {
        targets.push(match target {
            OpenTarget::File(path) => json!({"kind":"file", "path":text(path.as_os_str())?}),
            OpenTarget::Url(url) => json!({"kind":"url", "url":url}),
        });
    }
    let source = match activation.source {
        ActivationSource::Initial => "initial",
        ActivationSource::SecondLaunch => "secondLaunch",
        ActivationSource::Desktop => "desktop",
    };
    Ok(json!({"id":activation.id.to_string(), "source":source, "argv":argv, "cwd":cwd, "targets":targets}).to_string())
}

fn initial_activation(
    scope: &mut PinScope<'_, '_>,
    _: FunctionCallbackArguments<'_>,
    mut rv: ReturnValue<'_>,
) {
    let Some(activation) = scope
        .context_slot::<Native>()
        .and_then(|n| n.window.as_ref()?.initial_activation())
    else {
        return;
    };
    match activation_json(&activation) {
        Ok(json) => {
            if let Some(s) = v8::String::new(scope, &json) {
                rv.set(s.into());
            }
        }
        Err(error) => throw(scope, error, false),
    }
}

fn watch_activations(
    scope: &mut PinScope<'_, '_>,
    args: FunctionCallbackArguments<'_>,
    _: ReturnValue<'_>,
) {
    let Some(native) = scope.context_slot_mut::<Native>() else {
        return;
    };
    native.activation_receiver = None;
    if args.get(0).is_true()
        && let Some(window) = &native.window
    {
        let inbox = native.inbox.clone();
        let receive: Arc<ActivationReceiver> =
            Arc::new(move |a| inbox.push(Message::Activation(a)));
        window.watch_activations(Arc::downgrade(&receive));
        native.activation_receiver = Some(receive);
    }
}

fn window_command(
    scope: &mut PinScope<'_, '_>,
    args: FunctionCallbackArguments<'_>,
    _: ReturnValue,
) {
    let Some((id, json)) = unsigned(args.get(0)).zip(string(scope, args.get(1))) else {
        throw(scope, "invalid window command", false);
        return;
    };
    let native = scope.context_slot::<Native>().unwrap();
    let inbox = native.inbox.clone();
    native.window.as_ref().unwrap().window_command(
        &json,
        Box::new(move |result| inbox.push(Message::Reply { id, result })),
    );
}

fn native_invoke(
    scope: &mut PinScope<'_, '_>,
    args: FunctionCallbackArguments<'_>,
    _: ReturnValue,
) {
    let call = (|| {
        let id = unsigned(args.get(0))?;
        let call = NativeCall {
            module: string(scope, args.get(1))?,
            command: string(scope, args.get(2))?,
            args: string(scope, args.get(3))?,
        };
        Some((id, call))
    })();
    let Some((id, call)) = call else {
        throw(scope, "invalid native call", false);
        return;
    };
    let Some(native) = scope.context_slot::<Native>() else {
        throw(scope, "native modules are not available", false);
        return;
    };
    let inbox = Arc::clone(&native.inbox);
    let Some(dispatcher) = &native.dispatcher else {
        throw(scope, "native modules are not available", false);
        return;
    };
    dispatcher.invoke(
        call,
        Box::new(move |result| inbox.push(Message::Reply { id, result })),
    );
}

pub(crate) fn set_waker(scope: &mut PinScope<'_, '_>, wake: impl Fn() + Send + Sync + 'static) {
    if let Some(native) = scope.context_slot::<Native>() {
        *native
            .inbox
            .wake
            .lock()
            .unwrap_or_else(|poison| poison.into_inner()) = Some(Box::new(wake));
    }
}

pub(crate) fn wakeup(scope: &mut PinScope<'_, '_>) -> Option<Duration> {
    let native = scope.context_slot::<Native>()?;
    (!native.inbox.is_empty()).then_some(Duration::ZERO)
}

/// Drop events and replies that arrive after the document stops.
pub(crate) fn close(scope: &mut PinScope<'_, '_>) {
    if let Some(native) = scope.context_slot_mut::<Native>() {
        native.activation_receiver = None;
        native.shortcuts = None;
        native.tray = None;
        native.notifications = None;
        native.inbox.closed.store(true, Ordering::Release);
    }
}

/// The next message for oxreact-dom's native dispatcher:
/// `["reply", id, ok, json]` or `["event", name, json]`.
pub(crate) fn next<'s>(scope: &mut PinScope<'s, '_>) -> Option<Local<'s, Value>> {
    let message = scope.context_slot::<Native>()?.inbox.pop()?;
    let values: Vec<Local<Value>> = match message {
        Message::ShortcutAvailability => {
            vec![v8::String::new(scope, "shortcutAvailability")?.into()]
        }
        Message::Shortcut(json) => vec![
            v8::String::new(scope, "shortcut")?.into(),
            v8::String::new(scope, &json)?.into(),
        ],
        Message::TrayAvailability => vec![v8::String::new(scope, "trayAvailability")?.into()],
        Message::Tray(json) => vec![
            v8::String::new(scope, "tray")?.into(),
            v8::String::new(scope, &json)?.into(),
        ],
        Message::NotificationPermission => {
            vec![v8::String::new(scope, "notificationPermission")?.into()]
        }
        Message::Notification(token, kind) => vec![
            v8::String::new(scope, "notification")?.into(),
            v8::Integer::new_from_unsigned(scope, token).into(),
            v8::String::new(scope, kind)?.into(),
        ],
        Message::Activation(activation) => {
            let (kind, text) = match activation_json(&activation) {
                Ok(json) => ("activation", json),
                Err(e) => ("activationError", e.into()),
            };
            vec![
                v8::String::new(scope, kind)?.into(),
                v8::String::new(scope, &text)?.into(),
            ]
        }
        Message::Reply { id, result } => {
            let (ok, json) = match result {
                Ok(json) => (true, json),
                Err(json) => (false, json),
            };
            vec![
                v8::String::new(scope, "reply")?.into(),
                v8::Integer::new_from_unsigned(scope, id).into(),
                v8::Boolean::new(scope, ok).into(),
                v8::String::new(scope, &json)?.into(),
            ]
        }
        Message::Event { name, payload } => vec![
            v8::String::new(scope, "event")?.into(),
            v8::String::new(scope, &name)?.into(),
            v8::String::new(scope, &payload)?.into(),
        ],
    };
    Some(v8::Array::new_with_elements(scope, &values).into())
}
