// SPDX-License-Identifier: MIT
//! Second pass: a bounded abstract interpreter over the oxc AST. Each
//! expression is analyzed once, bottom-up, to one of
//!
//! - `Known(v)`: evaluating it always yields the primitive `v`, never
//!   throws and has no observable effect, at every execution;
//! - `Table(t)`: it yields a fresh object or array, or a never-escaping
//!   `const` alias of one, whose own properties are known primitives;
//! - `Unknown`: anything else, with the leaf cause recorded once.
//!
//! Only maximal `Known` expressions become folds. Nothing here executes the
//! program or consults the build machine's environment.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::rc::Rc;

use oxc_ast::AstKind;
use oxc_ast::ast::{
    ArrayExpression, ArrayExpressionElement, AssignmentExpression, AssignmentTarget,
    BindingPattern, CallExpression, ComputedMemberExpression, Expression, ExpressionStatement,
    ForOfStatement, IdentifierReference, IfStatement, NewExpression, ObjectExpression,
    ObjectPropertyKind, PropertyKey, PropertyKind, SimpleAssignmentTarget, SpreadElement,
    StaticMemberExpression, TaggedTemplateExpression, TemplateLiteral, VariableDeclarator,
    YieldExpression,
};
use oxc_ast_visit::{Visit, walk};
use oxc_span::{GetSpan, Span};
use oxc_syntax::operator::{BinaryOperator, LogicalOperator, UnaryOperator};

use super::Budget;
use super::collect::{Facts, is_owner};
use super::value::{self, Value};

/// Own properties of an object or array whose identity cannot be observed.
#[derive(Debug, Default)]
pub(super) struct Table {
    pub props: BTreeMap<String, Value>,
    pub array: bool,
}

#[derive(Clone, Debug)]
pub(super) enum Abs {
    Known(Value),
    Table(Rc<Table>),
    Unknown,
}

pub(super) struct RawFold {
    pub span: Span,
    pub value: Value,
    pub kind: &'static str,
    /// Why the fold must not be rewritten, if it must not.
    pub keep: Option<&'static str>,
    /// Exact replacement text, with separating spaces or parentheses.
    pub replacement: String,
}

pub(super) struct RawBranch {
    pub span: Span,
    pub kind: &'static str,
    pub taken: bool,
}

pub(super) struct RawBinding {
    pub name: String,
    pub span: Span,
    pub value: &'static str,
    pub reason: Option<&'static str>,
}

pub(super) struct Eval<'s> {
    source: &'s str,
    budget: &'s Budget,
    facts: &'s Facts,
    owners: Vec<Span>,
    /// Saved `sensitive` counts of enclosing owners.
    saved: Vec<u32>,
    /// Inside a callee, tag, iterable or destructuring source: engines print
    /// that source text in error messages, so folds there stay unrewritten.
    sensitive: u32,
    depth: u32,
    pub nodes: u64,
    values: HashMap<String, Abs>,
    pub statement_starts: HashSet<u32>,
    pub folds: Vec<RawFold>,
    pub causes: Vec<(Span, &'static str)>,
    pub branches: Vec<RawBranch>,
    pub bindings: Vec<RawBinding>,
    pub trivial: u64,
    pub exhausted: Vec<&'static str>,
}

impl<'s> Eval<'s> {
    pub(super) fn new(source: &'s str, budget: &'s Budget, facts: &'s Facts) -> Self {
        Self {
            source,
            budget,
            facts,
            owners: Vec::new(),
            saved: Vec::new(),
            sensitive: 0,
            depth: 0,
            nodes: 0,
            values: HashMap::new(),
            statement_starts: HashSet::new(),
            folds: Vec::new(),
            causes: Vec::new(),
            branches: Vec::new(),
            bindings: Vec::new(),
            trivial: 0,
            exhausted: Vec::new(),
        }
    }

    fn exhaust(&mut self, why: &'static str) {
        if !self.exhausted.contains(&why) {
            self.exhausted.push(why);
        }
    }

    fn cause(&mut self, span: Span, why: &'static str) -> Abs {
        self.causes.push((span, why));
        Abs::Unknown
    }

