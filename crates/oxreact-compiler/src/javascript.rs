// SPDX-License-Identifier: MIT
//! Collect syntax evidence without evaluating the application. We visit
//! dormant functions, both arms of branches and bundler import registries.

use std::collections::{BTreeMap, BTreeSet};

use oxc_allocator::Allocator;
use oxc_ast::{AstKind, ast::*};
use oxc_ast_visit::Visit;
use oxc_parser::Parser;
use oxc_span::{GetSpan, SourceType, Span};

use crate::{Action, Kind};

// Only immutable, top-level strings with a unique binding can stand in
// for literal URLs. An object registry can be mutated, even when declared
// const. Follow its literal import thunks instead of trusting its values.
#[derive(Default)]
struct Paths<'a>(BTreeMap<&'a str, (Span, &'a str)>);

impl<'a> Visit<'a> for Paths<'a> {
    fn visit_binding_identifier(&mut self, id: &BindingIdentifier<'a>) {
        if self
            .0
            .get(id.name.as_str())
            .is_some_and(|(span, _)| *span != id.span)
        {
            self.0.remove(id.name.as_str());
        }
    }
    fn visit_with_statement(&mut self, _: &WithStatement<'a>) {
        self.0.clear();
    }
}

impl<'a> Paths<'a> {
    fn collect(program: &Program<'a>) -> Self {
        let mut paths = Self::default();
        for stmt in &program.body {
            if let Statement::VariableDeclaration(decl) = stmt
                && decl.kind == VariableDeclarationKind::Const
            {
                for var in &decl.declarations {
                    if let BindingPattern::BindingIdentifier(id) = &var.id
                        && let Some(url) = var.init.as_ref().and_then(literal)
                    {
                        paths.0.insert(id.name.as_str(), (id.span, url));
                    }
                }
            }
        }
        if !paths.0.is_empty() {
            paths.visit_program(program);
        }
        paths
    }
}

#[derive(Default)]
struct Scan<'a> {
    paths: Paths<'a>,
    facts: Vec<(usize, Action)>,
    witnessed: BTreeSet<&'static str>,
}

pub(super) fn scan(source: &str, kind: Kind) -> Vec<(usize, Action)> {
    let arena = Allocator::default();
    let syntax = match kind {
        Kind::Classic | Kind::ImportScripts => SourceType::script(),
        Kind::Worker | Kind::ModuleWorker => SourceType::unambiguous(),
        _ => SourceType::mjs(),
    };
    let parsed = Parser::new(&arena, source, syntax).parse();
    let mut scan = Scan::default();
    if let Some(error) = parsed.diagnostics.first() {
        let offset = error.labels.first().map_or(0, |label| label.offset());
        scan.facts
            .push((offset as usize, Action::Issue("invalid JavaScript")));
    }
    if !parsed.fatal_error {
        scan.paths = Paths::collect(&parsed.program);
        scan.visit_program(&parsed.program);
    }
    scan.facts.sort_by_key(|(offset, _)| *offset);
    scan.facts
}

fn literal<'a>(expr: &Expression<'a>) -> Option<&'a str> {
    match expr.without_parentheses() {
        Expression::StringLiteral(s) => s.value.as_str(),
        Expression::TemplateLiteral(t) => t.single_quasi()?.as_str(),
        _ => None,
    }
}

fn name<'a>(expr: &Expression<'a>) -> Option<&'a str> {
    match expr.without_parentheses() {
        Expression::Identifier(id) => Some(id.name.as_str()),
        Expression::SequenceExpression(seq) => name(seq.expressions.last()?),
        expr => expr.get_member_expr()?.static_property_name()?.as_str(),
    }
}

fn global(expr: &Expression<'_>) -> bool {
    matches!(expr.without_parentheses(), Expression::Identifier(id)
        if matches!(id.name.as_str(), "self" | "globalThis" | "window" | "document"))
}

