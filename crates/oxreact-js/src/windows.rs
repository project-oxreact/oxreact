// SPDX-License-Identifier: MIT

use crate::{
    bindings::{set, string},
    context_slots::ContextSlots,
};
use oxreact_types::host::{AppWindowId, AuxiliaryWindow, WindowContext};
use std::{
    collections::HashMap,
    sync::{Arc, Weak},
};
use v8::{Function, FunctionCallbackArguments, Local, Object, PinScope, ReturnValue};

struct Windows {
    origin: String,
    context: Arc<dyn WindowContext>,
    handles: HashMap<AppWindowId, Weak<dyn AuxiliaryWindow>>,
}

pub(crate) fn install(
    scope: &mut PinScope<'_, '_>,
    host: Local<'_, Object>,
    context: Arc<dyn WindowContext>,
    origin: String,
) -> Option<()> {
    let mut handles = HashMap::new();
    for window in [Some(context.current()), context.opener()]
        .into_iter()
        .flatten()
    {
        handles.insert(window.id(), Arc::downgrade(&window));
    }
    scope.set_context_slot(Windows {
        context,
        handles,
        origin,
    });
    for (name, callback) in [
        ("windowOpen", Function::new(scope, open)),
        ("windowAction", Function::new(scope, action)),
        ("windowInfo", Function::new(scope, info)),
        ("windowPost", Function::new(scope, post)),
    ] {
        set(scope, host, name, callback?.into())?;
    }
    Some(())
}

pub(crate) fn focus_current(scope: &PinScope<'_, '_>) {
    if let Some(window) = scope.context_slot::<Windows>() {
        window.context.current().focus();
    }
}

pub(crate) fn listen(
    scope: &mut PinScope<'_, '_>,
    sender: std::sync::mpsc::Sender<crate::document::DocumentTask>,
) {
    if let Some(w) = scope.context_slot::<Windows>() {
        w.context.receive(Box::new(move |delivery| {
            let _ = sender.send(crate::document::DocumentTask::Window(delivery));
        }));
    }
}

fn open(
    scope: &mut PinScope<'_, '_>,
    args: FunctionCallbackArguments<'_>,
    mut rv: ReturnValue<'_>,
) {
    let (Some(url), Some(target)) = (string(scope, args.get(0)), string(scope, args.get(1))) else {
        return;
    };
    let noopener = args.get(2).is_true();
    let Some(w) = scope.context_slot_mut::<Windows>() else {
        return;
    };
    let Ok(handle) = w.context.open(&url, &target, noopener) else {
        return;
    };
    if noopener {
        return;
    }
    let id = handle.id();
    w.handles.retain(|_, handle| handle.strong_count() != 0);
    w.handles.insert(id, Arc::downgrade(&handle));
    rv.set(v8::String::new(scope, &id.to_string()).unwrap().into());
}

fn info(
    scope: &mut PinScope<'_, '_>,
    args: FunctionCallbackArguments<'_>,
    mut rv: ReturnValue<'_>,
) {
    let Some(key) = string(scope, args.get(0)) else {
        return;
    };
    let name = string(scope, args.get(1));
    let Some(w) = scope.context_slot::<Windows>() else {
        return;
    };
    let value = match key.as_str() {
        "current" => w.context.current().id().to_string(),
        "opener" => {
            let Some(opener) = w.context.opener() else {
                return;
            };
            opener.id().to_string()
        }
        "name" => {
            if let Some(name) = name {
                w.context.set_name(name);
            }
            w.context.name()
        }
        _ => return,
    };
    rv.set(v8::String::new(scope, &value).unwrap().into());
}

fn handle(
    scope: &mut PinScope<'_, '_>,
    id: Local<'_, v8::Value>,
) -> Option<Arc<dyn AuxiliaryWindow>> {
    let id = AppWindowId(string(scope, id)?.parse().ok()?);
    scope.context_slot::<Windows>()?.handles.get(&id)?.upgrade()
}

fn action(
    scope: &mut PinScope<'_, '_>,
    args: FunctionCallbackArguments<'_>,
    mut rv: ReturnValue<'_>,
) {
    let Some(window) = handle(scope, args.get(0)) else {
        return;
    };
    match string(scope, args.get(1)).as_deref() {
        Some("focus") => window.focus(),
        Some("close") => window.request_close(),
        Some("closed") => rv.set_bool(window.closed()),
        _ => (),
    }
}

fn post(scope: &mut PinScope<'_, '_>, args: FunctionCallbackArguments<'_>, _: ReturnValue<'_>) {
    let Some(target) = handle(scope, args.get(0)) else {
        return;
    };
    let Some(target_origin) = string(scope, args.get(1)) else {
        return;
    };
    let Some(data) = crate::clone_value::serialize_message(scope, args.get(2), args.get(3)) else {
        return;
    };
    let windows = scope.context_slot::<Windows>().unwrap();
    target.post(oxreact_types::host::PostedMessage {
        source: windows.context.current(),
        origin: windows.origin.clone(),
        target_origin,
        data,
    });
}

pub(crate) fn deliver<'s>(
    scope: &mut PinScope<'s, '_>,
    dispatch: Local<'s, Function>,
    delivery: oxreact_types::host::WindowDelivery,
) -> Result<(), crate::document::DocumentError> {
    use crate::document::DocumentError;
    use oxreact_types::host::WindowDelivery;
    fn text<'s>(scope: &mut PinScope<'s, '_>, value: &str) -> Option<Local<'s, v8::Value>> {
        v8::String::new(scope, value).map(Into::into)
    }
    let args = match delivery {
        WindowDelivery::Navigate(url) => vec![text(scope, "navigate"), text(scope, &url)],
        WindowDelivery::Message(packet) => {
            let Some(w) = scope.context_slot_mut::<Windows>() else {
                return Ok(());
            };
            if packet.target_origin != "*" && packet.target_origin != w.origin {
                return Ok(());
            }
            let source = packet.source.id();
            w.handles.retain(|_, handle| handle.strong_count() != 0);
            w.handles.insert(source, Arc::downgrade(&packet.source));
            let data = crate::clone_value::deserialize_message(scope, packet.data);
            let kind = if data.is_some() {
                "message"
            } else {
                "messageerror"
            };
            vec![
                text(scope, kind),
                data.or_else(|| Some(v8::null(scope).into())),
                text(scope, &packet.origin),
                text(scope, &source.to_string()),
            ]
        }
    };
    let args = args
        .into_iter()
        .collect::<Option<Vec<_>>>()
        .ok_or_else(|| DocumentError::JavaScript("window message too large".into()))?;
    crate::task_loop::call(scope, dispatch, &args)
        .map_err(|e| DocumentError::JavaScript(e.to_string()))?;
    Ok(())
}
