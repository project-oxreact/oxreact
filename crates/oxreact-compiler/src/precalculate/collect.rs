// SPDX-License-Identifier: MIT
//! First pass: lexical scopes, bindings and every reference to them,
//! gathered before any value is folded. References are resolved to the
//! binding they denote by walking the scope tree, so a name reused in many
//! functions is many independent bindings. Where resolution could be
//! ambiguous (Annex B block functions, duplicate declarations, `arguments`)
//! the binding and every outer binding of the name are poisoned and never
//! trusted. The second pass trusts a binding only when these facts rule
//! out writes, escapes, captures and dynamic scope.

use std::cell::Cell;
use std::collections::{HashMap, HashSet};

use oxc_ast::AstKind;
use oxc_ast::ast::{
    ArrowFunctionBody, AssignmentTargetPropertyIdentifier, BindingIdentifier, BindingPattern,
    BreakStatement, CallExpression, ContinueStatement, Expression, FormalParameter, Function,
    FunctionBody, FunctionType, IdentifierReference, ModuleDeclaration, Program,
    SimpleAssignmentTarget, VariableDeclarationKind, VariableDeclarator, WithStatement,
};
use oxc_ast_visit::{Visit, walk};
use oxc_span::{GetSpan, Span};
use oxc_syntax::operator::UnaryOperator;
use oxc_syntax::scope::{ScopeFlags, ScopeId};

use super::value::Value;

pub(super) type BindingId = usize;

pub(super) fn key(span: Span) -> (u32, u32) {
    (span.start, span.end)
}

fn contains(span: Span, at: u32) -> bool {
    span.start <= at && at < span.end
}

/// Where a `const` with a plain identifier and an initializer lives.
#[derive(Clone, Copy, Debug)]
pub(super) struct Decl {
    /// The function, class, static block or program that runs it.
    pub owner: Span,
    /// The statement list it is declared in.
    pub container: Span,
    /// The declarator; references before its end may see the TDZ.
    pub span: Span,
}

