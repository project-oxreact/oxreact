// SPDX-License-Identifier: MIT

use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    path::PathBuf,
    ptr::NonNull,
    rc::Rc,
    sync::Arc,
    time::Instant,
};

use oxreact_types::{
    NodeId, engine::DocumentEngine, host::WindowSession, pack::QuirksMode, render::FramePainter,
};
use url::Url;
use v8::{Function, FunctionCallbackArguments, Global, Local, Object, PinScope, ReturnValue};

use super::{
    DocumentError, DocumentOptions, DocumentRunner, Realm, RealmInit, frame_viewport, function,
    runtime_module, setup,
};
use crate::{
    DocumentShutdown, ScriptSources,
    bindings::{self, Bridge, get, set, with_bridge},
    context_slots::{ContextKey, ContextSlots},
    loader::{RUNTIME_ENTRY, SharedSources},
    task_loop::call,
};

pub struct ChildDocumentServices<'engine> {
    pub canvas: Option<Box<dyn crate::CanvasBackend>>,
    pub engine: Box<dyn DocumentEngine + 'engine>,
    pub painter: Box<dyn FramePainter + 'engine>,
}

impl std::fmt::Debug for ChildDocumentServices<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ChildDocumentServices")
            .finish_non_exhaustive()
    }
}

pub type ChildDocumentFactory<'engine> = dyn Fn(NodeId, QuirksMode, &Url) -> Result<ChildDocumentServices<'engine>, DocumentError>
    + 'engine;

pub(super) const ROOT: NodeId = NodeId::from_raw(1);

pub(super) struct FrameWindow {
    pub(super) url: String,
    pub(super) quirks: QuirksMode,
    owner: Global<Object>,
    parent: Global<Object>,
    top: Global<Object>,
}

impl FrameWindow {
    pub(super) fn set_options(
        &self,
        scope: &mut PinScope,
        options: Local<Object>,
        base: &str,
    ) -> Result<(), DocumentError> {
        for (key, handle) in [
            ("parent", &self.parent),
            ("top", &self.top),
            ("frameElement", &self.owner),
        ] {
            let value = Local::new(scope, handle);
            set(scope, options, key, value.into()).ok_or_else(|| setup(key))?;
        }
        let base = v8::String::new(scope, base).ok_or_else(|| setup("frame base URL"))?;
        set(scope, options, "fallbackBase", base.into()).ok_or_else(|| setup("frame base URL"))
    }
}

#[derive(Clone)]
struct Live(Rc<Cell<bool>>);

struct ActiveDocument(Global<Object>, Global<Function>);

pub(super) fn retired(scope: &PinScope) -> bool {
    scope
        .context_slot::<Live>()
        .is_some_and(|live| !live.0.get())
}

struct Child<'engine> {
    parent: ContextKey,
    owner: oxreact_types::DocumentNode,
    opaque: bool,
    live: Live,
    // Pin the bridge until the scheduler has left the retired context.
    context: Global<v8::Context>,
    bridge: Box<RefCell<Bridge<'engine>>>,
}

pub(super) struct FrameTree<'engine> {
    factory: Box<ChildDocumentFactory<'engine>>,
    sources: SharedSources,
    storage: Option<PathBuf>,
    session: Arc<WindowSession>,
    shutdown: DocumentShutdown,
    options: DocumentOptions,
    clock: Rc<dyn Fn() -> Instant>,
    children: RefCell<BTreeMap<ContextKey, Child<'engine>>>,
    pending: RefCell<Vec<Realm>>,
}

#[derive(Clone, Copy)]
struct TreePointer(NonNull<()>);

impl<'engine> FrameTree<'engine> {
    pub(super) fn new(
        factory: Box<ChildDocumentFactory<'engine>>,
        sources: &ScriptSources,
        options: &DocumentOptions,
        clock: Rc<dyn Fn() -> Instant>,
    ) -> Self {
        Self {
            factory,
            sources: sources.share(),
            session: sources.session.clone(),
            storage: sources.storage_root.clone(),
            shutdown: sources.shutdown.clone(),
            options: options.clone(),
            clock,
            children: Default::default(),
            pending: Default::default(),
        }
    }