    fn string(&mut self, span: Span, s: String) -> Abs {
        if value::utf16_len(&s) > self.budget.max_string_units {
            self.exhaust("string");
            return self.cause(span, "budget-string");
        }
        Abs::Known(Value::String(s))
    }

    /// Analyze one expression. A `Known` result discards whatever was noted
    /// inside it: those parts are either replaced with it or never run.
    pub(super) fn expr(&mut self, e: &Expression<'_>) -> Abs {
        self.nodes += 1;
        if self.nodes > self.budget.max_nodes {
            self.exhaust("nodes");
            return Abs::Unknown;
        }
        if self.depth >= self.budget.max_depth {
            self.exhaust("depth");
            return self.cause(e.span(), "budget-depth");
        }
        let mark = (
            self.folds.len(),
            self.causes.len(),
            self.branches.len(),
            self.bindings.len(),
        );
        self.depth += 1;
        let result = self.analyze(e);
        self.depth -= 1;
        if matches!(result, Abs::Known(_)) {
            self.folds.truncate(mark.0);
            self.causes.truncate(mark.1);
            self.branches.truncate(mark.2);
            self.bindings.truncate(mark.3);
        }
        result
    }

    /// Note `e` as a fold if it is known and worth replacing.
    pub(super) fn record(&mut self, e: &Expression<'_>, abs: &Abs) {
        let Abs::Known(v) = abs else { return };
        if is_trivial(e) {
            self.trivial += 1;
            return;
        }
        let span = e.span();
        let literal = value::literal(v);
        let original = &self.source[span.start as usize..span.end as usize];
        if original == literal {
            return;
        }
        if self.folds.len() >= self.budget.max_folds {
            self.exhaust("folds");
            return;
        }
        let replacement = self.replacement(span, &literal);
        let keep = if self.sensitive > 0 {
            Some("error-text")
        } else if self.statement_starts.contains(&span.start) && replacement.starts_with('(') {
            Some("statement-start")
        } else {
            None
        };
        let inner = e.without_parentheses();
        let kind = match inner {
            Expression::Identifier(_) => "binding",
            Expression::StaticMemberExpression(_) | Expression::ComputedMemberExpression(_) => {
                "member"
            }
            Expression::TemplateLiteral(_) => "template",
            Expression::ConditionalExpression(_) | Expression::LogicalExpression(_) => "branch",
            _ => "expression",
        };
        self.folds.push(RawFold {
            span,
            value: v.clone(),
            kind,
            keep,
            replacement,
        });
    }

    /// Literal text that is valid where `span` was: separated from adjacent
    /// identifier characters, and never `3.x` (a numeric literal swallows
    /// the dot).
    fn replacement(&self, span: Span, literal: &str) -> String {
        let bytes = self.source.as_bytes();
        let before = span.start.checked_sub(1).map(|i| bytes[i as usize]);
        let after = bytes.get(span.end as usize).copied();
        let mut text = literal.to_owned();
        if after == Some(b'.') && text.starts_with(|c: char| c.is_ascii_digit()) {
            text = format!("({text})");
        }
        if before.is_some_and(is_ident_byte)
            && text.starts_with(|c: char| c.is_ascii_alphanumeric())
        {
            text.insert(0, ' ');
        }
        if after.is_some_and(is_ident_byte) && text.ends_with(|c: char| c.is_ascii_alphanumeric()) {
            text.push(' ');
        }
        text
    }

