// SPDX-License-Identifier: MIT
//! Second pass: a bounded abstract interpreter over the oxc AST. Each
//! expression is analyzed bottom-up to one of
//!
//! - `Known(v)`: evaluating it always yields the primitive `v`, never
//!   throws and has no observable effect, at every execution;
//! - `Table(t, pure)`: it yields a fresh object or array, or a
//!   never-escaping `const` alias of one, with some own properties known;
//!   `pure` when evaluating the expression ran no code and cannot throw;
//! - `Unknown`: anything else, with the leaf cause recorded once.
//!
//! Statements are interpreted in order with a flow state: the known values
//! of `let`, `var` and parameters that no other function can read or write.
//! Branches merge by keeping only values both sides agree on. Loops either
//! run abstractly to a known exit within a budget or forget every value
//! they write. Only maximal `Known` expressions become folds. Nothing here
//! executes the program or consults the build machine's environment.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::rc::Rc;

use oxc_ast::AstKind;
use oxc_ast::ast::{
    ArrayExpression, ArrayExpressionElement, ArrowFunctionBody, ArrowFunctionExpression,
    AssignmentExpression, AssignmentTarget, BindingPattern, CallExpression, Class, ClassElement,
    ComputedMemberExpression, Declaration, DoWhileStatement, ExportDefaultDeclarationKind,
    Expression, ExpressionStatement, ForInStatement, ForOfStatement, ForStatement, Function,
    FunctionBody, FunctionType, IdentifierReference, IfStatement, LabeledStatement, NewExpression,
    ObjectExpression, ObjectPropertyKind, PropertyKey, PropertyKind, SimpleAssignmentTarget,
    SpreadElement, Statement, StaticMemberExpression, SwitchStatement, TaggedTemplateExpression,
    TemplateLiteral, TryStatement, UpdateExpression, VariableDeclarationKind, VariableDeclarator,
    WhileStatement, YieldExpression,
};
use oxc_ast_visit::{Visit, walk};
use oxc_span::{GetSpan, Span};
use oxc_syntax::operator::{
    AssignmentOperator, BinaryOperator, LogicalOperator, UnaryOperator, UpdateOperator,
};
use oxc_syntax::scope::ScopeFlags;

use super::collect::{BindingId, Decl, Facts, LocalKind, is_container, is_owner, key};
use super::value::{self, Value};
use super::{Budget, Passes};

/// Own properties of an object or array whose identity cannot be observed.
/// `None` is an own data property whose value is not known.
#[derive(Debug, Default)]
pub(super) struct Table {
    pub props: BTreeMap<String, Option<Value>>,
    pub array: bool,
    /// Own keys beyond `props` may exist (spread, unknown computed key).
    pub open: bool,
    /// Array length, when no spread makes it unknown.
    pub length: Option<u32>,
}

#[derive(Clone, Debug)]
pub(super) enum Abs {
    Known(Value),
    Table(Rc<Table>, bool),
    Unknown,
}

impl Abs {
    /// Evaluating the expression ran no code and could not throw.
    fn pure(&self) -> bool {
        match self {
            Abs::Known(_) => true,
            Abs::Table(_, pure) => *pure,
            Abs::Unknown => false,
        }
    }

    /// The same value, produced by an evaluation with effects.
    fn degrade(self) -> Abs {
        match self {
            Abs::Known(_) => Abs::Unknown,
            Abs::Table(t, _) => Abs::Table(t, false),
            other => other,
        }
    }

    fn truthy(&self) -> Option<bool> {
        match self {
            Abs::Known(v) => Some(value::to_boolean(v)),
            Abs::Table(..) => Some(true),
            Abs::Unknown => None,
        }
    }
}

/// Known values of tracked locals at one program point. Absent is unknown.
type State = HashMap<BindingId, Value>;

/// Values of the bindings some code can write, saved before it runs. Code
/// changes no other part of the state, so saving, restoring and merging
/// cost only what the code writes.
type Saved = Vec<(BindingId, Option<Value>)>;

/// A value's identity in the constant pool (SameValue).
type PoolKey = (u8, u64, String);

