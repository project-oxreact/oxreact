// SPDX-License-Identifier: MIT
use super::{Binding, Chord, Registry, ShortcutState};
use futures_util::{
    StreamExt,
    stream::{SelectAll, select_all},
};
use std::{collections::HashMap, sync::Weak, time::Duration};
use tokio::{
    sync::watch,
    time::{sleep, timeout},
};
use zbus::{
    Connection, MatchRule, Message, MessageStream,
    message::Type,
    zvariant::{OwnedObjectPath, OwnedValue, Value},
};

const NAME: &str = "org.freedesktop.portal.Desktop";
const PATH: &str = "/org/freedesktop/portal/desktop";
const IFACE: &str = "org.freedesktop.portal.GlobalShortcuts";
const SESSION: &str = "org.freedesktop.portal.Session";
const REQUEST: &str = "org.freedesktop.portal.Request";
const LIMIT: Duration = Duration::from_secs(5);
type Dict = HashMap<String, OwnedValue>;
type Shortcuts = Vec<(String, Dict)>;
type Signals = SelectAll<MessageStream>;

async fn connect() -> zbus::Result<Connection> {
    zbus::connection::Builder::session()?
        .method_timeout(LIMIT)
        .build()
        .await
}

async fn owners(bus: &Connection, name: &str) -> zbus::Result<MessageStream> {
    let rule = MatchRule::builder()
        .msg_type(Type::Signal)
        .sender("org.freedesktop.DBus")?
        .interface("org.freedesktop.DBus")?
        .member("NameOwnerChanged")?
        .arg(0, name)?
        .build();
    MessageStream::for_match_rule(rule, bus, Some(16)).await
}

async fn owner(bus: &Connection) -> zbus::Result<String> {
    let response = bus
        .call_method(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            Some("org.freedesktop.DBus"),
            "GetNameOwner",
            &(NAME,),
        )
        .await?;
    response.body().deserialize()
}

async fn version(bus: &Connection) -> bool {
    let Ok(message) = bus
        .call_method(
            Some(NAME),
            PATH,
            Some("org.freedesktop.DBus.Properties"),
            "Get",
            &(IFACE, "version"),
        )
        .await
    else {
        return false;
    };
    message
        .body()
        .deserialize::<OwnedValue>()
        .ok()
        .and_then(|v| u32::try_from(v).ok())
        .is_some_and(|v| v >= 1)
}
pub(super) async fn monitor(registry: Weak<Registry>) {
    loop {
        if let Ok(Ok(bus)) = timeout(LIMIT, connect()).await
            && let Ok(mut changes) = owners(&bus, NAME).await
        {
            loop {
                let present = version(&bus).await;
                let Some(registry) = registry.upgrade() else {
                    return;
                };
                registry.set_available(present);
                drop(registry);
                if !matches!(changes.next().await, Some(Ok(_))) {
                    break;
                }
            }
        }
        if let Some(registry) = registry.upgrade() {
            registry.set_available(false)
        } else {
            return;
        }
        sleep(LIMIT).await;
    }
}

async fn next(signals: &mut Signals) -> Result<Message, String> {
    let msg = signals
        .next()
        .await
        .ok_or("portal disconnected")?
        .map_err(|e| e.to_string())?;
    if msg
        .header()
        .interface()
        .is_some_and(|i| i == "org.freedesktop.DBus")
    {
        return Err("shortcut portal stopped".into());
    }
    Ok(msg)
}
fn changed(list: Shortcuts, id: &str) -> Result<Option<String>, String> {
    let (_, mut values) = list
        .into_iter()
        .find(|(name, _)| name == id)
        .ok_or("portal did not bind the requested action")?;
    values
        .remove("trigger_description")
        .map(String::try_from)
        .transpose()
        .map_err(|e| e.to_string())
}

struct Session<'a> {
    bus: &'a Connection,
    owner: String,
    sender_token: String,
    path: OwnedObjectPath,
    request: Option<OwnedObjectPath>,
}

