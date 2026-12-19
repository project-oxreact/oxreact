// SPDX-License-Identifier: MIT
//! The compiled-root runtime. It owns one root from before mount: it keeps
//! the state hooks and their update queues, renders the program's templates,
//! reconciles them the way React 19 reconciles host components, and writes
//! the resulting mutations as ordinary journal records (attach, update,
//! release). There is no React, no JavaScript engine and no handoff.

use std::collections::HashMap;
use std::rc::Rc;

use oxreact_types::NodeId;
use oxreact_types::journal::{AtomKind, ElementState, Opcode};

use crate::eval::{Env, Evaluator, Fault, fault};
use crate::ir::{Action, Attr, AttrKind, Child, Element, Expr, Let, Program, Region};
use crate::journal::{HTML_NAMESPACE, HostSeed, JournalOut, NodeIds};
use crate::value::{Value, number_to_string};

/// A handler bound to the environment it was rendered with.
#[derive(Clone, Debug)]
struct Closure {
    handler: u32,
    env: Env,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Key {
    Explicit(String),
    Index(usize),
}

#[derive(Debug)]
struct VElem<'p> {
    template: &'p Element,
    attrs: Vec<(&'p str, Option<String>)>,
    click: Option<Closure>,
    children: Vec<VSlot<'p>>,
}

#[derive(Debug)]
enum VSlot<'p> {
    Empty,
    Text(String),
    Elem(VElem<'p>),
    List(Vec<(Key, VElem<'p>)>),
}

#[derive(Debug)]
struct MElem {
    id: NodeId,
    tag: String,
    /// Present attributes in DOM order.
    attrs: Vec<(String, String)>,
    click: Option<Closure>,
    children: Vec<MSlot>,
    /// The template this element was last rendered from, for the static
    /// subtree shortcut.
    template: *const Element,
}

#[derive(Debug)]
enum MSlot {
    Empty,
    Text { id: NodeId, text: String },
    Elem(Box<MElem>),
    List(Vec<(Key, MElem)>),
}

impl MSlot {
    fn first_node(&self) -> Option<NodeId> {
        match self {
            MSlot::Empty => None,
            MSlot::Text { id, .. } => Some(*id),
            MSlot::Elem(e) => Some(e.id),
            MSlot::List(items) => items.first().map(|(_, e)| e.id),
        }
    }
}

enum Queued {
    Value(Value),
    /// A dispatched action, reduced when the queue is processed.
    Action(Value),
    Updater {
        param: Option<u32>,
        lets: Vec<Let>,
        result: Expr,
        env: Env,
    },
}

/// Counters a host or benchmark can read.
#[derive(Clone, Debug, Default, serde::Serialize)]
pub struct Stats {
    pub renders: u64,
    pub events: u64,
    pub handlers_run: u64,
    pub updates_queued: u64,
    pub bailouts: u64,
    pub records: u64,
}

#[derive(Debug)]
pub struct RootRuntime {
    program: Rc<Program>,
    consts: Vec<Value>,
    state: Rc<Vec<Value>>,
    container: NodeId,
    mounted: Option<MElem>,
    ids: NodeIds,
    out: JournalOut,
    pub stats: Stats,
    released: bool,
    /// Nodes detached in the current batch. RELEASE records follow every
    /// other record of the batch, so a host can still write element state
    /// for them (as the DOM does when it clears hover on a removed node).
    pending_release: Vec<NodeId>,
}

/// The result of an operation: zero or more complete journal batches. The
/// host must apply and acknowledge them, in order, before the next call.
pub type Batches = Vec<Vec<u8>>;

impl RootRuntime {
    /// Validates the program and prepares the root. Nothing is written
    /// until `attach`.
    pub fn new(program: Program, container: NodeId, seed: &HostSeed) -> Result<Self, Fault> {
        program.validate().map_err(|e| Fault(e.to_string()))?;
        if container.is_none() || container.slot() >= seed.first_slot {
            return fault("the container must be a host node outside the root's id range");
        }
        let consts = program.consts.iter().map(|c| c.to_value()).collect();
        Ok(Self {
            program: Rc::new(program),
            consts,
            state: Rc::new(Vec::new()),
            container,
            mounted: None,
            ids: NodeIds::new(seed),
            out: JournalOut::new(seed),
            stats: Stats::default(),
            released: false,
            pending_release: Vec::new(),
        })
    }

    pub fn program(&self) -> &Program {
        &self.program
    }

    pub fn live_nodes(&self) -> usize {
        self.ids.live
    }

    pub fn state(&self) -> &[Value] {
        &self.state
    }

    /// The host applied every batch handed out so far.
    pub fn acknowledge(&mut self) {
        self.ids.acknowledge();
    }

    fn env(&self) -> Env {
        Env {
            state: self.state.clone(),
            locals: vec![Value::Undefined; self.program.locals as usize],
        }
    }

    /// Initializes the hooks, renders, and inserts the root's subtree into
    /// the container: the compiled equivalent of `createRoot().render()`.
    pub fn attach(&mut self) -> Result<Batches, Fault> {
        if self.mounted.is_some() || self.released {
            return fault("attach on a mounted or released root");
        }
        let program = self.program.clone();
        let ev = Evaluator {
            consts: &self.consts,
            functions: &program.functions,
        };
        let mut env = self.env();
        let mut state = Vec::with_capacity(program.states.len());
        for s in &program.states {
            state.push(ev.eval(&mut env, &s.init)?);
        }
        self.state = Rc::new(state);
        let tree = self.render(&program)?;
        self.stats.renders += 1;
        let root = self.mount_elem(tree)?;
        self.out
            .record(Opcode::Insert, 0, self.container.raw(), root.id.raw(), 0u32);
        self.mounted = Some(root);
        Ok(self.finish())
    }

    /// `root.unmount()`: detaches the subtree and releases every node.
    pub fn release(&mut self) -> Result<Batches, Fault> {
        self.detach_root()?;
        Ok(self.finish())
    }

    /// Removes the root's subtree and leaves the releases pending, as
    /// `dispatch_click` does: the host flushes after its own bookkeeping.
    pub fn detach_root(&mut self) -> Result<(), Fault> {
        let Some(root) = self.mounted.take() else {
            return fault("release of an unmounted root");
        };
        self.out
            .record(Opcode::Remove, 0, self.container.raw(), root.id.raw(), 0u32);
        self.release_elem(root);
        self.released = true;
        Ok(())
    }

    fn finish(&mut self) -> Batches {
        for id in std::mem::take(&mut self.pending_release) {
            self.out.record(Opcode::Release, 0, id.raw(), 0u32, 0u32);
            self.ids.release(id);
        }
        let batches = self.out.take();
        self.stats.records = self.out.records_written;
        batches
    }

    /// Writes the pending releases and returns every complete batch: what a
    /// host calls after `dispatch_click` and its own records.
    pub fn flush(&mut self) -> Batches {
        self.finish()
    }

    /// The records written since the last batch, without the pending
    /// releases: the host applies them to see the DOM a handler left before
    /// it writes its own state for detached nodes.
    pub fn take_partial(&mut self) -> Batches {
        let batches = self.out.take();
        self.stats.records = self.out.records_written;
        batches
    }

    /// Nodes removed in this batch whose RELEASE is still to be written.
    pub fn pending_releases(&self) -> &[NodeId] {
        &self.pending_release
    }

    /// A record of the host's own (element state, focus) in the root's
    /// stream, so both share batches and atoms.
    pub fn host_record(&mut self, op: Opcode, a: u32, b: u32, c: u32) {
        self.out.record(op, 0, a, b, c);
    }

    /// Whether the node is an element this root rendered.
    pub fn owns(&self, id: NodeId) -> bool {
        self.path_to(id).is_some()
    }

    fn render<'p>(&self, program: &'p Program) -> Result<VElem<'p>, Fault> {
        let ev = Evaluator {
            consts: &self.consts,
            functions: &program.functions,
        };
        let mut env = self.env();
        ev.lets(&mut env, &program.render)?;
        render_elem(&ev, &mut env, &program.root)
    }

    /// Finds the element whose `data-testid` is `testid`, as a path of
    /// child positions from the root.
    fn find(&self, testid: &str) -> Option<Vec<&MElem>> {
        fn walk<'m>(e: &'m MElem, testid: &str, path: &mut Vec<&'m MElem>) -> bool {
            path.push(e);
            if e.attrs
                .iter()
                .any(|(k, v)| k == "data-testid" && v == testid)
            {
                return true;
            }
            for c in &e.children {
                let found = match c {
                    MSlot::Elem(child) => walk(child, testid, path),
                    MSlot::List(items) => items.iter().any(|(_, child)| walk(child, testid, path)),
                    _ => false,
                };
                if found {
                    return true;
                }
            }
            path.pop();
            false
        }
        let mut path = Vec::new();
        walk(self.mounted.as_ref()?, testid, &mut path).then_some(path)
    }