fn same(a: &Value, b: &Value) -> bool {
    a.pool_key() == b.pool_key()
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

/// How a known `if` can lose its dead branch.
#[derive(Clone, Copy, Debug)]
pub(super) struct Removal {
    /// The statement that remains, if any.
    pub kept: Option<Span>,
    /// The `if` sits directly in a statement list (not a sub-statement).
    pub list: bool,
    /// The kept statement ends with `;` or `}`.
    pub terminated: bool,
    /// A conditional expression keeps its test and its taken arm; this arm
    /// never runs and becomes `0`.
    pub operand: Option<Span>,
}

pub(super) struct RawBranch {
    pub span: Span,
    pub kind: &'static str,
    pub taken: bool,
    pub removal: Result<Removal, &'static str>,
}

pub(super) struct RawBinding {
    pub binding: BindingId,
    pub name: String,
    pub span: Span,
    pub value: &'static str,
    pub reason: Option<&'static str>,
}

pub(super) struct RawLoop {
    pub span: Span,
    pub kind: &'static str,
    pub unrolled: bool,
    pub iterations: u32,
    pub reason: Option<&'static str>,
}

/// What one direct call of a closed function passed, merged over every
/// time the call site was analyzed outside loops' abstract runs and
/// guarded variants. `None` is an argument whose value is not known.
#[derive(Debug)]
pub(super) struct CallSite {
    pub callee: BindingId,
    pub args: Vec<Option<Value>>,
    /// A spread follows `args`: later positions are unknown.
    pub spread: bool,
}

/// A guarded variant of one function for one parameter value.
pub(super) struct RawSpecialization {
    pub function: Span,
    pub name: String,
    pub param: String,
    pub param_binding: BindingId,
    pub index: u32,
    pub value: Value,
    pub calls: u32,
    /// Where the guard goes (after directives) and where the body ends.
    pub statements: Span,
    pub folds: Vec<RawFold>,
    pub branches: Vec<RawBranch>,
    /// Folds and removable branches that only the variant proves.
    pub benefit: u32,
    pub verdict: Result<(), &'static str>,
}

#[derive(Clone, Copy, Debug)]
struct Owner {
    span: Span,
    /// A function declaration: created when its scope is entered.
    hoisted: bool,
    /// The statement list (or switch) whose scope it is hoisted in.
    container: Span,
    /// `statement_pure` of the enclosing statement.
    statement_pure: bool,
    sensitive: u32,
}

struct Spec {
    param: BindingId,
    value: Value,
}

pub(super) struct Eval<'s> {
    source: &'s str,
    budget: &'s Budget,
    facts: &'s Facts,
    passes: &'s Passes,
    /// Parameter values every call of a closed function passes, proven by
    /// an earlier round.
    pub seeds: HashMap<BindingId, Value>,
    owners: Vec<Owner>,
    containers: Vec<Span>,
    /// Inside a callee, tag, iterable or destructuring source: engines print
    /// that source text in error messages, so folds there stay unrewritten.
    sensitive: u32,
    depth: u32,
    statement_depth: u32,
    pub nodes: u64,
    /// Nodes evaluated while running loops abstractly.
    pub steps: u64,
    /// Running a loop abstractly: nothing is recorded.
    quiet: u32,
    /// Values of `const` bindings, which never change once initialized.
    values: HashMap<BindingId, Abs>,
    locals: State,
    /// Per container start: the end of its leading run of statements that
    /// cannot run code, call a function or throw.
    pub inert_until: HashMap<(u32, u32), u32>,
    /// Every statement evaluated so far ran no code (for `inert_until`).
    statement_pure: bool,
    /// Start of the statement being visited directly in a statement list.
    list_statement: u32,
    spec: Option<Spec>,
    pub statement_starts: HashSet<u32>,
    pub folds: Vec<RawFold>,
    pub causes: Vec<(Span, &'static str)>,
    pub branches: Vec<RawBranch>,
    pub bindings: Vec<RawBinding>,
    pub loops: Vec<RawLoop>,
    pub specializations: Vec<RawSpecialization>,
    /// Direct calls of closed functions by the callee's offset.
    pub call_sites: HashMap<u32, CallSite>,
    pub trivial: u64,
    /// Budgets whose exhaustion left code unanalyzed.
    pub exhausted: Vec<&'static str>,
    /// Precision limits reached (loop and specialization bounds): the code
    /// was analyzed, with less known.
    pub limits: Vec<&'static str>,
}

impl<'s> Eval<'s> {
    pub(super) fn new(
        source: &'s str,
        budget: &'s Budget,
        facts: &'s Facts,
        passes: &'s Passes,
        seeds: HashMap<BindingId, Value>,
    ) -> Self {
        Self {
            source,
            budget,
            facts,
            passes,
            seeds,
            owners: Vec::new(),
            containers: Vec::new(),
            sensitive: 0,
            depth: 0,
            statement_depth: 0,
            nodes: 0,
            steps: 0,
            quiet: 0,
            values: HashMap::new(),
            locals: State::new(),
            inert_until: HashMap::new(),
            statement_pure: true,
            list_statement: u32::MAX,
            spec: None,
            statement_starts: HashSet::new(),
            folds: Vec::new(),
            causes: Vec::new(),
            branches: Vec::new(),
            bindings: Vec::new(),
            loops: Vec::new(),
            specializations: Vec::new(),
            call_sites: HashMap::new(),
            trivial: 0,
            exhausted: Vec::new(),
            limits: Vec::new(),
        }
    }

    fn exhaust(&mut self, why: &'static str) {
        if !self.exhausted.contains(&why) {
            self.exhausted.push(why);
        }
    }

    fn limit(&mut self, why: &'static str) {
        if !self.limits.contains(&why) {
            self.limits.push(why);
        }
    }

    fn cause(&mut self, span: Span, why: &'static str) -> Abs {
        if self.quiet == 0 {
            self.causes.push((span, why));
        }
        Abs::Unknown
    }

    fn string(&mut self, span: Span, s: String) -> Abs {
        if value::utf16_len(&s) > self.budget.max_string_units {
            // Running a loop abstractly builds strings no expression spells
            // out: there the bound only limits precision.
            if self.quiet > 0 {
                self.limit("string");
            } else {
                self.exhaust("string");
            }
            return self.cause(span, "budget-string");
        }
        Abs::Known(Value::String(s))
    }

    fn flow(&self) -> bool {
        self.passes.locals && !self.facts.dynamic_scope
    }

    /// The binding is followed through control flow here.
    fn tracks(&self, b: BindingId) -> bool {
        self.flow() && self.facts.bindings[b].tracked
    }

    /// The tracked binding an identifier at `at` denotes.
    fn tracked_at(&self, at: u32) -> Option<BindingId> {
        self.facts
            .resolved
            .get(&at)
            .copied()
            .filter(|&b| self.tracks(b))
    }

    /// Forget every tracked value written anywhere inside `span`.
    fn havoc(&mut self, span: Span) {
        if self.locals.is_empty() {
            return;
        }
        let writes = &self.facts.tracked_writes;
        let from = writes.partition_point(|(at, _)| *at < span.start);
        for (at, b) in &writes[from..] {
            if *at >= span.end {
                break;
            }
            self.locals.remove(b);
        }
    }

    /// The tracked bindings written inside `span`, with their values now.
    fn save(&self, span: Span) -> Saved {
        if !self.flow() {
            return Vec::new();
        }
        let writes = &self.facts.tracked_writes;
        let from = writes.partition_point(|(at, _)| *at < span.start);
        let mut saved: Saved = writes[from..]
            .iter()
            .take_while(|(at, _)| *at < span.end)
            .map(|&(_, b)| (b, None))
            .collect();
        saved.sort_unstable_by_key(|&(b, _)| b);
        saved.dedup_by_key(|&mut (b, _)| b);
        for (b, v) in &mut saved {
            *v = self.locals.get(b).cloned();
        }
        saved
    }

    /// The current values of the bindings in `saved`.
    fn current(&self, saved: &Saved) -> Saved {
        saved
            .iter()
            .map(|(b, _)| (*b, self.locals.get(b).cloned()))
            .collect()
    }

    fn restore(&mut self, saved: &Saved) {
        for (b, v) in saved {
            match v {
                Some(v) => {
                    self.locals.insert(*b, v.clone());
                }
                None => {
                    self.locals.remove(b);
                }
            }
        }
    }

    /// Keep only the values the current state and `other` agree on
    /// (SameValue).
    fn merge(&mut self, other: &Saved) {
        for (b, v) in other {
            let agree = match (v, self.locals.get(b)) {
                (Some(a), Some(c)) => same(a, c),
                _ => false,
            };
            if !agree {
                self.locals.remove(b);
            }
        }
    }

    /// Run `f` over `span` as code that may or may not execute: keep only
    /// the values both outcomes agree on.
    fn conditional(&mut self, span: Span, f: impl FnOnce(&mut Self)) {
        let saved = self.save(span);
        f(self);
        self.merge(&saved);
    }

    fn set_local(&mut self, b: BindingId, abs: &Abs) {
        match abs {
            Abs::Known(v) => {
                self.locals.insert(b, v.clone());
            }
            _ => {
                self.locals.remove(&b);
            }
        }
    }

    /// Drop tracked names whose scope is `span`.
    fn drop_scope(&mut self, span: Span) {
        if self.locals.is_empty() {
            return;
        }
        if let Some(bindings) = self.facts.scoped.get(&key(span)) {
            for b in bindings {
                self.locals.remove(b);
            }
        }
    }

    /// Analyze one expression. A `Known` result discards whatever was noted
    /// inside it: those parts are either replaced with it or never run.
    pub(super) fn expr(&mut self, e: &Expression<'_>) -> Abs {
        if self.quiet > 0 {
            if self.steps >= self.budget.max_unroll_steps {
                self.limit("unroll-steps");
                self.havoc(e.span());
                return Abs::Unknown;
            }
            self.steps += 1;
        } else {
            self.nodes += 1;
            if self.nodes > self.budget.max_nodes {
                self.exhaust("nodes");
                self.havoc(e.span());
                return Abs::Unknown;
            }
        }
        if self.depth >= self.budget.max_depth {
            self.exhaust("depth");
            self.havoc(e.span());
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
        if self.quiet > 0 {
            return;
        }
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

    #[allow(clippy::too_many_lines)]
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
                match unary(u.operator, &arg) {
                    Ok(v) => Abs::Known(v),
                    Err(why) => {
                        self.record(&u.argument, &arg);
                        match why {
                            Some(why) => self.cause(u.span, why),
                            None => Abs::Unknown,
                        }
                    }
                }
            }
            Expression::BinaryExpression(b) => {
                let left = self.expr(&b.left);
                let right = self.expr(&b.right);
                let out = match (&left, &right) {
                    (Abs::Known(l), Abs::Known(r)) => binary(b.operator, l, r).map_err(Some),
                    (Abs::Table(..), _) | (_, Abs::Table(..))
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
                        match why {
                            Some(why) => self.cause(b.span, why),
                            None => Abs::Unknown,
                        }
                    }
                }
            }
            Expression::LogicalExpression(l) => {
                let left = self.expr(&l.left);
                let pick_left = match (&left, l.operator) {
                    (Abs::Known(v), LogicalOperator::Or) => Some(value::to_boolean(v)),
                    (Abs::Known(v), LogicalOperator::And) => Some(!value::to_boolean(v)),
                    (Abs::Known(v), LogicalOperator::Coalesce) => {
                        Some(!matches!(v, Value::Null | Value::Undefined))
                    }
                    (Abs::Table(..), LogicalOperator::Or | LogicalOperator::Coalesce) => Some(true),
                    (Abs::Table(..), LogicalOperator::And) => Some(false),
                    (Abs::Unknown, _) => None,
                };
                // The right side runs only when the left does not decide.
                let saved = self.save(l.right.span());
                let right = self.expr(&l.right);
                match pick_left {
                    Some(true) => self.restore(&saved),
                    Some(false) => {}
                    None => self.merge(&saved),
                }
                let mut out = match pick_left {
                    Some(true) => left.clone(),
                    Some(false) => right.clone(),
                    None => Abs::Unknown,
                };
                if !left.pure() {
                    out = out.degrade();
                }
                if !matches!(out, Abs::Known(_)) {
                    self.record(&l.left, &left);
                    self.record(&l.right, &right);
                }
                out
            }
            Expression::ConditionalExpression(c) => {
                let test = self.expr(&c.test);
                let taken = test.truthy();
                let saved = self.save(c.span);
                let consequent = self.expr(&c.consequent);
                let after_consequent = self.current(&saved);
                self.restore(&saved);
                let alternate = self.expr(&c.alternate);
                match taken {
                    Some(true) => self.restore(&after_consequent),
                    Some(false) => {}
                    None => self.merge(&after_consequent),
                }
                let mut out = match taken {
                    Some(true) => consequent.clone(),
                    Some(false) => alternate.clone(),
                    None => Abs::Unknown,
                };
                if !test.pure() {
                    out = out.degrade();
                }
                if !matches!(out, Abs::Known(_)) {
                    self.record(&c.test, &test);
                    self.record(&c.consequent, &consequent);
                    self.record(&c.alternate, &alternate);
                    if let Some(taken) = taken
                        && self.quiet == 0
                    {
                        // The test still runs, so it may have effects.
                        let dead = if taken { &c.alternate } else { &c.consequent };
                        let removal = if self.sensitive > 0 {
                            // Engines quote callee and iterable text in
                            // their TypeError messages.
                            Err("error-text")
                        } else if dead.span().size() <= 1 {
                            Err("no-saving")
                        } else {
                            Ok(Removal {
                                kept: None,
                                list: false,
                                terminated: false,
                                operand: Some(dead.span()),
                            })
                        };
                        self.branches.push(RawBranch {
                            span: c.span,
                            kind: "conditional",
                            taken,
                            removal,
                        });
                    }
                }
                out
            }
            Expression::SequenceExpression(s) => {
                let parts: Vec<Abs> = s.expressions.iter().map(|x| self.expr(x)).collect();
                if parts.iter().all(|p| !matches!(p, Abs::Unknown)) {
                    let (last, rest) = parts.split_last().expect("sequences are not empty");
                    return if rest.iter().all(Abs::pure) {
                        last.clone()
                    } else {
                        last.clone().degrade()
                    };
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
            Expression::AssignmentExpression(a) => self.assignment(a),
            Expression::UpdateExpression(u) => self.update(u),
            Expression::ChainExpression(c) => {
                // Short-circuiting can skip any suffix of the chain.
                self.havoc(c.span);
                self.cause(c.span, "optional-chain");
                walk::walk_chain_expression(self, c);
                self.havoc(c.span);
                Abs::Unknown
            }
            other => {
                let why = match other {
                    Expression::RegExpLiteral(_)
                    | Expression::ArrowFunctionExpression(_)
                    | Expression::FunctionExpression(_)
                    | Expression::ClassExpression(_) => "allocation",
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

    fn assignment(&mut self, a: &AssignmentExpression<'_>) -> Abs {
        let tracked = match &a.left {
            AssignmentTarget::AssignmentTargetIdentifier(id) => self.tracked_at(id.span.start),
            _ => None,
        };
        if let Some(name) = tracked {
            let op = a.operator;
            if op == AssignmentOperator::Assign {
                let rhs = self.expr(&a.right);
                self.record(&a.right, &rhs);
                self.set_local(name, &rhs);
            } else if let Some(logical) = op.to_logical_operator() {
                let old = self.locals.get(&name).cloned();
                let runs = old.as_ref().map(|v| match logical {
                    LogicalOperator::Or => !value::to_boolean(v),
                    LogicalOperator::And => value::to_boolean(v),
                    LogicalOperator::Coalesce => matches!(v, Value::Null | Value::Undefined),
                });
                let saved = self.save(a.span);
                let rhs = self.expr(&a.right);
                self.record(&a.right, &rhs);
                match runs {
                    Some(true) => self.set_local(name, &rhs),
                    Some(false) => self.restore(&saved),
                    None => {
                        self.set_local(name, &rhs);
                        self.merge(&saved);
                    }
                }
            } else {
                // GetValue of the target happens before the right side.
                let old = self.locals.get(&name).cloned();
                let rhs = self.expr(&a.right);
                self.record(&a.right, &rhs);
                let new = match (old, &rhs, op.to_binary_operator()) {
                    (Some(l), Abs::Known(r), Some(bop)) => binary(bop, &l, r).ok(),
                    _ => None,
                };
                match new {
                    Some(Value::String(s))
                        if value::utf16_len(&s) > self.budget.max_string_units =>
                    {
                        self.limit("string");
                        self.locals.remove(&name);
                    }
                    Some(v) => {
                        self.locals.insert(name, v);
                    }
                    None => {
                        self.locals.remove(&name);
                    }
                }
            }
            return self.cause(a.span, "assignment");
        }
        if matches!(
            a.left,
            AssignmentTarget::ArrayAssignmentTarget(_)
                | AssignmentTarget::ObjectAssignmentTarget(_)
        ) {
            // The source runs first, then the pattern's targets and its
            // defaults (each conditional) from left to right.
            self.sensitive_expression(&a.right);
            self.visit_assignment_target(&a.left);
            self.havoc(a.left.span());
        } else {
            self.visit_assignment_target(&a.left);
            self.visit_expression(&a.right);
        }
        self.cause(a.span, "assignment")
    }

    fn update(&mut self, u: &UpdateExpression<'_>) -> Abs {
        let tracked = match &u.argument {
            SimpleAssignmentTarget::AssignmentTargetIdentifier(id) => {
                self.tracked_at(id.span.start)
            }
            _ => None,
        };
        match &u.argument {
            SimpleAssignmentTarget::AssignmentTargetIdentifier(_) if tracked.is_some() => {
                let name = tracked.expect("checked");
                // ToNumeric: no BigInt reaches the flow state.
                let new =
                    self.locals
                        .get(&name)
                        .and_then(value::to_number)
                        .map(|n| match u.operator {
                            UpdateOperator::Increment => n + 1.0,
                            UpdateOperator::Decrement => n - 1.0,
                        });
                match new {
                    Some(n) => {
                        self.locals.insert(name, Value::Number(n));
                    }
                    None => {
                        self.locals.remove(&name);
                    }
                }
            }
            target => self.visit_simple_assignment_target(target),
        }
        self.cause(u.span, "update")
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
                Some(Abs::Table(..)) => failed = failed.or(Some(Some("prototype-dependent"))),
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
                match why {
                    Some(why) => self.cause(t.span, why),
                    None => Abs::Unknown,
                }
            }
        }
    }

    fn identifier(&mut self, id: &IdentifierReference<'_>) -> Abs {
        let name = id.name.as_str();
        if self.facts.dynamic_scope {
            return self.cause(id.span, "dynamic-scope");
        }
        let facts = self.facts;
        let Some((b, info)) = facts.binding(id.span.start) else {
            // No declaration in scope. The three value properties of the
            // global object are non-writable and non-configurable; every
            // other global is ambient state.
            return match name {
                "undefined" => Abs::Known(Value::Undefined),
                "NaN" => Abs::Known(Value::Number(f64::NAN)),
                "Infinity" => Abs::Known(Value::Number(f64::INFINITY)),
                _ => self.cause(id.span, "global-read"),
            };
        };
        if self.tracks(b) {
            return match self.locals.get(&b) {
                Some(v) => Abs::Known(v.clone()),
                None => self.cause(id.span, "binding-flow"),
            };
        }
        if !info.unique() {
            return self.cause(id.span, "binding-shadowed");
        }
        let Some(decl) = info.constant(self.passes.write_once) else {
            let why = info
                .rejected
                .or(info.local_rejected)
                .unwrap_or("binding-not-const");
            return self.cause(id.span, why);
        };
        if info.written {
            return self.cause(id.span, "binding-written");
        }
        if id.span.start < decl.container.start || id.span.end > decl.container.end {
            // Outside the declaring block the name is some other binding.
            return self.cause(id.span, "binding-order");
        }
        let here = self.owners.last().map(|o| o.span);
        if here == Some(decl.owner) {
            if id.span.start < decl.span.end {
                return self.cause(id.span, "binding-order");
            }
        } else if !self.capture_initialized(decl) {
            return self.cause(id.span, "binding-capture");
        }
        match self.values.get(&b) {
            Some(Abs::Table(t, _)) => Abs::Table(t.clone(), true),
            Some(abs) => abs.clone(),
            None => self.cause(id.span, "binding-unknown-init"),
        }
    }

    /// A function reading `decl` from a closure can only run after the
    /// declaration was initialized: either the outermost closure between
    /// them is created after it, or nothing that runs before the
    /// declaration (in its scope, or in another module) can call a
    /// hoisted function.
    fn capture_initialized(&self, decl: Decl) -> bool {
        if !self.passes.captures {
            return false;
        }
        let Some(i) = self.owners.iter().rposition(|o| o.span == decl.owner) else {
            return false;
        };
        let Some(outer) = self.owners.get(i + 1) else {
            return false;
        };
        let hoisted_here = outer.hoisted && outer.container == decl.container;
        if outer.span.start >= decl.span.end && !hoisted_here {
            return true;
        }
        hoisted_here
            && self
                .inert_until
                .get(&key(decl.container))
                .is_some_and(|&end| decl.span.end <= end)
            && !(decl.container == self.facts.program && self.facts.module_dependencies)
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
            (_, Abs::Table(..)) => self.cause(m.span, "prototype-dependent"),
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
            Abs::Table(t, pure) => {
                let out = match t.props.get(key) {
                    Some(Some(v)) => Abs::Known(v.clone()),
                    Some(None) => self.cause(span, "table-slot"),
                    None if t.array && key == "length" => match t.length {
                        Some(n) => Abs::Known(Value::Number(f64::from(n))),
                        None => self.cause(span, "table-open"),
                    },
                    None if t.open => self.cause(span, "table-open"),
                    None => self.cause(span, "prototype-dependent"),
                };
                if *pure { out } else { out.degrade() }
            }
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
        let mut accessor = false;
        let mut pure = true;
        let mut seen: Vec<(&Expression<'_>, Abs)> = Vec::new();
        for property in &o.properties {
            let p = match property {
                ObjectPropertyKind::SpreadProperty(s) => {
                    // Copies unknown own properties over the earlier ones.
                    self.visit_spread_element(s);
                    pure = false;
                    table.open = true;
                    table.props.values_mut().for_each(|v| *v = None);
                    continue;
                }
                ObjectPropertyKind::ObjectProperty(p) => p,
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
                        // ToPropertyKey of an object runs its methods.
                        pure &= matches!(k, Abs::Known(_));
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
            if p.kind != PropertyKind::Init {
                // A getter runs with the object as `this` on a plain read.
                accessor = true;
                self.visit_expression(&p.value);
                continue;
            }
            let v = self.expr(&p.value);
            pure &= v.pure() || is_function_like(&p.value);
            match key {
                // Sets the prototype; defines no own property.
                Some(k) if k == "__proto__" && !p.computed && !p.shorthand => {}
                Some(k) => {
                    let slot = match &v {
                        Abs::Known(value) => Some(value.clone()),
                        _ => None,
                    };
                    table.props.insert(k, slot);
                }
                None => {
                    // Any earlier key may be overwritten, any key may exist.
                    table.open = true;
                    table.props.values_mut().for_each(|v| *v = None);
                }
            }
            // `{X}` cannot become `{5}`: a shorthand value stays a name.
            if !p.shorthand && !p.method {
                seen.push((&p.value, v));
            }
        }
        for (x, abs) in &seen {
            self.record(x, abs);
        }
        let partial = !pure || table.open || table.props.values().any(Option::is_none);
        if accessor {
            self.cause(o.span, "accessor")
        } else if partial && !self.passes.partial_tables {
            self.cause(o.span, "allocation")
        } else {
            Abs::Table(Rc::new(table), pure)
        }
    }

    fn array(&mut self, a: &ArrayExpression<'_>) -> Abs {
        let mut table = Table {
            array: true,
            ..Table::default()
        };
        let mut pure = true;
        let mut holes = false;
        let mut length = 0u32;
        for element in &a.elements {
            match element {
                ArrayExpressionElement::SpreadElement(s) => {
                    self.visit_spread_element(s);
                    pure = false;
                    table.open = true;
                }
                ArrayExpressionElement::Elision(_) => {
                    holes = true;
                    length = length.saturating_add(1);
                }
                element => {
                    let x = element
                        .as_expression()
                        .expect("other elements are expressions");
                    let v = self.expr(x);
                    pure &= v.pure() || is_function_like(x);
                    if !table.open {
                        let slot = match &v {
                            Abs::Known(value) => Some(value.clone()),
                            _ => None,
                        };
                        table.props.insert(length.to_string(), slot);
                    }
                    length = length.saturating_add(1);
                    self.record(x, &v);
                }
            }
        }
        table.length = (!table.open).then_some(length);
        let partial = !pure || holes || table.open || table.props.values().any(Option::is_none);
        if partial && !self.passes.partial_tables {
            self.cause(a.span, "allocation")
        } else {
            Abs::Table(Rc::new(table), pure)
        }
    }

    /// Visit `e` as a source whose text engines may quote in an error.
    fn sensitive_expression(&mut self, e: &Expression<'_>) {
        self.sensitive += 1;
        self.visit_expression(e);
        self.sensitive -= 1;
    }

    /// Run a `for`, `while` or `do-while` loop abstractly when every
    /// iteration's test is known, else forget what it writes.
    fn run_loop(&mut self, parts: &LoopParts<'_, '_>) {
        let saved = self.save(parts.span);
        let verdict = if self.flow() && self.passes.loops {
            self.unroll(parts, &saved)
        } else {
            Err("pass-disabled")
        };
        let (unrolled, iterations, reason) = match verdict {
            Ok((invariant, exit, iterations)) => {
                // Record folds under the merge of every iteration's state,
                // so each holds at every iteration.
                self.restore(&invariant);
                self.loop_pass(parts);
                self.restore(&exit);
                (true, iterations, None)
            }
            Err(reason) => {
                self.havoc(parts.span);
                self.loop_pass(parts);
                self.havoc(parts.span);
                (false, 0, Some(reason))
            }
        };
        if self.quiet == 0 {
            self.loops.push(RawLoop {
                span: parts.span,
                kind: parts.kind,
                unrolled,
                iterations,
                reason,
            });
        }
    }

    fn loop_pass(&mut self, parts: &LoopParts<'_, '_>) {
        if parts.do_while {
            self.visit_statement(parts.body);
            if let Some(test) = parts.test {
                self.visit_expression(test);
            }
        } else {
            if let Some(test) = parts.test {
                self.visit_expression(test);
            }
            self.visit_statement(parts.body);
            if let Some(update) = parts.update {
                self.visit_expression(update);
            }
        }
    }

    /// The test cannot change between iterations: it reads no tracked
    /// value that the loop writes.
    fn test_is_invariant(&self, test: &Expression<'_>, written: &Saved) -> bool {
        let t = test.span();
        written
            .iter()
            .all(|(b, _)| !self.facts.bindings[*b].read_in(t))
    }

    /// `Ok((merge of iteration states, exit state, iterations))`, both over
    /// the bindings the loop writes.
    fn unroll(
        &mut self,
        parts: &LoopParts<'_, '_>,
        saved: &Saved,
    ) -> Result<(Saved, Saved, u32), &'static str> {
        if self.facts.has_jump(parts.span) {
            return Err("jump");
        }
        if self.steps >= self.budget.max_unroll_steps {
            return Err("budget");
        }
        let Some(test) = parts.test else {
            return Err("unbounded");
        };
        self.quiet += 1;
        let mut invariant = saved.clone();
        let mut iterations = 0u32;
        let result = loop {
            for (b, v) in &mut invariant {
                if v.as_ref()
                    .is_some_and(|x| !self.locals.get(b).is_some_and(|c| same(x, c)))
                {
                    *v = None;
                }
            }
            if !parts.do_while {
                let t = self.expr(test);
                match t.truthy() {
                    Some(false) if t.pure() => break Ok(()),
                    Some(true) if t.pure() => {
                        if iterations == 0 && self.test_is_invariant(test, saved) {
                            break Err("unbounded");
                        }
                    }
                    _ => break Err("loop-test"),
                }
            }
            if iterations >= self.budget.max_loop_iterations {
                self.limit("loop-iterations");
                break Err("budget");
            }
            iterations += 1;
            self.visit_statement(parts.body);
            if parts.do_while {
                let t = self.expr(test);
                match t.truthy() {
                    Some(false) if t.pure() => break Ok(()),
                    Some(true) if t.pure() => {
                        if iterations == 1 && self.test_is_invariant(test, saved) {
                            break Err("unbounded");
                        }
                    }
                    _ => break Err("loop-test"),
                }
            } else if let Some(update) = parts.update {
                let _ = self.expr(update);
            }
            if self.steps >= self.budget.max_unroll_steps {
                break Err("budget");
            }
        };
        self.quiet -= 1;
        result.map(|()| (invariant, self.current(saved), iterations))
    }

    /// Whether a statement directly in a list cannot run code, call a
    /// function or throw. Called after the statement was visited.
    fn statement_inert(&self, s: &Statement<'_>) -> bool {
        let pure = self.statement_pure;
        let script_global = |kind: VariableDeclarationKind| {
            // `var x = v` at script top level runs a setter if the global
            // object already has an accessor named `x`.
            kind == VariableDeclarationKind::Var
                && !self.facts.module
                && self
                    .owners
                    .last()
                    .is_some_and(|o| o.span == self.facts.program)
        };
        match s {
            Statement::EmptyStatement(_)
            | Statement::FunctionDeclaration(_)
            | Statement::ImportDeclaration(_)
            | Statement::ExportAllDeclaration(_)
            | Statement::ExportFromDeclaration(_) => true,
            Statement::ExpressionStatement(_) => pure,
            Statement::VariableDeclaration(d) => {
                pure && d.declarations.iter().all(|v| {
                    matches!(v.id, BindingPattern::BindingIdentifier(_))
                        && (v.init.is_none() || !script_global(d.kind))
                })
            }
            Statement::ClassDeclaration(c) => class_is_inert(c),
            Statement::ExportNamedDeclaration(_) => true,
            Statement::ExportDeclaration(e) => match &e.declaration {
                Declaration::VariableDeclaration(d) => {
                    pure && d
                        .declarations
                        .iter()
                        .all(|v| matches!(v.id, BindingPattern::BindingIdentifier(_)))
                }
                Declaration::FunctionDeclaration(_) => true,
                Declaration::ClassDeclaration(c) => class_is_inert(c),
                _ => false,
            },
            Statement::ExportDefaultDeclaration(e) => match &e.declaration {
                ExportDefaultDeclarationKind::FunctionDeclaration(_) => true,
                ExportDefaultDeclarationKind::ClassDeclaration(c) => class_is_inert(c),
                _ => false,
            },
            _ => false,
        }
    }

    /// Re-analyze a function with one parameter known, as a guarded
    /// variant would run it.
    fn specialize(
        &mut self,
        function: Span,
        body: &FunctionBody<'_>,
        run: &mut dyn FnMut(&mut Self),
    ) {
        let facts = self.facts;
        let Some(callee) = facts.callees.get(&key(function)) else {
            return;
        };
        let Some(calls) = facts.calls.get(&callee.binding) else {
            return;
        };
        // The most frequent literal for a tracked parameter; ties go to the
        // lowest index, then the constant pool order.
        let mut counts: BTreeMap<(u32, PoolKey), (u32, Value)> = BTreeMap::new();
        for (index, v) in &calls.literals {
            let Some(&Some(param)) = callee.params.get(*index as usize) else {
                continue;
            };
            // A parameter every call passes the same value for needs no
            // guard: the generic body already knows it.
            if !self.tracks(param) || self.seeds.contains_key(&param) {
                continue;
            }
            // `p === 0` also holds for -0 and `p === NaN` never does.
            if matches!(v, Value::Number(n) if *n == 0.0 || n.is_nan()) {
                continue;
            }
            counts
                .entry((*index, v.pool_key()))
                .or_insert((0, v.clone()))
                .0 += 1;
        }
        let Some(((index, _), (count, v))) = counts
            .into_iter()
            .max_by(|a, b| a.1.0.cmp(&b.1.0).then_with(|| b.0.cmp(&a.0)))
        else {
            return;
        };
        let param = callee.params[index as usize].expect("tracked");
        let Some(first) = body.statements.first() else {
            return;
        };
        let statements = Span::new(first.span().start, body.span.end - 1);
        if count < self.budget.specialization_min_calls {
            return;
        }
        let mut verdict = Ok(());
        if body
            .statements
            .iter()
            .any(|s| matches!(s, Statement::FunctionDeclaration(_)))
        {
            // A copy inside a block would change when they are created.
            verdict = Err("hoisting");
        } else if is_guard(first) {
            verdict = Err("already-specialized");
        } else if self.specializations.len() >= self.budget.max_specializations {
            self.limit("specializations");
            verdict = Err("budget");
        }
        let mut raw = RawSpecialization {
            function,
            name: callee.name.clone(),
            param: facts.bindings[param].name.clone(),
            param_binding: param,
            index,
            value: v,
            calls: count,
            statements,
            folds: Vec::new(),
            branches: Vec::new(),
            benefit: 0,
            verdict,
        };
        if raw.verdict.is_ok() {
            let marks = (
                self.folds.len(),
                self.causes.len(),
                self.branches.len(),
                self.bindings.len(),
                self.loops.len(),
            );
            let saved = (
                self.values.clone(),
                self.inert_until.clone(),
                self.locals.clone(),
                self.trivial,
                self.exhausted.clone(),
                self.limits.clone(),
            );
            self.spec = Some(Spec {
                param: raw.param_binding,
                value: raw.value.clone(),
            });
            run(self);
            self.spec = None;
            raw.folds = self.folds.split_off(marks.0);
            raw.branches = self.branches.split_off(marks.2);
            self.causes.truncate(marks.1);
            self.bindings.truncate(marks.3);
            self.loops.truncate(marks.4);
            (
                self.values,
                self.inert_until,
                self.locals,
                self.trivial,
                self.exhausted,
                self.limits,
            ) = saved;
            let generic: HashSet<(u32, u32, PoolKey)> = self
                .folds
                .iter()
                .filter(|f| f.span.start >= statements.start && f.span.end <= statements.end)
                .map(|f| (f.span.start, f.span.end, f.value.pool_key()))
                .collect();
            let new_folds = raw
                .folds
                .iter()
                .filter(|f| {
                    f.keep.is_none()
                        && !generic.contains(&(f.span.start, f.span.end, f.value.pool_key()))
                })
                .count();
            let removals = raw.branches.iter().filter(|b| b.removal.is_ok()).count();
            raw.benefit = u32::try_from(new_folds + removals).unwrap_or(u32::MAX);
            if raw.benefit == 0 {
                raw.verdict = Err("no-benefit");
            }
        }
        self.specializations.push(raw);
    }
}

struct LoopParts<'x, 'a> {
    span: Span,
    kind: &'static str,
    test: Option<&'x Expression<'a>>,
    update: Option<&'x Expression<'a>>,
    body: &'x Statement<'a>,
    do_while: bool,
}

pub(super) fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'$' || b == b'\\' || b >= 0x80
}

fn is_function_like(e: &Expression<'_>) -> bool {
    match e.without_parentheses() {
        Expression::FunctionExpression(_) | Expression::ArrowFunctionExpression(_) => true,
        Expression::ClassExpression(c) => class_is_inert(c),
        _ => false,
    }
}

/// Evaluating the class definition runs no code: no heritage, decorators,
/// computed keys, static blocks or static initializers.
fn class_is_inert(c: &Class<'_>) -> bool {
    c.heritage.is_none()
        && c.decorators.is_empty()
        && c.body.body.iter().all(|e| match e {
            ClassElement::MethodDefinition(m) => !m.computed && m.decorators.is_empty(),
            ClassElement::PropertyDefinition(p) => {
                !p.computed && p.decorators.is_empty() && (!p.r#static || p.value.is_none())
            }
            _ => false,
        })
}

/// `if (p === LITERAL) { ... }`: a guard this pass emitted before.
fn is_guard(s: &Statement<'_>) -> bool {
    let Statement::IfStatement(i) = s else {
        return false;
    };
    let Expression::BinaryExpression(b) = &i.test else {
        return false;
    };
    b.operator == BinaryOperator::StrictEquality
        && matches!(b.left, Expression::Identifier(_))
        && i.alternate.is_none()
        && matches!(&i.consequent, Statement::BlockStatement(block)
            if matches!(block.body.last(), Some(Statement::ReturnStatement(r)) if r.argument.is_none()))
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
        Abs::Table(_, pure) => {
            return match op {
                _ if !pure => Err(None),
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

pub(super) fn binary(op: BinaryOperator, l: &Value, r: &Value) -> Result<Value, &'static str> {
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

/// Whether removing `dead` would drop a hoisted declaration (`var` or a
/// function declaration) that the rest of the function can still see.
struct HoistScan {
    found: bool,
}

impl<'a> Visit<'a> for HoistScan {
    fn visit_variable_declaration(&mut self, it: &oxc_ast::ast::VariableDeclaration<'a>) {
        if it.kind == VariableDeclarationKind::Var {
            self.found = true;
        }
        walk::walk_variable_declaration(self, it);
    }

    fn visit_function(&mut self, it: &Function<'a>, _: ScopeFlags) {
        if it.r#type == FunctionType::FunctionDeclaration {
            self.found = true;
        }
    }

    fn visit_arrow_function_expression(&mut self, _: &ArrowFunctionExpression<'a>) {}

    fn visit_class(&mut self, _: &Class<'a>) {}
}

fn hoists(s: &Statement<'_>) -> bool {
    let mut scan = HoistScan { found: false };
    scan.visit_statement(s);
    scan.found
}

impl<'a> Visit<'a> for Eval<'_> {
    fn enter_node(&mut self, kind: AstKind<'a>) {
        if is_owner(&kind) {
            let hoisted = matches!(kind, AstKind::Function(f) if f.r#type == FunctionType::FunctionDeclaration);
            self.owners.push(Owner {
                span: kind.span(),
                hoisted,
                container: self.containers.last().copied().unwrap_or(kind.span()),
                statement_pure: self.statement_pure,
                sensitive: self.sensitive,
            });
            self.sensitive = 0;
            self.statement_pure = true;
            if self.flow() {
                // `var` is `undefined` from the start of its function.
                let span = kind.span();
                let facts = self.facts;
                for &b in facts.owner_vars.get(&key(span)).into_iter().flatten() {
                    self.locals.insert(b, Value::Undefined);
                }
            }
        }
        if is_container(&kind) || matches!(kind, AstKind::SwitchStatement(_)) {
            self.containers.push(kind.span());
        }
    }

    fn leave_node(&mut self, kind: AstKind<'a>) {
        if is_container(&kind) || matches!(kind, AstKind::SwitchStatement(_)) {
            self.containers.pop();
            self.drop_scope(kind.span());
        }
        if is_owner(&kind) {
            self.drop_scope(kind.span());
            if let Some(owner) = self.owners.pop() {
                self.sensitive = owner.sensitive;
                self.statement_pure = owner.statement_pure;
            }
        }
    }

    fn visit_statements(&mut self, list: &oxc_allocator::Vec<'a, Statement<'a>>) {
        if self.statement_depth >= self.budget.max_depth {
            self.exhaust("depth");
            for s in list {
                self.havoc(s.span());
            }
            return;
        }
        self.statement_depth += 1;
        let container = self.containers.last().copied();
        let mut inert = true;
        let mut deferred = Vec::new();
        for s in list {
            let hoisted = matches!(s, Statement::FunctionDeclaration(_))
                || matches!(s, Statement::ExportDeclaration(e)
                    if matches!(e.declaration, Declaration::FunctionDeclaration(_)))
                || matches!(s, Statement::ExportDefaultDeclaration(e)
                    if matches!(e.declaration, ExportDefaultDeclarationKind::FunctionDeclaration(_)));
            if hoisted {
                // Created on entry to the scope; analyzed once every
                // declaration of the scope has been seen.
                if self.quiet == 0 {
                    deferred.push(s);
                }
                continue;
            }
            self.list_statement = s.span().start;
            self.statement_pure = true;
            self.visit_statement(s);
            if inert && !self.statement_inert(s) {
                inert = false;
                if self.quiet == 0
                    && let Some(c) = container
                {
                    self.inert_until.insert(key(c), s.span().start);
                }
            }
        }
        if inert
            && self.quiet == 0
            && let Some(c) = container
        {
            self.inert_until.insert(key(c), c.end);
        }
        for s in deferred {
            self.list_statement = s.span().start;
            self.visit_statement(s);
        }
        self.statement_depth -= 1;
    }

    fn visit_function(&mut self, it: &Function<'a>, flags: ScopeFlags) {
        if self.quiet > 0 {
            return;
        }
        walk::walk_function(self, it, flags);
        if self.passes.specialize
            && self.spec.is_none()
            && let Some(body) = &it.body
            && it.r#type != FunctionType::TSDeclareFunction
        {
            self.specialize(it.span, body, &mut |this: &mut Self| {
                walk::walk_function(this, it, flags);
            });
        }
    }

    fn visit_arrow_function_expression(&mut self, it: &ArrowFunctionExpression<'a>) {
        if self.quiet > 0 {
            return;
        }
        walk::walk_arrow_function_expression(self, it);
        if self.passes.specialize
            && self.spec.is_none()
            && let ArrowFunctionBody::FunctionBody(body) = &it.body
        {
            self.specialize(it.span, body, &mut |this: &mut Self| {
                walk::walk_arrow_function_expression(this, it);
            });
        }
    }

    fn visit_class(&mut self, it: &Class<'a>) {
        if self.quiet > 0 {
            return;
        }
        walk::walk_class(self, it);
    }

    fn visit_expression(&mut self, it: &Expression<'a>) {
        let abs = self.expr(it);
        self.record(it, &abs);
    }

    fn visit_expression_statement(&mut self, it: &ExpressionStatement<'a>) {
        // A folded statement-level value is unused, and a string there could
        // become a directive. Only its parts are candidates.
        self.statement_starts.insert(it.span.start);
        let abs = self.expr(&it.expression);
        self.statement_pure &= abs.pure();
    }

    fn visit_if_statement(&mut self, it: &IfStatement<'a>) {
        let test = self.expr(&it.test);
        self.record(&it.test, &test);
        let taken = test.truthy();
        let list = it.span.start == self.list_statement;
        let saved = self.save(it.span);
        self.visit_statement(&it.consequent);
        let after_consequent = self.current(&saved);
        self.restore(&saved);
        if let Some(alternate) = &it.alternate {
            self.visit_statement(alternate);
        }
        match taken {
            Some(true) => self.restore(&after_consequent),
            Some(false) => {}
            None => self.merge(&after_consequent),
        }
        let Some(taken) = taken else { return };
        if self.quiet > 0 {
            return;
        }
        let (kept, dead) = if taken {
            (Some(&it.consequent), it.alternate.as_ref())
        } else {
            (it.alternate.as_ref(), Some(&it.consequent))
        };
        let removal = if !test.pure() {
            Err("test-effects")
        } else if dead.is_some_and(hoists) {
            Err("hoisting")
        } else if kept.is_some_and(|k| {
            matches!(
                k,
                Statement::FunctionDeclaration(_) | Statement::LabeledStatement(_)
            )
        }) {
            Err("function-declaration")
        } else {
            Ok(Removal {
                kept: kept.map(GetSpan::span),
                list,
                terminated: kept.is_some_and(|k| {
                    let s = k.span();
                    matches!(
                        self.source.as_bytes().get(s.end as usize - 1),
                        Some(b';' | b'}')
                    )
                }),
                operand: None,
            })
        };
        self.branches.push(RawBranch {
            span: it.span,
            kind: "if",
            taken,
            removal,
        });
    }

    fn visit_for_statement(&mut self, it: &ForStatement<'a>) {
        if let Some(init) = &it.init {
            self.visit_for_statement_init(init);
        }
        self.run_loop(&LoopParts {
            span: it.span,
            kind: "for",
            test: it.test.as_ref(),
            update: it.update.as_ref(),
            body: &it.body,
            do_while: false,
        });
        self.drop_scope(it.span);
    }

    fn visit_while_statement(&mut self, it: &WhileStatement<'a>) {
        self.run_loop(&LoopParts {
            span: it.span,
            kind: "while",
            test: Some(&it.test),
            update: None,
            body: &it.body,
            do_while: false,
        });
    }

    fn visit_do_while_statement(&mut self, it: &DoWhileStatement<'a>) {
        self.run_loop(&LoopParts {
            span: it.span,
            kind: "do-while",
            test: Some(&it.test),
            update: None,
            body: &it.body,
            do_while: true,
        });
    }

    fn visit_for_in_statement(&mut self, it: &ForInStatement<'a>) {
        self.visit_expression(&it.right);
        self.havoc(it.span);
        self.visit_for_statement_left(&it.left);
        self.visit_statement(&it.body);
        self.havoc(it.span);
        if self.quiet == 0 {
            self.loops.push(RawLoop {
                span: it.span,
                kind: "for-in",
                unrolled: false,
                iterations: 0,
                reason: Some("iteration"),
            });
        }
    }

    fn visit_for_of_statement(&mut self, it: &ForOfStatement<'a>) {
        self.sensitive_expression(&it.right);
        self.havoc(it.span);
        self.visit_for_statement_left(&it.left);
        self.visit_statement(&it.body);
        self.havoc(it.span);
        if self.quiet == 0 {
            self.loops.push(RawLoop {
                span: it.span,
                kind: "for-of",
                unrolled: false,
                iterations: 0,
                reason: Some("iteration"),
            });
        }
    }

    fn visit_switch_statement(&mut self, it: &SwitchStatement<'a>) {
        let kind = AstKind::SwitchStatement(self.alloc(it));
        self.enter_node(kind);
        self.visit_expression(&it.discriminant);
        // Any case can be entered by a jump or by falling through.
        for case in &it.cases {
            self.havoc(it.span);
            self.visit_switch_case(case);
        }
        self.havoc(it.span);
        self.leave_node(kind);
    }

    fn visit_try_statement(&mut self, it: &TryStatement<'a>) {
        let saved = self.save(it.span);
        self.visit_block_statement(&it.block);
        if let Some(handler) = &it.handler {
            // The block can throw after any of its writes.
            self.restore(&saved);
            self.havoc(it.block.span);
            self.visit_catch_clause(handler);
        }
        if let Some(finalizer) = &it.finalizer {
            self.restore(&saved);
            self.havoc(it.block.span);
            if let Some(handler) = &it.handler {
                self.havoc(handler.span);
            }
            self.visit_block_statement(finalizer);
        }
        self.havoc(it.span);
    }

    fn visit_labeled_statement(&mut self, it: &LabeledStatement<'a>) {
        // `break label` can leave from any point inside.
        self.visit_statement(&it.body);
        self.havoc(it.span);
    }

    fn visit_variable_declarator(&mut self, it: &VariableDeclarator<'a>) {
        let pattern = !matches!(it.id, BindingPattern::BindingIdentifier(_));
        let abs = match &it.init {
            None => Abs::Known(Value::Undefined),
            Some(init) => {
                // A destructured source is quoted in TypeError messages.
                self.sensitive += u32::from(pattern);
                let abs = self.expr(init);
                self.record(init, &abs);
                self.sensitive -= u32::from(pattern);
                self.statement_pure &= abs.pure() || is_function_like(init);
                abs
            }
        };
        let BindingPattern::BindingIdentifier(id) = &it.id else {
            // Then the targets and defaults, left to right.
            self.visit_binding_pattern(&it.id);
            self.statement_pure = false;
            return;
        };
        let name = id.name.as_str();
        let facts = self.facts;
        let Some((b, info)) = facts.binding(id.span.start) else {
            return;
        };
        if self.tracks(b) {
            let var = info.local.is_some_and(|l| l.kind == LocalKind::Var);
            // `var x;` does not reset a value already assigned.
            if !(var && it.init.is_none()) {
                self.set_local(b, &abs);
            }
            return;
        }
        if it.init.is_none() {
            return;
        }
        let is_decl = info
            .constant(self.passes.write_once)
            .is_some_and(|d| d.span == it.span);
        if !is_decl && info.rejected.is_none() {
            return;
        }
        let shape = match &abs {
            Abs::Known(_) => "primitive",
            Abs::Table(t, _) if t.array => "array",
            Abs::Table(..) => "object",
            Abs::Unknown => "unknown",
        };
        let reason = if info.rejected.is_some() && !is_decl {
            info.rejected
        } else if self.facts.dynamic_scope {
            Some("dynamic-scope")
        } else if !info.unique() {
            Some("binding-shadowed")
        } else if info.written {
            Some("binding-written")
        } else if matches!(abs, Abs::Table(..)) && info.escaped {
            Some("binding-escaped")
        } else if matches!(abs, Abs::Unknown) {
            Some("binding-unknown-init")
        } else {
            None
        };
        // A declaration in a loop runs again: never keep a stale value.
        if reason.is_none() {
            self.values.insert(b, abs);
        } else {
            self.values.remove(&b);
        }
        if self.quiet == 0 && (shape != "unknown" || is_decl) {
            self.bindings.push(RawBinding {
                binding: b,
                name: name.to_owned(),
                span: it.span,
                value: shape,
                reason,
            });
        }
    }

    fn visit_binding_pattern(&mut self, it: &BindingPattern<'a>) {
        if matches!(it, BindingPattern::BindingIdentifier(_)) {
            return;
        }
        walk::walk_binding_pattern(self, it);
        self.havoc(it.span());
    }

    fn visit_assignment_pattern(&mut self, it: &oxc_ast::ast::AssignmentPattern<'a>) {
        // The default runs only for `undefined`, before the nested pattern.
        self.conditional(it.right.span(), |this| this.visit_expression(&it.right));
        self.visit_binding_pattern(&it.left);
    }

    fn visit_formal_parameter(&mut self, it: &oxc_ast::ast::FormalParameter<'a>) {
        if let Some(init) = &it.initializer {
            self.conditional(init.span(), |this| this.visit_expression(init));
        }
        self.visit_binding_pattern(&it.pattern);
        // A parameter is bound here, in order: an earlier parameter's
        // default sees a later one in its TDZ, never as a known value.
        if let BindingPattern::BindingIdentifier(id) = &it.pattern
            && let Some(b) = self.tracked_at(id.span.start)
        {
            let value = match &self.spec {
                Some(spec) if spec.param == b => Some(spec.value.clone()),
                _ => self.seeds.get(&b).cloned(),
            };
            if let Some(v) = value {
                self.locals.insert(b, v);
            }
        }
    }

    fn visit_assignment_target_with_default(
        &mut self,
        it: &oxc_ast::ast::AssignmentTargetWithDefault<'a>,
    ) {
        // A member target's object and key are evaluated first; a nested
        // pattern runs after the default; the write comes last.
        let member = matches!(
            it.binding,
            AssignmentTarget::StaticMemberExpression(_)
                | AssignmentTarget::ComputedMemberExpression(_)
                | AssignmentTarget::PrivateFieldExpression(_)
        );
        if member {
            self.visit_assignment_target(&it.binding);
        }
        self.conditional(it.init.span(), |this| this.visit_expression(&it.init));
        if !member {
            self.visit_assignment_target(&it.binding);
        }
    }

    fn visit_simple_assignment_target(&mut self, it: &SimpleAssignmentTarget<'a>) {
        match it {
            SimpleAssignmentTarget::AssignmentTargetIdentifier(id) => {
                // Written in a form the evaluator does not follow.
                if let Some(b) = self.tracked_at(id.span.start) {
                    self.locals.remove(&b);
                }
            }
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

    fn visit_assignment_target_property_identifier(
        &mut self,
        it: &oxc_ast::ast::AssignmentTargetPropertyIdentifier<'a>,
    ) {
        if let Some(init) = &it.init {
            self.conditional(init.span(), |this| this.visit_expression(init));
        }
        if let Some(b) = self.tracked_at(it.binding.span.start) {
            self.locals.remove(&b);
        }
    }

    fn visit_assignment_expression(&mut self, it: &AssignmentExpression<'a>) {
        let _ = self.assignment(it);
    }

    fn visit_update_expression(&mut self, it: &UpdateExpression<'a>) {
        let _ = self.update(it);
    }

    fn visit_call_expression(&mut self, it: &CallExpression<'a>) {
        self.sensitive_expression(&it.callee);
        // A direct call of a closed function: note what it passes, once the
        // analysis of this site holds for every time it runs.
        let callee = match it.callee.without_parentheses() {
            Expression::Identifier(id) if self.quiet == 0 && self.spec.is_none() => self
                .facts
                .binding(id.span.start)
                .filter(|(b, _)| self.facts.closed.contains(b))
                .map(|(b, _)| (id.span.start, b)),
            _ => None,
        };
        let Some((at, b)) = callee else {
            for argument in &it.arguments {
                self.visit_argument(argument);
            }
            return;
        };
        let mut args = Vec::new();
        let mut spread = false;
        for argument in &it.arguments {
            match argument.as_expression() {
                Some(e) if !spread => {
                    let abs = self.expr(e);
                    self.record(e, &abs);
                    args.push(match abs {
                        Abs::Known(v) => Some(v),
                        _ => None,
                    });
                }
                _ => {
                    spread = true;
                    self.visit_argument(argument);
                }
            }
        }
        match self.call_sites.entry(at) {
            std::collections::hash_map::Entry::Vacant(slot) => {
                slot.insert(CallSite {
                    callee: b,
                    args,
                    spread,
                });
            }
            std::collections::hash_map::Entry::Occupied(mut slot) => {
                let site = slot.get_mut();
                site.spread |= spread;
                if site.args.len() != args.len() {
                    // Shapes never change; stay safe if they did.
                    site.args.truncate(site.args.len().min(args.len()));
                    site.spread = true;
                }
                for (old, new) in site.args.iter_mut().zip(args) {
                    if !matches!((&*old, &new), (Some(a), Some(c)) if same(a, c)) {
                        *old = None;
                    }
                }
            }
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