    // SAFETY: self must remain at this address for the lifetime of the registered context.
    pub(super) unsafe fn install(
        &self,
        scope: &mut PinScope,
        realm: &Realm,
    ) -> Result<(), DocumentError> {
        frame_viewport::register(scope, realm);
        scope.set_context_slot(TreePointer(NonNull::from(self).cast()));
        let api = runtime_module(scope, RUNTIME_ENTRY)?;
        if !self
            .children
            .borrow()
            .get(&realm.key)
            .is_some_and(|child| child.opaque)
        {
            let origin = Url::parse(&self.options.url)
                .map_err(setup)?
                .origin()
                .ascii_serialization();
            super::frame_messages::install(scope, api, realm, origin)?;
        }
        let install = function(scope, api, "installFrames")?;
        let attach = Function::new(scope, attach).ok_or_else(|| setup("frame constructor"))?;
        let detach = Function::new(scope, detach).ok_or_else(|| setup("frame disposal"))?;
        let dimension = if frame_viewport::is_embedded(scope) {
            let generation = v8::BigInt::new_from_u64(scope, realm.key.generation());
            Function::builder(frame_viewport::dimension)
                .data(generation.into())
                .build(scope)
                .ok_or_else(|| setup("frame viewport"))?
                .into()
        } else {
            v8::undefined(scope).into()
        };
        let global = scope.get_current_context().global(scope);
        let doc = Local::new(scope, &realm.document);
        call(
            scope,
            install,
            &[
                global.into(),
                doc.into(),
                attach.into(),
                detach.into(),
                dimension,
            ],
        )
        .map_err(setup)?;
        Ok(())
    }