    /// The elements from the root down to `id`, if this root rendered it.
    fn path_to(&self, id: NodeId) -> Option<Vec<&MElem>> {
        fn walk<'m>(e: &'m MElem, id: NodeId, path: &mut Vec<&'m MElem>) -> bool {
            path.push(e);
            if e.id == id {
                return true;
            }
            for c in &e.children {
                let found = match c {
                    MSlot::Elem(child) => walk(child, id, path),
                    MSlot::List(items) => items.iter().any(|(_, child)| walk(child, id, path)),
                    _ => false,
                };
                if found {
                    return true;
                }
            }
            path.pop();
            false
        }
        let mut path = Vec::new();
        walk(self.mounted.as_ref()?, id, &mut path).then_some(path)
    }

    /// Delivers a click to the element with this `data-testid`, as
    /// `HTMLElement.click()` would: React's handlers run from the target up,
    /// all with the snapshot they were rendered with, then the queued
    /// updates are processed and the root renders once (a discrete event).
    pub fn click(&mut self, testid: &str) -> Result<Batches, Fault> {
        let Some(path) = self.find(testid) else {
            return fault(format!("no element with data-testid {testid:?}"));
        };
        // click() on a disabled form control does nothing.
        if disabled(path[path.len() - 1]) {
            return Ok(Vec::new());
        }
        let closures = closures(&path);
        self.run_click(closures)?;
        Ok(self.finish())
    }

    /// A trusted `click` event the host's input controller dispatched at
    /// `target` (an element, connected, and not inside a disabled control:
    /// the controller checked that). Runs React's handlers and renders, and
    /// leaves the records pending: the host continues the task, then calls
    /// `take_partial` and `flush`. Returns whether a handler ran. A target
    /// outside the root reaches no React listener.
    pub fn dispatch_click(&mut self, target: NodeId) -> Result<bool, Fault> {
        let Some(path) = self.path_to(target) else {
            return Ok(false);
        };
        let closures = closures(&path);
        let ran = !closures.is_empty();
        self.run_click(closures)?;
        Ok(ran)
    }

    fn run_click(&mut self, closures: Vec<Closure>) -> Result<(), Fault> {
        self.stats.events += 1;
        let program = self.program.clone();
        let mut queues: Vec<Vec<Queued>> = (0..program.states.len()).map(|_| Vec::new()).collect();
        for closure in closures {
            self.stats.handlers_run += 1;
            let mut env = closure.env;
            let ev = Evaluator {
                consts: &self.consts,
                functions: &program.functions,
            };
            run_actions(
                &ev,
                &mut env,
                &program.handlers[closure.handler as usize].actions,
                &mut queues,
                &mut self.stats,
            )?;
        }
        self.process(queues)
    }

    /// Processes each hook's queue in order, then renders if anything
    /// changed. React's bailout uses Object.is per hook. A reducer hook
    /// runs the reducer of the program, which is the reducer of every
    /// render: React 19 calls the one passed to the rendering `useReducer`,
    /// and the compiler accepts module functions only.
    fn process(&mut self, queues: Vec<Vec<Queued>>) -> Result<(), Fault> {
        if queues.iter().all(Vec::is_empty) {
            return Ok(());
        }
        let program = self.program.clone();
        let ev = Evaluator {
            consts: &self.consts,
            functions: &program.functions,
        };
        let mut next = (*self.state).clone();
        for (slot, queue) in queues.into_iter().enumerate() {
            for q in queue {
                next[slot] = match q {
                    Queued::Value(v) => v,
                    Queued::Updater {
                        param,
                        lets,
                        result,
                        mut env,
                    } => {
                        if let Some(p) = param {
                            env.locals[p as usize] = next[slot].clone();
                        }
                        ev.lets(&mut env, &lets)?;
                        ev.eval(&mut env, &result)?
                    }
                    Queued::Action(action) => {
                        let reducer = program.states[slot]
                            .reducer
                            .expect("validated: dispatches reach reducer hooks only");
                        let mut env = self.env();
                        ev.call(&mut env, reducer, vec![next[slot].clone(), action])?
                    }
                };
            }
        }
        if next
            .iter()
            .zip(self.state.iter())
            .all(|(a, b)| a.same_value(b))
        {
            self.stats.bailouts += 1;
            return Ok(());
        }
        self.state = Rc::new(next);
        let tree = self.render(&program)?;
        self.stats.renders += 1;
        let mut root = self.mounted.take().expect("click needs a mounted root");
        let result = self.update_elem(&mut root, tree);
        self.mounted = Some(root);
        result
    }

    fn alloc(&mut self) -> Result<NodeId, Fault> {
        self.ids
            .allocate()
            .ok_or_else(|| Fault("the root's node id range is exhausted".into()))
    }

    fn mount_elem(&mut self, v: VElem<'_>) -> Result<MElem, Fault> {
        let id = self.alloc()?;
        let tag = self.out.intern(AtomKind::Tag, &v.template.tag);
        let ns = self.out.intern(AtomKind::Namespace, HTML_NAMESPACE);
        self.out.record(Opcode::CreateElement, 0, id.raw(), tag, ns);
        let mut attrs = Vec::new();
        for (name, value) in v.attrs {
            if let Some(value) = value {
                let atom = self.out.intern(AtomKind::Attribute, name);
                self.out
                    .record(Opcode::SetAttr, 0, id.raw(), atom, value.as_str());
                self.attribute_state(id, &v.template.tag, name, true);
                attrs.push((name.to_string(), value));
            }
        }
        let mut children = Vec::with_capacity(v.children.len());
        for slot in v.children {
            children.push(self.mount_slot(slot, id, NodeId::NONE)?);
        }
        Ok(MElem {
            id,
            tag: v.template.tag.clone(),
            attrs,
            click: v.click,
            children,
            template: v.template,
        })
    }

    fn insert(&mut self, parent: NodeId, child: NodeId, before: NodeId) {
        self.out
            .record(Opcode::Insert, 0, parent.raw(), child.raw(), before.raw());
    }

    fn mount_slot(&mut self, v: VSlot<'_>, parent: NodeId, before: NodeId) -> Result<MSlot, Fault> {
        Ok(match v {
            VSlot::Empty => MSlot::Empty,
            VSlot::Text(text) => {
                let id = self.alloc()?;
                self.out
                    .record(Opcode::CreateText, 0, id.raw(), text.as_str(), 0u32);
                self.insert(parent, id, before);
                MSlot::Text { id, text }
            }
            VSlot::Elem(e) => {
                let m = self.mount_elem(e)?;
                self.insert(parent, m.id, before);
                MSlot::Elem(Box::new(m))
            }
            VSlot::List(items) => {
                let mut out = Vec::with_capacity(items.len());
                for (key, e) in items {
                    let m = self.mount_elem(e)?;
                    self.insert(parent, m.id, before);
                    out.push((key, m));
                }
                MSlot::List(out)
            }
        })
    }

    /// Releases top-down: the engine releases only parentless nodes, and
    /// releasing a node detaches its children (as oxreact-dom's collector
    /// releases ancestors first).
    fn release_elem(&mut self, e: MElem) {
        self.pending_release.push(e.id);
        for c in e.children {
            self.release_slot(c);
        }
    }

    fn release_slot(&mut self, s: MSlot) {
        match s {
            MSlot::Empty => {}
            MSlot::Text { id, .. } => self.pending_release.push(id),
            MSlot::Elem(e) => self.release_elem(*e),
            MSlot::List(items) => {
                for (_, e) in items {
                    self.release_elem(e);
                }
            }
        }
    }

    fn unmount_slot(&mut self, parent: NodeId, s: MSlot) {
        match &s {
            MSlot::Empty => {}
            MSlot::Text { id, .. } => {
                self.out
                    .record(Opcode::Remove, 0, parent.raw(), id.raw(), 0u32)
            }
            MSlot::Elem(e) => self
                .out
                .record(Opcode::Remove, 0, parent.raw(), e.id.raw(), 0u32),
            MSlot::List(items) => {
                for (_, e) in items {
                    self.out
                        .record(Opcode::Remove, 0, parent.raw(), e.id.raw(), 0u32);
                }
            }
        }
        self.release_slot(s);
    }

    /// Updates a mounted element in place from a new render of the same tag.
    fn update_elem(&mut self, m: &mut MElem, v: VElem<'_>) -> Result<(), Fault> {
        let same_template = std::ptr::eq(m.template, v.template);
        m.click = v.click;
        if same_template && !v.template.dynamic {
            return Ok(());
        }
        // React 19 updateProperties: props the new element lacks are
        // removed first, then changed props are written in order.
        let removed: Vec<String> = m
            .attrs
            .iter()
            .filter(|(k, _)| !v.attrs.iter().any(|(n, _)| n == k))
            .map(|(k, _)| k.clone())
            .collect();
        for k in removed {
            self.remove_attr(m, &k);
        }
        for (name, value) in &v.attrs {
            let current = m.attrs.iter().position(|(k, _)| k == name);
            match (value, current) {
                (None, Some(_)) => self.remove_attr(m, name),
                (Some(value), Some(i)) if m.attrs[i].1 == *value => {}
                (Some(value), Some(i)) => {
                    let atom = self.out.intern(AtomKind::Attribute, name);
                    self.out
                        .record(Opcode::SetAttr, 0, m.id.raw(), atom, value.as_str());
                    self.attribute_state(m.id, &m.tag, name, true);
                    m.attrs[i].1 = value.clone();
                }
                (Some(value), None) => {
                    let atom = self.out.intern(AtomKind::Attribute, name);
                    self.out
                        .record(Opcode::SetAttr, 0, m.id.raw(), atom, value.as_str());
                    self.attribute_state(m.id, &m.tag, name, true);
                    m.attrs.push((name.to_string(), value.clone()));
                }
                (None, None) => {}
            }
        }
        m.template = v.template;
        self.reconcile_children(m, v.children)
    }

    fn remove_attr(&mut self, m: &mut MElem, name: &str) {
        let atom = self.out.intern(AtomKind::Attribute, name);
        self.out
            .record(Opcode::RemoveAttr, 0, m.id.raw(), atom, 0u32);
        self.attribute_state(m.id, &m.tag, name, false);
        m.attrs.retain(|(k, _)| k != name);
    }

    /// The DOM's attribute-change steps that write element state: a
    /// `disabled` attribute on a form control sets `:disabled`
    /// (oxreact-dom's `attributeChanged`). `button` is the only form
    /// control a program may contain.
    fn attribute_state(&mut self, id: NodeId, tag: &str, name: &str, present: bool) {
        if name == "disabled" && tag == "button" {
            let bit = ElementState::DISABLED.bits();
            self.out.record(
                Opcode::SetState,
                0,
                id.raw(),
                if present { bit } else { 0 },
                bit,
            );
        }
    }

    /// Positional reconciliation of a host element's children (React's
    /// implicit index keys). Slots are visited last to first so that every
    /// later slot already holds its final nodes when an insertion needs a
    /// reference node.
    fn reconcile_children(&mut self, m: &mut MElem, new: Vec<VSlot<'_>>) -> Result<(), Fault> {
        let parent = m.id;
        let mut old: Vec<MSlot> = std::mem::take(&mut m.children);
        while old.len() > new.len() {
            let s = old.pop().expect("longer");
            self.unmount_slot(parent, s);
        }
        let mut out: Vec<MSlot> = Vec::with_capacity(new.len());
        let mut old_iter: Vec<Option<MSlot>> = old.into_iter().map(Some).collect();
        old_iter.resize_with(new.len(), || None);
        let mut next_sibling = NodeId::NONE;
        for (i, v) in new.into_iter().enumerate().rev() {
            let previous = old_iter[i].take();
            let slot = self.reconcile_slot(parent, previous, v, next_sibling)?;
            if let Some(first) = slot.first_node() {
                next_sibling = first;
            }
            out.push(slot);
        }
        out.reverse();
        m.children = out;
        Ok(())
    }

    fn reconcile_slot(
        &mut self,
        parent: NodeId,
        old: Option<MSlot>,
        new: VSlot<'_>,
        before: NodeId,
    ) -> Result<MSlot, Fault> {
        let old = old.unwrap_or(MSlot::Empty);
        Ok(match (old, new) {
            (MSlot::Empty, new) => self.mount_slot(new, parent, before)?,
            (old, VSlot::Empty) => {
                self.unmount_slot(parent, old);
                MSlot::Empty
            }
            (MSlot::Text { id, text }, VSlot::Text(new)) => {
                if text != new {
                    self.out
                        .record(Opcode::SetText, 0, id.raw(), new.as_str(), 0u32);
                }
                MSlot::Text { id, text: new }
            }
            (MSlot::Elem(mut m), VSlot::Elem(v)) if m.tag == v.template.tag => {
                self.update_elem(&mut m, v)?;
                MSlot::Elem(m)
            }
            (MSlot::List(items), VSlot::List(new)) => {
                MSlot::List(self.reconcile_list(parent, items, new, before)?)
            }
            (old, new) => {
                self.unmount_slot(parent, old);
                self.mount_slot(new, parent, before)?
            }
        })
    }

    /// Keyed reconciliation: an element keeps its node while its key and
    /// tag stay; the final order matches the new array.
    fn reconcile_list(
        &mut self,
        parent: NodeId,
        old: Vec<(Key, MElem)>,
        new: Vec<(Key, VElem<'_>)>,
        before: NodeId,
    ) -> Result<Vec<(Key, MElem)>, Fault> {
        let mut by_key: HashMap<Key, MElem> = HashMap::new();
        let mut order: Vec<NodeId> = Vec::new();
        let wanted: HashMap<&Key, &str> = new
            .iter()
            .map(|(k, v)| (k, v.template.tag.as_str()))
            .collect();
        for (key, m) in old {
            if wanted.get(&key) == Some(&m.tag.as_str()) {
                order.push(m.id);
                by_key.insert(key, m);
            } else {
                self.out
                    .record(Opcode::Remove, 0, parent.raw(), m.id.raw(), 0u32);
                self.release_elem(m);
            }
        }
        let mut out = Vec::with_capacity(new.len());
        let mut cursor = before;
        for (key, v) in new.into_iter().rev() {
            let m = if let Some(mut m) = by_key.remove(&key) {
                self.update_elem(&mut m, v)?;
                let at = order.iter().position(|id| *id == m.id).expect("tracked");
                let next = order.get(at + 1).copied().unwrap_or(before);
                if next != cursor {
                    // A move is a removal and an insertion, as insertBefore
                    // journals it: the engine inserts only parentless nodes.
                    self.out
                        .record(Opcode::Remove, 0, parent.raw(), m.id.raw(), 0u32);
                    self.insert(parent, m.id, cursor);
                    order.remove(at);
                    let to = order
                        .iter()
                        .position(|id| *id == cursor)
                        .unwrap_or(order.len());
                    order.insert(to, m.id);
                }
                m
            } else {
                let m = self.mount_elem(v)?;
                self.insert(parent, m.id, cursor);
                let to = order
                    .iter()
                    .position(|id| *id == cursor)
                    .unwrap_or(order.len());
                order.insert(to, m.id);
                m
            };
            cursor = m.id;
            out.push((key, m));
        }
        out.reverse();
        Ok(out)
    }
}

