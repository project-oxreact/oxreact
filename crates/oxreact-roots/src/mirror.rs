// SPDX-License-Identifier: MIT
//! A tree model of the document mirror, fed through oxreact-journal's own
//! batch validator. It applies the tree opcodes (create, insert, remove,
//! attributes, text, release), element state (SET_STATE) and focus
//! (FOCUS), and counts the rest, so two journal streams can be compared by
//! the document they produce. The native host also reads it as its DOM.

use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;

use oxreact_journal::BatchDecoder;
use oxreact_types::NodeId;
use oxreact_types::journal::{AtomKind, Opcode};

use crate::journal::HostSeed;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Kind {
    Document,
    Element {
        tag: String,
        attrs: Vec<(String, String)>,
    },
    Text(String),
    Other(u32),
}

#[derive(Clone, Debug)]
pub struct Node {
    pub kind: Kind,
    pub parent: Option<u32>,
    pub children: Vec<u32>,
    /// ElementState bits the journal set (hover, active, focus, disabled…).
    pub state: u32,
}

/// A validated record with its strings resolved, applied after commit.
#[derive(Debug)]
struct Pending {
    op: Opcode,
    a: u32,
    b: u32,
    c: u32,
    /// The tag, attribute name or text the record names.
    text: Option<String>,
    /// SET_ATTR's value.
    value: Option<String>,
}

#[derive(Clone, Debug, Default, serde::Serialize)]
pub struct Traffic {
    pub batches: u64,
    pub bytes: u64,
    pub records: u64,
    pub by_op: BTreeMap<String, u64>,
}

#[derive(Debug)]
pub struct Mirror {
    decoder: BatchDecoder,
    pub nodes: HashMap<u32, Node>,
    atoms: HashMap<u32, (AtomKind, String)>,
    highest_atom: u32,
    highest_slot: u32,
    pub released: u64,
    pub traffic: Traffic,
    /// The node the last FOCUS record focused, until a blur of it.
    pub focused: Option<u32>,
}

impl Mirror {
    /// A mirror whose document node already exists, as document.bin seeds it.
    pub fn new(document: u32) -> Result<Self, String> {
        let decoder = BatchDecoder::new(NodeId::from_raw(document)).map_err(|e| e.to_string())?;
        let mut nodes = HashMap::new();
        if document != 0 {
            nodes.insert(
                document,
                Node {
                    kind: Kind::Document,
                    parent: None,
                    children: Vec::new(),
                    state: 0,
                },
            );
        }
        Ok(Self {
            decoder,
            nodes,
            atoms: HashMap::new(),
            highest_atom: 0,
            highest_slot: NodeId::from_raw(document).slot(),
            released: 0,
            traffic: Traffic::default(),
            focused: None,
        })
    }

    /// What a compiled root needs to continue this document's journal.
    pub fn seed(&self, slots: u32) -> HostSeed {
        let first_slot = self.highest_slot + 1;
        HostSeed {
            atoms: self
                .atoms
                .iter()
                .map(|(id, (k, t))| (*id, *k, t.clone()))
                .collect(),
            highest_atom: self.highest_atom,
            first_slot,
            end_slot: first_slot.saturating_add(slots),
        }
    }