    fn analyze(&mut self, e: &Expression<'_>) -> Abs {
        match e {
            Expression::BooleanLiteral(b) => Abs::Known(Value::Bool(b.value)),
            Expression::NullLiteral(_) => Abs::Known(Value::Null),
            Expression::NumericLiteral(n) => Abs::Known(Value::Number(n.value)),
            Expression::StringLiteral(s) => match s.value.as_str() {
                // Literals are already in the output: no size budget.
                Some(text) => Abs::Known(Value::String(text.to_owned())),
                None => self.cause(s.span, "lone-surrogate"),
            },
            Expression::BigIntLiteral(b) => self.cause(b.span, "bigint"),
            Expression::TemplateLiteral(t) => self.template(t),
            Expression::Identifier(id) => self.identifier(id),
            Expression::ParenthesizedExpression(p) => self.expr(&p.expression),
            Expression::UnaryExpression(u) => {
                if u.operator == UnaryOperator::Delete {
                    // The operand is a reference: never replace it.
                    let _ = self.expr(&u.argument);
                    return self.cause(u.span, "delete");
                }
                let arg = self.expr(&u.argument);
                let out = unary(u.operator, &arg);
                match out {
                    Ok(v) => Abs::Known(v),
                    Err(why) => {
                        self.record(&u.argument, &arg);
                        if let Some(why) = why {
                            self.cause(u.span, why)
                        } else {
                            Abs::Unknown
                        }
                    }
                }
            }
            Expression::BinaryExpression(b) => {
                let left = self.expr(&b.left);
                let right = self.expr(&b.right);
                let out = match (&left, &right) {
                    (Abs::Known(l), Abs::Known(r)) => binary(b.operator, l, r).map_err(Some),
                    (Abs::Table(_), _) | (_, Abs::Table(_))
                        if !matches!((&left, &right), (Abs::Unknown, _) | (_, Abs::Unknown)) =>
                    {
                        Err(Some("prototype-dependent"))
                    }
                    _ => Err(None),
                };
                match out {
                    Ok(Value::String(s)) => self.string(b.span, s),
                    Ok(v) => Abs::Known(v),
                    Err(why) => {
                        self.record(&b.left, &left);
                        self.record(&b.right, &right);
                        if let Some(why) = why {
                            self.cause(b.span, why)
                        } else {
                            Abs::Unknown
                        }
                    }
                }
            }
            Expression::LogicalExpression(l) => {
                let left = self.expr(&l.left);
                let right = self.expr(&l.right);
                let pick_left = match (&left, l.operator) {
                    (Abs::Known(v), LogicalOperator::Or) => Some(value::to_boolean(v)),
                    (Abs::Known(v), LogicalOperator::And) => Some(!value::to_boolean(v)),
                    (Abs::Known(v), LogicalOperator::Coalesce) => {
                        Some(!matches!(v, Value::Null | Value::Undefined))
                    }
                    (Abs::Table(_), LogicalOperator::Or | LogicalOperator::Coalesce) => Some(true),
                    (Abs::Table(_), LogicalOperator::And) => Some(false),
                    (Abs::Unknown, _) => None,
                };
                let out = match pick_left {
                    Some(true) => left.clone(),
                    Some(false) => right.clone(),
                    None => Abs::Unknown,
                };
                if !matches!(out, Abs::Known(_)) {
                    self.record(&l.left, &left);
                    self.record(&l.right, &right);
                }
                out
            }
            Expression::ConditionalExpression(c) => {
                let test = self.expr(&c.test);
                let consequent = self.expr(&c.consequent);
                let alternate = self.expr(&c.alternate);
                let taken = match &test {
                    Abs::Known(v) => Some(value::to_boolean(v)),
                    Abs::Table(_) => Some(true),
                    Abs::Unknown => None,
                };
                let out = match taken {
                    Some(true) => consequent.clone(),
                    Some(false) => alternate.clone(),
                    None => Abs::Unknown,
                };
                if !matches!(out, Abs::Known(_)) {
                    self.record(&c.test, &test);
                    self.record(&c.consequent, &consequent);
                    self.record(&c.alternate, &alternate);
                    if let Some(taken) = taken {
                        self.branches.push(RawBranch {
                            span: c.span,
                            kind: "conditional",
                            taken,
                        });
                    }
                }
                out
            }
            Expression::SequenceExpression(s) => {
                let parts: Vec<Abs> = s.expressions.iter().map(|x| self.expr(x)).collect();
                if parts.iter().all(|p| !matches!(p, Abs::Unknown)) {
                    return parts.last().cloned().unwrap_or(Abs::Unknown);
                }
                for (x, p) in s.expressions.iter().zip(&parts) {
                    self.record(x, p);
                }
                Abs::Unknown
            }
            Expression::StaticMemberExpression(m) if !m.optional => self.static_member(m),
            Expression::ComputedMemberExpression(m) if !m.optional => self.computed_member(m),
            Expression::ObjectExpression(o) => self.object(o),
            Expression::ArrayExpression(a) => self.array(a),
            other => {
                let why = match other {
                    Expression::RegExpLiteral(_)
                    | Expression::ArrowFunctionExpression(_)
                    | Expression::FunctionExpression(_)
                    | Expression::ClassExpression(_) => "allocation",
                    Expression::AssignmentExpression(_) => "assignment",
                    Expression::UpdateExpression(_) => "update",
                    Expression::AwaitExpression(_) => "await",
                    Expression::YieldExpression(_) => "yield",
                    Expression::CallExpression(c)
                        if c.callee.without_parentheses().is_specific_id("eval") =>
                    {
                        "eval"
                    }
                    Expression::CallExpression(_) => "call",
                    Expression::NewExpression(_) => "new",
                    Expression::TaggedTemplateExpression(_) => "tagged-template",
                    Expression::ImportExpression(_) => "dynamic-import",
                    Expression::ChainExpression(_) => "optional-chain",
                    Expression::ThisExpression(_) => "this",
                    Expression::Super(_) => "super",
                    Expression::ImportMeta(_) => "import-meta",
                    Expression::NewTarget(_) => "new-target",
                    Expression::PrivateFieldExpression(_) => "private-field",
                    Expression::PrivateInExpression(_) => "private-in",
                    _ => "unsupported-syntax",
                };
                self.cause(other.span(), why);
                walk::walk_expression(self, other);
                Abs::Unknown
            }
        }
    }

