// SPDX-License-Identifier: MIT
//! Same-window posted-message tasks belong to the target document generation.

use std::collections::VecDeque;
use v8::{
    Context, ContextScope, Function, FunctionCallbackArguments, Global, Local, Object, PinScope,
    ReturnValue,
};

use super::{DocumentError, Realm, frames, function, setup};
use crate::{
    bindings::{get, string, throw},
    clone_value,
    context_slots::{ContextKey, ContextSlots},
    task_loop::{call, enqueue_posted},
};

struct Packet {
    data: clone_value::Message,
    source: Global<Object>,
    origin: String,
    target_origin: String,
}

struct Inbox {
    pending: VecDeque<Packet>,
    origin: String,
    dispatch: Global<Function>,
    drain: Global<Function>,
}

pub(super) fn install(
    scope: &mut PinScope,
    api: Local<Object>,
    realm: &Realm,
    origin: String,
) -> Result<(), DocumentError> {
    let install = function(scope, api, "installFrameMessaging")?;
    let send = Function::new(scope, post).ok_or_else(|| setup("frame postMessage"))?;
    let global = scope.get_current_context().global(scope);
    let host = get(scope, global, "__oxreact").ok_or_else(|| setup("frame message host"))?;
    let document = Local::new(scope, &realm.document);
    let dispatch = call(
        scope,
        install,
        &[global.into(), document.into(), host, send.into()],
    )
    .map_err(setup)?;
    let dispatch = Local::<Function>::try_from(dispatch).map_err(setup)?;
    let drain = Function::new(scope, deliver).ok_or_else(|| setup("frame message task"))?;
    let inbox = Inbox {
        pending: VecDeque::new(),
        origin,
        dispatch: Global::new(scope, dispatch),
        drain: Global::new(scope, drain),
    };
    scope.set_context_slot(inbox);
    Ok(())
}

fn receiver<'s>(
    scope: &mut PinScope<'s, '_>,
    value: Local<v8::Value>,
) -> Option<Local<'s, Context>> {
    let object = Local::<Object>::try_from(value).ok()?;
    let target = object.get_creation_context(scope)?;
    (target.global(scope) == object).then_some(target)
}

fn post(scope: &mut PinScope, args: FunctionCallbackArguments, _: ReturnValue) {
    let Some(target) = receiver(scope, args.get(0)) else {
        throw(scope, "postMessage requires a Window receiver", false);
        return;
    };
    let generation = target.get_slot::<ContextKey>();
    // Capture the task or microtask realm before entering the receiver.
    let entered = Global::new(scope, scope.get_entered_or_microtask_context());
    let (source, origin) = {
        let entered = Local::new(scope, entered);
        let scope = &mut ContextScope::new(scope, entered);
        let Some(sender) = scope.context_slot::<Inbox>() else {
            return;
        };
        if frames::retired(scope) {
            return;
        }
        let origin = sender.origin.clone();
        (Global::new(scope, entered.global(scope)), origin)
    };
    let Some(target_origin) = string(scope, args.get(1)) else {
        return;
    };
    let target_origin = if target_origin == "/" {
        origin.clone()
    } else {
        target_origin
    };
    // Serialization can invoke getters that navigate or remove the receiver.
    let Some(data) = clone_value::serialize_message(scope, args.get(2), args.get(3)) else {
        return;
    };
    let scope = &mut ContextScope::new(scope, target);
    if generation.as_deref().copied() != ContextKey::current(scope) || frames::retired(scope) {
        return;
    }
    let Some(inbox) = scope.context_slot_mut::<Inbox>() else {
        return;
    };
    inbox.pending.push_back(Packet {
        source,
        origin,
        target_origin,
        data,
    });
    let drain = inbox.drain.clone();
    enqueue_posted(scope, drain, None);
}

fn deliver(scope: &mut PinScope, _: FunctionCallbackArguments, _: ReturnValue) {
    if frames::retired(scope) {
        return;
    }
    let Some(inbox) = scope.context_slot_mut::<Inbox>() else {
        return;
    };
    let Some(packet) = inbox.pending.pop_front() else {
        return;
    };
    if packet.target_origin != "*" && packet.target_origin != inbox.origin {
        return;
    }
    let dispatch = inbox.dispatch.clone();
    let dispatch = Local::new(scope, dispatch);
    let data = clone_value::deserialize_message(scope, packet.data);
    let kind = if data.is_some() {
        "message"
    } else {
        "messageerror"
    };
    let args = [
        v8::String::new(scope, kind).unwrap().into(),
        data.unwrap_or_else(|| v8::null(scope).into()),
        v8::String::new(scope, &packet.origin).unwrap().into(),
        Local::new(scope, packet.source).into(),
    ];
    let global = scope.get_current_context().global(scope);
    dispatch.call(scope, global.into(), &args);
}
