// SPDX-License-Identifier: MIT
use super::{Inbox, Message};
use crate::{
    bindings::{string, throw, unsigned},
    context_slots::ContextSlots,
};
use oxreact_native::crash;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{io, sync::Arc};
use v8::{FunctionCallbackArguments, PinScope, ReturnValue};

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "camelCase")]
enum Request {
    Pending,
    Directory,
    Acknowledge { ids: Vec<String> },
    SetExtra { key: String, value: Option<String> },
}
impl Request {
    fn run(self, store: &crash::CrashReports) -> io::Result<Value> {
        Ok(match self {
            Self::Pending => serde_json::to_value(store.pending()?)?,
            Self::Directory => json!(store.directory()),
            Self::Acknowledge { ids } => {
                for id in ids {
                    store.acknowledge(&id)?;
                }
                Value::Null
            }
            Self::SetExtra { key, value } => {
                match value {
                    Some(v) => store.set_extra(&key, &v)?,
                    None => store.remove_extra(&key)?,
                }
                Value::Null
            }
        })
    }
}
pub(super) fn command(
    scope: &mut PinScope<'_, '_>,
    args: FunctionCallbackArguments<'_>,
    _: ReturnValue,
) {
    let Some((id, json)) = unsigned(args.get(0)).zip(string(scope, args.get(1))) else {
        throw(scope, "invalid crash reporter request", false);
        return;
    };
    let inbox: Arc<Inbox> = scope.context_slot::<super::Native>().unwrap().inbox.clone();
    let Some((store, runtime)) = crash::current().zip(oxreact_native::shared_runtime()) else {
        throw(scope, "crash reporter unavailable", false);
        return;
    };
    runtime.spawn_blocking(move || {
        let result = serde_json::from_str::<Request>(&json)
            .map_err(io::Error::other)
            .and_then(|cmd| cmd.run(store));
        inbox.push(Message::Reply {
            id,
            result: result
                .map(|v| v.to_string())
                .map_err(|e| json!(e.to_string()).to_string()),
        });
    });
}
