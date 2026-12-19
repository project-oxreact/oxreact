// SPDX-License-Identifier: MIT

//! Binding state belongs to the executing V8 context. Borrow it through the
//! scope so Rust prevents calling back into JS while a mutable borrow is live.

use std::{
    any::{Any, TypeId},
    collections::HashMap,
    hash::{BuildHasherDefault, Hasher},
    rc::Rc,
};

use v8::PinScope;

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(crate) struct ContextKey(u64);

impl ContextKey {
    pub(crate) fn generation(self) -> u64 {
        self.0
    }

    pub(crate) fn current(scope: &PinScope<'_, '_>) -> Option<Self> {
        scope
            .get_current_context()
            .get_slot::<Self>()
            .map(|key| *key)
    }
}

/// Hashes the keys of the slot maps. They are type IDs, which are already
/// hashes, and context numbers counted from zero, chosen by this crate and
/// never by a page. SipHash's resistance to chosen keys buys nothing for
/// them and cost two SipHash rounds on every binding call that reads a
/// context slot: each journal flush, layout read and task turn. This is
/// FxHash's multiply step, which spreads small numbers into the high bits
/// that `HashMap` groups by.
#[derive(Default)]
struct KeyHasher(u64);

impl Hasher for KeyHasher {
    fn write(&mut self, bytes: &[u8]) {
        for chunk in bytes.chunks(8) {
            let mut word = [0; 8];
            word[..chunk.len()].copy_from_slice(chunk);
            self.write_u64(u64::from_le_bytes(word));
        }
    }

    fn write_u64(&mut self, value: u64) {
        self.0 = (self.0.rotate_left(5) ^ value).wrapping_mul(0x517c_c1b7_2722_0a95);
    }

    fn finish(&self) -> u64 {
        self.0
    }
}

type Keyed<K, V> = HashMap<K, V, BuildHasherDefault<KeyHasher>>;

type Slots = Keyed<TypeId, Box<dyn Any>>;

#[derive(Default)]
struct Contexts {
    next: u64,
    slots: Keyed<u64, Slots>,
}

pub(crate) trait ContextSlots {
    fn context_slot<T: 'static>(&self) -> Option<&T>;
    fn context_slot_mut<T: 'static>(&mut self) -> Option<&mut T>;
    fn set_context_slot<T: 'static>(&mut self, value: T);
    fn remove_context_slot<T: 'static>(&mut self) -> Option<T>;
    fn clear_context_slots(&mut self);
}

impl ContextSlots for PinScope<'_, '_> {
    fn context_slot<T: 'static>(&self) -> Option<&T> {
        let key = self.get_current_context().get_slot::<ContextKey>()?;
        self.get_slot::<Contexts>()?
            .slots
            .get(&key.0)?
            .get(&TypeId::of::<T>())?
            .downcast_ref()
    }

    fn context_slot_mut<T: 'static>(&mut self) -> Option<&mut T> {
        let key = self.get_current_context().get_slot::<ContextKey>()?;
        self.get_slot_mut::<Contexts>()?
            .slots
            .get_mut(&key.0)?
            .get_mut(&TypeId::of::<T>())?
            .downcast_mut()
    }

    fn set_context_slot<T: 'static>(&mut self, value: T) {
        let context = self.get_current_context();
        if self.get_slot::<Contexts>().is_none() {
            self.set_slot(Contexts::default());
        }
        let contexts = self.get_slot_mut::<Contexts>().unwrap();
        let key = context.get_slot::<ContextKey>().unwrap_or_else(|| {
            let key = Rc::new(ContextKey(contexts.next));
            contexts.next = contexts
                .next
                .checked_add(1)
                .expect("context ID space exhausted");
            context.set_slot(key.clone());
            key
        });
        contexts
            .slots
            .entry(key.0)
            .or_default()
            .insert(TypeId::of::<T>(), Box::new(value));
    }

    fn remove_context_slot<T: 'static>(&mut self) -> Option<T> {
        let key = self.get_current_context().get_slot::<ContextKey>()?;
        let slots = self.get_slot_mut::<Contexts>()?.slots.get_mut(&key.0)?;
        Some(*slots.remove(&TypeId::of::<T>())?.downcast().ok()?)
    }

    fn clear_context_slots(&mut self) {
        crate::bindings::release_canvas_memory(self);
        if let Some(key) = self.get_current_context().remove_slot::<ContextKey>() {
            self.get_slot_mut::<Contexts>()
                .unwrap()
                .slots
                .remove(&key.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{any::TypeId, hash::BuildHasher};

    use super::*;

    #[test]
    fn slot_keys_hash_apart_and_the_maps_still_find_every_key() {
        let build = BuildHasherDefault::<KeyHasher>::default();
        let contexts: Vec<u64> = (0..64).map(|key| build.hash_one(key)).collect();
        let mut distinct = contexts.clone();
        distinct.sort_unstable();
        distinct.dedup();
        assert_eq!(distinct.len(), contexts.len(), "context numbers collide");
        // HashMap tags entries with the top seven bits of the hash, so small
        // numbers must spread across them instead of all tagging as zero.
        let mut tags: Vec<u64> = contexts.iter().map(|hash| hash >> 57).collect();
        tags.sort_unstable();
        tags.dedup();
        assert!(tags.len() >= 32, "only {} tags for 64 contexts", tags.len());
        let types = [
            TypeId::of::<u8>(),
            TypeId::of::<String>(),
            TypeId::of::<Contexts>(),
            TypeId::of::<ContextKey>(),
        ];
        let mut slots = Slots::default();
        for (index, id) in types.iter().enumerate() {
            slots.insert(*id, Box::new(index));
        }
        let mut map = Keyed::<u64, Slots>::default();
        for context in 0..1000 {
            map.insert(context, Slots::default());
        }
        map.insert(7, slots);
        for (index, id) in types.iter().enumerate() {
            assert_eq!(map[&7][id].downcast_ref::<usize>(), Some(&index));
        }
        assert!((0..1000).all(|context| map.contains_key(&context)));
        assert!(!map.contains_key(&1000));
    }
}
