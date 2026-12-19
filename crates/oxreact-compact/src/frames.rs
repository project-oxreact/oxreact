// SPDX-License-Identifier: MIT
//! One QuickJS runtime per top-level window. Each embedded document has
//! separate intrinsics, globals, module registry and a generation-addressed
//! engine. Only related, same-origin documents share DOM backing records.

use super::{
    Bridge, Bytecode, CompactDocument, decimal, hook,
    modules::{self, PackLoader},
    viewport, workers,
};
use oxreact_assets::Pack;
use oxreact_types::{DocumentId, DocumentNode, NodeId, pack::QuirksMode};
use rquickjs::{
    Array, CatchResultExt, Context, Ctx, Exception, Function, Object, Persistent, Result,
    loader::Loader,
};
use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
    rc::Rc,
    sync::Arc,
    time::Instant,
};

mod pointer;
mod realm;
pub(super) use pointer::Mouse;
use realm::Realm;

type Handle = Persistent<Object<'static>>;

// Each live frame owns a DOM, layout engine and module graph. Bound
// simultaneous occupants of a window, including opaque and nested frames.
// Navigation replaces one occupant. A detach immediately returns its slot.
pub(super) const MAX_FRAMES: usize = 64;

// A bootstrap can re-enter via JS. Count its reservation without holding
// a map borrow across a callback and unwind it on every error path.
struct Attaching<'a> {
    owner: DocumentNode,
    pending: &'a RefCell<BTreeSet<DocumentNode>>,
}

impl Drop for Attaching<'_> {
    fn drop(&mut self) {
        self.pending.borrow_mut().remove(&self.owner);
    }
}

struct Child {
    owner: DocumentNode,
    bridge: Bridge,
    hooks: Handle,
    realm: Realm,
    opaque: bool,
}

pub(super) struct Frames {
    children: RefCell<BTreeMap<DocumentId, Child>>,
    pending: RefCell<BTreeSet<DocumentNode>>,
    root: Context,
    tables: Handle,
    pack: Arc<Pack>,
    bytecode: Bytecode,
    origin: Instant,
}

impl Frames {
    pub fn timestamp(&self, time: Instant) -> f64 {
        time.saturating_duration_since(self.origin).as_secs_f64() * 1000.
    }

    pub fn new(
        context: &Context,
        pack: Arc<Pack>,
        bytecode: Bytecode,
        origin: Instant,
    ) -> Result<Rc<Self>> {
        let tables = context.with(|ctx| {
            Ok::<_, rquickjs::Error>(Persistent::save(&ctx, Object::new(ctx.clone())?))
        })?;
        Ok(Rc::new(Self {
            children: RefCell::default(),
            pending: RefCell::default(),
            root: context.clone(),
            tables,
            pack,
            bytecode,
            origin,
        }))
    }

    fn loader(&self) -> PackLoader {
        PackLoader {
            pack: self.pack.clone(),
            bytecode: self.bytecode.clone(),
        }
    }

