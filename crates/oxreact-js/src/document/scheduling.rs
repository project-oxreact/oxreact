// SPDX-License-Identifier: MIT

use super::{
    ChildDocumentId, DocumentEngine, DocumentError, DocumentRunner, DocumentTask, Duration,
    FramePainter, FrameTick, InitialViewport, Instant, Local, MAX_IDLE_PERIOD_MS, MAX_TASKS,
    Ordering, PinScope, Realm, RealmInit, ScriptSources, Sender, TASK_BUDGET, call, js_error,
    millis, native, network, report_message, wasm, worker,
};
use std::sync::Arc;

impl<'engine> DocumentRunner<'engine> {
    /// Start a packed child on the window thread. Its clock and redraw requests
    /// belong to this window, and its engine has replayed its own packed bytes.
    pub fn add_child_document(
        &mut self,
        url: String,
        packed: &[u8],
        mut sources: ScriptSources,
        engine: Box<dyn DocumentEngine + 'engine>,
        painter: Box<dyn FramePainter + 'engine>,
        initial: InitialViewport,
    ) -> Result<ChildDocumentId, DocumentError> {
        self.shutdown.check()?;
        sources.origins = self.origins.clone();
        sources.blobs = self.blobs.clone();
        sources.session = self.session.clone();
        sources.native = None;
        sources.host_requests = None;
        sources.updater = false;
        sources.shutdown = self.shutdown.clone();
        let mut child = self.isolate.bootstrap_child(RealmInit {
            options: super::DocumentOptions {
                url,
                initial_tick: initial.tick,
                time_origin: self.realm.origin,
                frame_demand: self.realm.demand.clone(),
                test_control: self.realm.test_control,
            },
            packed,
            sources,
            engine,
            painter,
            clock: self.realm.clock.clone(),
            initial_media: initial.media,
        })?;
        let id = ChildDocumentId(child.key);
        let startup = self.isolate.enter(&mut child, |scope, realm| {
            if let Some(sender) = &self.wake_sender {
                realm.set_wakers(scope, sender, Some(id));
            }
            realm.advance_startup(scope)?;
            realm.request_frame_if_needed(scope);
            Ok(())
        });
        if let Err(error) = startup.and_then(|()| self.shutdown.check()) {
            self.isolate.retire(child);
            return Err(error);
        }
        self.children.push(child);
        Ok(id)
    }

    /// Resolve a live scheduling generation to the document used for input and paint.
    /// Resolve on the owning window's document thread when delivering queued host work.
    pub fn child_document_id(&self, child: ChildDocumentId) -> Option<oxreact_types::DocumentId> {
        self.children
            .iter()
            .find(|realm| realm.key == child.0)
            .map(|realm| realm.document_id)
    }

    /// Cancel the child's tasks and discard its engine and backend inboxes.
    pub fn remove_child_document(&mut self, id: ChildDocumentId) -> bool {
        let Some(index) = self.children.iter().position(|realm| realm.key == id.0) else {
            return false;
        };
        let child = self.children.remove(index);
        self.pointer_documents
            .retain(|_, doc| *doc != child.document_id);
        if self.drop_document == Some(child.document_id) {
            self.drop_document = None;
        }
        self.isolate.retire(child);
        true
    }

    fn pump_v8(&mut self, deadline: Instant) -> bool {
        self.with_realm(|scope, realm| {
            let platform = v8::V8::get_current_platform();
            let mut ran_task = false;
            for _ in 0..MAX_TASKS {
                if !v8::Platform::pump_message_loop(&platform, scope, false) {
                    break;
                }
                ran_task = true;
                scope.perform_microtask_checkpoint();
                if (realm.clock)() >= deadline {
                    break;
                }
            }
            ran_task
        })
    }

    pub(super) fn pump_idle_v8(&mut self) -> Result<(), DocumentError> {
        self.shutdown.check()?;
        if self.pump_v8((self.realm.clock)() + TASK_BUDGET) {
            // A finalizer or microtask may have journalled a DOM mutation.
            // Only request a frame for an actual change.
            for realm in std::iter::once(&mut self.realm).chain(&mut self.children) {
                self.isolate.enter(realm, |scope, realm| {
                    realm.request_frame_if_needed(scope);
                });
            }
        }
        self.shutdown.check()
    }

    pub(super) fn run_tasks(&mut self, deadline: Instant) -> Result<(), DocumentError> {
        self.shutdown.check()?;
        self.pump_v8(deadline);
        let count = 1 + self.children.len();
        let limit = (MAX_TASKS / count).max(1);
        let first = self.next_turn % count;
        for offset in 0..count.min(MAX_TASKS) {
            let index = (first + offset) % count;
            let realm = if index == 0 {
                &mut self.realm
            } else {
                &mut self.children[index - 1]
            };
            self.isolate
                .enter(realm, |scope, realm| realm.ready(scope, deadline, limit))?;
            self.shutdown.check()?;
            self.next_turn = (index + 1) % count;
            if (self.realm.clock)() >= deadline {
                break;
            }
        }
        Ok(())
    }

    pub(super) fn realms_wakeup(&mut self, include_idle: bool) -> Option<Duration> {
        self.sync_frame_tree();
        std::iter::once(&mut self.realm)
            .chain(&mut self.children)
            .filter_map(|realm| {
                self.isolate
                    .enter(realm, |scope, realm| realm.wakeup(scope, include_idle))
            })
            .min()
    }

