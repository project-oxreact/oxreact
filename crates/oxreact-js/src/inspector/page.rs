// SPDX-License-Identifier: MIT

use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
};

use serde_json::{Value, json};
use v8::PinScope;

use super::{InspectorSession, Link};
use crate::context_slots::ContextSlots;

#[derive(Clone, Copy)]
pub(crate) struct FrameId(u64);

impl FrameId {
    pub(crate) fn current(scope: &PinScope) -> Option<Self> {
        scope.context_slot::<Self>().copied()
    }
    fn text(self) -> String {
        self.0.to_string()
    }
}

#[derive(Default)]
pub(super) struct Page {
    generation: Cell<u64>,
    frames: RefCell<BTreeMap<u64, Value>>,
    pub enabled: Cell<bool>,
}

impl Page {
    fn tree(&self, id: u64) -> Option<Value> {
        let frames = self.frames.borrow();
        let frame = frames.get(&id)?;
        let parent = id.to_string();
        let children: Vec<_> = frames
            .iter()
            .filter(|(_, frame)| frame["parentId"].as_str() == Some(parent.as_str()))
            .filter_map(|(&child, _)| self.tree(child))
            .collect();
        let mut tree = json!({"frame":frame});
        if !children.is_empty() {
            tree["childFrames"] = children.into();
        }
        Some(tree)
    }

    pub fn dispatch(&self, command: &Value, link: &Link) -> bool {
        let result = match command["method"].as_str() {
            Some("Page.enable") => {
                self.enabled.set(true);
                json!({})
            }
            Some("Page.disable") => {
                self.enabled.set(false);
                json!({})
            }
            Some("Page.getFrameTree") => {
                let Some(tree) = self.tree(0) else {
                    return false;
                };
                json!({"frameTree": tree})
            }
            _ => return false,
        };
        link.reply(json!({"id":command["id"], "result":result}).to_string());
        true
    }

    pub fn origin(&self, frame: &str) -> Option<String> {
        self.frames.borrow().get(&frame.parse().ok()?)?["securityOrigin"]
            .as_str()
            .map(String::from)
    }
}

// Local development origins inherit the same trustworthy-origin treatment as HTTPS.
fn secure_context_type(origin: &str) -> &'static str {
    let Ok(url) = url::Url::parse(origin) else {
        return "InsecureScheme";
    };
    let loopback = match url.host() {
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        Some(url::Host::Domain(name)) => {
            let name = name.trim_end_matches('.');
            name == "localhost" || name.ends_with(".localhost")
        }
        None => false,
    };
    if url.scheme() == "https" {
        "Secure"
    } else if url.scheme() == "http" && loopback {
        "SecureLocalhost"
    } else {
        "InsecureScheme"
    }
}

impl InspectorSession {
    pub(crate) fn frame_created(
        &self,
        scope: &mut PinScope,
        url: &str,
        origin: &str,
        parent: Option<FrameId>,
        previous: Option<FrameId>,
    ) {
        let page = &self.protocol.page;
        let generation = page.generation.get();
        page.generation.set(generation + 1);
        let id = previous.unwrap_or(FrameId(generation));
        scope.set_context_slot(id);
        let mut frame = json!({
            "id": id.text(),
            "loaderId": generation.to_string(),
            "url": url,
            "securityOrigin": origin,
            "domainAndRegistry": "",
            "mimeType": "text/html",
            "secureContextType": secure_context_type(origin),
            "crossOriginIsolatedContextType": "NotIsolated",
            "gatedAPIFeatures": []
        });
        if let Some(parent) = parent {
            frame["parentId"] = parent.text().into();
            if previous.is_none() {
                self.page_event(
                    "Page.frameAttached",
                    json!({"frameId":id.text(),"parentFrameId":parent.text()}),
                );
            }
        }
        page.frames.borrow_mut().insert(id.0, frame.clone());
        self.page_event(
            "Page.frameNavigated",
            json!({"frame":frame,"type":"Navigation"}),
        );
        self.context_created(
            scope,
            scope.get_current_context(),
            url,
            &json!({"frameId":id.text(),"isDefault":true,"type":"default"}),
            parent.is_none(),
        );
    }

    pub(crate) fn frame_destroyed(scope: &mut PinScope, navigating: bool) {
        if let Some(id) = scope.remove_context_slot::<FrameId>()
            && let Some(owner) = Self::current(scope)
        {
            owner.context_destroyed(scope, scope.get_current_context());
            owner.protocol.page.frames.borrow_mut().remove(&id.0);
            if !navigating {
                owner.page_event(
                    "Page.frameDetached",
                    json!({"frameId":id.text(),"reason":"remove"}),
                );
            }
        }
    }

    fn page_event(&self, method: &str, params: Value) {
        if self.protocol.page.enabled.get()
            && let Some(active) = self.attached.borrow().as_ref()
        {
            active
                .link
                .reply(json!({"method":method,"params":params}).to_string());
        }
    }
}