fn disabled(e: &MElem) -> bool {
    e.tag == "button" && e.attrs.iter().any(|(k, _)| k == "disabled")
}

/// React's onClick listeners from the target up to the root. React skips
/// them on disabled interactive elements (`shouldPreventMouseEvent`).
fn closures(path: &[&MElem]) -> Vec<Closure> {
    path.iter()
        .rev()
        .filter(|e| !disabled(e))
        .filter_map(|e| e.click.clone())
        .collect()
}

fn attr_value(kind: AttrKind, v: &Value) -> Option<String> {
    match (kind, v) {
        (_, Value::Undefined | Value::Null) => None,
        (AttrKind::Boolean, v) => v.truthy().then(String::new),
        (AttrKind::Plain, Value::Bool(_)) => None,
        (_, v) => Some(v.to_js_string()),
    }
}

fn render_attrs<'p>(
    ev: &Evaluator<'_>,
    env: &mut Env,
    attrs: &'p [Attr],
) -> Result<Vec<(&'p str, Option<String>)>, Fault> {
    let mut out = Vec::with_capacity(attrs.len());
    for a in attrs {
        let v = ev.eval(env, &a.value)?;
        if matches!(v, Value::Array(_) | Value::Object(_)) && a.kind != AttrKind::Boolean {
            // React would stringify; arrays and objects in attributes were
            // not part of the proof.
            return fault(format!("{} value for attribute {}", v.type_name(), a.name));
        }
        out.push((a.name.as_str(), attr_value(a.kind, &v)));
    }
    Ok(out)
}

