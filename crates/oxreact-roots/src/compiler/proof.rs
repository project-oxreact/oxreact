// SPDX-License-Identifier: MIT
//! The reachability proof for `throw` sites in pure functions.
//!
//! A lowered `throw` is `Stmt::Unreachable`: the runtime faults if it is
//! ever reached, and React would report an error and unmount the root. A
//! root is eligible only if no such site is reachable from any call the
//! root can make. The proof is an abstract interpretation of the program:
//!
//! - Values are known (`Known`), unknown (`Unknown`), or objects built by a
//!   literal whose properties are themselves abstract (`Object`), which is
//!   what keeps `{ type: "add", id: item.id }` precise on its `type`.
//! - State, render locals and list items are unknown; module constants and
//!   literals are known. Expressions over known values are evaluated with
//!   the runtime's own evaluator.
//! - A condition with a known truth value explores one branch; otherwise
//!   both. Every expression in the program is visited, so every call site
//!   is explored with an over-approximation of its arguments.
//! - Each reducer is explored once per `dispatch` site, with the state
//!   unknown and the action as precise as that site's expression.
//!
//! Over-approximation keeps it sound: a site reported unreachable is
//! unreachable for every run of the root. The price is that a throw
//! guarded by a condition on state stays reachable, and its root stays on
//! React.

use std::collections::HashMap;

use crate::eval::{Env, Evaluator, member};
use crate::ir::{Action, Child, Element, Expr, Item, LogOp, Program, Prop, Region, Stmt, UnOp};
use crate::value::Value;

/// An abstract value.
#[derive(Clone, Debug)]
enum Abs {
    Unknown,
    Known(Value),
    /// An object literal with these properties (later keys win).
    Object(Vec<(String, Abs)>),
}

impl Abs {
    /// The truth value, if the abstraction fixes it. Objects are truthy.
    fn truthy(&self) -> Option<bool> {
        match self {
            Abs::Known(v) => Some(v.truthy()),
            Abs::Object(_) => Some(true),
            Abs::Unknown => None,
        }
    }

    fn nullish(&self) -> Option<bool> {
        match self {
            Abs::Known(v) => Some(v.is_nullish()),
            Abs::Object(_) => Some(false),
            Abs::Unknown => None,
        }
    }

    fn known(&self) -> Option<&Value> {
        match self {
            Abs::Known(v) => Some(v),
            _ => None,
        }
    }

    fn join(a: Abs, b: Abs) -> Abs {
        match (&a, &b) {
            (Abs::Known(x), Abs::Known(y)) if x.same_value(y) => a,
            _ => Abs::Unknown,
        }
    }

    pub fn describe(&self) -> String {
        match self {
            Abs::Unknown => "?".into(),
            Abs::Known(v) => match v {
                Value::Str(s) => format!("{s:?}"),
                other => other.to_js_string(),
            },
            Abs::Object(props) => {
                let inner: Vec<String> = props
                    .iter()
                    .map(|(k, v)| format!("{k}: {}", v.describe()))
                    .collect();
                format!("{{ {} }}", inner.join(", "))
            }
        }
    }
}

/// A reachable throw site and the context that reaches it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reached {
    pub site: u32,
    pub context: String,
}

/// Exploration budget: abstract statements and expressions visited.
const BUDGET: usize = 2_000_000;

struct Prover<'p> {
    p: &'p Program,
    consts: Vec<Value>,
    reached: Vec<Reached>,
    context: String,
    /// Explorations of a function with the same abstract arguments.
    memo: HashMap<(u32, String), Abs>,
    steps: usize,
    exhausted: bool,
}

#[derive(Default)]
struct Flows {
    normal: bool,
    brk: bool,
    ret: Option<Abs>,
}

impl Flows {
    fn returned(&mut self, v: Abs) {
        self.ret = Some(match self.ret.take() {
            None => v,
            Some(r) => Abs::join(r, v),
        });
    }

    fn merge(&mut self, other: Flows) {
        self.normal |= other.normal;
        self.brk |= other.brk;
        if let Some(r) = other.ret {
            self.returned(r);
        }
    }
}

/// The throw sites some run of the root can reach; `Err` when the
/// exploration exceeded its budget (the caller must then reject).
pub fn reachable_throws(p: &Program) -> Result<Vec<Reached>, String> {
    let mut pr = Prover {
        p,
        consts: p.consts.iter().map(|c| c.to_value()).collect(),
        reached: Vec::new(),
        context: String::new(),
        memo: HashMap::new(),
        steps: 0,
        exhausted: false,
    };
    pr.program();
    if pr.exhausted {
        return Err("the throw reachability proof exceeded its budget".into());
    }
    pr.reached.dedup();
    Ok(pr.reached)
}

