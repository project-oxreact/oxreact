// SPDX-License-Identifier: MIT

use crate::{
    bindings::{set, string},
    context_slots::ContextSlots,
};
use squark_types::host::{AppWindowId, AuxiliaryWindow, WindowContext};
use std::{collections::HashMap, sync::Arc};
use v8::{Function, FunctionCallbackArguments, Local, Object, PinScope, ReturnValue};

struct Windows {
    context: Arc<dyn WindowContext>,
    handles: HashMap<AppWindowId, Arc<dyn AuxiliaryWindow>>,
}

pub(crate) fn install(
    scope: &mut PinScope<'_, '_>,
    host: Local<'_, Object>,
    context: Arc<dyn WindowContext>,
) -> Option<()> {
    let mut handles = HashMap::new();
    for window in [Some(context.current()), context.opener()]
        .into_iter()
        .flatten()
    {
        handles.insert(window.id(), window);
    }
    scope.set_context_slot(Windows { context, handles });
    for (name, callback) in [
        ("windowOpen", Function::new(scope, open)),
        ("windowAction", Function::new(scope, action)),
        ("windowInfo", Function::new(scope, info)),
    ] {
        set(scope, host, name, callback?.into())?;
    }
    Some(())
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
    w.handles.insert(id, handle);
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
    scope.context_slot::<Windows>()?.handles.get(&id).cloned()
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