/// A `let`, `var` or simple parameter whose value can be followed through
/// the control flow of its owner, if no other function can touch it.
#[derive(Clone, Copy, Debug)]
pub(super) struct Local {
    pub owner: Span,
    /// Where the binding is visible: the block (or `for`) for `let`, the
    /// function body for `var`, the whole function for parameters.
    pub container: Span,
    pub kind: LocalKind,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum LocalKind {
    Let,
    Var,
    Param,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Kind {
    Const,
    Let,
    Var,
    Param,
    Function,
    Class,
    Catch,
    Import,
    /// The name of a function or class expression, visible inside it.
    Name,
    Other,
}

#[derive(Debug)]
pub(super) struct Binding {
    pub name: String,
    kind: Kind,
    /// References inside it (and not shadowed) resolve to this binding.
    pub region: Span,
    pub declarations: u32,
    /// Some reference may denote this binding or another one: never trust
    /// it.
    pub poisoned: bool,
    /// The foldable `const` declaration, when the binding is one.
    pub decl: Option<Decl>,
    /// A `let` or `var` declared once, with an initializer, directly in a
    /// statement list, and never assigned anywhere else: it behaves as a
    /// `const` declaration once initialized.
    pub write_once: Option<Decl>,
    /// Why a `const` declaration cannot be a candidate.
    pub rejected: Option<&'static str>,
    pub written: bool,
    /// Some reference uses the value other than to read a property, or the
    /// binding is exported: an object bound to it may be aliased or mutated.
    pub escaped: bool,
    /// Declared by an `export` declaration: other modules can read it.
    pub exported: bool,
    pub refs: u32,
    /// Start offsets of every read, sorted.
    pub ref_starts: Vec<u32>,
    pub local: Option<Local>,
    /// Why the binding is not followed through control flow.
    pub local_rejected: Option<&'static str>,
    /// Final verdict: the evaluator may follow this binding's value.
    pub tracked: bool,
    /// Start offsets of writes and declarators, sorted.
    pub writes: Vec<u32>,
    /// Every read and write with the innermost owner it occurs in.
    sites: Vec<(u32, Span)>,
}

impl Binding {
    /// The declaration whose initializer is the binding's only value.
    pub fn constant(&self, write_once: bool) -> Option<Decl> {
        self.decl.or(self.write_once.filter(|_| write_once))
    }

    /// True when some read of this binding starts inside `span`.
    pub fn read_in(&self, span: Span) -> bool {
        let i = self.ref_starts.partition_point(|&r| r < span.start);
        self.ref_starts.get(i).is_some_and(|&r| r < span.end)
    }

    /// Declared once (or as repeated `var`s) and never ambiguous.
    pub fn unique(&self) -> bool {
        !self.poisoned && (self.declarations == 1 || self.kind == Kind::Var)
    }
}

fn use_strict(body: &FunctionBody<'_>) -> bool {
    body.directives.iter().any(|d| d.directive == "use strict")
}

fn arrow_strict(body: &ArrowFunctionBody<'_>) -> bool {
    matches!(body, ArrowFunctionBody::FunctionBody(b) if use_strict(b))
}

/// Call sites that pass a literal to one binding, for specialization.
#[derive(Debug, Default)]
pub(super) struct Calls {
    pub total: u32,
    /// (argument index, literal) per call site, in source order.
    pub literals: Vec<(u32, Value)>,
}

/// A function bound to a binding that is declared once and never written.
#[derive(Debug)]
pub(super) struct Callee {
    pub binding: BindingId,
    pub name: String,
    /// Simple parameters, `None` for patterns, defaults and rest.
    pub params: Vec<Option<BindingId>>,
    /// The own name of a named function expression, another way to reach
    /// the function from inside it.
    pub self_name: Option<BindingId>,
    /// The function is strict code.
    pub strict: bool,
    /// `Ok` when every call of the function is one of the direct calls
    /// counted in [`Facts::calls`]: nothing else can obtain the function
    /// object. Otherwise why not.
    pub closed: Result<(), &'static str>,
}

#[derive(Debug, Default)]
pub(super) struct Facts {
    pub bindings: Vec<Binding>,
    /// Identifier offset (reference, write target or declared name) to the
    /// binding it denotes. Absent: a global.
    pub resolved: HashMap<u32, BindingId>,
    /// `with` or a direct `eval` anywhere: name resolution is dynamic.
    pub dynamic_scope: bool,
    /// Parsed as a module (top-level bindings are not global properties).
    pub module: bool,
    /// The module imports or re-exports another module: in a cycle, the
    /// other module may call this one's hoisted functions before its body.
    pub module_dependencies: bool,
    pub program: Span,
    /// Start offsets of `break` and `continue`, in source order.
    pub jumps: Vec<u32>,
    /// Start offsets of references to `arguments`.
    pub arguments: Vec<u32>,
    pub calls: HashMap<BindingId, Calls>,
    /// Named functions by the span of their `Function` or arrow.
    pub callees: HashMap<(u32, u32), Callee>,
    /// Bindings of callees whose every call is a counted direct call.
    pub closed: HashSet<BindingId>,
    /// Tracked `var` bindings by the span of their owner.
    pub owner_vars: HashMap<(u32, u32), Vec<BindingId>>,
    /// Tracked bindings by the span (owner or block) where they go out of
    /// scope.
    pub scoped: HashMap<(u32, u32), Vec<BindingId>>,
    /// Every write of a tracked binding, sorted by offset.
    pub tracked_writes: Vec<(u32, BindingId)>,
}

impl Facts {
    pub fn has_jump(&self, span: Span) -> bool {
        let i = self.jumps.partition_point(|&j| j < span.start);
        self.jumps.get(i).is_some_and(|&j| j < span.end)
    }

    fn uses_arguments(&self, span: Span) -> bool {
        let i = self.arguments.partition_point(|&j| j < span.start);
        self.arguments.get(i).is_some_and(|&j| j < span.end)
    }

    pub fn binding(&self, at: u32) -> Option<(BindingId, &Binding)> {
        self.resolved.get(&at).map(|&b| (b, &self.bindings[b]))
    }
}

pub(super) fn is_owner(kind: &AstKind<'_>) -> bool {
    matches!(
        kind,
        AstKind::Program(_)
            | AstKind::Function(_)
            | AstKind::ArrowFunctionExpression(_)
            | AstKind::Class(_)
            | AstKind::StaticBlock(_)
    )
}

/// Statement lists that scope `let` and `const`.
pub(super) fn is_container(kind: &AstKind<'_>) -> bool {
    matches!(
        kind,
        AstKind::Program(_)
            | AstKind::BlockStatement(_)
            | AstKind::FunctionBody(_)
            | AstKind::StaticBlock(_)
    )
}

/// A literal argument, as minifiers write them (`!0`, `void 0`, `-1`).
fn literal_argument(e: &Expression<'_>) -> Option<Value> {
    match e.without_parentheses() {
        Expression::NumericLiteral(n) => Some(Value::Number(n.value)),
        Expression::StringLiteral(s) => s.value.as_str().map(|s| Value::String(s.to_owned())),
        Expression::BooleanLiteral(b) => Some(Value::Bool(b.value)),
        Expression::NullLiteral(_) => Some(Value::Null),
        Expression::UnaryExpression(u) => match (u.operator, u.argument.without_parentheses()) {
            (UnaryOperator::Void, Expression::NumericLiteral(_)) => Some(Value::Undefined),
            (UnaryOperator::UnaryNegation, Expression::NumericLiteral(n)) => {
                Some(Value::Number(-n.value))
            }
            (UnaryOperator::LogicalNot, Expression::NumericLiteral(n)) => {
                Some(Value::Bool(n.value == 0.0))
            }
            _ => None,
        },
        _ => None,
    }
}

#[derive(Debug)]
struct Scope {
    parent: Option<usize>,
    names: HashMap<u32, BindingId>,
    span: Span,
    /// `var` and hoisted functions land here (functions, programs, static
    /// blocks).
    var_scope: bool,
    /// The body of a function or arrow: where its non-parameter
    /// declarations are visible.
    body: Option<Span>,
}

#[derive(Clone, Copy, Debug)]
enum SiteKind {
    Read { member: bool },
    Write,
    Init,
}

#[derive(Debug)]
struct Site {
    atom: u32,
    scope: usize,
    offset: u32,
    owner: Span,
    kind: SiteKind,
}

#[derive(Default)]
pub(super) struct Collect<'a> {
    stack: Vec<AstKind<'a>>,
    owners: Vec<Span>,
    /// Strict mode of each enclosing owner.
    strict: Vec<bool>,
    scopes: Vec<Scope>,
    scope_stack: Vec<usize>,
    atoms: HashMap<String, u32>,
    names: Vec<String>,
    sites: Vec<Site>,
    /// Declared identifier offset to its binding.
    declared: HashMap<u32, BindingId>,
    /// Simple parameters by the start of their `FormalParameter`.
    params: HashMap<u32, BindingId>,
    /// The name of a class expression, declared once its scope opens.
    class_name: Option<(u32, Span)>,
    calls: Vec<(u32, Vec<(u32, Value)>)>,
    pub facts: Facts,
}

impl<'a> Collect<'a> {
    fn atom(&mut self, name: &str) -> u32 {
        if let Some(&a) = self.atoms.get(name) {
            return a;
        }
        let a = u32::try_from(self.names.len()).expect("fewer names than source bytes");
        self.atoms.insert(name.to_owned(), a);
        self.names.push(name.to_owned());
        a
    }