    fn attach(
        &self,
        scope: &mut PinScope,
        args: FunctionCallbackArguments,
    ) -> Result<Global<Object>, DocumentError> {
        self.shutdown.check()?;
        if retired(scope) {
            return Err(setup("frame owner document has been removed"));
        }
        let parent_key = ContextKey::current(scope).ok_or_else(|| setup("frame parent"))?;
        let owner_id = NodeId::from_raw(
            args.get(0)
                .uint32_value(scope)
                .ok_or_else(|| setup("frame owner id"))?,
        );
        let owner = Local::<Object>::try_from(args.get(1)).map_err(setup)?;
        let base = Url::parse(&args.get(2).to_rust_string_lossy(scope)).map_err(setup)?;
        if base.origin() != Url::parse(&self.options.url).map_err(setup)?.origin() {
            return Err(setup("frame base outside the app origin"));
        }
        let parent = scope.get_current_context();
        let parent_window = parent.global(scope);
        let top = get(scope, parent_window, "top")
            .and_then(|v| Local::<Object>::try_from(v).ok())
            .ok_or_else(|| setup("top window"))?;
        let url = bindings::string(scope, args.get(3)).ok_or_else(|| setup("frame URL"))?;
        let quirks = args
            .get(4)
            .uint32_value(scope)
            .and_then(|flags| QuirksMode::from_flags(flags).ok())
            .ok_or_else(|| setup("frame quirks mode"))?;
        let opaque = args.get(5).is_true();
        let reuse = args.get(6).is_true() && !opaque;
        if !matches!(
            url.as_str(),
            "about:blank" | "about:blank#blocked" | "about:srcdoc"
        ) && url != base.as_str()
        {
            return Err(setup("frame URL outside the app origin"));
        }
        let blank = FrameWindow {
            url,
            quirks,
            parent: Global::new(scope, parent_window),
            top: Global::new(scope, top),
            owner: Global::new(scope, owner),
        };
        let debug_parent = crate::inspector::FrameId::current(scope);
        let token = parent.get_security_token(scope);
        let services = (self.factory)(ROOT, quirks, &base)?;
        let (tick, media, parent_document) = with_bridge(scope, |bridge| {
            (
                bridge.input.tick,
                bridge.input.media,
                bridge.painter.document_id(),
            )
        });
        let mut sources =
            ScriptSources::from(self.sources.clone()).with_shutdown(self.shutdown.clone());
        if !opaque {
            sources.canvas = services.canvas;
            sources.session.clone_from(&self.session);
            sources.storage_root.clone_from(&self.storage);
        } else {
            sources.origins = Default::default();
        }
        let origin = debug_parent.map(|_| base.origin().ascii_serialization());
        let init = RealmInit {
            options: DocumentOptions {
                url: base.into(),
                initial_tick: tick,
                ..self.options.clone()
            },
            packed: &[],
            sources,
            engine: services.engine,
            painter: services.painter,
            initial_media: media,
            clock: self.clock.clone(),
        };
        let old = self
            .children
            .borrow()
            .values()
            .find(|child| {
                child.live.0.get() && child.parent == parent_key && child.owner.node == owner_id
            })
            .map(|child| (child.context.clone(), child.opaque));
        let mut previous_frame = None;
        let context = if let Some((old, was_opaque)) = old {
            let reuse = reuse && !was_opaque;
            let old = Local::new(scope, old);
            let proxy = old.global(scope);
            let modules = {
                let scope = &mut v8::ContextScope::new(scope, old);
                previous_frame = crate::inspector::FrameId::current(scope);
                reuse.then(|| crate::loader::take_runtime(scope)).flatten()
            };
            self.retire_children(scope, parent_key, owner_id, reuse, !opaque);
            if reuse {
                let scope = &mut v8::ContextScope::new(scope, old);
                scope.clear_context_slots();
                if let Some(modules) = modules {
                    scope.set_context_slot(modules);
                }
                old
            } else {
                v8::Context::new(
                    scope,
                    v8::ContextOptions {
                        global_object: Some(proxy.into()),
                        ..Default::default()
                    },
                )
            }
        } else {
            v8::Context::new(scope, Default::default())
        };
        context.set_security_token(token);
        let tables = scope
            .context_slot::<super::context::RelatedRealms>()
            .cloned();
        let parent = Global::new(scope, parent);
        let content = Object::new(scope);
        let scope = &mut v8::ContextScope::new(scope, context);
        frame_viewport::embed(scope, parent, owner_id);
        if !opaque && let Some(tables) = tables {
            scope.set_context_slot(tables);
        }
        let live = Live(Rc::new(Cell::new(true)));
        scope.set_context_slot(live.clone());
        let key = ContextKey::current(scope).unwrap();
        if !opaque
            && let (Some(parent), Some(origin), Some(inspector)) = (
                debug_parent,
                origin,
                crate::inspector::InspectorSession::current(scope),
            )
        {
            inspector.frame_created(scope, &blank.url, &origin, Some(parent), previous_frame);
        }
        let outcome = init
            .install(scope, true, Some(&blank), |scope, bridge| {
                let bridge = Box::new(RefCell::new(bridge));
                // SAFETY: the tree owns the allocation until the retired context is cleared.
                unsafe { bindings::register(scope, &bridge) };
                self.children.borrow_mut().insert(
                    key,
                    Child {
                        parent: parent_key,
                        owner: parent_document.node(owner_id),
                        opaque,
                        live,
                        context: Global::new(scope, context),
                        bridge,
                    },
                );
            })
            .and_then(|mut realm| {
                // SAFETY: children share their parent's window-owned tree.
                unsafe { self.install(scope, &realm) }?;
                let doc = Local::new(scope, &realm.document);
                let api = runtime_module(scope, RUNTIME_ENTRY)?;
                let retire = function(scope, api, "retireFrameDocument")?;
                let retire = Global::new(scope, retire);
                scope.set_context_slot(ActiveDocument(realm.document.clone(), retire));
                if matches!(blank.url.as_str(), "about:blank" | "about:blank#blocked") {
                    let finish = Local::new(scope, &realm.finish);
                    call(scope, finish, &[doc.into()]).map_err(setup)?;
                } else if !opaque {
                    let api = runtime_module(scope, RUNTIME_ENTRY)?;
                    let writer = function(scope, api, "frameWriter")?;
                    let write = call(scope, writer, &[doc.into()]).map_err(setup)?;
                    set(scope, content, "write", write).ok_or_else(|| setup("frame writer"))?;
                }
                realm.started = true;
                self.pending.borrow_mut().push(realm);
                let window = context.global(scope);
                set(scope, content, "window", window.into())
                    .ok_or_else(|| setup("frame Window"))?;
                if opaque {
                    context.use_default_security_token();
                }
                Ok(Global::new(scope, content))
            });
        if outcome.is_err() {
            crate::inspector::InspectorSession::frame_destroyed(scope, false);
            context.detach_global();
            scope.clear_context_slots();
            self.children.borrow_mut().remove(&key);
        }
        outcome
    }

    /// Keep native engine snapshots borrowed only during the synchronous paint call.
    pub(super) fn accessibility_owner(
        &self,
        key: ContextKey,
    ) -> Option<oxreact_types::DocumentNode> {
        let children = self.children.borrow();
        let child = children.get(&key)?;
        child.live.0.get().then_some(child.owner)
    }

