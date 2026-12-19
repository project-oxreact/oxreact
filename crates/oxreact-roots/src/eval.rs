// SPDX-License-Identifier: MIT
//! Evaluates IR expressions with JavaScript semantics.

use std::rc::Rc;

use crate::ir::{BinOp, Callback, Expr, Function, Item, Let, LogOp, Prop, Stmt, UnOp};
use crate::value::{self, Value};

/// Arrays longer than this stop the root instead of exhausting memory.
pub const MAX_ARRAY: usize = 1 << 20;

/// A compiled root met a value its proof did not cover, where JavaScript
/// would have thrown or React would have reported an error. The runtime
/// stops the root rather than diverge silently.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fault(pub String);

impl std::fmt::Display for Fault {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "compiled root fault: {}", self.0)
    }
}

impl std::error::Error for Fault {}

pub(crate) fn fault<T>(msg: impl Into<String>) -> Result<T, Fault> {
    Err(Fault(msg.into()))
}

/// The values a closure sees: the state snapshot it was rendered with and
/// its locals.
#[derive(Clone, Debug)]
pub struct Env {
    pub state: Rc<Vec<Value>>,
    pub locals: Vec<Value>,
}

const OBJECT_PROTOTYPE: &[&str] = &[
    "constructor",
    "hasOwnProperty",
    "isPrototypeOf",
    "propertyIsEnumerable",
    "toLocaleString",
    "toString",
    "valueOf",
    "__proto__",
    "__defineGetter__",
    "__defineSetter__",
    "__lookupGetter__",
    "__lookupSetter__",
];

pub fn member(object: &Value, key: &str) -> Result<Value, Fault> {
    match object {
        Value::Str(s) if key == "length" => Ok(Value::Num(value::utf16_len(s) as f64)),
        Value::Array(items) if key == "length" => Ok(Value::Num(items.len() as f64)),
        Value::Object(props) => {
            if let Some((_, v)) = props.iter().rev().find(|(k, _)| k == key) {
                Ok(v.clone())
            } else if OBJECT_PROTOTYPE.contains(&key) {
                fault(format!("read of Object.prototype.{key}"))
            } else {
                Ok(Value::Undefined)
            }
        }
        Value::Undefined | Value::Null => fault(format!(
            "TypeError: cannot read {key:?} of {}",
            object.type_name()
        )),
        other => fault(format!(
            "unsupported member {key:?} of a {}",
            other.type_name()
        )),
    }
}

#[derive(Debug)]
pub struct Evaluator<'c> {
    pub consts: &'c [Value],
    pub functions: &'c [Function],
}

/// How a statement list ended.
#[derive(Debug)]
pub enum Flow {
    Normal,
    Break,
    Return(Value),
}