    pub(super) fn run_idle(&mut self) -> Result<(), DocumentError> {
        self.sync_frame_tree();
        let mut budget = MAX_IDLE_PERIOD_MS;
        for realm in std::iter::once(&mut self.realm).chain(&mut self.children) {
            self.isolate.enter(realm, |scope, realm| {
                if !realm.is_active(scope) {
                    return Ok(());
                }
                realm.dispatch_media(scope)?;
                if realm.request_frame_if_needed(scope) {
                    budget = TASK_BUDGET.as_secs_f64() * 1000.0;
                }
                Ok(())
            })?;
        }
        if let Some(next) = self.realms_wakeup(false) {
            budget = budget.min(next.as_secs_f64() * 1000.0);
        }
        let deadline = (self.realm.clock)() + Duration::from_secs_f64(budget / 1000.0);
        for realm in std::iter::once(&mut self.realm).chain(&mut self.children) {
            let remaining = deadline.saturating_duration_since((realm.clock)());
            if remaining.is_zero() {
                break;
            }
            self.isolate.enter(realm, |scope, realm| {
                if !realm.is_active(scope) {
                    return;
                }
                if let Err(error) = realm
                    .tasks
                    .run_idle(scope, remaining.as_secs_f64() * 1000.0)
                {
                    report_message(scope, &error.to_string());
                }
                realm.request_frame_if_needed(scope);
            });
        }
        self.shutdown.check()
    }

    pub(super) fn animation_callbacks(&mut self, tick: FrameTick) -> Result<(), DocumentError> {
        self.sync_frame_tree();
        for realm in std::iter::once(&mut self.realm).chain(&mut self.children) {
            self.isolate
                .enter(realm, |scope, realm| realm.animation_callbacks(scope, tick))?;
            self.shutdown.check()?;
        }
        Ok(())
    }
}

impl Realm {
    pub(super) fn set_wakers(
        &self,
        scope: &mut PinScope<'_, '_>,
        sender: &Sender<DocumentTask>,
        child: Option<ChildDocumentId>,
    ) {
        let queued = Arc::clone(&self.network_queued);
        let broadcasts = sender.clone();
        crate::broadcast::set_waker(scope, move || {
            let _ =
                broadcasts.send(child.map_or(DocumentTask::NetworkReady, DocumentTask::ChildReady));
        });
        let network_sender = sender.clone();
        network::set_waker(scope, move || {
            if !queued.swap(true, Ordering::AcqRel) {
                let _ = network_sender
                    .send(child.map_or(DocumentTask::NetworkReady, DocumentTask::ChildReady));
            }
        });
        let queued = Arc::clone(&self.native_queued);
        let native_sender = sender.clone();
        native::set_waker(scope, move || {
            if !queued.swap(true, Ordering::AcqRel) {
                let _ = native_sender
                    .send(child.map_or(DocumentTask::NativeReady, DocumentTask::ChildReady));
            }
        });
        let queued = Arc::clone(&self.worker_queued);
        let sender = sender.clone();
        worker::set_waker(scope, move || {
            if !queued.swap(true, Ordering::AcqRel) {
                let _ =
                    sender.send(child.map_or(DocumentTask::WorkerReady, DocumentTask::ChildReady));
            }
        });
    }

    fn wakeup(&self, scope: &mut PinScope<'_, '_>, include_idle: bool) -> Option<Duration> {
        if crate::broadcast::pending(scope) || self.tasks.has_posted_tasks(scope) {
            return Some(Duration::ZERO);
        }
        let now = millis((self.clock)(), self.origin);
        let until =
            |deadline: f64| Duration::try_from_secs_f64((deadline - now).max(0.0) / 1000.0).ok();
        let timer = self.tasks.next_timer_deadline(scope).and_then(until);
        let idle = include_idle
            .then(|| self.tasks.idle_wakeup(scope))
            .flatten()
            .and_then(until);
        timer
            .into_iter()
            .chain(idle)
            .chain(network::wakeup(scope))
            .chain(native::wakeup(scope))
            .chain(worker::wakeup(scope))
            .chain(wasm::wakeup(scope))
            .min()
    }

    fn animation_callbacks(
        &mut self,
        scope: &mut PinScope<'_, '_>,
        tick: FrameTick,
    ) -> Result<(), DocumentError> {
        if !self.is_active(scope) {
            return Ok(());
        }
        if std::mem::take(&mut self.viewport_changed) {
            let global = scope.get_current_context().global(scope);
            let resize = Local::new(scope, &self.resize);
            call(scope, resize, &[global.into()]).map_err(js_error)?;
            self.tasks.checkpoint_after_startup(scope);
        }
        self.deliver_scroll_offsets(scope)?;
        let scroll = Local::new(scope, &self.dispatch_scroll);
        call(scope, scroll, &[]).map_err(js_error)?;
        self.tasks.checkpoint_after_startup(scope);
        self.dispatch_media(scope)?;
        let time = millis(tick.vsync, self.origin);
        if let Err(error) = self.tasks.run_animation(scope, time) {
            report_message(scope, &error.to_string());
        }
        self.advance_startup(scope)?;

        Ok(())
    }
}
