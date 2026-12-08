// SPDX-License-Identifier: MIT

use super::{Inbox, Message, Native};
use crate::{
    bindings::{set, string, throw, unsigned},
    context_slots::ContextSlots,
};
use oxreact_types::native::{
    ShellError, ShellValue, TrayChange, TrayClient, TrayEventKind, TrayOptions, TrayRequest,
    TrayUpdate,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;
use v8::{FunctionCallbackArguments, Local, Object, PinScope, ReturnValue};

pub(super) fn install(
    scope: &mut PinScope<'_, '_>,
    host: Local<'_, Object>,
    client: &dyn TrayClient,
    inbox: Arc<Inbox>,
) -> Option<()> {
    client.listen(Box::new(move |change| {
        let message = match change {
            TrayChange::Availability => Message::TrayAvailability,
            TrayChange::Event(event) => {
                let (kind, command, revision) = match event.kind {
                    TrayEventKind::Primary => ("primary", None, 0),
                    TrayEventKind::Secondary => ("secondary", None, 0),
                    TrayEventKind::Context => ("context", None, 0),
                    TrayEventKind::Menu { command, revision } => ("menu", Some(command), revision),
                };
                let payload = json!({
                    "handle": event.handle.to_string(),
                    "kind": kind,
                    "position": event.geometry.position.map(|(x,y)| json!({"x":x,"y":y})),
                    "rect": event.geometry.rect.map(|(x,y,width,height)| json!({
                        "position":{"x":x,"y":y}, "size":{"width":width,"height":height}
                    })),
                    "command": command,
                    "revision": revision,
                });
                Message::Tray(payload.to_string())
            }
        };
        inbox.push(message);
    }));
    let f = v8::Function::new(scope, available)?;
    set(scope, host, "trayAvailable", f.into())?;
    let f = v8::Function::new(scope, request)?;
    set(scope, host, "trayRequest", f.into())
}
fn available(
    scope: &mut PinScope<'_, '_>,
    _: FunctionCallbackArguments<'_>,
    mut rv: ReturnValue<'_>,
) {
    rv.set_bool(
        scope
            .context_slot::<Native>()
            .and_then(|n| n.tray.as_ref())
            .is_some_and(|t| t.available()),
    );
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "camelCase", deny_unknown_fields)]
enum Command {
    Create {
        id: String,
        icon: Option<String>,
        tooltip: Option<String>,
        menu: Option<Value>,
    },
    Update {
        handle: String,
        icon: Option<String>,
        tooltip: Option<String>,
        menu: Option<Value>,
    },
    Remove {
        handle: String,
    },
}

fn parse(text: &str) -> Result<TrayRequest, String> {
    let command = serde_json::from_str(text).map_err(|e| e.to_string())?;
    let handle = |s: String| {
        s.parse::<u64>()
            .map_err(|_| "invalid tray handle".to_owned())
    };
    let menu = |v: Option<Value>| {
        v.map(|v| crate::menu::parse_menu(&v.to_string()).map(Option::unwrap_or_default))
            .transpose()
    };
    Ok(match command {
        Command::Create {
            id,
            icon,
            tooltip,
            menu: m,
        } => TrayRequest::Create(TrayOptions {
            id,
            icon,
            tooltip: tooltip.unwrap_or_default(),
            menu: menu(m)?.unwrap_or_default(),
        }),
        Command::Update {
            handle: h,
            icon,
            tooltip,
            menu: m,
        } => TrayRequest::Update(
            handle(h)?,
            TrayUpdate {
                icon,
                tooltip,
                menu: menu(m)?,
            },
        ),
        Command::Remove { handle: h } => TrayRequest::Remove(handle(h)?),
    })
}

fn request(scope: &mut PinScope<'_, '_>, args: FunctionCallbackArguments<'_>, _: ReturnValue<'_>) {
    let Some((id, text)) = unsigned(args.get(0)).zip(string(scope, args.get(1))) else {
        throw(scope, "invalid tray request", false);
        return;
    };
    let native = scope.context_slot::<Native>().unwrap();
    let inbox = native.inbox.clone();
    let request = match parse(&text) {
        Ok(req) => req,
        Err(e) => {
            throw(scope, &e, false);
            return;
        }
    };
    if let Some(client) = &native.tray {
        client.request(
            request,
            Box::new(move |result| {
                let result = match result {
                    Ok(ShellValue::TrayHandle(h)) => Ok(json!(h.to_string()).to_string()),
                    Ok(ShellValue::Done) => Ok("null".into()),
                    Ok(_) => Err(json!("invalid tray reply").to_string()),
                    Err(ShellError::Unsupported) => {
                        Err(json!("system tray is unavailable").to_string())
                    }
                    Err(ShellError::Failed(reason)) => Err(json!(reason).to_string()),
                };
                inbox.push(Message::Reply { id, result });
            }),
        );
    } else {
        throw(scope, "system tray unavailable", false);
    }
}