impl Prover<'_> {
    fn env(&self) -> Vec<Abs> {
        vec![Abs::Unknown; self.p.locals as usize]
    }

    fn step(&mut self) -> bool {
        self.steps += 1;
        if self.steps > BUDGET {
            self.exhausted = true;
        }
        !self.exhausted
    }

    fn program(&mut self) {
        let p = self.p;
        // Initial states: closed, so their calls see known arguments.
        self.context = "the initial state".into();
        for s in &p.states {
            let mut env = self.env();
            self.expr(&mut env, &s.init);
        }
        // Render: state and locals unknown.
        self.context = "render".into();
        let mut env = self.env();
        for l in &p.render {
            let v = self.expr(&mut env, &l.value);
            env[l.local as usize] = v;
        }
        self.element(&mut env, &p.root);
        // Handlers: run from a render closure, so every captured value is
        // unknown; their own lets are tracked.
        let mut dispatches: Vec<(u32, Abs, String)> = Vec::new();
        for h in &p.handlers {
            self.context = format!("handler `{}`", h.name);
            let mut env = self.env();
            self.actions(&mut env, &h.actions, &mut dispatches);
        }
        // Reducers, once per dispatch site.
        for (state, action, handler) in dispatches {
            let Some(reducer) = p.states[state as usize].reducer else {
                continue;
            };
            self.context = format!(
                "reducer `{}` for the action {} dispatched by {handler}",
                p.functions[reducer as usize].name,
                action.describe()
            );
            self.call(reducer, vec![Abs::Unknown, action]);
        }
    }

    fn actions(
        &mut self,
        env: &mut Vec<Abs>,
        actions: &[Action],
        out: &mut Vec<(u32, Abs, String)>,
    ) {
        for a in actions {
            if !self.step() {
                return;
            }
            match a {
                Action::Let(l) => {
                    let v = self.expr(env, &l.value);
                    env[l.local as usize] = v;
                }
                Action::Set { value, .. } => {
                    self.expr(env, value);
                }
                Action::Dispatch { state, value } => {
                    let v = self.expr(env, value);
                    out.push((*state, v, self.context.clone()));
                }
                Action::Update {
                    param,
                    lets,
                    result,
                    ..
                } => {
                    let mut inner = env.clone();
                    if let Some(p) = param {
                        inner[*p as usize] = Abs::Unknown;
                    }
                    for l in lets {
                        let v = self.expr(&mut inner, &l.value);
                        inner[l.local as usize] = v;
                    }
                    self.expr(&mut inner, result);
                }
                Action::If(c, t, e) => match self.expr(env, c).truthy() {
                    Some(true) => self.actions(env, t, out),
                    Some(false) => self.actions(env, e, out),
                    None => {
                        let mut a = env.clone();
                        self.actions(&mut a, t, out);
                        let mut b = env.clone();
                        self.actions(&mut b, e, out);
                    }
                },
                // Over-approximates: what follows a conditional `return`
                // is explored too.
                Action::Call(body) => {
                    let mut inner = env.clone();
                    self.actions(&mut inner, body, out);
                }
                Action::Return => return,
            }
        }
    }

    fn element(&mut self, env: &mut Vec<Abs>, el: &Element) {
        if let Some(k) = &el.key {
            self.expr(env, k);
        }
        for a in &el.attrs {
            self.expr(env, &a.value);
        }
        for c in &el.children {
            match c {
                Child::Text(_) => {}
                Child::Element(e) => self.element(env, e),
                Child::Region(r) => self.region(env, r),
            }
        }
    }

    fn region(&mut self, env: &mut Vec<Abs>, r: &Region) {
        if !self.step() {
            return;
        }
        match r {
            Region::Value(e) => {
                self.expr(env, e);
            }
            Region::Element(e) => self.element(env, e),
            Region::Cond(c, a, b) => match self.expr(env, c).truthy() {
                Some(true) => self.region(env, a),
                Some(false) => self.region(env, b),
                None => {
                    self.region(env, a);
                    self.region(env, b);
                }
            },
            Region::And(c, a) => {
                if self.expr(env, c).truthy() != Some(false) {
                    self.region(env, a);
                }
            }
            Region::Or(c, a) => {
                if self.expr(env, c).truthy() != Some(true) {
                    self.region(env, a);
                }
            }
            Region::List(l) => {
                self.expr(env, &l.array);
                for s in [l.item, l.index].into_iter().flatten() {
                    env[s as usize] = Abs::Unknown;
                }
                for x in &l.lets {
                    let v = self.expr(env, &x.value);
                    env[x.local as usize] = v;
                }
                self.element(env, &l.body);
            }
        }
    }

    /// Explores a call with abstract arguments; returns the abstract
    /// result. Calls never recurse (validated), so this terminates.
    fn call(&mut self, f: u32, args: Vec<Abs>) -> Abs {
        let key = (
            f,
            format!(
                "{}|{}",
                self.context,
                args.iter().map(Abs::describe).collect::<Vec<_>>().join(",")
            ),
        );
        if let Some(v) = self.memo.get(&key) {
            return v.clone();
        }
        let func = &self.p.functions[f as usize];
        let mut env = self.env();
        let mut args = args.into_iter();
        for &p in &func.params {
            env[p as usize] = args.next().unwrap_or(Abs::Known(Value::Undefined));
        }
        let flows = self.stmts(&mut env, &func.body);
        let mut result = flows.ret;
        if flows.normal || flows.brk {
            let undefined = Abs::Known(Value::Undefined);
            result = Some(match result {
                None => undefined,
                Some(r) => Abs::join(r, undefined),
            });
        }
        // No path returns: every path throws (already recorded).
        let result = result.unwrap_or(Abs::Unknown);
        self.memo.insert(key, result.clone());
        result
    }

    fn stmts(&mut self, env: &mut Vec<Abs>, stmts: &[Stmt]) -> Flows {
        let mut flows = Flows {
            normal: true,
            ..Flows::default()
        };
        for s in stmts {
            if !self.step() {
                return flows;
            }
            match s {
                Stmt::Let(l) => {
                    let v = self.expr(env, &l.value);
                    env[l.local as usize] = v;
                }
                Stmt::If(c, t, e) => {
                    let branch = match self.expr(env, c).truthy() {
                        Some(true) => self.stmts(&mut env.clone(), t),
                        Some(false) => self.stmts(&mut env.clone(), e),
                        None => {
                            let mut a = self.stmts(&mut env.clone(), t);
                            a.merge(self.stmts(&mut env.clone(), e));
                            a
                        }
                    };
                    // Locals bound inside a branch are out of scope after
                    // it, so the code that follows continues from `env`.
                    flows.normal = branch.normal;
                    flows.brk |= branch.brk;
                    if let Some(r) = branch.ret {
                        flows.returned(r);
                    }
                }
                Stmt::Block(body) => {
                    let inner = self.stmts(env, body);
                    flows.normal = inner.normal || inner.brk;
                    if let Some(r) = inner.ret {
                        flows.returned(r);
                    }
                }
                Stmt::Break => {
                    flows.normal = false;
                    flows.brk = true;
                }
                Stmt::Return(e) => {
                    let v = self.expr(env, e);
                    flows.returned(v);
                    flows.normal = false;
                }
                Stmt::Unreachable(site) => {
                    self.reached.push(Reached {
                        site: *site,
                        context: self.context.clone(),
                    });
                    flows.normal = false;
                }
            }
            if !flows.normal {
                return flows;
            }
        }
        flows
    }

    /// Applies the runtime evaluator to known operands, held in locals 0..n
    /// of a scratch environment.
    fn concrete(&self, shape: Expr, values: Vec<Value>) -> Abs {
        let ev = Evaluator {
            consts: &self.consts,
            functions: &self.p.functions,
        };
        let mut env = Env {
            state: Default::default(),
            locals: values,
        };
        match ev.eval(&mut env, &shape) {
            Ok(v) => Abs::Known(v),
            Err(_) => Abs::Unknown,
        }
    }

    fn expr(&mut self, env: &mut Vec<Abs>, e: &Expr) -> Abs {
        if !self.step() {
            return Abs::Unknown;
        }
        let local = |i: u32| Box::new(Expr::Local(i));
        match e {
            Expr::Lit(l) => Abs::Known(l.to_value()),
            Expr::Const(i) => Abs::Known(self.consts[*i as usize].clone()),
            Expr::State(_) => Abs::Unknown,
            Expr::Local(i) => env[*i as usize].clone(),
            Expr::Array(items) => {
                let mut known = Vec::new();
                let mut all = true;
                for Item::Value(x) | Item::Spread(x) in items {
                    match self.expr(env, x) {
                        Abs::Known(v) => known.push(v),
                        _ => all = false,
                    }
                }
                if !all {
                    return Abs::Unknown;
                }
                let shape = Expr::Array(
                    items
                        .iter()
                        .enumerate()
                        .map(|(i, it)| match it {
                            Item::Value(_) => Item::Value(Expr::Local(i as u32)),
                            Item::Spread(_) => Item::Spread(Expr::Local(i as u32)),
                        })
                        .collect(),
                );
                self.concrete(shape, known)
            }
            Expr::Object(props) => {
                let mut out: Vec<(String, Abs)> = Vec::new();
                let mut spread = false;
                for p in props {
                    match p {
                        Prop::Value(k, x) => {
                            let v = self.expr(env, x);
                            out.retain(|(key, _)| key != k);
                            out.push((k.clone(), v));
                        }
                        Prop::Spread(x) => {
                            self.expr(env, x);
                            spread = true;
                        }
                    }
                }
                // A spread of an unknown object hides which keys exist.
                if spread {
                    Abs::Unknown
                } else {
                    Abs::Object(out)
                }
            }
            Expr::Member(x, key) => match self.expr(env, x) {
                Abs::Object(props) => match props.iter().rev().find(|(k, _)| k == key) {
                    Some((_, v)) => v.clone(),
                    // Absent own keys read Object.prototype or undefined;
                    // the runtime faults on the former.
                    None => Abs::Unknown,
                },
                Abs::Known(v) => member(&v, key).map_or(Abs::Unknown, Abs::Known),
                Abs::Unknown => Abs::Unknown,
            },
            Expr::Unary(op, x) => {
                let v = self.expr(env, x);
                match (op, v) {
                    (_, Abs::Known(v)) => self.concrete(Expr::Unary(*op, local(0)), vec![v]),
                    (UnOp::Not, Abs::Object(_)) => Abs::Known(Value::Bool(false)),
                    _ => Abs::Unknown,
                }
            }
            Expr::Index(a, b) | Expr::Binary(_, a, b) => {
                let x = self.expr(env, a);
                let y = self.expr(env, b);
                match (x, y) {
                    (Abs::Known(x), Abs::Known(y)) => {
                        let shape = match e {
                            Expr::Index(..) => Expr::Index(local(0), local(1)),
                            Expr::Binary(op, ..) => Expr::Binary(*op, local(0), local(1)),
                            _ => unreachable!("matched above"),
                        };
                        self.concrete(shape, vec![x, y])
                    }
                    _ => Abs::Unknown,
                }
            }
            Expr::Logical(op, a, b) => {
                let x = self.expr(env, a);
                let decided = match op {
                    LogOp::And => x.truthy().map(|t| !t),
                    LogOp::Or => x.truthy(),
                    LogOp::Nullish => x.nullish().map(|n| !n),
                };
                match decided {
                    Some(true) => x,
                    Some(false) => self.expr(env, b),
                    None => {
                        self.expr(env, b);
                        Abs::Unknown
                    }
                }
            }
            Expr::Cond(c, a, b) => match self.expr(env, c).truthy() {
                Some(true) => self.expr(env, a),
                Some(false) => self.expr(env, b),
                None => {
                    let x = self.expr(env, a);
                    let y = self.expr(env, b);
                    Abs::join(x, y)
                }
            },
            Expr::Template(quasis, xs) => {
                let mut known = Vec::new();
                for x in xs {
                    if let Some(v) = self.expr(env, x).known() {
                        known.push(v.clone());
                    }
                }
                if known.len() != xs.len() {
                    return Abs::Unknown;
                }
                let shape = Expr::Template(
                    quasis.clone(),
                    (0..xs.len() as u32).map(Expr::Local).collect(),
                );
                self.concrete(shape, known)
            }
            Expr::Map(cb) | Expr::Filter(cb) => {
                self.expr(env, &cb.array);
                let mut inner = env.clone();
                for s in [cb.item, cb.index].into_iter().flatten() {
                    inner[s as usize] = Abs::Unknown;
                }
                for l in &cb.lets {
                    let v = self.expr(&mut inner, &l.value);
                    inner[l.local as usize] = v;
                }
                self.expr(&mut inner, &cb.body);
                Abs::Unknown
            }
            Expr::Call(f, args) => {
                let mut values = Vec::with_capacity(args.len());
                for a in args {
                    values.push(self.expr(env, a));
                }
                self.call(*f, values)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::value::Lit;

    #[test]
    fn abstract_objects_keep_known_properties() {
        let o = Abs::Object(vec![
            ("type".into(), Abs::Known(Value::str("add"))),
            ("id".into(), Abs::Unknown),
        ]);
        assert_eq!(o.describe(), r#"{ type: "add", id: ? }"#);
        assert_eq!(o.truthy(), Some(true));
        assert!(
            Abs::join(Abs::Known(Value::Num(1.0)), Abs::Known(Value::Num(1.0)))
                .known()
                .is_some()
        );
        assert!(
            Abs::join(Abs::Known(Value::Num(1.0)), Abs::Known(Value::Num(2.0)))
                .known()
                .is_none()
        );
        assert!(matches!(
            Abs::Known(Lit::Null.to_value()).nullish(),
            Some(true)
        ));
    }
}