impl Session<'_> {
    // Also address the request when the owner cancels before the method reply.
    fn request_path(&self, token: &str) -> Result<OwnedObjectPath, String> {
        OwnedObjectPath::try_from(format!("{PATH}/request/{}/{token}", self.sender_token))
            .map_err(|e| e.to_string())
    }
    async fn response(
        &mut self,
        signals: &mut Signals,
        queued: &mut Vec<Message>,
    ) -> Result<Dict, String> {
        loop {
            let msg = next(signals).await?;
            let header = msg.header();
            let at = header.path().map(|p| p.as_str());
            let member = header.member().map(|n| n.as_str());
            let iface = header.interface().map(|n| n.as_str());
            if iface == Some(SESSION) && at == Some(self.path.as_str()) && member == Some("Closed")
            {
                return Err("shortcut session closed".into());
            }
            if iface == Some(REQUEST)
                && member == Some("Response")
                && at == self.request.as_ref().map(|p| p.as_str())
            {
                self.request = None;
                let (status, result): (u32, Dict) =
                    msg.body().deserialize().map_err(|e| e.to_string())?;
                return match status {
                    0 => Ok(result),
                    1 => Err("shortcut request canceled by user".into()),
                    _ => Err(format!("shortcut request denied ({status})")),
                };
            }
            if iface == Some(IFACE) && at == Some(PATH) {
                if queued.len() >= 128 {
                    return Err("too many shortcut events before binding".into());
                }
                queued.push(msg);
            }
        }
    }

    async fn serve(
        &mut self,
        chord: &Chord,
        description: &str,
        binding: &Binding,
    ) -> Result<(), String> {
        let owner_name = self.owner.clone();
        let source = || {
            MatchRule::builder()
                .msg_type(Type::Signal)
                .sender(owner_name.clone())
        };
        let mut signals = select_all([owners(self.bus, NAME).await.map_err(|e| e.to_string())?]);
        for (interface, member) in [(REQUEST, "Response"), (SESSION, "Closed")] {
            let rule = source()
                .and_then(|r| r.interface(interface))
                .and_then(|r| r.member(member))
                .map_err(|e| e.to_string())?
                .build();
            signals.push(
                MessageStream::for_match_rule(rule, self.bus, Some(16))
                    .await
                    .map_err(|e| e.to_string())?,
            );
        }
        // Close the race between GetNameOwner and installing the name watch.
        if owner(self.bus).await.map_err(|e| e.to_string())? != self.owner {
            return Err("shortcut portal changed during registration".into());
        }
        let mut queued = Vec::new();
        self.request = Some(self.request_path("create")?);
        let opts = HashMap::from([
            ("handle_token", Value::from("create")),
            ("session_handle_token", Value::from("shortcut")),
        ]);
        let call = self
            .bus
            .call_method(
                Some(self.owner.as_str()),
                PATH,
                Some(IFACE),
                "CreateSession",
                &(opts,),
            )
            .await
            .map_err(|e| e.to_string())?;
        self.request = Some(call.body().deserialize().map_err(|e| e.to_string())?);
        let mut response = self.response(&mut signals, &mut queued).await?;
        let actual = response
            .remove("session_handle")
            .and_then(|v| String::try_from(v).ok())
            .ok_or("missing shortcut session handle")?;
        self.path = OwnedObjectPath::try_from(actual).map_err(|e| e.to_string())?;
        let rule = source()
            .and_then(|r| r.interface(IFACE))
            .and_then(|r| r.path(PATH))
            .and_then(|r| r.arg_path(0, self.path.clone()))
            .map_err(|e| e.to_string())?
            .build();
        signals.push(
            MessageStream::for_match_rule(rule, self.bus, Some(128))
                .await
                .map_err(|e| e.to_string())?,
        );
        // A dedicated connection keeps the request/session token unique. The
        // action ID is stable across launches and accelerator aliases.
        let id = format!("sq_{}", chord.trigger.replace('+', "_"));
        let props = HashMap::from([
            (
                "description",
                Value::from(if description.is_empty() {
                    &chord.trigger
                } else {
                    description
                }),
            ),
            ("preferred_trigger", Value::from(chord.trigger.as_str())),
        ]);
        self.request = Some(self.request_path("bind")?);
        let opts = HashMap::from([("handle_token", Value::from("bind"))]);
        let call = self
            .bus
            .call_method(
                Some(self.owner.as_str()),
                PATH,
                Some(IFACE),
                "BindShortcuts",
                &(&self.path, vec![(id.as_str(), props)], "", opts),
            )
            .await
            .map_err(|e| e.to_string())?;
        self.request = Some(call.body().deserialize().map_err(|e| e.to_string())?);
        let mut response = self.response(&mut signals, &mut queued).await?;
        let list: Shortcuts = response
            .remove("shortcuts")
            .ok_or("missing shortcut list")?
            .try_into()
            .map_err(|e: zbus::zvariant::Error| e.to_string())?;
        binding.bound(changed(list, &id)?);
        let mut queued = queued.into_iter();
        loop {
            let msg = match queued.next() {
                Some(msg) => msg,
                None => next(&mut signals).await?,
            };
            let header = msg.header();
            let iface = header.interface().map(|n| n.as_str());
            let at = header.path().map(|p| p.as_str());
            let member = header.member().map(|n| n.as_str());
            if iface == Some(SESSION) && at == Some(self.path.as_str()) && member == Some("Closed")
            {
                return Ok(());
            }
            if iface != Some(IFACE) || at != Some(PATH) {
                continue;
            }
            match member {
                Some(kind @ ("Activated" | "Deactivated")) => {
                    let (session, action, _, _): (OwnedObjectPath, String, u64, Dict) =
                        msg.body().deserialize().map_err(|e| e.to_string())?;
                    if session == self.path && action == id {
                        binding.emit(if kind == "Activated" {
                            ShortcutState::Pressed
                        } else {
                            ShortcutState::Released
                        });
                    }
                }
                Some("ShortcutsChanged") => {
                    let (session, list): (OwnedObjectPath, Shortcuts) =
                        msg.body().deserialize().map_err(|e| e.to_string())?;
                    if session == self.path {
                        binding.bound(changed(list, &id)?);
                    }
                }
                _ => {}
            }
        }
    }
}
pub(super) async fn run(
    chord: &Chord,
    description: &str,
    binding: &Binding,
    mut cancel: watch::Receiver<bool>,
) -> Result<(), String> {
    let setup = async {
        let bus = connect().await?;
        let owner = owner(&bus).await?;
        Ok::<_, zbus::Error>((bus, owner))
    };
    let (bus, owner) = tokio::select! { biased; _=cancel.changed()=>return Ok(()), r=timeout(LIMIT,setup)=>r.map_err(|e|e.to_string())?.map_err(|e|e.to_string())? };
    let sender = bus
        .unique_name()
        .ok_or("missing D-Bus name")?
        .as_str()
        .trim_start_matches(':')
        .replace('.', "_");
    let path = OwnedObjectPath::try_from(format!("{PATH}/session/{sender}/shortcut"))
        .map_err(|e| e.to_string())?;
    let mut session = Session {
        bus: &bus,
        owner,
        sender_token: sender,
        path,
        request: None,
    };
    let result = tokio::select! { biased; _=cancel.changed()=>Ok(()), r=session.serve(chord,description,binding)=>r };
    if let Some(path) = session.request {
        let _ = bus
            .call_method(
                Some(session.owner.as_str()),
                path,
                Some(REQUEST),
                "Close",
                &(),
            )
            .await;
    }
    let _ = bus
        .call_method(
            Some(session.owner.as_str()),
            session.path,
            Some(SESSION),
            "Close",
            &(),
        )
        .await;
    let _ = bus.close().await;
    result
}