    fn owner(&self) -> Span {
        *self.owners.last().expect("program is an owner")
    }

    fn scope(&self) -> usize {
        *self.scope_stack.last().expect("program is a scope")
    }

    fn var_scope(&self) -> usize {
        self.scope_stack
            .iter()
            .rev()
            .copied()
            .find(|&s| self.scopes[s].var_scope)
            .expect("program is a var scope")
    }

    /// Where a non-parameter declaration in `scope` is visible.
    fn region(&self, scope: usize) -> Span {
        let s = &self.scopes[scope];
        s.body.unwrap_or(s.span)
    }

    fn declare(&mut self, scope: usize, atom: u32, kind: Kind, region: Span) -> BindingId {
        if let Some(&b) = self.scopes[scope].names.get(&atom) {
            let binding = &mut self.facts.bindings[b];
            binding.declarations += 1;
            if !(binding.kind == Kind::Var && kind == Kind::Var) {
                binding.poisoned = true;
            }
            if region.start <= binding.region.start && binding.region.end <= region.end {
                binding.region = region;
            }
            return b;
        }
        let id = self.facts.bindings.len();
        let name = self.names[atom as usize].clone();
        self.facts.bindings.push(Binding {
            // `arguments` is also an implicit binding of every function.
            poisoned: name == "arguments",
            name,
            kind,
            region,
            declarations: 1,
            decl: None,
            write_once: None,
            rejected: None,
            written: false,
            escaped: false,
            exported: false,
            refs: 0,
            ref_starts: Vec::new(),
            local: None,
            local_rejected: None,
            tracked: false,
            writes: Vec::new(),
            sites: Vec::new(),
        });
        self.scopes[scope].names.insert(atom, id);
        id
    }

    fn site(&mut self, name: &str, offset: u32, kind: SiteKind) {
        let atom = self.atom(name);
        let owner = self.owner();
        let scope = self.scope();
        self.sites.push(Site {
            atom,
            scope,
            offset,
            owner,
            kind,
        });
    }

    /// The innermost non-parenthesis ancestor at or below `depth` from the
    /// top of the stack, with the span of the child it contains.
    fn parent(&self, mut index: usize, mut child: Span) -> Option<(usize, AstKind<'a>, Span)> {
        while index > 0 {
            index -= 1;
            match self.stack[index] {
                AstKind::ParenthesizedExpression(p) => child = p.span,
                kind => return Some((index, kind, child)),
            }
        }
        None
    }

