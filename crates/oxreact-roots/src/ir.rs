// SPDX-License-Identifier: MIT
//! The compiled-root program: a closed, versioned description of one React
//! root whose complete behavior the compiler understood. It names no engine
//! value, host handle or runtime node id; a loader validates every reference
//! and bound before the runtime sees it.

use serde::{Deserialize, Serialize};

use crate::value::Lit;

pub const SCHEMA: u32 = 2;
/// Marker for host-side template selection. Increment with the program ABI.
pub const APP_ABI: &[u8] = b"OXREACT-ROOTS-NATIVE-0002!";
/// Distinguishes this format from every other artifact in a pack.
pub const KIND: &str = "oxreact-compiled-root";

pub const MAX_LOCALS: u32 = 4096;
pub const MAX_NODES: usize = 16_384;
pub const MAX_DEPTH: usize = 128;
pub const MAX_CONSTS: usize = 4096;
pub const MAX_LIT_DEPTH: usize = 32;
pub const MAX_FUNCTIONS: usize = 1024;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Program {
    pub kind: String,
    pub schema: u32,
    pub source: SourceInfo,
    /// Module constants, evaluated at build time. Each instance allocates
    /// them once, so their identities are stable across renders.
    pub consts: Vec<Lit>,
    /// Pure module functions: reducers, initializers and helpers. A
    /// function calls only functions with a lower index, so calls never
    /// recurse.
    pub functions: Vec<Function>,
    /// `useState` and `useReducer` hooks in call order.
    pub states: Vec<StateDecl>,
    /// Number of local slots; every binding site has its own slot.
    pub locals: u32,
    pub local_names: Vec<String>,
    /// `const` bindings in the component body, evaluated on every render.
    pub render: Vec<Let>,
    pub root: Element,
    pub handlers: Vec<Handler>,
    /// Facilities the compiled root leaves to the document, with reasons.
    pub retained: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceInfo {
    pub component: String,
    pub container: String,
    /// (path, sha256 hex) of every analyzed module.
    pub files: Vec<(String, String)>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StateDecl {
    pub name: String,
    /// Closed: it may name constants and call functions, but names no
    /// state or local.
    pub init: Expr,
    /// `useReducer`: the function that maps (state, action) to the next
    /// state. Such a hook takes `Dispatch` actions only; a `useState` hook
    /// takes `Set` and `Update`.
    pub reducer: Option<u32>,
}

/// A pure function of its arguments: it sees module constants, its
/// parameters and its own locals, and calls only lower-indexed functions.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Function {
    pub name: String,
    pub params: Vec<u32>,
    /// Every local slot bound inside the function, parameters included.
    /// No other code reads or writes them.
    pub locals: Vec<u32>,
    pub body: Vec<Stmt>,
}

/// Statements of a pure function. Control falls off the end as `return
/// undefined`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Stmt {
    Let(Let),
    If(Expr, Vec<Stmt>, Vec<Stmt>),
    /// A `switch` body: `Break` inside ends it.
    Block(Vec<Stmt>),
    Break,
    Return(Expr),
    /// A `throw` the compiler proved unreachable for every value the root
    /// can pass (the number names the site). Reaching it is a fault.
    Unreachable(u32),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Let {
    pub local: u32,
    pub value: Expr,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum UnOp {
    Not,
    Neg,
    Plus,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    Lt,
    Gt,
    Le,
    Ge,
    StrictEq,
    StrictNe,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LogOp {
    And,
    Or,
    Nullish,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Item {
    Value(Expr),
    Spread(Expr),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Prop {
    Value(String, Expr),
    Spread(Expr),
}

/// Value expressions. None of them can run user code: there are no calls
/// except the array callbacks below, whose bodies are themselves `Expr`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Expr {
    Lit(Lit),
    State(u32),
    Const(u32),
    Local(u32),
    Array(Vec<Item>),
    Object(Vec<Prop>),
    Member(Box<Expr>, String),
    Index(Box<Expr>, Box<Expr>),
    Unary(UnOp, Box<Expr>),
    Binary(BinOp, Box<Expr>, Box<Expr>),
    Logical(LogOp, Box<Expr>, Box<Expr>),
    Cond(Box<Expr>, Box<Expr>, Box<Expr>),
    /// Quasis (cooked) interleaved with expressions; quasis.len() = exprs + 1.
    Template(Vec<String>, Vec<Expr>),
    Map(Box<Callback>),
    Filter(Box<Callback>),
    /// A call of a pure function with arguments evaluated left to right.
    Call(u32, Vec<Expr>),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Callback {
    pub array: Expr,
    pub item: Option<u32>,
    pub index: Option<u32>,
    pub lets: Vec<Let>,
    pub body: Expr,
}

/// How React 19 writes a prop to an attribute.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AttrKind {
    /// Known and ordinary attributes: null, undefined and booleans remove it;
    /// other values are stringified.
    Plain,
    /// `disabled`, `hidden`: truthy sets "", falsy removes.
    Boolean,
    /// `data-*` and `aria-*`: only null and undefined remove; booleans
    /// stringify to "true" and "false".
    Data,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Attr {
    /// The DOM attribute name (`class` for `className`).
    pub name: String,
    pub kind: AttrKind,
    pub value: Expr,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Element {
    pub tag: String,
    pub attrs: Vec<Attr>,
    /// `onClick`: a handler index. The element captures the render-time
    /// environment, which is the closure snapshot the handler sees.
    pub click: Option<u32>,
    pub key: Option<Expr>,
    pub children: Vec<Child>,
    /// False when nothing below this element depends on state or locals:
    /// updates skip the subtree.
    pub dynamic: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Child {
    Text(String),
    Element(Element),
    Region(Region),
}

/// A child slot whose content depends on values.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Region {
    /// Strings and numbers render as one text node; "", booleans, null and
    /// undefined render nothing.
    Value(Expr),
    Element(Box<Element>),
    Cond(Expr, Box<Region>, Box<Region>),
    /// `a && <b/>`: a falsy `a` renders as a value (so `0` renders "0").
    And(Expr, Box<Region>),
    Or(Expr, Box<Region>),
    /// `array.map((item, index) => <el key=…/>)`, a keyed list. The
    /// compiler proved the keys distinct for every reachable array.
    List(Box<ListRegion>),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ListRegion {
    pub array: Expr,
    pub item: Option<u32>,
    pub index: Option<u32>,
    pub lets: Vec<Let>,
    pub body: Element,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Handler {
    pub name: String,
    pub actions: Vec<Action>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Action {
    Let(Let),
    /// `setX(value)`: the value is computed now, from the snapshot.
    Set {
        state: u32,
        value: Expr,
    },
    /// `setX(prev => …)`: queued; runs when the queue is processed, with
    /// `param` bound to the preceding queued value.
    Update {
        state: u32,
        param: Option<u32>,
        lets: Vec<Let>,
        result: Expr,
    },
    /// `dispatch(action)`: the action is computed now, from the snapshot;
    /// the hook's reducer runs when the queue is processed.
    Dispatch {
        state: u32,
        value: Expr,
    },
    If(Expr, Vec<Action>, Vec<Action>),
    /// The inlined body of a local function: `Return` inside ends only it.
    Call(Vec<Action>),
    Return,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InvalidProgram(pub String);

impl std::fmt::Display for InvalidProgram {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "invalid compiled root: {}", self.0)
    }
}

impl std::error::Error for InvalidProgram {}

struct Check<'p> {
    p: &'p Program,
    nodes: usize,
    /// The function that owns each local slot, if any.
    owner: Vec<Option<u32>>,
    /// The function being checked; None for the component's own code.
    func: Option<u32>,
    /// Enclosing `Stmt::Block`s, where `Break` is valid.
    blocks: usize,
}

fn bad<T>(msg: impl Into<String>) -> Result<T, InvalidProgram> {
    Err(InvalidProgram(msg.into()))
}

const ALLOWED_TAGS: &[&str] = &[
    "div", "span", "p", "h1", "h2", "h3", "h4", "h5", "h6", "button", "ul", "ol", "li", "section",
    "main", "header", "footer", "nav", "article", "aside", "strong", "em", "small", "code", "b",
    "i", "output",
];

/// Tags the runtime may create: none has a React or DOM special case (form
/// state, resources, scripts, custom elements). `label` is excluded: a click
/// on it activates its labeled control, a DOM default the runtime does not
/// model.
pub fn allowed_tag(tag: &str) -> bool {
    ALLOWED_TAGS.contains(&tag)
}

/// Object keys the value model can hold. `__proto__` in a literal sets the
/// prototype. An own `toString` that is not callable (functions are never
/// values here) makes every ToPrimitive of the object throw a TypeError,
/// where the value model would print "[object Object]".
pub fn plain_key(key: &str) -> bool {
    key != "__proto__" && key != "toString"
}

fn plain_lit(l: &Lit) -> bool {
    match l {
        Lit::Array(items) => items.iter().all(plain_lit),
        Lit::Object(props) => props.iter().all(|(k, v)| plain_key(k) && plain_lit(v)),
        _ => true,
    }
}

fn valid_attr_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && !name.starts_with("on")
        && name != "style"
}

impl Program {
    /// Rejects a malformed program before anything runs: out-of-range
    /// references, unsupported tags or attributes, excessive sizes.
    pub fn validate(&self) -> Result<(), InvalidProgram> {
        if self.kind != KIND {
            return bad(format!("kind {:?}", self.kind));
        }
        if self.schema != SCHEMA {
            return bad(format!("unsupported schema {}", self.schema));
        }
        if self.locals > MAX_LOCALS || self.local_names.len() != self.locals as usize {
            return bad("local table");
        }
        if self.consts.len() > MAX_CONSTS {
            return bad("too many constants");
        }
        if self.consts.iter().any(|c| c.depth() > MAX_LIT_DEPTH) {
            return bad("constant nesting");
        }
        if !self.consts.iter().all(plain_lit) {
            return bad("constant with a __proto__ or toString key");
        }
        if self.functions.len() > MAX_FUNCTIONS {
            return bad("too many functions");
        }
        let mut owner = vec![None; self.locals as usize];
        for (i, f) in self.functions.iter().enumerate() {
            for &l in &f.locals {
                let slot = owner
                    .get_mut(l as usize)
                    .ok_or_else(|| InvalidProgram(format!("local {l} out of range")))?;
                if slot.is_some() {
                    return bad(format!("local {l} belongs to two functions"));
                }
                *slot = Some(i as u32);
            }
            if f.params.iter().any(|p| !f.locals.contains(p)) {
                return bad(format!("function {i}: a parameter outside its locals"));
            }
        }
        let mut c = Check {
            p: self,
            nodes: 0,
            owner,
            func: None,
            blocks: 0,
        };
        for (i, f) in self.functions.iter().enumerate() {
            c.func = Some(i as u32);
            c.stmts(&f.body, 0)?;
        }
        c.func = None;
        for state in &self.states {
            c.expr(&state.init, 0, true)?;
            if let Some(r) = state.reducer
                && r as usize >= self.functions.len()
            {
                return bad(format!("reducer {r}"));
            }
        }
        for l in &self.render {
            c.let_(l, 0)?;
        }
        for h in &self.handlers {
            c.actions(&h.actions, 0)?;
        }
        if self.root.key.is_some() {
            return bad("key on the root element");
        }
        c.element(&self.root, 0, false)
    }
}

impl Check<'_> {
    /// A local the code being checked may read or bind: its own function's
    /// slots inside a function, unowned slots elsewhere.
    fn local(&self, id: u32) -> Result<(), InvalidProgram> {
        if id >= self.p.locals {
            return bad(format!("local {id} out of range"));
        }
        if self.owner[id as usize] != self.func {
            return bad(format!("local {id} belongs to another function"));
        }
        Ok(())
    }

    fn stmts(&mut self, stmts: &[Stmt], depth: usize) -> Result<(), InvalidProgram> {
        if depth > MAX_DEPTH {
            return bad("statement nesting");
        }
        for s in stmts {
            self.nodes += 1;
            if self.nodes > MAX_NODES {
                return bad("program too large");
            }
            match s {
                Stmt::Let(l) => self.let_(l, depth)?,
                Stmt::If(c, t, e) => {
                    self.expr(c, depth + 1, false)?;
                    self.stmts(t, depth + 1)?;
                    self.stmts(e, depth + 1)?;
                }
                Stmt::Block(body) => {
                    self.blocks += 1;
                    self.stmts(body, depth + 1)?;
                    self.blocks -= 1;
                }
                Stmt::Break => {
                    if self.blocks == 0 {
                        return bad("break outside a block");
                    }
                }
                Stmt::Return(e) => self.expr(e, depth + 1, false)?,
                Stmt::Unreachable(_) => {}
            }
        }
        Ok(())
    }

    fn let_(&mut self, l: &Let, depth: usize) -> Result<(), InvalidProgram> {
        self.local(l.local)?;
        self.expr(&l.value, depth + 1, false)
    }

    fn expr(&mut self, e: &Expr, depth: usize, closed: bool) -> Result<(), InvalidProgram> {
        if depth > MAX_DEPTH {
            return bad("expression nesting");
        }
        self.nodes += 1;
        if self.nodes > MAX_NODES {
            return bad("program too large");
        }
        let d = depth + 1;
        match e {
            Expr::Lit(l) => {
                if l.depth() > MAX_LIT_DEPTH {
                    return bad("literal nesting");
                }
                if !plain_lit(l) {
                    return bad("literal with a __proto__ or toString key");
                }
            }
            Expr::State(i) => {
                if closed || self.func.is_some() || *i as usize >= self.p.states.len() {
                    return bad(format!("state {i}"));
                }
            }
            Expr::Const(i) => {
                if *i as usize >= self.p.consts.len() {
                    return bad(format!("constant {i}"));
                }
            }
            Expr::Local(i) => {
                if closed {
                    return bad("local in a closed expression");
                }
                self.local(*i)?;
            }
            Expr::Array(items) => {
                for Item::Value(x) | Item::Spread(x) in items {
                    self.expr(x, d, closed)?;
                }
            }
            Expr::Object(props) => {
                for p in props {
                    match p {
                        Prop::Value(k, x) => {
                            if !plain_key(k) {
                                return bad(format!("object key {k:?}"));
                            }
                            self.expr(x, d, closed)?;
                        }
                        Prop::Spread(x) => self.expr(x, d, closed)?,
                    }
                }
            }
            Expr::Member(x, _) | Expr::Unary(_, x) => self.expr(x, d, closed)?,
            Expr::Index(a, b) | Expr::Binary(_, a, b) | Expr::Logical(_, a, b) => {
                self.expr(a, d, closed)?;
                self.expr(b, d, closed)?;
            }
            Expr::Cond(a, b, c) => {
                self.expr(a, d, closed)?;
                self.expr(b, d, closed)?;
                self.expr(c, d, closed)?;
            }
            Expr::Template(quasis, exprs) => {
                if quasis.len() != exprs.len() + 1 {
                    return bad("template shape");
                }
                for x in exprs {
                    self.expr(x, d, closed)?;
                }
            }
            Expr::Map(cb) | Expr::Filter(cb) => {
                if closed {
                    return bad("callback in a closed expression");
                }
                self.expr(&cb.array, d, closed)?;
                for l in [cb.item, cb.index].into_iter().flatten() {
                    self.local(l)?;
                }
                for l in &cb.lets {
                    self.let_(l, d)?;
                }
                self.expr(&cb.body, d, closed)?;
            }
            Expr::Call(f, args) => {
                // Inside a function, only lower-indexed functions: calls
                // never recurse.
                let limit = self.func.unwrap_or(self.p.functions.len() as u32);
                if *f >= limit {
                    return bad(format!("call of function {f}"));
                }
                for a in args {
                    self.expr(a, d, closed)?;
                }
            }
        }
        Ok(())
    }

    fn actions(&mut self, actions: &[Action], depth: usize) -> Result<(), InvalidProgram> {
        if depth > MAX_DEPTH {
            return bad("handler nesting");
        }
        for a in actions {
            match a {
                Action::Let(l) => self.let_(l, depth)?,
                Action::Set { state, value } => {
                    self.state(*state, false)?;
                    self.expr(value, depth + 1, false)?;
                }
                Action::Dispatch { state, value } => {
                    self.state(*state, true)?;
                    self.expr(value, depth + 1, false)?;
                }
                Action::Update {
                    state,
                    param,
                    lets,
                    result,
                } => {
                    self.state(*state, false)?;
                    if let Some(p) = param {
                        self.local(*p)?;
                    }
                    for l in lets {
                        self.let_(l, depth)?;
                    }
                    self.expr(result, depth + 1, false)?;
                }
                Action::If(c, t, e) => {
                    self.expr(c, depth + 1, false)?;
                    self.actions(t, depth + 1)?;
                    self.actions(e, depth + 1)?;
                }
                Action::Call(body) => self.actions(body, depth + 1)?,
                Action::Return => {}
            }
        }
        Ok(())
    }

    /// A hook an action writes: reducer hooks take dispatches only, state
    /// hooks take sets and updaters only.
    fn state(&self, i: u32, dispatch: bool) -> Result<(), InvalidProgram> {
        match self.p.states.get(i as usize) {
            Some(s) if s.reducer.is_some() == dispatch => Ok(()),
            Some(_) => bad(format!("state {i}: an update of the wrong hook kind")),
            None => bad(format!("state {i}")),
        }
    }

    fn element(&mut self, el: &Element, depth: usize, keyed: bool) -> Result<(), InvalidProgram> {
        if depth > MAX_DEPTH {
            return bad("element nesting");
        }
        self.nodes += 1;
        if self.nodes > MAX_NODES {
            return bad("program too large");
        }
        if !allowed_tag(&el.tag) {
            return bad(format!("tag {:?}", el.tag));
        }
        if el.key.is_some() && !keyed {
            return bad("key outside a list");
        }
        if let Some(k) = &el.key {
            self.expr(k, depth + 1, false)?;
        }
        let mut seen = std::collections::HashSet::new();
        for a in &el.attrs {
            if !valid_attr_name(&a.name) || !seen.insert(a.name.as_str()) {
                return bad(format!("attribute {:?}", a.name));
            }
            if a.kind == AttrKind::Data
                && !(a.name.starts_with("data-") || a.name.starts_with("aria-"))
            {
                return bad(format!("data attribute kind on {:?}", a.name));
            }
            self.expr(&a.value, depth + 1, false)?;
        }
        if let Some(h) = el.click
            && h as usize >= self.p.handlers.len()
        {
            return bad(format!("handler {h}"));
        }
        for c in &el.children {
            match c {
                Child::Text(t) => {
                    if t.is_empty() {
                        return bad("empty static text");
                    }
                }
                Child::Element(e) => self.element(e, depth + 1, false)?,
                Child::Region(r) => self.region(r, depth + 1)?,
            }
        }
        Ok(())
    }

    fn region(&mut self, r: &Region, depth: usize) -> Result<(), InvalidProgram> {
        if depth > MAX_DEPTH {
            return bad("region nesting");
        }
        match r {
            Region::Value(e) => self.expr(e, depth + 1, false),
            Region::Element(e) => self.element(e, depth + 1, false),
            Region::Cond(c, a, b) => {
                self.expr(c, depth + 1, false)?;
                self.region(a, depth + 1)?;
                self.region(b, depth + 1)
            }
            Region::And(c, a) | Region::Or(c, a) => {
                self.expr(c, depth + 1, false)?;
                self.region(a, depth + 1)
            }
            Region::List(list) => {
                self.expr(&list.array, depth + 1, false)?;
                for l in [list.item, list.index].into_iter().flatten() {
                    self.local(l)?;
                }
                for l in &list.lets {
                    self.let_(l, depth + 1)?;
                }
                self.element(&list.body, depth + 1, true)
            }
        }
    }
}