impl Scan<'_> {
    fn push(&mut self, span: Span, action: Action) {
        self.facts.push((span.start as usize, action));
    }

    fn feature(&mut self, span: Span, family: &'static str, why: &'static str) {
        if self.witnessed.insert(why) {
            self.push(span, Action::Use(family, why));
        }
    }

    fn observe(&mut self, span: Span, property: &str) {
        let family = match property {
            "Worker" | "SharedWorker" | "serviceWorker" | "importScripts" => "workers",
            "localStorage" | "sessionStorage" | "indexedDB" => "storage",
            "fetch" | "WebSocket" | "XMLHttpRequest" | "EventSource" => "network",
            "CanvasRenderingContext2D" | "OffscreenCanvas" | "getContext" | "HTMLCanvasElement" => {
                "canvas"
            }
            "WebAssembly" => "wasm",
            "crypto" | "subtle" => "crypto",
            "clipboard" | "ClipboardItem" => "clipboard",
            "FileReader" | "File" | "showOpenFilePicker" => "files",
            "Intl" => "intl",
            "MutationObserver" | "ResizeObserver" | "IntersectionObserver" => "observers",
            "__oxreact" | "invokeNative" => "native",
            "history" => "history",
            "postMessage" | "MessageChannel" => "messaging",
            _ => return,
        };
        // The first reference is a witness even when only used in typeof or 'in'.
        if self.witnessed.insert(family) {
            self.push(
                span,
                Action::Use(family, "API reference or feature detection"),
            );
        }
    }

    fn link(&mut self, span: Span, kind: Kind, value: Option<&str>) {
        self.push(
            span,
            match value {
                Some(value) => Action::Link(kind, value.to_owned()),
                None => Action::Issue("non-Unicode script URL"),
            },
        );
    }

    fn alternatives(&mut self, expr: &Expression<'_>, kind: Kind, span: Span) {
        match expr.without_parentheses() {
            Expression::Identifier(id)
                if let Some(&(_, path)) = self.paths.0.get(id.name.as_str()) =>
            {
                self.link(span, kind, Some(path));
            }
            Expression::ConditionalExpression(branch) => {
                self.alternatives(&branch.consequent, kind, branch.consequent.span());
                self.alternatives(&branch.alternate, kind, branch.alternate.span());
            }
            Expression::StaticMemberExpression(member)
                if kind == Kind::Worker
                    && member.property.name == "href"
                    && matches!(member.object, Expression::NewExpression(_)) =>
            {
                self.alternatives(&member.object, kind, span);
            }
            Expression::NewExpression(url)
                if kind == Kind::Worker
                    && url.callee.is_specific_id("URL")
                    && url.arguments.len() == 2
                    && let Some(first) = url.arguments[0].as_expression()
                    && let Some(base) = url.arguments[1]
                        .as_expression()
                        .and_then(Expression::get_member_expr)
                    && matches!(base.object(), Expression::ImportMeta(_))
                    && base.static_property_name().is_some_and(|s| s == "url") =>
            {
                self.alternatives(first, Kind::ModuleWorker, span);
            }
            _ => match literal(expr) {
                Some(value) => self.link(span, kind, Some(value)),
                None => self.push(
                    span,
                    Action::Issue(match kind {
                        Kind::Lazy => "unresolved dynamic import",
                        Kind::ImportScripts => "unresolved importScripts",
                        _ => "unresolved worker URL",
                    }),
                ),
            },
        }
    }

    fn invocation(&mut self, span: Span, callee: &Expression<'_>, args: &[Argument<'_>]) {
        let first = args.first().and_then(Argument::as_expression);
        let member = callee.get_member_expr();
        match name(callee) {
            Some("Worker" | "SharedWorker") => {
                if let Some(url) = first {
                    self.alternatives(url, Kind::Worker, span);
                } else {
                    self.push(span, Action::Issue("unresolved worker URL"));
                }
            }
            Some("register")
                if member.is_some_and(|m| name(m.object()) == Some("serviceWorker")) =>
            {
                if let Some(url) = first {
                    self.alternatives(url, Kind::Worker, span);
                } else {
                    self.push(span, Action::Issue("unresolved service worker"));
                }
            }
            Some("importScripts") => {
                for arg in args {
                    if let Some(expr) = arg.as_expression() {
                        self.alternatives(expr, Kind::ImportScripts, arg.span());
                    } else {
                        self.push(arg.span(), Action::Issue("unresolved importScripts"));
                    }
                }
            }
            Some(
                "constructor" | "AsyncFunction" | "GeneratorFunction" | "AsyncGeneratorFunction",
            ) => {
                self.push(span, Action::Issue("possible dynamic Function constructor"));
            }
            Some("setTimeout" | "setInterval")
                if first.is_some_and(|arg| {
                    matches!(
                        arg.without_parentheses(),
                        Expression::TemplateLiteral(_)
                            | Expression::StringLiteral(_)
                            | Expression::BinaryExpression(_)
                    )
                }) =>
            {
                self.push(span, Action::Issue("string timer"));
            }
            Some("createElement" | "createElementNS") => {
                let index = usize::from(name(callee) == Some("createElementNS"));
                let tag = args
                    .get(index)
                    .and_then(Argument::as_expression)
                    .and_then(literal);
                match tag {
                    Some(t) if t.eq_ignore_ascii_case("script") => {
                        self.push(span, Action::Issue("dynamic script element"))
                    }
                    None if member.is_some_and(|m| m.object().is_specific_id("document")) => self
                        .push(
                            span,
                            Action::Issue("unknown element type may create a script"),
                        ),
                    _ => {}
                }
            }
            Some("write" | "writeln")
                if member.is_some_and(|m| m.object().is_specific_id("document")) =>
            {
                self.push(span, Action::Issue("document.write may introduce scripts"));
            }
            Some("require") if member.is_none() => {
                self.push(span, Action::Issue("unresolved require"))
            }
            Some(
                "keys"
                | "entries"
                | "values"
                | "ownKeys"
                | "getOwnPropertyNames"
                | "getOwnPropertyDescriptors",
            ) => {
                self.feature(span, "web-platform", "reflective enumeration");
            }
            None if member.is_some_and(|m| global(m.object())) => {
                self.push(span, Action::Issue("unresolved global call"));
            }
            _ => {}
        }
    }

    fn reference(&mut self, span: Span, property: &str) {
        match property {
            "eval" => self.push(span, Action::Issue("dynamic eval reference")),
            "Function" => self.push(span, Action::Issue("dynamic Function reference")),
            _ => self.observe(span, property),
        }
    }
}