    fn template(&mut self, t: &TemplateLiteral<'_>) -> Abs {
        let parts: Vec<Abs> = t.expressions.iter().map(|x| self.expr(x)).collect();
        let mut out = String::new();
        let mut failed = None;
        for (i, quasi) in t.quasis.iter().enumerate() {
            match quasi.value.cooked.as_ref().and_then(|c| c.as_str()) {
                Some(text) => out.push_str(text),
                None => failed = failed.or(Some(Some("lone-surrogate"))),
            }
            match parts.get(i) {
                Some(Abs::Known(v)) => out.push_str(&value::to_js_string(v)),
                Some(Abs::Table(_)) => failed = failed.or(Some(Some("prototype-dependent"))),
                Some(Abs::Unknown) => failed = failed.or(Some(None)),
                None => {}
            }
        }
        match failed {
            None => self.string(t.span, out),
            Some(why) => {
                for (x, p) in t.expressions.iter().zip(&parts) {
                    self.record(x, p);
                }
                if let Some(why) = why {
                    self.cause(t.span, why)
                } else {
                    Abs::Unknown
                }
            }
        }
    }

    fn identifier(&mut self, id: &IdentifierReference<'_>) -> Abs {
        let name = id.name.as_str();
        if self.facts.dynamic_scope {
            return self.cause(id.span, "dynamic-scope");
        }
        let info = self.facts.names.get(name);
        let Some(info) = info.filter(|i| i.declared > 0) else {
            // No declaration anywhere in this source. The three value
            // properties of the global object are non-writable and
            // non-configurable; every other global is ambient state.
            return match name {
                "undefined" => Abs::Known(Value::Undefined),
                "NaN" => Abs::Known(Value::Number(f64::NAN)),
                "Infinity" => Abs::Known(Value::Number(f64::INFINITY)),
                _ => self.cause(id.span, "global-read"),
            };
        };
        if info.declared > 1 {
            return self.cause(id.span, "binding-shadowed");
        }
        let Some(decl) = info.decl else {
            return self.cause(id.span, info.rejected.unwrap_or("binding-not-const"));
        };
        if info.written {
            return self.cause(id.span, "binding-written");
        }
        if self.owners.last() != Some(&decl.owner) {
            return self.cause(id.span, "binding-capture");
        }
        if id.span.start < decl.span.end
            || id.span.end > decl.container.end
            || id.span.start < decl.container.start
        {
            return self.cause(id.span, "binding-order");
        }
        match self.values.get(name) {
            Some(abs) => abs.clone(),
            None => self.cause(id.span, "binding-unknown-init"),
        }
    }

