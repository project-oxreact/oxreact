// SPDX-License-Identifier: MIT
//! Collect syntax evidence without evaluating the application. We visit
//! dormant functions, both arms of branches and bundler import registries.

use std::collections::BTreeSet;

use oxc_allocator::Allocator;
use oxc_ast::{AstKind, ast::*};
use oxc_ast_visit::Visit;
use oxc_parser::Parser;
use oxc_span::{GetSpan, SourceType, Span};

use crate::{Action, Kind};

use crate::paths::Paths;

#[derive(Default)]
struct Scan<'a> {
    paths: Paths<'a>,
    facts: Vec<(usize, Action)>,
    witnessed: BTreeSet<&'static str>,
}

pub(super) fn scan(source: &str, kind: Kind) -> Vec<(usize, Action)> {
    let arena = Allocator::default();
    let syntax = match kind {
        Kind::Classic
        | Kind::DynamicScript
        | Kind::ImportScripts
        | Kind::Prelude
        | Kind::ScriptPreload => SourceType::script(),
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

pub(super) fn literal<'a>(expr: &Expression<'a>) -> Option<&'a str> {
    match expr.without_parentheses() {
        Expression::StringLiteral(s) => s.value.as_str(),
        Expression::TemplateLiteral(t) => t.single_quasi()?.as_str(),
        _ => None,
    }
}

