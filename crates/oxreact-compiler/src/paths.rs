// SPDX-License-Identifier: MIT
//! Finite URL alternatives. Only combine primitive strings. Never dispatch
//! coercion, read a mutable registry or decide which route the user takes.

use std::collections::BTreeMap;

use oxc_ast::ast::*;
use oxc_ast_visit::Visit;
use oxc_span::Span;
use oxc_syntax::operator::BinaryOperator;

use crate::javascript::{literal, name};

pub(super) const MAX_CHOICES: usize = 64;
const MAX_BYTES: usize = 8192;

fn product(prefixes: &[String], suffixes: &[String]) -> Option<Vec<String>> {
    if prefixes.len().checked_mul(suffixes.len())? > MAX_CHOICES {
        return None;
    }
    let mut out = Vec::new();
    for prefix in prefixes {
        for suffix in suffixes {
            if prefix.len() + suffix.len() > MAX_BYTES {
                return None;
            }
            out.push(format!("{prefix}{suffix}"));
        }
    }
    Some(out)
}

#[derive(Default)]
pub(super) struct Paths<'a> {
    bindings: BTreeMap<&'a str, (Span, Known)>,
    pub url_shadowed: bool,
}

enum Known {
    Strings(Vec<String>),
    Worker(&'static str),
    ServiceWorker,
    Frame,
    Script,
}

// This only adds reachability edges. A shadowed built-in can lead to
// extra candidates and can never prove that the rest of the host is dead.
fn worker_reference(expr: &Expression<'_>) -> Option<Known> {
    let key = match expr.without_parentheses() {
        Expression::CallExpression(call)
            if call
                .callee
                .get_member_expr()
                .is_some_and(|member| member.object().is_specific_id("Reflect"))
                && name(&call.callee) == Some("get") =>
        {
            literal(call.arguments.get(1)?.as_expression()?)?
        }
        expr => name(expr)?,
    };
    match key {
        "Worker" => Some(Known::Worker("Worker")),
        "SharedWorker" => Some(Known::Worker("SharedWorker")),
        "serviceWorker" => Some(Known::ServiceWorker),
        _ => None,
    }
}

impl<'a> Visit<'a> for Paths<'a> {
    fn visit_binding_identifier(&mut self, id: &BindingIdentifier<'a>) {
        self.url_shadowed |= id.name == "URL";
        if self
            .bindings
            .get(id.name.as_str())
            .is_some_and(|(span, _)| *span != id.span)
        {
            self.bindings.remove(id.name.as_str());
        }
    }
    fn visit_with_statement(&mut self, _: &WithStatement<'a>) {
        self.bindings.clear();
        self.url_shadowed = true;
    }
}

impl<'a> Paths<'a> {
    pub fn collect(program: &Program<'a>) -> Self {
        let mut paths = Self::default();
        // A single top-level immutable binding is sufficient. A declaration
        // anywhere else with the same name invalidates this shortcut.
        let empty = Self::default();
        for statement in &program.body {
            let Statement::VariableDeclaration(decl) = statement else {
                continue;
            };
            if decl.kind != VariableDeclarationKind::Const {
                continue;
            }
            for var in &decl.declarations {
                let (BindingPattern::BindingIdentifier(id), Some(init)) = (&var.id, &var.init)
                else {
                    continue;
                };
                let known = match init.without_parentheses() {
                    Expression::CallExpression(call)
                        if name(&call.callee) == Some("createElement") =>
                    {
                        let tag = call
                            .arguments
                            .first()
                            .and_then(Argument::as_expression)
                            .and_then(literal);
                        match tag {
                            Some(tag) if tag.eq_ignore_ascii_case("iframe") => Known::Frame,
                            Some(tag) if tag.eq_ignore_ascii_case("script") => Known::Script,
                            _ => continue,
                        }
                    }
                    expr => match worker_reference(expr) {
                        Some(worker) => worker,
                        None => match empty.strings(expr) {
                            Some(strings) => Known::Strings(strings),
                            None => continue,
                        },
                    },
                };
                paths.bindings.insert(id.name.as_str(), (id.span, known));
            }
        }
        paths.visit_program(program);
        paths
    }

    fn binding(&self, expr: &Expression<'_>) -> Option<&Known> {
        let id = expr.without_parentheses().get_identifier_reference()?;
        Some(&self.bindings.get(id.name.as_str())?.1)
    }

    pub fn worker_alias(&self, expr: &Expression<'_>) -> Option<&'static str> {
        match self.binding(expr) {
            Some(Known::Worker(name)) => Some(name),
            None if let Some(Known::Worker(name)) = worker_reference(expr) => Some(name),
            _ => None,
        }
    }

    pub fn service_worker(&self, expr: &Expression<'_>) -> bool {
        matches!(worker_reference(expr), Some(Known::ServiceWorker))
            || matches!(self.binding(expr), Some(Known::ServiceWorker))
    }

    pub fn element(&self, expr: &Expression<'_>) -> Option<&'static str> {
        match self.binding(expr)? {
            Known::Frame => Some("iframe"),
            Known::Script => Some("script"),
            _ => None,
        }
    }

    pub fn strings(&self, expr: &Expression<'_>) -> Option<Vec<String>> {
        let mut values = self.expand(expr, 0, &mut 256)?;
        values.sort();
        values.dedup();
        Some(values)
    }

    fn expand(&self, expr: &Expression<'_>, depth: u8, budget: &mut u16) -> Option<Vec<String>> {
        if depth >= 32 {
            return None;
        }
        *budget = budget.checked_sub(1)?;
        if let Some(value) = literal(expr) {
            return (value.len() <= MAX_BYTES).then(|| vec![value.to_owned()]);
        }
        let mut child = |expr: &Expression<'_>| self.expand(expr, depth + 1, budget);
        match expr.without_parentheses() {
            Expression::Identifier(_) => match self.binding(expr)? {
                Known::Strings(strings) => Some(strings.clone()),
                _ => None,
            },
            Expression::ConditionalExpression(branch) => {
                let mut values = child(&branch.consequent)?;
                values.extend(child(&branch.alternate)?);
                (values.len() <= MAX_CHOICES).then_some(values)
            }
            Expression::BinaryExpression(op) if op.operator == BinaryOperator::Addition => {
                product(&child(&op.left)?, &child(&op.right)?)
            }
            Expression::TemplateLiteral(t) => {
                let mut values = vec![String::new()];
                for (i, part) in t.quasis.iter().enumerate() {
                    let text = part.value.cooked?.as_str()?;
                    if text.len() > MAX_BYTES {
                        return None;
                    }
                    values = product(&values, &[text.to_owned()])?;
                    if let Some(expr) = t.expressions.get(i) {
                        values = product(&values, &child(expr)?)?;
                    }
                }
                Some(values)
            }
            Expression::SequenceExpression(seq) => child(seq.expressions.last()?),
            _ => None,
        }
    }
}