    fn static_member(&mut self, m: &StaticMemberExpression<'_>) -> Abs {
        let object = self.expr(&m.object);
        let out = self.property(m.span, &object, m.property.name.as_str());
        if !matches!(out, Abs::Known(_)) {
            self.record(&m.object, &object);
        }
        out
    }

    fn computed_member(&mut self, m: &ComputedMemberExpression<'_>) -> Abs {
        let object = self.expr(&m.object);
        let key = self.expr(&m.expression);
        let out = match (&object, &key) {
            (Abs::Unknown, _) | (_, Abs::Unknown) => Abs::Unknown,
            (_, Abs::Table(_)) => self.cause(m.span, "prototype-dependent"),
            (_, Abs::Known(k)) => {
                let k = value::to_js_string(k);
                self.property(m.span, &object, &k)
            }
        };
        if !matches!(out, Abs::Known(_)) {
            self.record(&m.object, &object);
            self.record(&m.expression, &key);
        }
        out
    }

    /// [[Get]] of an own property, or `Unknown` when the prototype chain,
    /// a getter or a throw could be involved.
    fn property(&mut self, span: Span, object: &Abs, key: &str) -> Abs {
        match object {
            Abs::Unknown => Abs::Unknown,
            Abs::Table(t) => match t.props.get(key) {
                Some(v) => Abs::Known(v.clone()),
                None if t.array && key == "length" => {
                    #[allow(clippy::cast_precision_loss)]
                    let n = t.props.len() as f64;
                    Abs::Known(Value::Number(n))
                }
                None => self.cause(span, "prototype-dependent"),
            },
            Abs::Known(Value::String(s)) => {
                let units: Vec<u16> = s.encode_utf16().collect();
                if key == "length" {
                    #[allow(clippy::cast_precision_loss)]
                    return Abs::Known(Value::Number(units.len() as f64));
                }
                match key.parse::<u32>() {
                    Ok(i) if i.to_string() == key && (i as usize) < units.len() => {
                        match String::from_utf16(&units[i as usize..=i as usize]) {
                            Ok(c) => Abs::Known(Value::String(c)),
                            Err(_) => self.cause(span, "lone-surrogate"),
                        }
                    }
                    _ => self.cause(span, "prototype-dependent"),
                }
            }
            Abs::Known(Value::Null | Value::Undefined) => self.cause(span, "throws"),
            Abs::Known(_) => self.cause(span, "prototype-dependent"),
        }
    }

    fn object(&mut self, o: &ObjectExpression<'_>) -> Abs {
        let mut table = Table::default();
        let mut ok = true;
        let mut seen: Vec<(&Expression<'_>, Abs)> = Vec::new();
        for property in &o.properties {
            let ObjectPropertyKind::ObjectProperty(p) = property else {
                ok = false;
                if let ObjectPropertyKind::SpreadProperty(s) = property {
                    self.visit_spread_element(s);
                }
                continue;
            };
            let key = match &p.key {
                PropertyKey::StaticIdentifier(id) => Some(id.name.as_str().to_owned()),
                PropertyKey::PrivateIdentifier(_) => None,
                key => {
                    let x = key
                        .as_expression()
                        .expect("non-private keys are expressions");
                    if p.computed {
                        let k = self.expr(x);
                        let text = match &k {
                            Abs::Known(v) => Some(value::to_js_string(v)),
                            _ => None,
                        };
                        seen.push((x, k));
                        text
                    } else {
                        match x {
                            Expression::StringLiteral(s) => s.value.as_str().map(str::to_owned),
                            Expression::NumericLiteral(n) => Some(value::number_to_string(n.value)),
                            _ => None,
                        }
                    }
                }
            };
            if p.kind != PropertyKind::Init || p.method {
                ok = false;
                self.visit_expression(&p.value);
                continue;
            }
            let v = self.expr(&p.value);
            match (key, &v) {
                (Some(k), Abs::Known(value))
                    if !(k == "__proto__" && !p.computed && !p.shorthand) =>
                {
                    table.props.insert(k, value.clone());
                }
                _ => ok = false,
            }
            // `{X}` cannot become `{5}`: a shorthand value stays a name.
            if !p.shorthand {
                seen.push((&p.value, v));
            }
        }
        for (x, abs) in &seen {
            self.record(x, abs);
        }
        if ok {
            Abs::Table(Rc::new(table))
        } else {
            self.cause(o.span, "allocation")
        }
    }

    fn array(&mut self, a: &ArrayExpression<'_>) -> Abs {
        let mut table = Table {
            array: true,
            ..Table::default()
        };
        let mut ok = true;
        for (i, element) in a.elements.iter().enumerate() {
            match element {
                ArrayExpressionElement::SpreadElement(s) => {
                    ok = false;
                    self.visit_spread_element(s);
                }
                ArrayExpressionElement::Elision(_) => ok = false,
                element => {
                    let x = element
                        .as_expression()
                        .expect("other elements are expressions");
                    let v = self.expr(x);
                    match &v {
                        Abs::Known(value) => {
                            table.props.insert(i.to_string(), value.clone());
                        }
                        _ => ok = false,
                    }
                    self.record(x, &v);
                }
            }
        }
        if ok {
            Abs::Table(Rc::new(table))
        } else {
            self.cause(a.span, "allocation")
        }
    }

    /// Visit `e` as a source whose text engines may quote in an error.
    fn sensitive_expression(&mut self, e: &Expression<'_>) {
        self.sensitive += 1;
        self.visit_expression(e);
        self.sensitive -= 1;
    }
}

fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'$' || b == b'\\' || b >= 0x80
}