pub(super) fn name<'a>(expr: &Expression<'a>) -> Option<&'a str> {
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
            "Worker" | "importScripts" => "workers",
            "SharedWorker" => "shared-workers",
            "serviceWorker" | "ServiceWorker" => "service-workers",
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
            "__oxreact" | "invokeNative" | "nativeInvoke" | "nativeModules" => "native",
            "HTMLIFrameElement" | "contentDocument" | "contentWindow" | "srcdoc" => "frames",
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
        // Traverse direct alternatives separately so an opaque arm never
        // hides a sibling literal. Bound the number of generated edges as
        // well as the cost of computing each string product.
        let mut todo = vec![(expr, span, false)];
        let mut remaining = crate::paths::MAX_CHOICES;
        while let Some((expr, at, module_url)) = todo.pop() {
            match expr.without_parentheses() {
                Expression::ConditionalExpression(branch) => {
                    todo.push((&branch.alternate, branch.alternate.span(), module_url));
                    todo.push((&branch.consequent, branch.consequent.span(), module_url));
                    continue;
                }
                Expression::StaticMemberExpression(member)
                    if !module_url
                        && member.property.name == "href"
                        && matches!(member.object, Expression::NewExpression(_)) =>
                {
                    todo.push((&member.object, at, false));
                    continue;
                }
                Expression::NewExpression(url)
                    if !module_url
                        && !self.paths.url_shadowed
                        && url.callee.is_specific_id("URL")
                        && url.arguments.len() == 2
                        && let Some(first) = url.arguments[0].as_expression()
                        && let Some(base) = url.arguments[1]
                            .as_expression()
                            .and_then(Expression::get_member_expr)
                        && matches!(base.object(), Expression::ImportMeta(_))
                        && base.static_property_name().is_some_and(|s| s == "url") =>
                {
                    todo.push((first, at, true));
                    continue;
                }
                _ => {}
            }
            if let Some(values) = self.paths.strings(expr) {
                if values.len() > remaining {
                    self.push(at, Action::Issue("executable URL expansion limit"));
                    break;
                }
                remaining -= values.len();
                for value in values {
                    let action = match (module_url, kind) {
                        (true, Kind::Worker) => Action::ModuleUrl(Kind::ModuleWorker, value),
                        (true, _) => Action::ModuleUrl(kind, value),
                        _ => Action::Link(kind, value),
                    };
                    self.push(at, action);
                }
            } else {
                self.push(
                    at,
                    Action::Issue(match kind {
                        Kind::Lazy => "unresolved dynamic import",
                        Kind::Frame => "unresolved frame URL",
                        Kind::DynamicScript => "unresolved dynamic script URL",
                        Kind::ImportScripts => "unresolved importScripts",
                        _ => "unresolved worker URL",
                    }),
                );
            }
        }
    }

    fn element_source(&mut self, tag: &str, prop: &str, value: &Expression<'_>) {
        let expr = value.without_parentheses();
        if let Expression::ConditionalExpression(branch) = expr {
            self.element_source(tag, prop, &branch.consequent);
            self.element_source(tag, prop, &branch.alternate);
        } else if !expr.is_void() && !matches!(expr, Expression::NullLiteral(_)) {
            if prop.eq_ignore_ascii_case("srcdoc") {
                if let Some(doc) = literal(expr) {
                    self.push(expr.span(), Action::Srcdoc(doc.to_owned()));
                } else {
                    self.push(
                        expr.span(),
                        Action::Issue("unresolved dynamic frame srcdoc"),
                    );
                }
            } else if prop.eq_ignore_ascii_case("src") {
                let kind = if tag == "script" {
                    Kind::DynamicScript
                } else {
                    Kind::Frame
                };
                self.alternatives(expr, kind, expr.span());
            }
        }
    }

    // JSX factories survive a production build as ordinary calls. Account
    // for every literal candidate even if a sibling property is dynamic.
    fn element_props(&mut self, tag: &str, props: &Expression<'_>) {
        match props.without_parentheses() {
            Expression::ObjectExpression(obj) => {
                for property in &obj.properties {
                    match property {
                        ObjectPropertyKind::ObjectProperty(prop) => {
                            for key in ["src", "srcDoc", "srcdoc"] {
                                if prop.key.is_specific_static_name(key) {
                                    self.element_source(tag, key, &prop.value);
                                }
                            }
                            if prop.computed && prop.key.static_name().is_none() {
                                self.push(
                                    prop.span,
                                    Action::Issue("computed executable element property"),
                                );
                            }
                        }
                        ObjectPropertyKind::SpreadProperty(spread) => {
                            self.element_props(tag, &spread.argument)
                        }
                    }
                }
            }
            Expression::NullLiteral(_) => {}
            _ => self.push(
                props.span(),
                Action::Issue("unknown executable element properties"),
            ),
        }
    }

    fn invocation(&mut self, span: Span, callee: &Expression<'_>, args: &[Argument<'_>]) {
        let first = args.first().and_then(Argument::as_expression);
        let member = callee.get_member_expr();
        let called = self.paths.worker_alias(callee).or_else(|| name(callee));
        match called {
            Some("for")
                if member.is_some_and(|m| m.object().is_specific_id("Symbol"))
                    && first.and_then(literal) == Some("oxreact.native") =>
            {
                self.feature(span, "native", "Oxreact native API lookup");
            }
            Some("jsx" | "jsxs" | "jsxDEV" | "createElement")
                if let Some(tag @ ("iframe" | "frame" | "script")) = first.and_then(literal) =>
            {
                if tag == "script" {
                    self.push(span, Action::Issue("dynamic script element"));
                } else {
                    self.feature(span, "frames", "frame element");
                }
                if let Some(props) = args.get(1).and_then(Argument::as_expression) {
                    self.element_props(tag, props);
                }
            }
            Some("setAttribute")
                if let Some(object) = member.map(MemberExpression::object)
                    && let Some(tag) = self.paths.element(object)
                    && let Some(prop) = first.and_then(literal)
                    && let Some(value) = args.get(1).and_then(Argument::as_expression) =>
            {
                self.element_source(tag, prop, value);
            }
            Some("Worker" | "SharedWorker") => {
                if called == Some("SharedWorker") {
                    self.feature(span, "shared-workers", "SharedWorker constructor");
                }
                if let Some(url) = first {
                    self.alternatives(url, Kind::Worker, span);
                } else {
                    self.push(span, Action::Issue("unresolved worker URL"));
                }
            }
            Some("register") if member.is_some_and(|m| self.paths.service_worker(m.object())) => {
                self.feature(span, "service-workers", "service worker registration");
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
                    self.paths.strings(arg).is_some()
                        || matches!(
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
            Some("get" | "has" | "hasOwn" | "getOwnPropertyDescriptor")
                if member.is_some_and(|m| {
                    m.object().is_specific_id("Reflect") || m.object().is_specific_id("Object")
                }) =>
            {
                if let Some(keys) = args
                    .get(1)
                    .and_then(Argument::as_expression)
                    .and_then(|expr| self.paths.strings(expr))
                {
                    for key in keys {
                        if called == Some("get") {
                            self.reference(span, &key);
                        } else {
                            self.observe(span, &key);
                        }
                    }
                } else {
                    self.feature(span, "web-platform", "reflective property lookup");
                }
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
            AstKind::AssignmentExpression(n)
                if let Some(member) = n.left.as_member_expression()
                    && let Some(key) =
                        member.static_property_name().and_then(|key| key.as_str()) =>
            {
                if let Some(tag) = self.paths.element(member.object()) {
                    self.element_source(tag, key, &n.right);
                } else if key.eq_ignore_ascii_case("srcdoc") {
                    self.element_source("iframe", key, &n.right);
                }
            }
            AstKind::ImportDeclaration(n) => {
                if n.with_clause.is_some() || n.phase.is_some() {
                    self.push(
                        n.span,
                        Action::Issue("unsupported import attributes or phase"),
                    );
                }
                self.link(n.span, Kind::Import, n.source.value.as_str())
            }
            AstKind::ExportFromDeclaration(n) => {
                if n.with_clause.is_some() {
                    self.push(n.span, Action::Issue("unsupported export attributes"));
                }
                self.link(n.span, Kind::Reexport, n.source.value.as_str())
            }
            AstKind::ExportAllDeclaration(n) => {
                if n.with_clause.is_some() {
                    self.push(n.span, Action::Issue("unsupported export attributes"));
                }
                self.link(n.span, Kind::Reexport, n.source.value.as_str())
            }
            AstKind::ImportExpression(n) => {
                if n.options.is_some() || n.phase.is_some() {
                    self.push(
                        n.span,
                        Action::Issue("unsupported dynamic import options or phase"),
                    );
                }
                self.alternatives(&n.source, Kind::Lazy, n.span);
            }
            AstKind::NewExpression(n) => self.invocation(n.span, &n.callee, &n.arguments),
            AstKind::CallExpression(n) => self.invocation(n.span, &n.callee, &n.arguments),
            AstKind::IdentifierReference(n) => self.reference(n.span, n.name.as_str()),
            AstKind::BindingProperty(n) => {
                if let Some(key) = n.key.static_name()
                    && let Some(key) = key.as_str()
                {
                    self.reference(n.span, key);
                } else if n.computed {
                    self.feature(n.span, "web-platform", "computed destructuring");
                }
            }
            AstKind::StaticMemberExpression(n) => self.reference(n.span, n.property.name.as_str()),
            AstKind::ComputedMemberExpression(n) => {
                if let Some(key) = literal(&n.expression) {
                    self.reference(n.span, key);
                } else if global(&n.object) {
                    if let Some(keys) = self.paths.strings(&n.expression) {
                        for key in keys {
                            self.reference(n.span, &key);
                        }
                    } else {
                        self.feature(n.span, "web-platform", "computed global property");
                    }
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