    /// Validates a batch exactly as the runtime does, applies it, and
    /// acknowledges it.
    pub fn apply(&mut self, bytes: &[u8]) -> Result<(), String> {
        let decoded = self.decoder.validate(bytes).map_err(|e| e.to_string())?;
        let strings = decoded.strings();
        let string = |i: u32| {
            strings
                .get(i)
                .map(|s| s.to_string_lossy())
                .ok_or_else(|| format!("string {i}"))
        };
        let mut atoms: Vec<(u32, AtomKind, String)> = Vec::new();
        let mut ops: Vec<Pending> = Vec::new();
        for r in decoded.records() {
            *self.traffic.by_op.entry(format!("{:?}", r.op)).or_default() += 1;
            self.traffic.records += 1;
            let atom_text = |id: u32| {
                decoded.atom(id).map(|a| {
                    let text = String::from_utf16_lossy(&a.text);
                    // QualifiedAttribute: namespace U+0000 name.
                    text.rsplit('\0').next().unwrap_or_default().to_string()
                })
            };
            match r.op {
                Opcode::DefineAtom => {
                    let kind = AtomKind::from_raw(r.c).ok_or("atom kind")?;
                    atoms.push((r.a, kind, string(r.b)?));
                }
                Opcode::CreateElement | Opcode::SetAttr | Opcode::RemoveAttr => {
                    let name = atom_text(r.b);
                    let value = if r.op == Opcode::SetAttr {
                        Some(string(r.c)?)
                    } else {
                        None
                    };
                    ops.push(Pending {
                        op: r.op,
                        a: r.a,
                        b: r.b,
                        c: r.c,
                        text: name,
                        value,
                    });
                }
                Opcode::CreateText | Opcode::SetText => {
                    ops.push(Pending {
                        op: r.op,
                        a: r.a,
                        b: r.b,
                        c: r.c,
                        text: Some(string(r.b)?),
                        value: None,
                    });
                }
                _ => ops.push(Pending {
                    op: r.op,
                    a: r.a,
                    b: r.b,
                    c: r.c,
                    text: None,
                    value: None,
                }),
            }
        }
        decoded.commit();
        self.traffic.batches += 1;
        self.traffic.bytes += bytes.len() as u64;
        for (id, kind, text) in atoms {
            self.highest_atom = self.highest_atom.max(id);
            self.atoms.insert(id, (kind, text));
        }
        for p in ops {
            self.op(p)?;
        }
        Ok(())
    }

    fn create(&mut self, id: u32, kind: Kind) {
        self.highest_slot = self.highest_slot.max(NodeId::from_raw(id).slot());
        self.nodes.insert(
            id,
            Node {
                kind,
                parent: None,
                children: Vec::new(),
                state: 0,
            },
        );
    }

    fn detach(&mut self, child: u32) {
        if let Some(parent) = self.nodes.get_mut(&child).and_then(|n| n.parent.take())
            && let Some(p) = self.nodes.get_mut(&parent)
        {
            p.children.retain(|c| *c != child);
        }
    }

    fn op(&mut self, p: Pending) -> Result<(), String> {
        let Pending {
            op,
            a,
            b,
            c,
            text,
            value,
        } = p;
        match op {
            Opcode::CreateElement => {
                self.create(
                    a,
                    Kind::Element {
                        tag: text.ok_or("tag atom")?,
                        attrs: Vec::new(),
                    },
                );
            }
            Opcode::CreateText => self.create(a, Kind::Text(text.unwrap_or_default())),
            Opcode::CreateNode => self.create(a, Kind::Other(b)),
            Opcode::Insert => {
                // As the engine's replay: a moved node is removed first.
                if let Some(p) = self.nodes.get(&b).and_then(|n| n.parent) {
                    return Err(format!("insert of node {b}, still a child of {p}"));
                }
                let parent = self.nodes.get_mut(&a).ok_or("insert parent")?;
                let at = if c == 0 {
                    parent.children.len()
                } else {
                    parent
                        .children
                        .iter()
                        .position(|x| *x == c)
                        .ok_or("insert reference is not a child")?
                };
                parent.children.insert(at, b);
                self.nodes.get_mut(&b).ok_or("insert child")?.parent = Some(a);
            }
            Opcode::Remove => {
                if self.nodes.get(&b).and_then(|n| n.parent) != Some(a) {
                    return Err(format!("remove of {b} from {a}, which is not its parent"));
                }
                self.detach(b);
            }
            Opcode::SetAttr | Opcode::RemoveAttr => {
                let name = text.ok_or("attribute atom")?;
                if let Some(Node {
                    kind: Kind::Element { attrs, .. },
                    ..
                }) = self.nodes.get_mut(&a)
                {
                    match (attrs.iter().position(|(k, _)| *k == name), value) {
                        (Some(i), Some(v)) => attrs[i].1 = v,
                        (None, Some(v)) => attrs.push((name, v)),
                        (Some(i), None) => {
                            attrs.remove(i);
                        }
                        (None, None) => {}
                    }
                }
            }
            Opcode::SetText => {
                if let Some(Node {
                    kind: Kind::Text(t),
                    ..
                }) = self.nodes.get_mut(&a)
                {
                    *t = text.unwrap_or_default();
                }
            }
            Opcode::SetState => {
                let node = self.nodes.get_mut(&a).ok_or("set_state node")?;
                node.state = (node.state & !c) | (b & c);
            }
            Opcode::Focus => {
                if b & oxreact_types::journal::FOCUS_BLUR != 0 {
                    if self.focused == Some(a) {
                        self.focused = None;
                    }
                } else {
                    self.focused = Some(a);
                }
            }
            Opcode::Release => {
                if self.focused == Some(a) {
                    self.focused = None;
                }
                // The engine's replay releases only parentless nodes (a
                // released parent detaches its children), so a subtree is
                // released from its top.
                if let Some(n) = self.nodes.get(&a)
                    && let Some(p) = n.parent
                {
                    return Err(format!("release of node {a}, still a child of {p}"));
                }
                self.detach(a);
                let children = self
                    .nodes
                    .get(&a)
                    .map(|n| n.children.clone())
                    .unwrap_or_default();
                for child in children {
                    if let Some(n) = self.nodes.get_mut(&child) {
                        n.parent = None;
                    }
                }
                self.nodes.remove(&a);
                self.released += 1;
            }
            _ => {}
        }
        Ok(())
    }