impl Evaluator<'_> {
    /// Calls a pure function: arguments bind its parameters (missing ones
    /// are undefined), and falling off the end returns undefined. Calls
    /// never recurse (validated), so each function's slots hold at most one
    /// activation.
    pub fn call(&self, env: &mut Env, f: u32, args: Vec<Value>) -> Result<Value, Fault> {
        let func = &self.functions[f as usize];
        let mut args = args.into_iter();
        for &p in &func.params {
            env.locals[p as usize] = args.next().unwrap_or(Value::Undefined);
        }
        match self.exec(env, &func.body)? {
            Flow::Return(v) => Ok(v),
            Flow::Normal => Ok(Value::Undefined),
            Flow::Break => fault("break outside a switch"),
        }
    }

    pub fn exec(&self, env: &mut Env, stmts: &[Stmt]) -> Result<Flow, Fault> {
        for s in stmts {
            let flow = match s {
                Stmt::Let(l) => {
                    let v = self.eval(env, &l.value)?;
                    env.locals[l.local as usize] = v;
                    Flow::Normal
                }
                Stmt::If(c, t, e) => {
                    let branch = if self.eval(env, c)?.truthy() { t } else { e };
                    self.exec(env, branch)?
                }
                Stmt::Block(body) => match self.exec(env, body)? {
                    Flow::Break => Flow::Normal,
                    other => other,
                },
                Stmt::Break => Flow::Break,
                Stmt::Return(e) => Flow::Return(self.eval(env, e)?),
                Stmt::Unreachable(site) => {
                    return fault(format!(
                        "reached throw site {site}, which the compiler proved unreachable"
                    ));
                }
            };
            if !matches!(flow, Flow::Normal) {
                return Ok(flow);
            }
        }
        Ok(Flow::Normal)
    }

    pub fn lets(&self, env: &mut Env, lets: &[Let]) -> Result<(), Fault> {
        for l in lets {
            let v = self.eval(env, &l.value)?;
            env.locals[l.local as usize] = v;
        }
        Ok(())
    }

    pub fn eval(&self, env: &mut Env, e: &Expr) -> Result<Value, Fault> {
        Ok(match e {
            Expr::Lit(l) => l.to_value(),
            Expr::State(i) => env.state[*i as usize].clone(),
            Expr::Const(i) => self.consts[*i as usize].clone(),
            Expr::Local(i) => env.locals[*i as usize].clone(),
            Expr::Array(items) => {
                let mut out = Vec::new();
                for item in items {
                    match item {
                        Item::Value(x) => out.push(self.eval(env, x)?),
                        Item::Spread(x) => match self.eval(env, x)? {
                            Value::Array(a) => out.extend(a.iter().cloned()),
                            other => return fault(format!("spread of a {}", other.type_name())),
                        },
                    }
                    if out.len() > MAX_ARRAY {
                        return fault("array too long");
                    }
                }
                Value::Array(Rc::new(out))
            }
            Expr::Object(props) => {
                let mut out: Vec<(String, Value)> = Vec::new();
                let mut put = |k: String, v: Value| {
                    if let Some(slot) = out.iter_mut().find(|(key, _)| *key == k) {
                        slot.1 = v;
                    } else {
                        out.push((k, v));
                    }
                };
                for p in props {
                    match p {
                        Prop::Value(k, x) => put(k.clone(), self.eval(env, x)?),
                        Prop::Spread(x) => match self.eval(env, x)? {
                            Value::Object(o) => {
                                for (k, v) in o.iter() {
                                    put(k.clone(), v.clone());
                                }
                            }
                            Value::Undefined | Value::Null => {}
                            other => {
                                return fault(format!("object spread of a {}", other.type_name()));
                            }
                        },
                    }
                }
                Value::Object(Rc::new(out))
            }
            Expr::Member(x, key) => {
                let object = self.eval(env, x)?;
                member(&object, key)?
            }
            Expr::Index(x, i) => {
                let object = self.eval(env, x)?;
                let index = self.eval(env, i)?;
                match (&object, &index) {
                    (Value::Array(items), Value::Num(n)) => {
                        if *n >= 0.0 && n.fract() == 0.0 && (*n as usize) < items.len() {
                            items[*n as usize].clone()
                        } else if n.fract() == 0.0 || n.is_nan() {
                            Value::Undefined
                        } else {
                            return fault("fractional array index");
                        }
                    }
                    (Value::Object(_), Value::Str(k)) => member(&object, k)?,
                    _ => {
                        return fault(format!(
                            "index of a {} by a {}",
                            object.type_name(),
                            index.type_name()
                        ));
                    }
                }
            }
            Expr::Unary(op, x) => {
                let v = self.eval(env, x)?;
                match op {
                    UnOp::Not => Value::Bool(!v.truthy()),
                    UnOp::Neg => Value::Num(-v.to_number()),
                    UnOp::Plus => Value::Num(v.to_number()),
                }
            }
            Expr::Binary(op, a, b) => {
                let a = self.eval(env, a)?;
                let b = self.eval(env, b)?;
                match op {
                    BinOp::Add => value::add(&a, &b),
                    BinOp::Sub => Value::Num(a.to_number() - b.to_number()),
                    BinOp::Mul => Value::Num(a.to_number() * b.to_number()),
                    BinOp::Div => Value::Num(a.to_number() / b.to_number()),
                    BinOp::Rem => Value::Num(a.to_number() % b.to_number()),
                    BinOp::Lt => Value::Bool(value::less_than(&a, &b) == Some(true)),
                    BinOp::Gt => Value::Bool(value::less_than(&b, &a) == Some(true)),
                    BinOp::Le => Value::Bool(value::less_than(&b, &a) == Some(false)),
                    BinOp::Ge => Value::Bool(value::less_than(&a, &b) == Some(false)),
                    BinOp::StrictEq => Value::Bool(a.strict_equals(&b)),
                    BinOp::StrictNe => Value::Bool(!a.strict_equals(&b)),
                }
            }
            Expr::Logical(op, a, b) => {
                let a = self.eval(env, a)?;
                let short = match op {
                    LogOp::And => !a.truthy(),
                    LogOp::Or => a.truthy(),
                    LogOp::Nullish => !a.is_nullish(),
                };
                if short { a } else { self.eval(env, b)? }
            }
            Expr::Cond(c, a, b) => {
                if self.eval(env, c)?.truthy() {
                    self.eval(env, a)?
                } else {
                    self.eval(env, b)?
                }
            }
            Expr::Template(quasis, exprs) => {
                let mut s = quasis[0].clone();
                for (x, q) in exprs.iter().zip(&quasis[1..]) {
                    s.push_str(&self.eval(env, x)?.to_js_string());
                    s.push_str(q);
                }
                Value::Str(s.into())
            }
            Expr::Map(cb) => {
                let items = self.array(env, cb)?;
                let mut out = Vec::with_capacity(items.len());
                for (i, item) in items.iter().enumerate() {
                    out.push(self.callback(env, cb, item, i)?);
                }
                Value::Array(Rc::new(out))
            }
            Expr::Filter(cb) => {
                let items = self.array(env, cb)?;
                let mut out = Vec::new();
                for (i, item) in items.iter().enumerate() {
                    if self.callback(env, cb, item, i)?.truthy() {
                        out.push(item.clone());
                    }
                }
                Value::Array(Rc::new(out))
            }
            Expr::Call(f, args) => {
                let mut values = Vec::with_capacity(args.len());
                for a in args {
                    values.push(self.eval(env, a)?);
                }
                self.call(env, *f, values)?
            }
        })
    }

    fn array(&self, env: &mut Env, cb: &Callback) -> Result<Rc<Vec<Value>>, Fault> {
        match self.eval(env, &cb.array)? {
            Value::Array(a) => Ok(a),
            other => fault(format!("array method on a {}", other.type_name())),
        }
    }

    fn callback(
        &self,
        env: &mut Env,
        cb: &Callback,
        item: &Value,
        index: usize,
    ) -> Result<Value, Fault> {
        if let Some(l) = cb.item {
            env.locals[l as usize] = item.clone();
        }
        if let Some(l) = cb.index {
            env.locals[l as usize] = Value::Num(index as f64);
        }
        self.lets(env, &cb.lets)?;
        self.eval(env, &cb.body)
    }
}
