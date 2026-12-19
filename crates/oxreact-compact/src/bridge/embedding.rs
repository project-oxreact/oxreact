// SPDX-License-Identifier: MIT
//! Window-local document tree. An owner identifies an iframe element within
//! its parent. A document ID identifies one navigation, even across reuse of
//! the element and its WindowProxy. Only parents retain strong child handles.
use super::*;
use oxreact_types::{
    DocumentNode, ScrollOffset,
    engine::{IntersectionEmbedding, ScrollSync},
    pack::QuirksMode,
    render::{EmbeddedDocument, WindowDocuments},
};
use std::rc::Weak;

const ROOT: NodeId = NodeId::from_raw(1);
const REMOVED: &str = "document has been removed";

pub(super) struct Frame {
    pub id: DocumentId,
    parent: Option<(Weak<RefCell<State>>, DocumentNode)>,
    pub children: BTreeMap<NodeId, Bridge>,
    pub time_origin: Instant,
    pub opaque: bool,
    resized: bool,
}

impl Frame {
    pub(super) fn root(time_origin: Instant) -> Self {
        Self {
            id: DocumentId::ROOT,
            parent: None,
            children: BTreeMap::new(),
            time_origin,
            opaque: false,
            resized: false,
        }
    }
}

pub(super) fn configure<'a>(
    engine: StaticDocument<'a>,
    signal: &services::Signal,
    blobs: &services::Blobs,
    viewport: &Viewport,
    media: &MediaState,
) -> StaticDocument<'a> {
    let registry = blobs.clone();
    let mut engine = engine
        .with_image_frame_demand(signal.demand.clone())
        .with_blob_resolver(Arc::new(move |url| {
            registry.lock().ok()?.get(url.split('#').next()?).cloned()
        }))
        .with_visible_scrollbars(std::env::var("OXREACT_VISIBLE_SCROLLBARS").as_deref() != Ok("0"));
    engine.set_media_state(viewport, media);
    engine
}

impl Drop for State {
    fn drop(&mut self) {
        // Retained generation handles outside the JS runtime must also be
        // invalidated if the window closes without explicit frame removals.
        for child in std::mem::take(&mut self.frame.children).into_values() {
            child.retire();
        }
        #[cfg(all(feature = "uiir", feature = "developer-tools"))]
        self.finish_plan();
    }
}

impl Bridge {
    pub fn document_id(&self) -> DocumentId {
        self.0.borrow().frame.id
    }

    pub fn is_live(&self) -> bool {
        let state = self.0.borrow();
        state.engine.is_some()
            && state
                .frame
                .parent
                .as_ref()
                .is_none_or(|(weak, _)| weak.strong_count() != 0)
    }

    pub fn attach_frame(
        &self,
        owner: NodeId,
        quirks: QuirksMode,
        base: Url,
        opaque: bool,
    ) -> Result<Self, String> {
        if !self.is_live() {
            return Err(REMOVED.into());
        }
        let s = self.0.borrow();
        if owner.slot() == 0 || owner == ROOT {
            return Err("invalid frame owner".into());
        }
        if base.origin() != s.url.origin()
            || !base.username().is_empty()
            || base.password().is_some()
        {
            return Err("frame base outside the app origin".into());
        }
        let opaque = opaque || s.frame.opaque;
        let pack = s.engine.as_ref().ok_or(REMOVED)?.borrow_owner().clone();
        let resources = s
            .resources
            .as_ref()
            .ok_or(REMOVED)?
            .child_document()
            .map_err(message)?;
        let signal = s.signal.child();
        let blobs = if opaque {
            services::Blobs::default()
        } else {
            s.blobs.clone()
        };
        let tick = s.input.tick;
        let media = s.input.media;
        let engine = Engine::try_new(pack, |pack| {
            let engine = StaticDocument::blank(pack, ROOT, quirks, base.clone(), resources.clone())
                .map_err(message)?;
            Ok::<_, String>(configure(engine, &signal, &blobs, &tick.viewport, &media))
        })?;
        let decoder = BatchDecoder::new(ROOT).map_err(message)?;
        #[cfg(all(feature = "uiir", feature = "developer-tools"))]
        let decoder = planned::child_decoder(decoder, &s.decoder);
        let child = Self(Rc::new(RefCell::new(State {
            frame: Frame {
                id: resources.document(),
                parent: Some((Rc::downgrade(&self.0), s.frame.id.node(owner))),
                children: BTreeMap::new(),
                time_origin: s.frame.time_origin,
                opaque,
                resized: false,
            },
            engine: Some(engine),
            decoder,
            #[cfg(all(feature = "uiir", feature = "developer-tools"))]
            uiir_report: s.uiir_report.as_ref().map(|_| Default::default()),
            staging: Default::default(),
            canvas: if opaque { None } else { s.canvas.clone() },
            input: FrameInput {
                tick,
                media,
                scroll: Default::default(),
            },
            resources: Some(resources),
            receiver: None,
            ids: s.ids.clone(),
            offsets: Default::default(),
            manifest: if opaque {
                Json::Null
            } else {
                s.manifest.clone()
            },
            url: base,
            signal,
            blobs,
            network: None,
            blob_urls: Default::default(),
            storage: if opaque {
                Default::default()
            } else {
                s.storage.clone()
            },
            storage_root: s.storage_root.clone(),
            platform: None,
            native: None,
        })));
        drop(s);
        // Construct first so that failed URL validation or allocation cannot
        // invalidate the last working generation.
        self.detach_frame(owner);
        self.0
            .borrow_mut()
            .frame
            .children
            .insert(owner, child.clone());
        Ok(child)
    }

