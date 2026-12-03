// SPDX-License-Identifier: MIT

use std::{
    collections::{HashMap, hash_map::Entry},
    time::Instant,
};

use winit::window::WindowId;

/// Background work may outlive the native window whose ID it carries.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct WindowAddress {
    id: WindowId,
    generation: u64,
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

    pub(super) fn insert<E>(
        &mut self,
        id: WindowId,
        start: impl FnOnce(WindowAddress) -> Result<T, E>,
    ) -> Result<(), E> {
        let Entry::Vacant(entry) = self.windows.entry(id) else {
            panic!("duplicate live window ID");
        };
        self.generation = self.generation.checked_add(1).expect("window ID exhausted");
        let address = WindowAddress {
            id,
            generation: self.generation,
        };
        entry.insert((address, start(address)?));
        self.primary.get_or_insert(address);
        Ok(())
    }

    pub(super) fn by_native_id(&mut self, id: WindowId) -> Option<&mut T> {
        self.windows.get_mut(&id).map(|(_, window)| window)
    }

    pub(super) fn get_mut(&mut self, address: WindowAddress) -> Option<&mut T> {
        let (current, window) = self.windows.get_mut(&address.id)?;
        (*current == address).then_some(window)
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