    /// True when the reference at `span` is the object of a property read
    /// whose result is only consumed as a value.
    fn is_member_read(&self, span: Span) -> bool {
        let Some((index, parent, child)) = self.parent(self.stack.len(), span) else {
            return false;
        };
        let member = match parent {
            AstKind::StaticMemberExpression(m) if m.object.span() == child => m.span,
            AstKind::ComputedMemberExpression(m) if m.object.span() == child => m.span,
            _ => return false,
        };
        let Some((_, grand, child)) = self.parent(index, member) else {
            return false;
        };
        value_context(grand, child)
    }

    /// The binding `site` denotes. A site that reaches a poisoned binding
    /// may denote any binding of its name further out: poison them too.
    fn resolve(&mut self, site: &Site) -> Option<BindingId> {
        let mut scope = Some(site.scope);
        let mut found = None;
        while let Some(s) = scope {
            if let Some(&b) = self.scopes[s].names.get(&site.atom) {
                let binding = &mut self.facts.bindings[b];
                if contains(binding.region, site.offset) {
                    match found {
                        None => {
                            if !binding.poisoned {
                                return Some(b);
                            }
                            found = Some(b);
                        }
                        Some(_) => binding.poisoned = true,
                    }
                }
            }
            scope = self.scopes[s].parent;
        }
        found
    }

    /// Resolve every site, then decide which bindings the evaluator may
    /// follow through control flow.
    fn finish(&mut self) {
        let sites = std::mem::take(&mut self.sites);
        let resolved: Vec<Option<BindingId>> = sites.iter().map(|s| self.resolve(s)).collect();
        for (site, b) in sites.iter().zip(resolved) {
            let Some(b) = b else { continue };
            self.facts.resolved.insert(site.offset, b);
            let binding = &mut self.facts.bindings[b];
            binding.sites.push((site.offset, site.owner));
            match site.kind {
                SiteKind::Read { member } => {
                    binding.refs += 1;
                    binding.ref_starts.push(site.offset);
                    binding.escaped |= !member;
                }
                SiteKind::Write => {
                    binding.written = true;
                    binding.escaped = true;
                    binding.refs += 1;
                    binding.writes.push(site.offset);
                }
                SiteKind::Init => binding.writes.push(site.offset),
            }
        }
        for (&offset, &b) in &self.declared {
            self.facts.resolved.entry(offset).or_insert(b);
        }
        let dynamic = self.facts.dynamic_scope;
        let module = self.facts.module;
        let program = self.facts.program;
        for binding in &mut self.facts.bindings {
            // Script top-level `let` and `var` are shared with every other
            // script, which may assign them.
            if binding.written
                || binding.declarations != 1
                || binding.poisoned
                || binding.decl.is_some()
                || dynamic
                || binding
                    .write_once
                    .is_some_and(|d| d.container == program && !module)
            {
                binding.write_once = None;
            }
        }
        for b in 0..self.facts.bindings.len() {
            let binding = &self.facts.bindings[b];
            let Some(local) = binding.local else { continue };
            let reason = if dynamic {
                Some("dynamic-scope")
            } else if !binding.unique() {
                Some("binding-shadowed")
            } else if binding.sites.iter().any(|&(_, owner)| owner != local.owner) {
                Some("binding-captured")
            } else if local.kind == LocalKind::Param && self.facts.uses_arguments(local.owner) {
                Some("arguments-alias")
            } else if local.container == program && !module {
                // Script top-level bindings are global object properties
                // or shared with every other script.
                Some("global-binding")
            } else {
                None
            };
            let binding = &mut self.facts.bindings[b];
            binding.tracked = reason.is_none();
            binding.local_rejected = reason;
            if reason.is_some() {
                continue;
            }
            let writes: Vec<(u32, BindingId)> = binding.writes.iter().map(|&w| (w, b)).collect();
            self.facts.tracked_writes.extend(writes);
            if local.kind == LocalKind::Var {
                self.facts
                    .owner_vars
                    .entry(key(local.owner))
                    .or_default()
                    .push(b);
            }
            self.facts
                .scoped
                .entry(key(local.container))
                .or_default()
                .push(b);
            if local.container != local.owner {
                self.facts
                    .scoped
                    .entry(key(local.owner))
                    .or_default()
                    .push(b);
            }
        }
        self.facts.tracked_writes.sort_unstable();
        for binding in &mut self.facts.bindings {
            binding.writes.sort_unstable();
            binding.ref_starts.sort_unstable();
            binding.sites = Vec::new();
        }
        for (callee, literals) in std::mem::take(&mut self.calls) {
            let Some(&b) = self.facts.resolved.get(&callee) else {
                continue;
            };
            let calls = self.facts.calls.entry(b).or_default();
            calls.total += 1;
            calls.literals.extend(literals);
        }
        // A callee must be one immutable binding; drop the others.
        let bindings = &self.facts.bindings;
        self.facts
            .callees
            .retain(|_, c| bindings[c.binding].unique() && !bindings[c.binding].written);
        let module = self.facts.module;
        let dynamic = self.facts.dynamic_scope;
        let program = self.facts.program;
        for callee in self.facts.callees.values_mut() {
            let binding = &self.facts.bindings[callee.binding];
            let calls = self.facts.calls.get(&callee.binding).map_or(0, |c| c.total);
            callee.closed = if !callee.strict {
                // `g.caller` in a function a sloppy function calls returns
                // it. No engine exposes a strict function that way.
                Err("sloppy")
            } else if !module && binding.region == program {
                // Other scripts see script top-level declarations.
                Err("global-binding")
            } else if dynamic {
                Err("dynamic-scope")
            } else if binding.exported {
                Err("exported")
            } else if binding.refs != calls {
                // Some reference is not the callee of a direct call: the
                // function value can be stored, passed, exported, called
                // with `new`, `.call` or a tag, or read with `typeof`.
                Err("escapes")
            } else if callee
                .self_name
                .is_some_and(|n| self.facts.bindings[n].refs > 0)
            {
                Err("self-reference")
            } else if calls == 0 {
                Err("no-calls")
            } else {
                Ok(())
            };
            if callee.closed.is_ok() {
                self.facts.closed.insert(callee.binding);
            }
        }
    }

