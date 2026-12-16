// SPDX-License-Identifier: MIT

//! Binding state belongs to the executing V8 context. Borrow it through the
//! scope so Rust prevents calling back into JS while a mutable borrow is live.

use std::{
    any::{Any, TypeId},
    collections::HashMap,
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

type Slots = HashMap<TypeId, Box<dyn Any>>;

#[derive(Default)]
struct Contexts {
    next: u64,
    slots: HashMap<u64, Slots>,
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