    pub fn detach_frame(&self, owner: NodeId) {
        let old = self.0.borrow_mut().frame.children.remove(&owner);
        if let Some(old) = old {
            old.retire();
        }
    }

    fn retire(&self) {
        let mut s = self.0.borrow_mut();
        for child in std::mem::take(&mut s.frame.children).into_values() {
            child.retire();
        }
        s.ids.borrow_mut().retire_document(s.frame.id);
        s.storage.detach(s.frame.id);
        #[cfg(all(feature = "uiir", feature = "developer-tools"))]
        s.finish_plan();
        // Drop the transport now, even if a script retained a fetch function
        // or window. Existing response bodies own their own bytes.
        s.network = None;
        let urls = std::mem::take(&mut s.blob_urls);
        if let Ok(mut blobs) = s.blobs.lock() {
            for url in urls {
                blobs.remove(&url);
            }
        }
        s.staging = Default::default();
        s.offsets.clear();
        s.canvas = None;
        // Old JS methods may retain the bridge. Release the layout and its
        // resource owner now, so retirement still reaches the ordered queue.
        s.engine = None;
        s.resources = None;
    }

    pub fn document(&self, id: DocumentId) -> Option<Self> {
        if !self.is_live() || self.0.borrow().frame.opaque {
            return None;
        }
        if self.document_id() == id {
            return Some(self.clone());
        }
        self.0
            .borrow()
            .frame
            .children
            .values()
            .find_map(|child| child.document(id))
    }

    fn parent(&self) -> Result<Option<(Self, NodeId)>, String> {
        let s = self.0.borrow();
        if s.engine.is_none() {
            return Err(REMOVED.into());
        }
        s.frame
            .parent
            .as_ref()
            .map(|(weak, owner)| {
                weak.upgrade()
                    .map(|p| (Self(p), owner.node))
                    .ok_or_else(|| REMOVED.into())
            })
            .transpose()
    }

    fn inherit(&self, parent: &Self, owner: NodeId) -> Result<(), String> {
        let (mut tick, css) = parent
            .engine(|e, input| {
                Ok((
                    input.tick,
                    e.embedded_viewport(owner)
                        .map(|r| r.size)
                        .unwrap_or_default(),
                ))
            })
            .map_err(message)?;
        let old = self.tick().viewport;
        let scale = tick.viewport.scale;
        let resized = css != old.css || scale != old.scale;
        let pixels = |size: f32| (f64::from(size) * scale).round() as u32;
        tick.viewport = Viewport {
            css,
            scale,
            device: [pixels(css.width), pixels(css.height)],
            epoch: old.epoch.wrapping_add(u64::from(resized)),
        };
        self.set_tick(tick);
        self.0.borrow_mut().frame.resized |= resized;
        Ok(())
    }

    /// After the JS owner journals have flushed, resolve the chain outside in.
    /// Do not lay out siblings when a script reads just one document.
    pub fn sync_viewport(&self) -> Result<(), String> {
        if let Some((parent, owner)) = self.parent()? {
            parent.layout_local()?;
            self.inherit(&parent, owner)?;
        }
        Ok(())
    }

    pub(super) fn sync_children(&self) -> Result<(), String> {
        let children = self.0.borrow().frame.children.clone();
        for (owner, child) in children {
            child.inherit(self, owner)?;
        }
        Ok(())
    }

