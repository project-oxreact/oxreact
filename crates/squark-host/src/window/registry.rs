// SPDX-License-Identifier: MIT

use std::{
    collections::{HashMap, hash_map::Entry},
    time::Instant,
};

use squark_types::host::AppWindowId;
use winit::window::WindowId;

/// Background work may outlive the native window whose ID it carries.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) struct WindowAddress {
    id: WindowId,
    app_id: AppWindowId,
}

impl WindowAddress {
    pub(super) fn id(self) -> AppWindowId {
        self.app_id
    }
}

pub(super) struct WindowRegistry<T> {
    windows: HashMap<WindowId, (WindowAddress, T)>,
    generation: u64,
    primary: Option<WindowAddress>,
}

impl<T> WindowRegistry<T> {
    pub(super) fn new() -> Self {
        Self {
            windows: HashMap::new(),
            generation: 0,
            primary: None,
        }
    }

    pub(super) fn primary(&self) -> Option<WindowAddress> {
        self.primary
    }

    pub(super) fn next_id(&self) -> AppWindowId {
        AppWindowId(
            self.generation
                .checked_add(1)
                .expect("window ID exhausted")
                .try_into()
                .unwrap(),
        )
    }

    pub(super) fn any(&self, predicate: impl Fn(&T) -> bool) -> bool {
        self.windows.values().any(|(_, window)| predicate(window))
    }

    pub(super) fn insert<E>(
        &mut self,
        id: WindowId,
        start: impl FnOnce(WindowAddress) -> Result<T, E>,
    ) -> Result<WindowAddress, E> {
        let next = self.next_id();
        let Entry::Vacant(entry) = self.windows.entry(id) else {
            panic!("duplicate live window ID");
        };
        self.generation = next.0.get();
        let address = WindowAddress { id, app_id: next };
        entry.insert((address, start(address)?));
        self.primary.get_or_insert(address);
        Ok(address)
    }

    pub(super) fn by_native_id(&mut self, id: WindowId) -> Option<&mut T> {
        self.windows.get_mut(&id).map(|(_, window)| window)
    }

    pub(super) fn get_mut(&mut self, address: WindowAddress) -> Option<&mut T> {
        let (current, window) = self.windows.get_mut(&address.id)?;
        (*current == address).then_some(window)
    }

    pub(super) fn lookup(
        &self,
        requested: Option<AppWindowId>,
    ) -> Result<WindowAddress, &'static str> {
        let id = requested
            .or(self.primary.map(WindowAddress::id))
            .ok_or("no primary window")?;
        self.windows
            .values()
            .find(|(address, _)| address.id() == id)
            .map(|(address, _)| *address)
            .ok_or(if requested.is_none() {
                "primary window closed; supply windowId"
            } else if id.0.get() <= self.generation {
                "window closed"
            } else {
                "unknown windowId"
            })
    }

    pub(super) fn ordered(&self) -> Vec<&(WindowAddress, T)> {
        let mut windows: Vec<_> = self.windows.values().collect();
        windows.sort_unstable_by_key(|(address, _)| address.id());
        windows
    }

    pub(super) fn remove(&mut self, address: WindowAddress) -> Option<T> {
        if let Entry::Occupied(entry) = self.windows.entry(address.id)
            && entry.get().0 == address
        {
            return Some(entry.remove().1);
        }
        None
    }

    pub(super) fn is_empty(&self) -> bool {
        self.windows.is_empty()
    }

    /// Consult all handlers in creation order before committing to an app-wide quit.
    pub(super) fn allows_quit(&self, mut allows_close: impl FnMut(&T) -> bool) -> bool {
        let mut allowed = true;
        for (_, window) in self.ordered() {
            allowed &= allows_close(window);
        }
        allowed
    }

    /// Service every window before the OS sleeps and wake for the earliest deadline.
    pub(super) fn before_wait(
        &mut self,
        mut service: impl FnMut(&mut T) -> Option<Instant>,
    ) -> Option<Instant> {
        self.windows
            .values_mut()
            .filter_map(|(_, window)| service(window))
            .min()
    }

    pub(super) fn drain(&mut self) -> impl Iterator<Item = T> + '_ {
        self.windows.drain().map(|(_, (_, window))| window)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn registration_routes_native_and_worker_events_to_the_same_window() {
        let mut registry = WindowRegistry::new();
        let first = WindowId::from(1);
        let second = WindowId::from(2);
        let mut abandoned = None;
        let failed = registry.insert(first, |address| {
            abandoned = Some(address);
            Err("startup failed")
        });
        assert_eq!(failed, Err("startup failed"));
        assert_eq!(registry.primary(), None);

        registry.insert(first, |_| Ok::<_, ()>(0)).unwrap();
        let primary = registry.primary().unwrap();
        let mut sibling = None;
        registry
            .insert(second, |address| {
                sibling = Some(address);
                Ok::<_, ()>(10)
            })
            .unwrap();
        assert_eq!(registry.primary(), Some(primary));
        *registry.get_mut(sibling.unwrap()).unwrap() += 1;
        *registry.get_mut(primary).unwrap() += 2;
        assert_eq!(registry.by_native_id(first).copied(), Some(2));
        assert_eq!(registry.by_native_id(second).copied(), Some(11));
        assert!(registry.get_mut(abandoned.unwrap()).is_none());
        assert!(registry.by_native_id(WindowId::from(3)).is_none());

        assert_eq!(registry.drain().count(), 2);
        registry.insert(first, |_| Ok::<_, ()>(20)).unwrap();
        assert!(registry.get_mut(primary).is_none());
        assert_eq!(registry.by_native_id(first).copied(), Some(20));
    }

    #[test]
    fn a_veto_preserves_every_window_and_closing_the_primary_preserves_its_sibling() {
        let mut windows = WindowRegistry::new();
        let main = windows
            .insert(WindowId::from(9), |_| Ok::<_, ()>("main"))
            .unwrap();
        let child = windows
            .insert(WindowId::from(3), |_| Ok::<_, ()>("child"))
            .unwrap();
        let mut asked = Vec::new();
        assert!(!windows.allows_quit(|window| {
            asked.push(*window);
            *window != "main"
        }));
        assert_eq!(asked, ["main", "child"]);
        assert_eq!(windows.remove(main), Some("main"));
        assert!(windows.remove(main).is_none());
        assert!(!windows.is_empty());
        assert!(windows.allows_quit(|window| *window == "child"));
        assert_eq!(windows.remove(child), Some("child"));
        assert!(windows.is_empty());
    }

    #[test]
    fn services_every_window_before_waiting_for_the_earliest_deadline() {
        let mut registry = WindowRegistry::new();
        let early = Instant::now();
        let late = early + Duration::from_millis(16);
        for (id, at) in [Some(late), None, Some(early)].into_iter().enumerate() {
            registry
                .insert(WindowId::from(id as u64 + 1), |_| Ok::<_, ()>(at))
                .unwrap();
        }
        assert_eq!(registry.before_wait(Option::take), Some(early));
        assert_eq!(registry.before_wait(Option::take), None);
    }
}
