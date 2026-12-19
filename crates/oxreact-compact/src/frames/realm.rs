// SPDX-License-Identifier: MIT
//! Context creation inside a synchronous QuickJS host callback.

use super::Handle;
use rquickjs::{Context, Ctx, Error, Persistent, Result, qjs};
use std::ptr::NonNull;

pub(super) struct Realm {
    pub(super) global: Handle,
    // Own the context opaque (including rquickjs class prototypes) through
    // the lifetime of this generation and any initial about:blank reuse.
    _context: Context,
}

impl Realm {
    /// Equivalent to Context::full followed by Context::with, except that
    /// the caller already owns this runtime's non-reentrant lock. Never
    /// unlock it, enter another runtime, or return an unscoped Ctx.
    #[allow(unsafe_code)]
    pub(super) fn new<'js>(locked: &Ctx<'js>, root: &Context) -> Result<Self> {
        // SAFETY: The active Ctx comes from the createFrame host callback
        // under Context::with. Its pointer and invariant 'js lifetime are
        // valid for that lock. Check runtime identity before using root
        // as the owner. JS_NewContext returns one owned reference or null.
        // Context::from_raw consumes that reference and installs rquickjs
        // 0.15's context opaque. Ctx::from_raw duplicates the reference and
        // is scoped to the same 'js as locked. Only the Persistent global
        // and owning Context escape, and the fields drop in that order.
        let (context, child) = unsafe {
            let runtime = qjs::JS_GetRuntime(locked.as_raw().as_ptr());
            if runtime != root.get_runtime_ptr() {
                return Err(Error::UnrelatedRuntime);
            }
            let ptr = NonNull::new(qjs::JS_NewContext(runtime)).ok_or(Error::Allocation)?;
            let context = Context::from_raw(ptr, root.runtime().clone());
            let child: Ctx<'js> = Ctx::from_raw(ptr);
            (context, child)
        };
        Ok(Self {
            global: Persistent::save(&child, child.globals()),
            _context: context,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rquickjs::Runtime;

    #[test]
    fn constructor_checks_runtime_and_recovers_from_allocation_failure() {
        let runtime = Runtime::new().unwrap();
        let root = Context::full(&runtime).unwrap();
        let foreign = Context::full(&Runtime::new().unwrap()).unwrap();
        root.with(|ctx| {
            assert!(matches!(
                Realm::new(&ctx, &foreign),
                Err(Error::UnrelatedRuntime)
            ));
        });
        runtime.set_memory_limit(1);
        root.with(|ctx| {
            assert!(matches!(Realm::new(&ctx, &root), Err(Error::Allocation)));
        });
        runtime.set_memory_limit(usize::MAX);
        root.with(|ctx| {
            let child = Realm::new(&ctx, &root).unwrap();
            let global = child.global.clone().restore(&ctx).unwrap();
            assert_ne!(ctx.as_raw(), global.ctx().as_raw());
            assert_eq!(global.ctx().eval::<i32, _>("1+1").unwrap(), 2);
            assert_eq!(ctx.eval::<i32, _>("2+2").unwrap(), 4);
        });
        runtime.run_gc();
    }
}