    fn param_list(&self, items: &[FormalParameter<'_>], rest: bool) -> Vec<Option<BindingId>> {
        let mut params: Vec<Option<BindingId>> = items
            .iter()
            .map(|p| self.params.get(&p.span.start).copied())
            .collect();
        if rest {
            params.push(None);
        }
        params
    }

    /// Declare the identifier the stack top introduces.
    fn declare_identifier(&mut self, it: &BindingIdentifier<'a>) {
        let atom = self.atom(it.name.as_str());
        let parent = self.stack.last().copied();
        let b = match parent {
            Some(AstKind::Function(f)) if f.id.as_ref().is_some_and(|id| id.span == it.span) => {
                if f.r#type == FunctionType::FunctionDeclaration {
                    // Bound in the enclosing scope, created on its entry.
                    let n = self.scope_stack.len();
                    let outer = self.scope_stack[n.saturating_sub(2)];
                    let region = self.region(outer);
                    let b = self.declare(outer, atom, Kind::Function, region);
                    if !self.scopes[outer].var_scope {
                        // Annex B also binds a block function in the
                        // enclosing function's var scope.
                        self.facts.bindings[b].poisoned = true;
                        let var = self.scope_stack[..n.saturating_sub(1)]
                            .iter()
                            .rev()
                            .copied()
                            .find(|&s| self.scopes[s].var_scope)
                            .expect("program is a var scope");
                        let region = self.region(var);
                        let hoisted = self.declare(var, atom, Kind::Other, region);
                        self.facts.bindings[hoisted].poisoned = true;
                    }
                    b
                } else {
                    let scope = self.scope();
                    self.declare(scope, atom, Kind::Name, f.span)
                }
            }
            Some(AstKind::Class(c)) if c.id.as_ref().is_some_and(|id| id.span == it.span) => {
                if c.is_declaration() {
                    let scope = self.scope();
                    let region = self.region(scope);
                    self.declare(scope, atom, Kind::Class, region)
                } else {
                    self.class_name = Some((atom, it.span));
                    return;
                }
            }
            _ => {
                let context = self.stack.iter().rev().find_map(|k| match k {
                    AstKind::VariableDeclaration(d) => Some(match d.kind {
                        VariableDeclarationKind::Var => Kind::Var,
                        VariableDeclarationKind::Let => Kind::Let,
                        VariableDeclarationKind::Const => Kind::Const,
                        _ => Kind::Other,
                    }),
                    AstKind::FormalParameter(_) => Some(Kind::Param),
                    AstKind::CatchParameter(_) => Some(Kind::Catch),
                    AstKind::ImportSpecifier(_)
                    | AstKind::ImportDefaultSpecifier(_)
                    | AstKind::ImportNamespaceSpecifier(_) => Some(Kind::Import),
                    _ => None,
                });
                let kind = context.unwrap_or(Kind::Other);
                let owner = self.owner();
                match kind {
                    Kind::Var => {
                        let scope = self.var_scope();
                        let region = self.region(scope);
                        self.declare(scope, atom, kind, region)
                    }
                    Kind::Param => {
                        let scope = self.scope();
                        let span = self.scopes[scope].span;
                        let b = self.declare(scope, atom, kind, span);
                        if let Some(AstKind::FormalParameter(p)) = parent
                            && p.initializer.is_none()
                            && matches!(&p.pattern, BindingPattern::BindingIdentifier(id) if id.span == it.span)
                        {
                            self.params.insert(p.span.start, b);
                            self.facts.bindings[b].local = Some(Local {
                                owner,
                                container: span,
                                kind: LocalKind::Param,
                            });
                        }
                        b
                    }
                    Kind::Import => {
                        let program = self.facts.program;
                        self.declare(0, atom, kind, program)
                    }
                    Kind::Catch => {
                        let scope = self.scope();
                        let span = self.scopes[scope].span;
                        self.declare(scope, atom, kind, span)
                    }
                    _ => {
                        let scope = self.scope();
                        let region = self.region(scope);
                        let b = self.declare(scope, atom, kind, region);
                        if kind == Kind::Other {
                            self.facts.bindings[b].poisoned = true;
                        }
                        b
                    }
                }
            }
        };
        self.declared.insert(it.span.start, b);
    }
}

/// Contexts that consume an expression's value and never its reference: no
/// write, delete, call receiver or iteration target. Anything not listed is
/// treated as an escape.
fn value_context(kind: AstKind<'_>, child: Span) -> bool {
    match kind {
        AstKind::CallExpression(c) => c.callee.span() != child,
        AstKind::NewExpression(n) => n.callee.span() != child,
        AstKind::UnaryExpression(u) => u.operator != UnaryOperator::Delete,
        AstKind::AssignmentExpression(a) => a.right.span() == child,
        AstKind::AssignmentTargetWithDefault(a) => a.init.span() == child,
        AstKind::AssignmentPattern(a) => a.right.span() == child,
        AstKind::BinaryExpression(_)
        | AstKind::LogicalExpression(_)
        | AstKind::ConditionalExpression(_)
        | AstKind::TemplateLiteral(_)
        | AstKind::VariableDeclarator(_)
        | AstKind::ReturnStatement(_)
        | AstKind::ExpressionStatement(_)
        | AstKind::ArrayExpression(_)
        | AstKind::ObjectProperty(_)
        | AstKind::StaticMemberExpression(_)
        | AstKind::ComputedMemberExpression(_)
        | AstKind::SequenceExpression(_)
        | AstKind::SwitchStatement(_)
        | AstKind::SwitchCase(_)
        | AstKind::IfStatement(_)
        | AstKind::WhileStatement(_)
        | AstKind::DoWhileStatement(_)
        | AstKind::ForStatement(_)
        | AstKind::ThrowStatement(_)
        | AstKind::AwaitExpression(_)
        | AstKind::ChainExpression(_)
        | AstKind::ExportDefaultDeclaration(_)
        | AstKind::PropertyDefinition(_) => true,
        _ => false,
    }
}

impl<'a> Visit<'a> for Collect<'a> {
    fn enter_node(&mut self, kind: AstKind<'a>) {
        if is_owner(&kind) {
            self.owners.push(kind.span());
            let outer = self.strict.last().copied().unwrap_or(false);
            let strict = match kind {
                AstKind::Program(p) => {
                    p.source_type.is_module()
                        || p.directives.iter().any(|d| d.directive == "use strict")
                }
                AstKind::Function(f) => outer || f.body.as_ref().is_some_and(|b| use_strict(b)),
                AstKind::ArrowFunctionExpression(a) => outer || arrow_strict(&a.body),
                // Class bodies are strict code.
                _ => true,
            };
            self.strict.push(strict);
        }
        self.stack.push(kind);
    }

