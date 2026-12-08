// SPDX-License-Identifier: MIT
use super::{Inbox, Message, Native};
use crate::{
    bindings::{set, string, throw, unsigned},
    context_slots::ContextSlots,
};
use oxreact_types::native::{
    ShellError, ShellValue, ShortcutChange, ShortcutClient, ShortcutRegistration, ShortcutRequest,
    ShortcutState,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;
use v8::{FunctionCallbackArguments, Local, Object, PinScope, ReturnValue};

fn registration(r: ShortcutRegistration) -> Value {
    json!({"id":r.id.to_string(), "accelerator":r.accelerator, "triggerDescription":r.trigger_description})
}

pub(super) fn install(
    scope: &mut PinScope<'_, '_>,
    host: Local<'_, Object>,
    client: &dyn ShortcutClient,
    inbox: Arc<Inbox>,
) -> Option<()> {
    client.listen(Box::new(move |change| {
        let message = match change {
            ShortcutChange::Availability => Message::ShortcutAvailability,
            ShortcutChange::Event(e) => {
                let state = match e.state {
                    ShortcutState::Pressed => "pressed",
                    ShortcutState::Released => "released",
                    ShortcutState::Changed => "changed",
                    ShortcutState::Closed => "closed",
                };
                let mut data = registration(e.registration);
                data["state"] = json!(state);
                Message::Shortcut(data.to_string())
            }
        };
        inbox.push(message);
    }));
    let f = v8::Function::new(scope, available)?;
    set(scope, host, "shortcutAvailable", f.into())?;
    let f = v8::Function::new(scope, request)?;
    set(scope, host, "shortcutRequest", f.into())
}
fn available(
    scope: &mut PinScope<'_, '_>,
    _: FunctionCallbackArguments<'_>,
    mut rv: ReturnValue<'_>,
) {
    rv.set_bool(
        scope
            .context_slot::<Native>()
            .and_then(|n| n.shortcuts.as_ref())
            .is_some_and(|s| s.available()),
    );
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "camelCase", deny_unknown_fields)]
enum Command {
    Register {
        accelerator: String,
        description: String,
    },
    Unregister {
        accelerator: String,
    },
    IsRegistered {
        accelerator: String,
    },
}
fn request(scope: &mut PinScope<'_, '_>, args: FunctionCallbackArguments<'_>, _: ReturnValue<'_>) {
    let Some((id, text)) = unsigned(args.get(0)).zip(string(scope, args.get(1))) else {
        throw(scope, "invalid shortcut request", false);
        return;
    };
    let request = match serde_json::from_str::<Command>(&text) {
        Ok(Command::Register {
            accelerator,
            description,
        }) => ShortcutRequest::Register {
            accelerator,
            description,
        },
        Ok(Command::Unregister { accelerator }) => ShortcutRequest::Unregister(accelerator),
        Ok(Command::IsRegistered { accelerator }) => ShortcutRequest::IsRegistered(accelerator),
        Err(e) => {
            throw(scope, &e.to_string(), false);
            return;
        }
    };
    let native = scope.context_slot::<Native>().unwrap();
    let Some(client) = &native.shortcuts else {
        throw(scope, "global shortcuts unavailable", false);
        return;
    };
    let inbox = native.inbox.clone();
    client.request(
        request,
        Box::new(move |response| {
            let result = match response {
                Ok(ShellValue::Shortcut(r)) => Ok(registration(r).to_string()),
                Ok(ShellValue::ShortcutRegistered(value)) => Ok(value.to_string()),
                Ok(ShellValue::Done) => Ok("null".into()),
                Ok(_) => Err(json!("invalid global shortcut reply").to_string()),
                Err(ShellError::Unsupported) => {
                    Err(json!("global shortcuts unavailable").to_string())
                }
                Err(ShellError::Failed(reason)) => Err(json!(reason).to_string()),
            };
            inbox.push(Message::Reply { id, result });
        }),
    );
}