impl<'a> Visit<'a> for Scan<'a> {
    fn enter_node(&mut self, node: AstKind<'a>) {
        match node {
            AstKind::ImportDeclaration(n) => {
                self.link(n.span, Kind::Import, n.source.value.as_str())
            }
            AstKind::ExportFromDeclaration(n) => {
                self.link(n.span, Kind::Reexport, n.source.value.as_str())
            }
            AstKind::ExportAllDeclaration(n) => {
                self.link(n.span, Kind::Reexport, n.source.value.as_str())
            }
            AstKind::ImportExpression(n) => self.alternatives(&n.source, Kind::Lazy, n.span),
            AstKind::NewExpression(n) => self.invocation(n.span, &n.callee, &n.arguments),
            AstKind::CallExpression(n) => self.invocation(n.span, &n.callee, &n.arguments),
            AstKind::IdentifierReference(n) => self.reference(n.span, n.name.as_str()),
            AstKind::BindingProperty(n) => {
                for key in ["eval", "Function"] {
                    if n.key.is_specific_static_name(key) {
                        self.reference(n.span, key);
                    }
                }
            }
            AstKind::StaticMemberExpression(n) => self.reference(n.span, n.property.name.as_str()),
            AstKind::ComputedMemberExpression(n) => {
                if let Some(key) = literal(&n.expression) {
                    self.reference(n.span, key);
                } else if global(&n.object) {
                    self.feature(n.span, "web-platform", "computed global property");
                }
            }
            AstKind::ForInStatement(n) => {
                self.feature(n.span, "web-platform", "reflective enumeration")
            }
            AstKind::BinaryExpression(n)
                if n.operator == oxc_syntax::operator::BinaryOperator::In =>
            {
                if let Some(key) = literal(&n.left) {
                    self.observe(n.span, key);
                } else {
                    self.feature(n.span, "web-platform", "computed feature detection");
                }
            }
            _ => {}
        }
    }
}