    pub(super) fn with_snapshots<R>(
        &self,
        paint: impl FnOnce(&[oxreact_types::render::EmbeddedDocument<'_>]) -> R,
    ) -> R {
        let children = self.children.borrow();
        let bridges: Vec<_> = children
            .values()
            .filter(|child| child.live.0.get())
            .map(|child| (child.owner, child.bridge.borrow()))
            .collect();
        let snapshots: Vec<_> = bridges
            .iter()
            .filter_map(|(owner, bridge)| {
                let (fragments, mirror) = bridge.engine.snapshot();
                fragments.nodes.contains_key(&fragments.root).then(|| {
                    oxreact_types::render::EmbeddedDocument {
                        id: bridge.painter.document_id(),
                        owner: *owner,
                        fragments,
                        mirror,
                    }
                })
            })
            .collect();
        paint(&snapshots)
    }

    fn retire_children(
        &self,
        scope: &mut PinScope,
        parent: ContextKey,
        owner: NodeId,
        reuse: bool,
        navigating: bool,
    ) {
        let children = self.children.borrow();
        let mut removed: Vec<_> = children
            .iter()
            .filter_map(|(&key, child)| {
                (child.parent == parent && child.owner.node == owner && child.live.0.replace(false))
                    .then_some(key)
            })
            .collect();
        let mut contexts = Vec::new();
        let root_parent = parent;
        while let Some(parent) = removed.pop() {
            let child = &children[&parent];
            let detach = !reuse || child.owner.node != owner || child.parent != root_parent;
            contexts.push((
                child.context.clone(),
                detach,
                navigating && child.owner.node == owner && child.parent == root_parent,
            ));
            for (&key, child) in children.iter() {
                if child.parent == parent && child.live.0.replace(false) {
                    removed.push(key);
                }
            }
        }
        drop(children);
        for (context, detach, navigating) in contexts {
            let context = Local::new(scope, context);
            let scope = &mut v8::ContextScope::new(scope, context);
            if let Some(active) = scope.context_slot::<ActiveDocument>() {
                let (document, retire) = (active.0.clone(), active.1.clone());
                let document = Local::new(scope, document);
                let retire = Local::new(scope, retire);
                let _ = call(scope, retire, &[document.into()]);
            }
            crate::inspector::InspectorSession::frame_destroyed(scope, navigating);
            if detach {
                context.detach_global();
            }
        }
    }
}

fn with_tree<T>(
    scope: &mut PinScope,
    f: impl for<'engine> FnOnce(&FrameTree<'engine>, &mut PinScope) -> T,
) -> Option<T> {
    let address = scope.context_slot::<TreePointer>()?.0;
    // SAFETY: install registers only the boxed tree owned by this window isolate.
    let tree = unsafe { address.cast::<FrameTree<'_>>().as_ref() };
    Some(f(tree, scope))
}

fn attach(scope: &mut PinScope, args: FunctionCallbackArguments, mut result: ReturnValue) {
    match with_tree(scope, |tree, scope| tree.attach(scope, args)) {
        Some(Ok(window)) => result.set(Local::new(scope, window).into()),
        Some(Err(error)) => bindings::throw(scope, &error.to_string(), false),
        None => bindings::throw(scope, "frame owner document has been removed", false),
    }
}

fn detach(scope: &mut PinScope, args: FunctionCallbackArguments, _: ReturnValue) {
    let Some(owner) = args.get(0).uint32_value(scope) else {
        return;
    };
    if let Some(parent) = ContextKey::current(scope) {
        with_tree(scope, |tree, scope| {
            tree.retire_children(scope, parent, NodeId::from_raw(owner), false, false)
        });
    }
}

impl DocumentRunner<'_> {
    pub(super) fn sync_frame_tree(&mut self) {
        let Some(tree) = &self.isolate.frames else {
            return;
        };
        let mut added = tree.pending.take();
        let retired = tree
            .children
            .borrow()
            .iter()
            .filter_map(|(&key, child)| (!child.live.0.get()).then_some(key))
            .collect::<Vec<_>>();
        for child in &mut added {
            if let Some(sender) = &self.wake_sender {
                self.isolate.enter(child, |scope, realm| {
                    realm.set_wakers(scope, sender, Some(super::ChildDocumentId(realm.key)))
                });
            }
        }
        if !added.is_empty() {
            self.children.append(&mut added);
            // A child can create another iframe in its initial load handler.
            // Contexts were allocated parent first, even if the inner load finished first.
            self.children.sort_by_key(|realm| realm.key);
        }
        for key in retired {
            if let Some(index) = self.children.iter().position(|child| child.key == key) {
                let realm = self.children.remove(index);
                self.pointer_documents
                    .retain(|_, doc| *doc != realm.document_id);
                if self.drop_document == Some(realm.document_id) {
                    self.drop_document = None;
                }
                self.isolate.retire(realm);
            }
            self.isolate
                .frames
                .as_ref()
                .unwrap()
                .children
                .borrow_mut()
                .remove(&key);
        }
    }
}