fn render_elem<'p>(ev: &Evaluator<'_>, env: &mut Env, el: &'p Element) -> Result<VElem<'p>, Fault> {
    let attrs = render_attrs(ev, env, &el.attrs)?;
    let click = el.click.map(|handler| Closure {
        handler,
        env: env.clone(),
    });
    let mut children = Vec::with_capacity(el.children.len());
    for c in &el.children {
        children.push(match c {
            Child::Text(t) => VSlot::Text(t.clone()),
            Child::Element(e) => VSlot::Elem(render_elem(ev, env, e)?),
            Child::Region(r) => render_region(ev, env, r)?,
        });
    }
    Ok(VElem {
        template: el,
        attrs,
        click,
        children,
    })
}

/// What a child value renders as (React's reconcileChildFibers rules).
fn value_slot<'p>(v: Value) -> Result<VSlot<'p>, Fault> {
    Ok(match v {
        Value::Str(s) if s.is_empty() => VSlot::Empty,
        Value::Str(s) => VSlot::Text(s.to_string()),
        Value::Num(n) => VSlot::Text(number_to_string(n)),
        Value::Bool(_) | Value::Null | Value::Undefined => VSlot::Empty,
        Value::Array(_) => return fault("an array of values as a child"),
        Value::Object(_) => return fault("Objects are not valid as a React child"),
    })
}