    /// Whether the node is connected to the document.
    pub fn attached(&self, mut id: u32) -> bool {
        loop {
            match self.nodes.get(&id) {
                Some(Node {
                    kind: Kind::Document,
                    ..
                }) => return true,
                Some(Node {
                    parent: Some(p), ..
                }) => id = *p,
                _ => return false,
            }
        }
    }

    pub fn find_attr(&self, name: &str, value: &str) -> Option<u32> {
        let mut ids: Vec<&u32> = self.nodes.keys().collect();
        ids.sort();
        ids.into_iter()
            .copied()
            .find(|id| match &self.nodes[id].kind {
                Kind::Element { attrs, .. } => attrs.iter().any(|(k, v)| k == name && v == value),
                _ => false,
            })
    }

    /// Markup for a node's children, attributes in DOM order.
    pub fn inner_html(&self, id: u32) -> String {
        let mut out = String::new();
        for c in self
            .nodes
            .get(&id)
            .map(|n| n.children.as_slice())
            .unwrap_or_default()
        {
            self.write(*c, &mut out);
        }
        out
    }

    fn write(&self, id: u32, out: &mut String) {
        match &self.nodes[&id].kind {
            Kind::Text(t) => out.push_str(&escape(t, false)),
            Kind::Element { tag, attrs } => {
                let _ = write!(out, "<{tag}");
                for (k, v) in attrs {
                    let _ = write!(out, " {k}=\"{}\"", escape(v, true));
                }
                out.push('>');
                for c in &self.nodes[&id].children {
                    self.write(*c, out);
                }
                let _ = write!(out, "</{tag}>");
            }
            Kind::Document => out.push_str("#document"),
            Kind::Other(t) => {
                let _ = write!(out, "<!--node type {t}-->");
            }
        }
    }

    /// Child positions from the document to `id`, as `0/1/4`.
    pub fn path(&self, mut id: u32) -> String {
        let mut steps = Vec::new();
        while let Some(parent) = self.nodes.get(&id).and_then(|n| n.parent) {
            let at = self.nodes[&parent].children.iter().position(|c| *c == id);
            steps.push(at.map_or("?".to_string(), |i| i.to_string()));
            id = parent;
        }
        steps.reverse();
        steps.join("/")
    }

    /// The node at a path from `path`, if it exists.
    pub fn at_path(&self, document: u32, path: &str) -> Option<u32> {
        let mut id = document;
        for step in path.split('/').filter(|s| !s.is_empty()) {
            id = *self
                .nodes
                .get(&id)?
                .children
                .get(step.parse::<usize>().ok()?)?;
        }
        Some(id)
    }

    /// Nodes in the subtree below `id`, excluding it.
    pub fn subtree(&self, id: u32) -> Vec<u32> {
        let mut out = Vec::new();
        let mut stack: Vec<u32> = self
            .nodes
            .get(&id)
            .map(|n| n.children.iter().rev().copied().collect())
            .unwrap_or_default();
        while let Some(n) = stack.pop() {
            out.push(n);
            stack.extend(self.nodes[&n].children.iter().rev());
        }
        out
    }
}