/// Literals and the minifier idioms for them (`!0`, `void 0`, `-1`, `1/0`):
/// folding them is never worth a report entry.
fn is_trivial(e: &Expression<'_>) -> bool {
    match e {
        Expression::BooleanLiteral(_)
        | Expression::NullLiteral(_)
        | Expression::NumericLiteral(_)
        | Expression::StringLiteral(_) => true,
        Expression::Identifier(id) => matches!(id.name.as_str(), "undefined" | "NaN" | "Infinity"),
        Expression::TemplateLiteral(t) => t.expressions.is_empty(),
        Expression::ParenthesizedExpression(p) => is_trivial(&p.expression),
        Expression::UnaryExpression(u) => {
            u.operator != UnaryOperator::Delete && is_trivial(&u.argument)
        }
        Expression::BinaryExpression(b) => {
            b.operator == BinaryOperator::Division
                && matches!(b.left, Expression::NumericLiteral(_))
                && matches!(&b.right, Expression::NumericLiteral(n) if n.value == 0.0)
        }
        _ => false,
    }
}

/// `Err(None)` propagates an unknown operand; `Err(Some(cause))` names why a
/// known operand still cannot fold.
fn unary(op: UnaryOperator, arg: &Abs) -> Result<Value, Option<&'static str>> {
    let v = match arg {
        Abs::Unknown => return Err(None),
        Abs::Table(_) => {
            return match op {
                UnaryOperator::Typeof => Ok(Value::String("object".into())),
                UnaryOperator::Void => Ok(Value::Undefined),
                UnaryOperator::LogicalNot => Ok(Value::Bool(false)),
                _ => Err(Some("prototype-dependent")),
            };
        }
        Abs::Known(v) => v,
    };
    let number = || value::to_number(v).ok_or(Some("number-parse"));
    Ok(match op {
        UnaryOperator::UnaryNegation => Value::Number(-number()?),
        UnaryOperator::UnaryPlus => Value::Number(number()?),
        UnaryOperator::LogicalNot => Value::Bool(!value::to_boolean(v)),
        UnaryOperator::BitwiseNot => Value::Number(f64::from(!value::to_int32(number()?))),
        UnaryOperator::Typeof => Value::String(v.type_of().into()),
        UnaryOperator::Void => Value::Undefined,
        UnaryOperator::Delete => return Err(Some("delete")),
    })
}

