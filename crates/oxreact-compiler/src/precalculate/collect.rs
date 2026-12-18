// SPDX-License-Identifier: MIT
//! First pass: facts about every name in one source, gathered before any
//! value is folded. The second pass trusts a binding only when these facts
//! rule out shadowing, writes, escapes and dynamic scope.

use std::collections::HashMap;

use oxc_ast::AstKind;
use oxc_ast::ast::{
    AssignmentTargetPropertyIdentifier, BindingIdentifier, BindingPattern, CallExpression,
    Expression, IdentifierReference, SimpleAssignmentTarget, VariableDeclarationKind,
    VariableDeclarator, WithStatement,
};
use oxc_ast_visit::{Visit, walk};
use oxc_span::{GetSpan, Span};
use oxc_syntax::operator::UnaryOperator;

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

#[derive(Debug, Default)]
pub(super) struct NameInfo {
    /// Binding identifiers with this name anywhere in the source.
    pub declared: u32,
    /// The single foldable declaration, when the name has one.
    pub decl: Option<Decl>,
    /// Why a `const` declaration of the name cannot be a candidate.
    pub rejected: Option<&'static str>,
    pub written: bool,
    /// Some reference uses the value other than to read a property, or the
    /// binding is exported: an object bound to it may be aliased or mutated.
    pub escaped: bool,
    pub refs: u32,
    /// Start offsets of every reference, in visit order.
    pub ref_starts: Vec<u32>,
}

#[derive(Debug, Default)]
pub(super) struct Facts {
    pub names: HashMap<String, NameInfo>,
    /// `with` or a direct `eval` anywhere: name resolution is dynamic.
    pub dynamic_scope: bool,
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

#[derive(Default)]
pub(super) struct Collect<'a> {
    stack: Vec<AstKind<'a>>,
    owners: Vec<Span>,
    pub facts: Facts,
}

impl<'a> Collect<'a> {
    fn name(&mut self, name: &str) -> &mut NameInfo {
        self.facts.names.entry(name.to_owned()).or_default()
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
        }
        self.stack.push(kind);
    }

    fn leave_node(&mut self, kind: AstKind<'a>) {
        self.stack.pop();
        if is_owner(&kind) {
            self.owners.pop();
        }
    }

    fn visit_binding_identifier(&mut self, it: &BindingIdentifier<'a>) {
        self.name(it.name.as_str()).declared += 1;
    }

    fn visit_variable_declarator(&mut self, it: &VariableDeclarator<'a>) {
        let n = self.stack.len();
        if let (
            Some(AstKind::VariableDeclaration(declaration)),
            BindingPattern::BindingIdentifier(id),
            Some(_),
        ) = (n.checked_sub(1).map(|i| self.stack[i]), &it.id, &it.init)
            && declaration.kind == VariableDeclarationKind::Const
        {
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
            let owner = *self.owners.last().expect("program is an owner");
            let decl = match parent {
                Some(
                    k @ (AstKind::Program(_)
                    | AstKind::BlockStatement(_)
                    | AstKind::FunctionBody(_)
                    | AstKind::StaticBlock(_)),
                ) => Ok(Decl {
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
            let info = self.name(id.name.as_str());
            info.escaped |= exported;
            match decl {
                Ok(decl) => info.decl = Some(decl),
                Err(why) => info.rejected = Some(why),
            }
        }
        walk::walk_variable_declarator(self, it);
    }

    fn visit_simple_assignment_target(&mut self, it: &SimpleAssignmentTarget<'a>) {
        if let SimpleAssignmentTarget::AssignmentTargetIdentifier(id) = it {
            let info = self.name(id.name.as_str());
            info.written = true;
            info.escaped = true;
            info.refs += 1;
        } else {
            walk::walk_simple_assignment_target(self, it);
        }
    }

    fn visit_assignment_target_property_identifier(
        &mut self,
        it: &AssignmentTargetPropertyIdentifier<'a>,
    ) {
        let info = self.name(it.binding.name.as_str());
        info.written = true;
        info.escaped = true;
        info.refs += 1;
        if let Some(init) = &it.init {
            self.visit_expression(init);
        }
    }

    fn visit_with_statement(&mut self, it: &WithStatement<'a>) {
        self.facts.dynamic_scope = true;
        walk::walk_with_statement(self, it);
    }

    fn visit_call_expression(&mut self, it: &CallExpression<'a>) {
        if matches!(&it.callee.without_parentheses(), Expression::Identifier(id) if id.name == "eval")
        {
            self.facts.dynamic_scope = true;
        }
        walk::walk_call_expression(self, it);
    }

    fn visit_identifier_reference(&mut self, it: &IdentifierReference<'a>) {
        let read = self.is_member_read(it.span);
        let info = self.name(it.name.as_str());
        info.refs += 1;
        info.ref_starts.push(it.span.start);
        info.escaped |= !read;
    }
}