    fn leave_node(&mut self, kind: AstKind<'a>) {
        self.stack.pop();
        if is_owner(&kind) {
            self.owners.pop();
            self.strict.pop();
        }
    }

    fn enter_scope(&mut self, _: ScopeFlags, _: &Cell<Option<ScopeId>>) {
        let node = self.stack.last().copied();
        let (span, var_scope, body) = match node {
            Some(AstKind::Function(f)) => (f.span, true, f.body.as_ref().map(|b| b.span)),
            Some(AstKind::ArrowFunctionExpression(a)) => (
                a.span,
                true,
                match &a.body {
                    ArrowFunctionBody::FunctionBody(b) => Some(b.span),
                    other => Some(other.span()),
                },
            ),
            Some(AstKind::Program(p)) => (p.span, true, None),
            Some(AstKind::StaticBlock(s)) => (s.span, true, None),
            Some(kind) => (kind.span(), false, None),
            None => (Span::default(), false, None),
        };
        let parent = self.scope_stack.last().copied();
        let id = self.scopes.len();
        self.scopes.push(Scope {
            parent,
            names: HashMap::new(),
            span,
            var_scope,
            body,
        });
        self.scope_stack.push(id);
        if let (Some(AstKind::Class(c)), Some((atom, _))) = (node, self.class_name.take()) {
            let b = self.declare(id, atom, Kind::Name, c.span);
            if let Some(name) = &c.id {
                self.declared.insert(name.span.start, b);
            }
        }
    }