    pub fn take_resize(&self) -> bool {
        std::mem::take(&mut self.0.borrow_mut().frame.resized)
    }

    pub(super) fn ancestors(&self) -> Result<Vec<IntersectionEmbedding>, String> {
        let mut result = Vec::new();
        let mut next = self.parent()?;
        while let Some((parent, owner)) = next {
            if let Some(frame) = parent
                .engine(|e, _| Ok(e.intersection_embedding(owner)))
                .map_err(message)?
            {
                result.push(frame);
            }
            next = parent.parent()?;
        }
        Ok(result)
    }

    pub(super) fn layout_local(&self) -> Result<(), String> {
        self.sync_viewport()?;
        self.engine(|engine, input| engine.update_layout(input))
            .map_err(message)
    }

    fn layout_tree(&self, offsets: &BTreeMap<DocumentId, Vec<ScrollOffset>>) -> Result<(), String> {
        let id = self.document_id();
        self.engine(|engine, input| {
            if let Some(local) = offsets.get(&id) {
                engine.update_layout(&FrameInput {
                    tick: input.tick,
                    media: input.media,
                    scroll: ScrollSync {
                        frame: input.tick.sequence,
                        tick: input.tick.sequence,
                        offsets: local,
                    },
                })
            } else {
                engine.update_layout(input)
            }
        })
        .map_err(message)?;
        let children = self.0.borrow().frame.children.clone();
        for (owner, child) in children {
            child.inherit(self, owner)?;
            child.layout_tree(offsets)?;
        }
        Ok(())
    }

    pub fn layout(&self) -> Result<(), String> {
        self.sync_viewport()?;
        self.layout_tree(&BTreeMap::new())
    }

    pub fn sync_scroll(&self, offsets: &[ScrollOffset]) -> Result<(), String> {
        // StaticDocument uses local node IDs. Never pass one document's
        // compositor echoes to another, including a replacement generation.
        let mut groups = BTreeMap::<_, Vec<_>>::new();
        for offset in offsets {
            groups
                .entry(offset.owner.document)
                .or_default()
                .push(*offset);
        }
        self.sync_viewport()?;
        self.layout_tree(&groups)
    }

    pub fn has_running_animations(&self) -> bool {
        self.engine(|e, _| Ok(e.has_running_animations()))
            .unwrap_or(false)
            || self
                .0
                .borrow()
                .frame
                .children
                .values()
                .any(Self::has_running_animations)
    }

    fn collect_children(&self, children: &mut Vec<Self>) {
        for child in self.0.borrow().frame.children.values() {
            children.push(child.clone());
            child.collect_children(children);
        }
    }

    /// Paint using a single window commit. Each child is identified by its
    /// owning document AND element, including children of other iframes.
    pub fn with_documents<R>(
        &self,
        paint: impl FnOnce(&FragmentTree, &dyn MirrorRead, WindowDocuments<'_>) -> R,
    ) -> R {
        let mut children = Vec::new();
        self.collect_children(&mut children);
        let borrows: Vec<_> = children.iter().map(|c| c.0.borrow()).collect();
        let snapshots: Vec<_> = borrows
            .iter()
            .filter_map(|s| {
                let owner = s.frame.parent.as_ref()?.1;
                s.engine.as_ref()?.with_dependent(|_, e| {
                    let (fragments, mirror) = e.snapshot();
                    fragments
                        .nodes
                        .contains_key(&fragments.root)
                        .then_some(EmbeddedDocument {
                            id: s.frame.id,
                            owner,
                            fragments,
                            mirror,
                        })
                })
            })
            .collect();
        self.with_snapshot(|tree, mirror| {
            paint(
                tree,
                mirror,
                WindowDocuments {
                    children: &snapshots,
                    menu: None,
                },
            )
        })
    }
}

pub(super) fn install<'js>(b: &Bridge, ctx: &Ctx<'js>, host: &Object<'js>) -> JsResult<()> {
    if b.document_id() == DocumentId::ROOT {
        return Ok(());
    }
    let child = b.clone();
    let sync = Function::new(ctx.clone(), move |ctx: Ctx<'js>, width: Option<bool>| {
        child.sync_viewport().map_err(|e| js_error(&ctx, e))?;
        let size = child.tick().viewport.css;
        Ok::<_, rquickjs::Error>(
            if width == Some(true) {
                size.width
            } else {
                size.height
            }
            .round(),
        )
    })?;
    let bind: Function = ctx.eval(include_str!("embedding.js"))?;
    bind.call((host.clone(), sync))
}