fn binary(op: BinaryOperator, l: &Value, r: &Value) -> Result<Value, &'static str> {
    use BinaryOperator as B;
    let num = |v: &Value| value::to_number(v).ok_or("number-parse");
    Ok(match op {
        B::Addition => {
            if matches!(l, Value::String(_)) || matches!(r, Value::String(_)) {
                Value::String(value::to_js_string(l) + &value::to_js_string(r))
            } else {
                Value::Number(num(l)? + num(r)?)
            }
        }
        B::Subtraction => Value::Number(num(l)? - num(r)?),
        B::Multiplication => Value::Number(num(l)? * num(r)?),
        B::Division => Value::Number(num(l)? / num(r)?),
        B::Remainder => Value::Number(num(l)? % num(r)?),
        B::Exponential => {
            Value::Number(value::exponentiate(num(l)?, num(r)?).ok_or("pow-inexact")?)
        }
        B::ShiftLeft => Value::Number(f64::from(
            value::to_int32(num(l)?).wrapping_shl(value::to_uint32(num(r)?) & 31),
        )),
        B::ShiftRight => Value::Number(f64::from(
            value::to_int32(num(l)?) >> (value::to_uint32(num(r)?) & 31),
        )),
        B::ShiftRightZeroFill => Value::Number(f64::from(
            value::to_uint32(num(l)?) >> (value::to_uint32(num(r)?) & 31),
        )),
        B::BitwiseOR => Value::Number(f64::from(
            value::to_int32(num(l)?) | value::to_int32(num(r)?),
        )),
        B::BitwiseXOR => Value::Number(f64::from(
            value::to_int32(num(l)?) ^ value::to_int32(num(r)?),
        )),
        B::BitwiseAnd => Value::Number(f64::from(
            value::to_int32(num(l)?) & value::to_int32(num(r)?),
        )),
        B::StrictEquality => Value::Bool(value::strict_equals(l, r)),
        B::StrictInequality => Value::Bool(!value::strict_equals(l, r)),
        B::Equality => Value::Bool(value::loose_equals(l, r).ok_or("number-parse")?),
        B::Inequality => Value::Bool(!value::loose_equals(l, r).ok_or("number-parse")?),
        B::LessThan => Value::Bool(value::less_than(l, r).ok_or("number-parse")? == Some(true)),
        B::GreaterThan => Value::Bool(value::less_than(r, l).ok_or("number-parse")? == Some(true)),
        B::LessEqualThan => {
            Value::Bool(value::less_than(r, l).ok_or("number-parse")? == Some(false))
        }
        B::GreaterEqualThan => {
            Value::Bool(value::less_than(l, r).ok_or("number-parse")? == Some(false))
        }
        // A primitive right operand makes both throw a TypeError.
        B::In | B::Instanceof => return Err("throws"),
    })
}

