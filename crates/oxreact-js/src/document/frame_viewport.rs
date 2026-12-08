// SPDX-License-Identifier: MIT

use std::cell::Cell;

use oxreact_types::{NodeId, render::Viewport};
use v8::{
    Context, ContextScope, Function, FunctionCallbackArguments, Global, Local, Object, PinScope,
    ReturnValue,
};

use super::{DocumentError, Realm, frames, js_error, setup};
use crate::{
    bindings::{throw, with_bridge},
    context_slots::{ContextKey, ContextSlots},
    task_loop::call,
};

#[derive(Clone)]
struct LayoutDocument {
    document: Global<Object>,
    flush: Global<Function>,
}

pub(super) struct Embedding {
    parent: Global<Context>,
    owner: NodeId,
    resized: Cell<bool>,
}

pub(super) fn register(scope: &mut PinScope, realm: &Realm) {
    scope.set_context_slot(LayoutDocument {
        document: realm.document.clone(),
        flush: realm.flush.clone(),
    });
}

pub(super) fn embed(scope: &mut PinScope, parent: Global<Context>, owner: NodeId) {
    scope.set_context_slot(Embedding {
        parent,
        owner,
        resized: Cell::new(false),
    });
}

pub(super) fn is_embedded(scope: &PinScope) -> bool {
    scope.context_slot::<Embedding>().is_some()
}

/// Read the final layout snapshots from the observer's parent up to the window.
pub(super) fn intersection_ancestors(
    scope: &mut PinScope,
    chain: &mut Vec<oxreact_types::engine::IntersectionEmbedding>,
) {
    let Some(embedding) = scope.context_slot::<Embedding>() else {
        return;
    };
    let owner = embedding.owner;
    let context = Local::new(scope, &embedding.parent);
    let scope = &mut ContextScope::new(scope, context);
    if let Some(frame) = with_bridge(scope, |bridge| bridge.engine.intersection_embedding(owner)) {
        chain.push(frame);
        intersection_ancestors(scope, chain);
    }
}

/// Flush from the outermost document inward. The owner can have resized in
/// this very JS task, before the window's next rendering opportunity.
pub(super) fn sync(scope: &mut PinScope) -> Result<(), DocumentError> {
    let Some(embedding) = scope.context_slot::<Embedding>() else {
        return Ok(());
    };
    let owner = embedding.owner;
    let parent = embedding.parent.clone();
    let (css, scale) = {
        let parent = Local::new(scope, parent);
        let scope = &mut ContextScope::new(scope, parent);
        sync(scope)?;
        let layout = scope
            .context_slot::<LayoutDocument>()
            .cloned()
            .ok_or_else(|| setup("missing iframe owner document"))?;
        let flush = Local::new(scope, layout.flush);
        let document = Local::new(scope, layout.document);
        call(scope, flush, &[document.into()]).map_err(js_error)?;
        with_bridge(scope, |bridge| -> Result<_, DocumentError> {
            bridge.layout()?;
            Ok((
                bridge
                    .engine
                    .embedded_viewport(owner)
                    .map(|rect| rect.size)
                    .unwrap_or_default(),
                bridge.input.tick.viewport.scale,
            ))
        })?
    };
    let changed = with_bridge(scope, |bridge| {
        let previous = bridge.input.tick.viewport;
        if previous.css == css && previous.scale == scale {
            return false;
        }
        let pixels = |css: f32| (f64::from(css) * scale).round() as u32;
        let viewport = Viewport {
            css,
            scale,
            device: [pixels(css.width), pixels(css.height)],
            epoch: previous.epoch.wrapping_add(1),
        };
        bridge.input.tick.viewport = viewport;
        bridge
            .engine
            .set_media_state(&viewport, &bridge.input.media);
        bridge.dirty = true;
        true
    });
    if changed {
        scope.context_slot::<Embedding>().unwrap().resized.set(true);
    }
    Ok(())
}

pub(super) fn take_resize(scope: &PinScope) -> bool {
    scope
        .context_slot::<Embedding>()
        .is_some_and(|e| e.resized.replace(false))
}

pub(super) fn dimension(
    scope: &mut PinScope,
    args: FunctionCallbackArguments,
    mut result: ReturnValue,
) {
    let key = ContextKey::current(scope).map(ContextKey::generation);
    let generation = Local::<v8::BigInt>::try_from(args.data())
        .map(|v| v.u64_value().0)
        .ok();
    if key.is_none() || key != generation || frames::retired(scope) {
        throw(scope, "document has been removed", false);
        return;
    }
    if let Err(error) = sync(scope) {
        throw(scope, &error.to_string(), false);
        return;
    }
    let size = with_bridge(scope, |bridge| bridge.input.tick.viewport.css);
    result.set_double(
        if args.get(0).is_true() {
            size.width
        } else {
            size.height
        }
        .round()
        .into(),
    );
}
