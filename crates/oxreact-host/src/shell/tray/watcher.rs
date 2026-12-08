// SPDX-License-Identifier: MIT

use futures_util::{
    StreamExt,
    stream::{SelectAll, select_all},
};
use std::time::Duration;
use tokio::{
    sync::watch,
    time::{sleep, timeout},
};
use zbus::{Connection, MatchRule, MessageStream, message::Type, zvariant::OwnedValue};

const NAMES: [&str; 2] = [
    "org.kde.StatusNotifierWatcher",
    "org.freedesktop.StatusNotifierWatcher",
];
const PATH: &str = "/StatusNotifierWatcher";

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Watcher {
    owner: String,
    name: &'static str,
    bus_epoch: u64,
}

impl Watcher {
    pub async fn register(&self, item: &Connection) -> zbus::Result<()> {
        let service = if self.name == NAMES[0] {
            super::item::PATH
        } else {
            item.unique_name()
                .expect("registered session connection")
                .as_str()
        };
        item.call_method(
            Some(self.owner.as_str()),
            PATH,
            Some(self.name),
            "RegisterStatusNotifierItem",
            &(service,),
        )
        .await?;
        Ok(())
    }
}

async fn discover(bus: &Connection, epoch: u64) -> Option<Watcher> {
    for name in NAMES {
        if let Some(watcher) = find_host(bus, epoch, name).await {
            return Some(watcher);
        }
    }
    None
}

async fn find_host(bus: &Connection, epoch: u64, name: &'static str) -> Option<Watcher> {
    let reply = bus
        .call_method(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            Some("org.freedesktop.DBus"),
            "GetNameOwner",
            &(name,),
        )
        .await
        .ok()?;
    let owner: String = reply.body().deserialize().ok()?;
    let value = bus
        .call_method(
            Some(owner.as_str()),
            PATH,
            Some("org.freedesktop.DBus.Properties"),
            "Get",
            &(name, "IsStatusNotifierHostRegistered"),
        )
        .await
        .ok()?;
    let value: OwnedValue = value.body().deserialize().ok()?;
    bool::try_from(value).ok()?.then_some(Watcher {
        owner,
        name,
        bus_epoch: epoch,
    })
}

async fn subscribe() -> zbus::Result<(Connection, SelectAll<MessageStream>)> {
    let bus = zbus::connection::Builder::session()?
        .method_timeout(super::LIMIT)
        .build()
        .await?;
    let mut streams = Vec::new();
    for name in NAMES {
        let owner = MatchRule::builder()
            .msg_type(Type::Signal)
            .sender("org.freedesktop.DBus")?
            .interface("org.freedesktop.DBus")?
            .member("NameOwnerChanged")?
            .arg(0, name)?
            .build();
        let host = MatchRule::builder()
            .msg_type(Type::Signal)
            .sender(name)?
            .path(PATH)?
            .build();
        for rule in [owner, host] {
            streams.push(MessageStream::for_match_rule(rule, &bus, Some(32)).await?);
        }
    }
    Ok((bus, select_all(streams)))
}

pub(super) async fn monitor(state: watch::Sender<Option<Watcher>>) {
    let mut epoch = 0;
    loop {
        if let Ok(Ok((bus, mut signals))) = timeout(super::LIMIT, subscribe()).await {
            epoch += 1;
            'connected: loop {
                let found = discover(&bus, epoch).await;
                state.send_if_modified(|old| {
                    if *old != found {
                        *old = found;
                        true
                    } else {
                        false
                    }
                });
                loop {
                    let next = signals.next().await;
                    let Some(Ok(msg)) = next else {
                        break 'connected;
                    };
                    if matches!(
                        msg.header().member().map(|m| m.as_str()),
                        Some(
                            "NameOwnerChanged"
                                | "StatusNotifierHostRegistered"
                                | "StatusNotifierHostUnregistered"
                                | "PropertiesChanged"
                        )
                    ) {
                        break;
                    }
                }
            }
        }
        state.send_if_modified(|old| old.take().is_some());
        sleep(Duration::from_secs(3)).await;
    }
}