    fn leave_scope(&mut self) {
        self.scope_stack.pop();
    }

    fn visit_program(&mut self, it: &Program<'a>) {
        self.facts.module = it.source_type.is_module();
        self.facts.program = it.span;
        walk::walk_program(self, it);
        self.finish();
    }

    fn visit_module_declaration(&mut self, it: &ModuleDeclaration<'a>) {
        match it {
            ModuleDeclaration::ImportDeclaration(_)
            | ModuleDeclaration::ExportAllDeclaration(_)
            | ModuleDeclaration::ExportFromDeclaration(_) => {
                self.facts.module_dependencies = true;
            }
            _ => {}
        }
        walk::walk_module_declaration(self, it);
    }

    fn visit_binding_identifier(&mut self, it: &BindingIdentifier<'a>) {
        self.declare_identifier(it);
    }

    fn visit_function(&mut self, it: &Function<'a>, flags: ScopeFlags) {
        walk::walk_function(self, it, flags);
        if it.r#type == FunctionType::FunctionDeclaration
            && let Some(id) = &it.id
            && let Some(&binding) = self.declared.get(&id.span.start)
        {
            if matches!(
                self.stack.last(),
                Some(
                    AstKind::ExportNamedDeclaration(_)
                        | AstKind::ExportDeclaration(_)
                        | AstKind::ExportDefaultDeclaration(_)
                )
            ) {
                self.facts.bindings[binding].exported = true;
            }
            let params = self.param_list(&it.params.items, it.params.rest.is_some());
            self.facts.callees.insert(
                key(it.span),
                Callee {
                    binding,
                    name: id.name.as_str().to_owned(),
                    params,
                    self_name: None,
                    strict: self.strict.last().copied().unwrap_or(false)
                        || it.body.as_ref().is_some_and(|b| use_strict(b)),
                    closed: Err("unresolved"),
                },
            );
        }
    }