fn escape(s: &str, attr: bool) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' if !attr => out.push_str("&lt;"),
            '>' if !attr => out.push_str("&gt;"),
            '"' if attr => out.push_str("&quot;"),
            '\u{A0}' => out.push_str("&nbsp;"),
            c => out.push(c),
        }
    }
    out
}

/// Node correspondence between two streams across checkpoints. A node that
/// one side kept must be kept by the other; a node one side created must be
/// new on the other.
#[derive(Debug, Default)]
pub struct Identity {
    left: HashMap<u32, u32>,
    right: HashMap<u32, u32>,
}

#[derive(Debug, serde::Serialize)]
pub struct Divergence {
    pub path: String,
    pub detail: String,
}

impl Identity {
    /// Compares the subtrees below two containers: structure, tags,
    /// attributes in order, text, and node identity against the previous
    /// checkpoints.
    pub fn compare(&mut self, l: &Mirror, lc: u32, r: &Mirror, rc: u32) -> Result<(), Divergence> {
        self.children(l, lc, r, rc, "root")?;
        // Hover, active and focus-within also reach the container's
        // ancestors, which neither root owns.
        let (mut a, mut b) = (Some(lc), Some(rc));
        while let (Some(x), Some(y)) = (a, b) {
            let (ls, rs) = (l.nodes[&x].state, r.nodes[&y].state);
            if ls != rs {
                return Err(Divergence {
                    path: format!("container ancestor {}", l.path(x)),
                    detail: format!("element state {ls:#x} vs {rs:#x}"),
                });
            }
            (a, b) = (l.nodes[&x].parent, r.nodes[&y].parent);
        }
        let focus = |m: &Mirror| m.focused.filter(|f| m.attached(*f)).map(|f| m.path(f));
        let (lf, rf) = (focus(l), focus(r));
        if lf != rf {
            return Err(Divergence {
                path: "focus".into(),
                detail: format!("focused {lf:?} vs {rf:?}"),
            });
        }
        Ok(())
    }

    fn children(
        &mut self,
        l: &Mirror,
        a: u32,
        r: &Mirror,
        b: u32,
        path: &str,
    ) -> Result<(), Divergence> {
        let (lc, rc) = (&l.nodes[&a].children, &r.nodes[&b].children);
        if lc.len() != rc.len() {
            return Err(Divergence {
                path: path.into(),
                detail: format!(
                    "{} children vs {}: {:?} / {:?}",
                    lc.len(),
                    rc.len(),
                    l.inner_html(a),
                    r.inner_html(b)
                ),
            });
        }
        for (i, (x, y)) in lc.iter().zip(rc).enumerate() {
            let here = format!("{path}/{i}");
            match (&l.nodes[x].kind, &r.nodes[y].kind) {
                (Kind::Text(s), Kind::Text(t)) if s == t => {}
                (Kind::Element { tag: s, attrs: sa }, Kind::Element { tag: t, attrs: ta })
                    if s == t && sa == ta =>
                {
                    let (ls, rs) = (l.nodes[x].state, r.nodes[y].state);
                    if ls != rs {
                        return Err(Divergence {
                            path: format!("{here}<{s}>"),
                            detail: format!("element state {ls:#x} vs {rs:#x}"),
                        });
                    }
                    self.children(l, *x, r, *y, &format!("{here}<{s}>"))?;
                }
                (k1, k2) => {
                    return Err(Divergence {
                        path: here,
                        detail: format!("{k1:?} vs {k2:?}"),
                    });
                }
            }
            match (self.left.get(x), self.right.get(y)) {
                (None, None) => {
                    self.left.insert(*x, *y);
                    self.right.insert(*y, *x);
                }
                (Some(m), Some(n)) if m == y && n == x => {}
                (m, n) => {
                    return Err(Divergence {
                        path: here,
                        detail: format!(
                            "identity: left {x} was paired with {m:?}, right {y} with {n:?}"
                        ),
                    });
                }
            }
        }
        Ok(())
    }
}
