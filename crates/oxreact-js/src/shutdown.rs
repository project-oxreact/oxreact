// SPDX-License-Identifier: MIT

use std::{
    sync::{Arc, Mutex, OnceLock, Weak},
    time::{Duration, Instant},
};

use oxreact_types::{engine::EngineError, render::ResourceSendError};

use crate::{document::DocumentError, realm::Interrupt};

// A loaded disk can take over four seconds for each of the file and directory
// syncs. Give the whole document drain ten seconds, shared by all its origins.
pub(crate) const STORAGE_CLOSE_BUDGET: Duration = Duration::from_secs(10);

/// A per-document stop signal shared with the host. Close it before tearing
/// down render services, then send `DocumentTask::Shutdown` to wake an idle
/// runner. A blocking backend must release its own pending requests on close.
#[derive(Clone, Debug, Default)]
pub struct DocumentShutdown(Arc<State>);

#[derive(Debug, Default)]
struct State {
    deadline: OnceLock<Instant>,
    inspector: OnceLock<Weak<crate::inspector::PauseSignal>>,
    interrupt: Mutex<Option<Box<dyn Interrupt>>>,
}

impl DocumentShutdown {
    pub fn close(&self) {
        // Also serialize with the runner's own close before it resumes
        // execution for the private storage drain.
        let interrupt = self.0.interrupt.lock().unwrap();
        if self
            .0
            .deadline
            .set(Instant::now() + STORAGE_CLOSE_BUDGET)
            .is_ok()
            && let Some(interrupt) = interrupt.as_ref()
        {
            interrupt.terminate();
        }
        if let Some(signal) = self.0.inspector.get().and_then(Weak::upgrade) {
            signal.close();
        }
    }

    pub(crate) fn watch_inspector(&self, target: &crate::inspector::InspectorTarget) {
        let signal = target.signal();
        self.0
            .inspector
            .set(Arc::downgrade(signal))
            .expect("one target per isolate");
        if self.is_closed() {
            signal.close();
        }
    }

    pub fn is_closed(&self) -> bool {
        self.0.deadline.get().is_some()
    }

    /// Terminates `interrupt`'s realms when the signal closes.
    pub(crate) fn attach(&self, interrupt: Box<dyn Interrupt>) -> Result<(), DocumentError> {
        let mut registered = self.0.interrupt.lock().unwrap();
        self.check()?;
        if registered.is_some() {
            return Err(DocumentError::Setup(
                "shutdown signal already belongs to a document".into(),
            ));
        }
        *registered = Some(interrupt);
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn close_at(&self, deadline: Instant) {
        self.0.deadline.set(deadline).unwrap();
    }

    pub(crate) fn deadline(&self) -> Option<Instant> {
        self.0.deadline.get().copied()
    }

    pub(crate) fn check(&self) -> Result<(), DocumentError> {
        if self.is_closed() {
            Err(DocumentError::Closed)
        } else {
            Ok(())
        }
    }

    pub(crate) fn engine<T>(&self, result: Result<T, EngineError>) -> Result<T, DocumentError> {
        // The engine exposes resource transport errors as strings. A host can
        // drop that transport before sending the queued shutdown message.
        if let Err(EngineError::Resource(message)) = &result
            && message == &ResourceSendError::Disconnected.to_string()
        {
            self.close();
        }
        self.check()?;
        result.map_err(DocumentError::Engine)
    }
}
