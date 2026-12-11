// SPDX-License-Identifier: MIT

use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, BTreeSet},
};

use serde_json::{Value, json};
use v8::PinScope;

use super::{InspectorSession, Link};
use crate::{ScriptError, ScriptErrorKind, ScriptErrorObserver, context_slots::ContextSlots};

pub(crate) struct ExceptionObserver;

// Stored with the originating realm, which can disappear before a handler is added.
// The runtime tracks a bounded number of reported rejections and says when it
// drops one (`rejection_forgotten`), so this holds at most that many.
#[derive(Default)]
pub(super) struct PendingRejections(pub(super) BTreeMap<u64, u32>);

impl ScriptErrorObserver for ExceptionObserver {
    fn reported<'s>(&self, scope: &mut PinScope<'s, '_>, error: &ScriptError<'_, 's>) {
        if error.default_prevented {
            return;
        }
        let Some(owner) = InspectorSession::current(scope) else {
            return;
        };
        let stack = error
            .message
            .and_then(|msg| msg.get_stack_trace(scope))
            .or_else(|| v8::Exception::get_stack_trace(scope, error.value));
        let label: &[u8] = match error.kind {
            ScriptErrorKind::Uncaught => b"Uncaught",
            ScriptErrorKind::UnhandledRejection => b"Uncaught (in promise)",
        };
        let url: Vec<_> = error.filename.encode_utf16().collect();
        let details: Vec<_> = error.text.encode_utf16().collect();
        // V8 takes one-based coordinates and converts them to CDP offsets.
        // A zero script ID lets V8 take the ID from the first stack frame.
        let id = owner.inspector.exception_thrown(
            scope.get_current_context(),
            label.into(),
            error.value,
            details.as_slice().into(),
            url.as_slice().into(),
            error.line,
            error.column,
            owner.inspector.create_stack_trace(stack),
            0,
        );
        if id != 0 && error.kind == ScriptErrorKind::UnhandledRejection {
            if scope.context_slot::<PendingRejections>().is_none() {
                scope.set_context_slot(PendingRejections::default());
            }
            scope
                .context_slot_mut::<PendingRejections>()
                .unwrap()
                .0
                .insert(error.id, id);
        }
    }

    fn rejection_forgotten(&self, scope: &mut PinScope<'_, '_>, id: u64) {
        if let Some(pending) = scope.context_slot_mut::<PendingRejections>() {
            pending.0.remove(&id);
        }
    }

    fn rejection_handled(&self, scope: &mut PinScope<'_, '_>, id: u64) {
        let Some(id) = scope
            .context_slot_mut::<PendingRejections>()
            .and_then(|p| p.0.remove(&id))
        else {
            return;
        };
        if let Some(owner) = InspectorSession::current(scope) {
            let runtime = &owner.protocol.exceptions;
            runtime.remember_revoked(id);
            if runtime.enabled.get()
                && let Some(active) = owner.attached.borrow().as_ref()
            {
                revoke(&active.link, id);
            }
        }
    }
}

// rusty_v8 exposes exceptionThrown but not exceptionRevoked. V8 retains up to
// 1,000 console messages, including exceptions, for Runtime.enable to replay.
#[derive(Default)]
pub(super) struct Exceptions {
    pub enabled: Cell<bool>,
    revoked: RefCell<BTreeSet<u32>>,
}

impl Exceptions {
    fn remember_revoked(&self, id: u32) {
        let mut revoked = self.revoked.borrow_mut();
        revoked.insert(id);
        if revoked.len() > 1000 {
            revoked.pop_first();
        }
    }

    pub fn replay_revocation(&self, message: &str) -> Option<u32> {
        if self.revoked.borrow().is_empty() {
            return None;
        }
        let event: Value = serde_json::from_str(message).ok()?;
        let id =
            u32::try_from(event["params"]["exceptionDetails"]["exceptionId"].as_u64()?).ok()?;
        self.revoked.borrow().contains(&id).then_some(id)
    }
}

pub(super) fn revoke(link: &Link, id: u32) {
    link.reply(
        json!({"method":"Runtime.exceptionRevoked",
        "params":{"reason":"Handler added to rejected promise","exceptionId":id}})
        .to_string(),
    );
}