impl<'a> Visit<'a> for Eval<'_> {
    fn enter_node(&mut self, kind: AstKind<'a>) {
        if is_owner(&kind) {
            self.owners.push(kind.span());
            self.saved.push(self.sensitive);
            self.sensitive = 0;
        }
    }

    fn leave_node(&mut self, kind: AstKind<'a>) {
        if is_owner(&kind) {
            self.owners.pop();
            self.sensitive = self.saved.pop().unwrap_or(0);
        }
    }

    fn visit_expression(&mut self, it: &Expression<'a>) {
        let abs = self.expr(it);
        self.record(it, &abs);
    }

    fn visit_expression_statement(&mut self, it: &ExpressionStatement<'a>) {
        // A folded statement-level value is unused, and a string there could
        // become a directive. Only its parts are candidates.
        self.statement_starts.insert(it.span.start);
        let _ = self.expr(&it.expression);
    }

    fn visit_if_statement(&mut self, it: &IfStatement<'a>) {
        let test = self.expr(&it.test);
        self.record(&it.test, &test);
        let taken = match &test {
            Abs::Known(v) => Some(value::to_boolean(v)),
            Abs::Table(_) => Some(true),
            Abs::Unknown => None,
        };
        if let Some(taken) = taken {
            self.branches.push(RawBranch {
                span: it.span,
                kind: "if",
                taken,
            });
        }
        self.visit_statement(&it.consequent);
        if let Some(alternate) = &it.alternate {
            self.visit_statement(alternate);
        }
    }

    fn visit_variable_declarator(&mut self, it: &VariableDeclarator<'a>) {
        self.visit_binding_pattern(&it.id);
        let Some(init) = &it.init else { return };
        let pattern = !matches!(it.id, BindingPattern::BindingIdentifier(_));
        if pattern {
            self.sensitive += 1;
        }
        let abs = self.expr(init);
        self.record(init, &abs);
        if pattern {
            self.sensitive -= 1;
        }
        let BindingPattern::BindingIdentifier(id) = &it.id else {
            return;
        };
        let name = id.name.as_str();
        let Some(info) = self.facts.names.get(name) else {
            return;
        };
        let is_decl = info.decl.is_some_and(|d| d.span == it.span);
        if !is_decl && info.rejected.is_none() {
            return;
        }
        let shape = match &abs {
            Abs::Known(_) => "primitive",
            Abs::Table(t) if t.array => "array",
            Abs::Table(_) => "object",
            Abs::Unknown => "unknown",
        };
        let reason = if info.rejected.is_some() && !is_decl {
            info.rejected
        } else if self.facts.dynamic_scope {
            Some("dynamic-scope")
        } else if info.declared > 1 {
            Some("binding-shadowed")
        } else if info.written {
            Some("binding-written")
        } else if matches!(abs, Abs::Table(_)) && info.escaped {
            Some("binding-escaped")
        } else if matches!(abs, Abs::Unknown) {
            Some("binding-unknown-init")
        } else {
            None
        };
        if reason.is_none() {
            self.values.insert(name.to_owned(), abs);
        }
        if shape != "unknown" || is_decl {
            self.bindings.push(RawBinding {
                name: name.to_owned(),
                span: it.span,
                value: shape,
                reason,
            });
        }
    }

    fn visit_simple_assignment_target(&mut self, it: &SimpleAssignmentTarget<'a>) {
        match it {
            SimpleAssignmentTarget::AssignmentTargetIdentifier(_) => {}
            SimpleAssignmentTarget::StaticMemberExpression(m) => {
                let _ = self.expr(&m.object);
            }
            SimpleAssignmentTarget::ComputedMemberExpression(m) => {
                let _ = self.expr(&m.object);
                self.visit_expression(&m.expression);
            }
            other => walk::walk_simple_assignment_target(self, other),
        }
    }

    fn visit_assignment_expression(&mut self, it: &AssignmentExpression<'a>) {
        self.visit_assignment_target(&it.left);
        if matches!(
            it.left,
            AssignmentTarget::ArrayAssignmentTarget(_)
                | AssignmentTarget::ObjectAssignmentTarget(_)
        ) {
            self.sensitive_expression(&it.right);
        } else {
            self.visit_expression(&it.right);
        }
    }

    fn visit_call_expression(&mut self, it: &CallExpression<'a>) {
        self.sensitive_expression(&it.callee);
        for argument in &it.arguments {
            self.visit_argument(argument);
        }
    }

    fn visit_new_expression(&mut self, it: &NewExpression<'a>) {
        self.sensitive_expression(&it.callee);
        for argument in &it.arguments {
            self.visit_argument(argument);
        }
    }

    fn visit_tagged_template_expression(&mut self, it: &TaggedTemplateExpression<'a>) {
        self.sensitive_expression(&it.tag);
        // The template object is cached per site and exposes raw strings:
        // keep the template, fold only inside its substitutions.
        for e in &it.quasi.expressions {
            self.visit_expression(e);
        }
    }

    fn visit_spread_element(&mut self, it: &SpreadElement<'a>) {
        self.sensitive_expression(&it.argument);
    }

    fn visit_for_of_statement(&mut self, it: &ForOfStatement<'a>) {
        self.visit_for_statement_left(&it.left);
        self.sensitive_expression(&it.right);
        self.visit_statement(&it.body);
    }

    fn visit_yield_expression(&mut self, it: &YieldExpression<'a>) {
        if let Some(argument) = &it.argument {
            if it.delegate {
                self.sensitive_expression(argument);
            } else {
                self.visit_expression(argument);
            }
        }
    }
}
