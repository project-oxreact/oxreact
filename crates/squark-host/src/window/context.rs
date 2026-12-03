// SPDX-License-Identifier: MIT

use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicU64, Ordering},
};

use squark_assets::Pack;
use squark_types::host::{AppWindowId, AuxiliaryWindow, HostError, WindowContext};
use url::Url;
type SendEvent = Arc<dyn Fn(Event) -> bool + Send + Sync>;

use super::{Event, app_location};
use crate::failure;

#[derive(Clone, Default)]
pub(super) struct Ids(Arc<AtomicU64>);

impl Ids {
    pub(super) fn reserve(&self) -> AppWindowId {
        let previous = self
            .0
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
            .expect("window IDs exhausted");
        AppWindowId((previous + 1).try_into().unwrap())
    }

    pub(super) fn last(&self) -> u64 {
        self.0.load(Ordering::Relaxed)
    }
}

pub(super) struct Lease {
    pub(super) handle: Arc<Handle>,
    opener: Option<Arc<Handle>>,
}

impl Lease {
    pub(super) fn new(
        id: AppWindowId,
        events: SendEvent,
        opener: Option<Arc<Handle>>,
        script_opened: bool,
    ) -> Self {
        Self {
            handle: Arc::new(Handle {
                id,
                events,
                closed: AtomicBool::new(false),
                script_opened,
            }),
            opener,
        }
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        self.handle.closed.store(true, Ordering::Release);
    }
}

pub(super) struct Handle {
    pub(super) id: AppWindowId,
    events: SendEvent,
    closed: AtomicBool,
    script_opened: bool,
}

impl AuxiliaryWindow for Handle {
    fn id(&self) -> AppWindowId {
        self.id
    }
    fn closed(&self) -> bool {
        self.closed.load(Ordering::Acquire)
    }
    fn focus(&self) {
        if !self.closed() {
            let _ = (self.events)(Event::FocusWindow(self.id));
        }
    }
    fn request_close(&self) {
        if self.script_opened && !self.closed() {
            let _ = (self.events)(Event::CloseAuxiliary(self.id));
        }
    }
}

pub(super) struct Context {
    ids: Ids,
    current: Arc<Handle>,
    opener: Option<Arc<Handle>>,
    entry: Url,
    pack: Arc<Pack>,
}

impl Context {
    pub(super) fn new(ids: Ids, lease: &Lease, entry: Url, pack: Arc<Pack>) -> Self {
        Self {
            ids,
            current: lease.handle.clone(),
            opener: lease.opener.clone(),
            entry,
            pack,
        }
    }
}

impl WindowContext for Context {
    fn current(&self) -> Arc<dyn AuxiliaryWindow> {
        self.current.clone()
    }
    fn opener(&self) -> Option<Arc<dyn AuxiliaryWindow>> {
        self.opener
            .clone()
            .map(|handle| handle as Arc<dyn AuxiliaryWindow>)
    }
    fn open(
        &self,
        absolute_url: &str,
        noopener: bool,
    ) -> Result<Arc<dyn AuxiliaryWindow>, HostError> {
        if self.current.closed() {
            return Err(failure("WindowError", "the source window has closed"));
        }
        let requested = Url::parse(absolute_url).map_err(|error| failure("WindowError", error))?;
        let location = app_location(&self.entry, Some(requested.as_str()), &self.pack)?;
        let lease = Lease::new(
            self.ids.reserve(),
            self.current.events.clone(),
            (!noopener).then(|| self.current.clone()),
            true,
        );
        let handle = lease.handle.clone();
        if !(self.current.events)(Event::OpenAuxiliary(lease, location)) {
            return Err(failure("WindowError", "the app has closed"));
        }
        Ok(handle)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{path::Path, sync::mpsc};

    #[test]
    fn reserve_before_creation_and_invalidate_all_handles_on_close_or_failure() {
        let (send, receive) = mpsc::channel();
        let ids = Ids::default();
        let primary = Lease::new(
            ids.reserve(),
            Arc::new(move |event| send.send(event).is_ok()),
            None,
            false,
        );
        let pack = Arc::new(
            crate::document::open_pack(
                &Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/runtime.sqpak"),
            )
            .unwrap(),
        );
        let entry = crate::document::document_location(&pack).unwrap().0;
        let context = Context::new(ids.clone(), &primary, entry.clone(), pack.clone());
        context.current().request_close();
        assert!(receive.try_recv().is_err());
        assert!(context.open("https://example.org/", false).is_err());
        let url = entry.join("/draw").unwrap();
        for noopener in [false, true] {
            let child = context.open(url.as_str(), noopener).unwrap();
            assert!(!child.closed());
            child.focus();
            child.request_close();
            let Event::OpenAuxiliary(lease, location) = receive.try_recv().unwrap() else {
                panic!("expected open")
            };
            assert_eq!(location, url);
            let other = Context::new(ids.clone(), &lease, entry.clone(), pack.clone());
            assert_eq!(other.current().id(), child.id());
            assert_eq!(
                other.opener().map(|w| w.id()),
                (!noopener).then_some(AppWindowId::PRIMARY)
            );
            assert!(matches!(receive.try_recv(), Ok(Event::FocusWindow(id)) if id == child.id()));
            assert!(
                matches!(receive.try_recv(), Ok(Event::CloseAuxiliary(id)) if id == child.id())
            );
            drop(lease);
            assert!(child.closed());
            assert!(other.open(url.as_str(), false).is_err());
            child.focus();
            assert!(receive.try_recv().is_err());
        }
    }
}