    fn visit_variable_declarator(&mut self, it: &VariableDeclarator<'a>) {
        walk::walk_variable_declarator(self, it);
        let n = self.stack.len();
        let declaration = n.checked_sub(1).map(|i| self.stack[i]);
        let (
            Some(AstKind::VariableDeclaration(declaration)),
            BindingPattern::BindingIdentifier(id),
        ) = (declaration, &it.id)
        else {
            return;
        };
        let mut index = n - 1;
        let mut exported = false;
        while index > 0
            && matches!(
                self.stack[index - 1],
                AstKind::ExportNamedDeclaration(_) | AstKind::ExportDeclaration(_)
            )
        {
            exported = true;
            index -= 1;
        }
        let parent = index.checked_sub(1).map(|i| self.stack[i]);
        let owner = self.owner();
        let name = id.name.as_str();
        let Some(&b) = self.declared.get(&id.span.start) else {
            return;
        };
        if exported {
            self.facts.bindings[b].escaped = true;
            self.facts.bindings[b].exported = true;
        }
        match declaration.kind {
            VariableDeclarationKind::Const if it.init.is_some() => {
                let decl = match parent {
                    Some(k) if is_container(&k) => Ok(Decl {
                        owner,
                        container: k.span(),
                        span: it.span,
                    }),
                    Some(AstKind::SwitchCase(_)) => Err("switch-scope"),
                    Some(
                        AstKind::ForStatement(_)
                        | AstKind::ForInStatement(_)
                        | AstKind::ForOfStatement(_),
                    ) => Err("loop-head"),
                    _ => Err("declaration-context"),
                };
                if let Some(init) = &it.init {
                    let outer = self.strict.last().copied().unwrap_or(false);
                    let (params, self_name, strict) = match init.without_parentheses() {
                        Expression::FunctionExpression(f) => (
                            Some(self.param_list(&f.params.items, f.params.rest.is_some())),
                            f.id.as_ref()
                                .and_then(|id| self.declared.get(&id.span.start).copied()),
                            outer || f.body.as_ref().is_some_and(|b| use_strict(b)),
                        ),
                        Expression::ArrowFunctionExpression(f) => (
                            Some(self.param_list(&f.params.items, f.params.rest.is_some())),
                            None,
                            outer || arrow_strict(&f.body),
                        ),
                        _ => (None, None, false),
                    };
                    if let Some(params) = params {
                        self.facts.callees.insert(
                            key(init.without_parentheses().span()),
                            Callee {
                                binding: b,
                                name: name.to_owned(),
                                params,
                                self_name,
                                strict,
                                closed: Err("unresolved"),
                            },
                        );
                    }
                }
                let binding = &mut self.facts.bindings[b];
                match decl {
                    Ok(decl) => binding.decl = Some(decl),
                    Err(why) => binding.rejected = Some(why),
                }
            }
            VariableDeclarationKind::Let | VariableDeclarationKind::Var => {
                let var = declaration.kind == VariableDeclarationKind::Var;
                let local = match parent {
                    Some(k) if is_container(&k) => Ok(()),
                    Some(AstKind::ForStatement(_)) => Ok(()),
                    Some(AstKind::ForInStatement(_) | AstKind::ForOfStatement(_)) => {
                        Err("loop-head")
                    }
                    Some(AstKind::SwitchCase(_)) if !var => Err("switch-scope"),
                    Some(AstKind::SwitchCase(_)) => Ok(()),
                    _ => Err("declaration-context"),
                };
                // `let x;` sets `undefined`; `var x;` changes nothing.
                if it.init.is_some() || !var {
                    let offset = id.span.start;
                    let owner = self.owner();
                    let scope = self.scope();
                    let atom = self.atom(name);
                    self.sites.push(Site {
                        atom,
                        scope,
                        offset,
                        owner,
                        kind: SiteKind::Init,
                    });
                }
                let binding = &mut self.facts.bindings[b];
                if it.init.is_some()
                    && let Some(k) = parent
                    && is_container(&k)
                {
                    binding.write_once = Some(Decl {
                        owner,
                        container: k.span(),
                        span: it.span,
                    });
                }
                match local {
                    Ok(()) if binding.local_rejected.is_none() => {
                        binding.local = Some(Local {
                            owner,
                            container: binding.region,
                            kind: if var { LocalKind::Var } else { LocalKind::Let },
                        });
                    }
                    Ok(()) => {}
                    Err(why) => {
                        binding.local = None;
                        binding.local_rejected = Some(why);
                    }
                }
            }
            _ => {}
        }
    }

    fn visit_simple_assignment_target(&mut self, it: &SimpleAssignmentTarget<'a>) {
        if let SimpleAssignmentTarget::AssignmentTargetIdentifier(id) = it {
            self.site(id.name.as_str(), id.span.start, SiteKind::Write);
        } else {
            walk::walk_simple_assignment_target(self, it);
        }
    }

    fn visit_assignment_target_property_identifier(
        &mut self,
        it: &AssignmentTargetPropertyIdentifier<'a>,
    ) {
        self.site(
            it.binding.name.as_str(),
            it.binding.span.start,
            SiteKind::Write,
        );
        if let Some(init) = &it.init {
            self.visit_expression(init);
        }
    }

    fn visit_with_statement(&mut self, it: &WithStatement<'a>) {
        self.facts.dynamic_scope = true;
        walk::walk_with_statement(self, it);
    }

    fn visit_break_statement(&mut self, it: &BreakStatement<'a>) {
        self.facts.jumps.push(it.span.start);
    }

    fn visit_continue_statement(&mut self, it: &ContinueStatement<'a>) {
        self.facts.jumps.push(it.span.start);
    }

    fn visit_call_expression(&mut self, it: &CallExpression<'a>) {
        if let Expression::Identifier(id) = it.callee.without_parentheses() {
            if id.name == "eval" {
                self.facts.dynamic_scope = true;
            }
            let mut literals = Vec::new();
            for (i, argument) in it.arguments.iter().enumerate() {
                let Some(argument) = argument.as_expression() else {
                    break;
                };
                if let (Some(v), Ok(i)) = (literal_argument(argument), u32::try_from(i)) {
                    literals.push((i, v));
                }
            }
            self.calls.push((id.span.start, literals));
        }
        walk::walk_call_expression(self, it);
    }

    fn visit_identifier_reference(&mut self, it: &IdentifierReference<'a>) {
        let member = self.is_member_read(it.span);
        if it.name == "arguments" {
            self.facts.arguments.push(it.span.start);
        }
        self.site(it.name.as_str(), it.span.start, SiteKind::Read { member });
    }
}