fn render_region<'p>(ev: &Evaluator<'_>, env: &mut Env, r: &'p Region) -> Result<VSlot<'p>, Fault> {
    Ok(match r {
        Region::Value(e) => value_slot(ev.eval(env, e)?)?,
        Region::Element(e) => VSlot::Elem(render_elem(ev, env, e)?),
        Region::Cond(c, a, b) => {
            if ev.eval(env, c)?.truthy() {
                render_region(ev, env, a)?
            } else {
                render_region(ev, env, b)?
            }
        }
        Region::And(c, a) => {
            let v = ev.eval(env, c)?;
            if v.truthy() {
                render_region(ev, env, a)?
            } else {
                value_slot(v)?
            }
        }
        Region::Or(c, a) => {
            let v = ev.eval(env, c)?;
            if v.truthy() {
                value_slot(v)?
            } else {
                render_region(ev, env, a)?
            }
        }
        Region::List(list) => {
            let items = match ev.eval(env, &list.array)? {
                Value::Array(a) => a,
                other => return fault(format!("map over a {}", other.type_name())),
            };
            let mut out = Vec::with_capacity(items.len());
            let mut seen = std::collections::HashSet::new();
            for (i, item) in items.iter().enumerate() {
                if let Some(l) = list.item {
                    env.locals[l as usize] = item.clone();
                }
                if let Some(l) = list.index {
                    env.locals[l as usize] = Value::Num(i as f64);
                }
                ev.lets(env, &list.lets)?;
                let key = match &list.body.key {
                    Some(k) => Key::Explicit(ev.eval(env, k)?.to_js_string()),
                    None => Key::Index(i),
                };
                // The compiler proved keys distinct; this check keeps a
                // broken proof from turning into a silent divergence.
                if !seen.insert(key.clone()) {
                    return fault(format!("duplicate key {key:?}"));
                }
                out.push((key, render_elem(ev, env, &list.body)?));
            }
            VSlot::List(out)
        }
    })
}