    pub fn install<'js>(
        self: &Rc<Self>,
        ctx: &Ctx<'js>,
        bridge: &Bridge,
        fresh: bool,
        opaque: bool,
    ) -> Result<()> {
        // The storage codec also imports DOM modules. Supply the related
        // tables before the first dependency can initialize its WeakMaps.
        if fresh && !opaque {
            let (module, ready) = self
                .loader()
                .load(ctx, "oxreact-runtime:///related-realms.js", None)?
                .eval()?;
            ready.finish::<()>()?;
            module
                .get::<_, Function>("installRelatedRealms")?
                .call::<_, ()>((self.tables.clone().restore(ctx)?,))?;
        }
        bridge.install(ctx)?;
        let vp = bridge.tick().viewport;
        viewport(ctx, vp.css.width as u32, vp.css.height as u32, vp.scale)?;
        let host: Object = ctx.globals().get("__oxreact")?;
        let origin = self.origin;
        host.set(
            "now",
            Function::new(ctx.clone(), move || origin.elapsed().as_secs_f64() * 1000.)?,
        )?;
        host.set(
            "consoleWrite",
            Function::new(ctx.clone(), |level: String, text: String| {
                eprintln!("[{level}] {text}")
            })?,
        )?;
        host.set(
            "runClassicScript",
            Function::new(ctx.clone(), modules::classic)?,
        )?;
        host.set(
            "runFrameModule",
            Function::new(ctx.clone(), modules::frame_module)?,
        )?;
        decimal::install(ctx, &host)?;
        if !opaque {
            workers::install(
                ctx,
                &host,
                self.pack.clone(),
                self.bytecode.clone(),
                bridge.worker_observer(),
            )?;
        }
        let weak = Rc::downgrade(self);
        let parent = bridge.clone();
        host.set(
            "createFrame",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'js>, node: u32, config: Object<'js>| {
                    let tree = weak
                        .upgrade()
                        .ok_or_else(|| Exception::throw_type(&ctx, "window closed"))?;
                    tree.attach(&ctx, &parent, NodeId::from_raw(node), config)
                },
            )?,
        )?;
        let weak = Rc::downgrade(self);
        let parent = bridge.clone();
        host.set(
            "removeFrame",
            Function::new(ctx.clone(), move |ctx: Ctx<'js>, node: u32| {
                if let Some(tree) = weak.upgrade() {
                    tree.retire(&ctx, &parent, NodeId::from_raw(node))?;
                }
                Ok::<_, rquickjs::Error>(())
            })?,
        )?;
        Ok(())
    }

    fn retire<'js>(&self, ctx: &Ctx<'js>, parent: &Bridge, node: NodeId) -> Result<Option<Child>> {
        let owner = parent.document_id().node(node);
        let id = self
            .children
            .borrow()
            .iter()
            .find_map(|(id, c)| (c.owner == owner).then_some(*id));
        let Some(id) = id else { return Ok(None) };
        let child = self.children.borrow_mut().remove(&id).unwrap();
        let nested: Vec<_> = self
            .children
            .borrow()
            .values()
            .filter(|c| c.owner.document == id)
            .map(|c| c.owner.node)
            .collect();
        // A shutdown hook (for example a failed storage flush) can throw.
        // Take the pending exception before entering any other JS and
        // finish releasing the entire subtree before propagating it.
        let mut failure = None;
        for node in nested {
            if let Err(error) = self.retire(ctx, &child.bridge, node).catch(ctx) {
                failure.get_or_insert(error);
            }
        }
        let retired = child
            .hooks
            .clone()
            .restore(ctx)
            .and_then(|hooks| hook(&hooks, "retire")?.call::<_, ()>(()))
            .catch(ctx);
        // Reentrant insertion may already have replaced this generation.
        if child.bridge.is_live() {
            parent.detach_frame(node);
        }
        if let Some(error) = failure.or_else(|| retired.err()) {
            return Err(error.throw(ctx));
        }
        Ok(Some(child))
    }

    fn attach<'js>(
        self: &Rc<Self>,
        ctx: &Ctx<'js>,
        parent: &Bridge,
        node: NodeId,
        config: Object<'js>,
    ) -> Result<Object<'js>> {
        let invalid = || Exception::throw_type(ctx, "invalid frame navigation");
        let base: String = config.get("base")?;
        let base = modules::app_url(&base).map_err(|_| invalid())?;
        let url: String = config.get("url")?;
        let flags: u32 = config.get("quirks")?;
        let quirks = QuirksMode::from_flags(flags).map_err(|_| invalid())?;
        let opaque: bool = config.get("opaque")?;
        let reuse: bool = config.get("reuse")?;
        if !parent.is_live()
            || !(matches!(
                url.as_str(),
                "about:blank" | "about:blank#blocked" | "about:srcdoc"
            ) || url == base.as_str())
        {
            return Err(invalid());
        }
        let owner = parent.document_id().node(node);
        let current = {
            let children = self.children.borrow();
            if owner.document != DocumentId::ROOT && !children.contains_key(&owner.document) {
                return Err(invalid());
            }
            let current = children.values().find(|child| child.owner == owner);
            let mut pending = self.pending.borrow_mut();
            if current.is_none() && children.len() + pending.len() >= MAX_FRAMES {
                return Err(Exception::throw_range(ctx, "window iframe limit reached"));
            }
            if !pending.insert(owner) {
                return Err(invalid());
            }
            current.map(|child| child.opaque)
        };
        let _reservation = Attaching {
            owner,
            pending: &self.pending,
        };
        let (realm, restart) = if reuse && !opaque && current == Some(false) {
            let child = self.retire(ctx, parent, node)?.ok_or_else(invalid)?;
            let hooks = child.hooks.restore(ctx)?;
            (child.realm, Some(hook(&hooks, "restart")?))
        } else {
            // Allocate first. A failed allocation must not retire a working
            // generation, and a retired global must never serve a new owner.
            let realm = Realm::new(ctx, &self.root)?;
            if current.is_some() {
                self.retire(ctx, parent, node)?;
            }
            (realm, None)
        };
        let global = realm.global.clone().restore(ctx)?;
        let child_ctx = global.ctx();
        let bridge = parent
            .attach_frame(node, quirks, base, opaque)
            .map_err(|e| Exception::throw_type(ctx, &e))?;
        let boot = || -> Result<_> {
            self.install(child_ctx, &bridge, restart.is_none(), opaque)?;
            let start = if let Some(restart) = restart {
                restart
            } else {
                let (module, ready) = self.loader().load(child_ctx, modules::BOOT, None)?.eval()?;
                ready.finish::<()>()?;
                module.get("start")?
            };
            let empty = Array::new(child_ctx.clone())?;
            let hooks: Object =
                start.call((1, flags, empty.clone(), url, empty, config, global.clone()))?;
            let content: Object = hooks.get("content")?;
            Ok((Persistent::save(child_ctx, hooks), content))
        };
        let (hooks, content) = boot().inspect_err(|_| parent.detach_frame(node))?;
        self.children.borrow_mut().insert(
            bridge.document_id(),
            Child {
                owner,
                bridge,
                hooks,
                realm,
                opaque,
            },
        );
        Ok(content)
    }

    pub fn hooks<'js>(&self, ctx: &Ctx<'js>, id: DocumentId) -> Result<Option<Object<'js>>> {
        self.children
            .borrow()
            .get(&id)
            .filter(|c| !c.opaque)
            .map(|c| c.hooks.clone().restore(ctx))
            .transpose()
    }

    pub fn ids(&self) -> Vec<DocumentId> {
        self.children
            .borrow()
            .iter()
            .filter(|(_, c)| !c.opaque)
            .map(|(id, _)| *id)
            .collect()
    }

    pub fn take_resize(&self, id: DocumentId) -> bool {
        self.children
            .borrow()
            .get(&id)
            .is_some_and(|child| child.bridge.take_resize())
    }
}

impl CompactDocument {
    /// Deepest active document generation for keyboard, IME and accessibility.
    pub fn focused_document(&self) -> std::result::Result<DocumentId, String> {
        self.enter("focused frame", |ctx, hooks| {
            let doc: Object = hook(hooks, "focused")?.call(())?;
            for id in self.frames.ids() {
                if let Some(child) = self.frames.hooks(ctx, id)?
                    && child.get::<_, Object>("document")? == doc
                {
                    return Ok(id);
                }
            }
            Ok(DocumentId::ROOT)
        })
    }
}