fn run_actions(
    ev: &Evaluator<'_>,
    env: &mut Env,
    actions: &[Action],
    queues: &mut [Vec<Queued>],
    stats: &mut Stats,
) -> Result<bool, Fault> {
    for a in actions {
        match a {
            Action::Let(l) => {
                let v = ev.eval(env, &l.value)?;
                env.locals[l.local as usize] = v;
            }
            Action::Set { state, value } => {
                let v = ev.eval(env, value)?;
                queues[*state as usize].push(Queued::Value(v));
                stats.updates_queued += 1;
            }
            Action::Dispatch { state, value } => {
                let v = ev.eval(env, value)?;
                queues[*state as usize].push(Queued::Action(v));
                stats.updates_queued += 1;
            }
            Action::Update {
                state,
                param,
                lets,
                result,
            } => {
                queues[*state as usize].push(Queued::Updater {
                    param: *param,
                    lets: lets.clone(),
                    result: result.clone(),
                    env: env.clone(),
                });
                stats.updates_queued += 1;
            }
            Action::If(c, t, e) => {
                let branch = if ev.eval(env, c)?.truthy() { t } else { e };
                if !run_actions(ev, env, branch, queues, stats)? {
                    return Ok(false);
                }
            }
            Action::Call(body) => {
                run_actions(ev, env, body, queues, stats)?;
            }
            Action::Return => return Ok(false),
        }
    }
    Ok(true)
}
