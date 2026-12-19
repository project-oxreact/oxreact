// SPDX-License-Identifier: MIT
//! oxc AST to compiled-root IR. Each `reason` call is a construct the
//! lowering cannot state completely; any reason keeps the root on React.

use std::collections::HashMap;

use oxc_allocator::Allocator;
use oxc_ast::ast::{
    self, Argument, ArrayExpressionElement, ArrowFunctionExpression, BindingPattern, Expression,
    Function, ImportDeclarationSpecifier, JSXAttributeItem, JSXAttributeName, JSXAttributeValue,
    JSXChild, JSXElement, JSXElementName, JSXExpression, ModuleExportName, ObjectPropertyKind,
    PropertyKey, PropertyKind, Statement, VariableDeclarationKind,
};
use oxc_parser::Parser;
use oxc_span::{GetSpan, SourceType, Span};
use oxc_syntax::operator::{BinaryOperator, LogicalOperator, UnaryOperator};

use super::Reason;
use crate::eval::{Env, Evaluator};
use crate::ir::{
    self, Action, Attr, AttrKind, BinOp, Callback, Child, Element, Expr, Handler, Item, Let,
    ListRegion, LogOp, Prop, Region, StateDecl, Stmt, UnOp,
};
use crate::value::{Lit, Value};

struct Cx<'s> {
    file: String,
    source: &'s str,
    lines: Vec<u32>,
    reasons: Vec<Reason>,
}

impl<'s> Cx<'s> {
    fn new(file: &str, source: &'s str) -> Self {
        let mut lines = vec![0];
        lines.extend(source.match_indices('\n').map(|(i, _)| i as u32 + 1));
        Self {
            file: file.into(),
            source,
            lines,
            reasons: Vec::new(),
        }
    }

    fn reason(&mut self, span: Span, code: &str, message: impl Into<String>) {
        let line = self.lines.partition_point(|&s| s <= span.start);
        let column = span.start - self.lines[line.saturating_sub(1)] + 1;
        self.reasons.push(Reason {
            code: code.into(),
            message: message.into(),
            file: self.file.clone(),
            line: line as u32,
            column,
        });
    }

    fn text(&self, span: Span) -> &'s str {
        let s = &self.source[span.start as usize..span.end as usize];
        if s.len() > 80 {
            &s[..s.char_indices().nth(77).map_or(s.len(), |(i, _)| i)]
        } else {
            s
        }
    }
}

fn parse<'a>(
    alloc: &'a Allocator,
    cx: &mut Cx<'_>,
    file: &str,
    source: &'a str,
) -> Option<ast::Program<'a>> {
    let source_type = SourceType::from_path(file).unwrap_or(SourceType::tsx());
    let ret = Parser::new(alloc, source, source_type).parse();
    if ret.panicked_or_failed() {
        cx.reason(Span::new(0, 0), "parse-error", "the module does not parse");
        return None;
    }
    Some(ret.program)
}

trait ParseOutcome {
    fn panicked_or_failed(&self) -> bool;
}

impl ParseOutcome for oxc_parser::ParserReturn<'_> {
    fn panicked_or_failed(&self) -> bool {
        self.fatal_error || !self.diagnostics.is_empty()
    }
}

#[derive(Clone, Copy)]
enum FnRef<'a> {
    Decl(&'a Function<'a>),
    Arrow(&'a ArrowFunctionExpression<'a>),
}

impl FnRef<'_> {
    fn key(self) -> usize {
        match self {
            FnRef::Decl(f) => std::ptr::from_ref(f) as usize,
            FnRef::Arrow(f) => std::ptr::from_ref(f) as usize,
        }
    }

    fn span(self) -> Span {
        match self {
            FnRef::Decl(f) => f.span,
            FnRef::Arrow(f) => f.span,
        }
    }
}

#[derive(Clone, Copy)]
enum Binding<'a> {
    State(u32),
    Setter(u32),
    /// A `useReducer` hook's dispatch function.
    Dispatch(u32),
    Local(u32),
    Const(u32),
    /// A function declared in the component: a handler or an inlined call.
    Func(FnRef<'a>),
    /// A module-level function: lowered to a pure `ir::Function` when called
    /// or used as a reducer or initializer.
    ModuleFn(FnRef<'a>),
    /// A handler's event parameter: any use escapes.
    Event,
    UseState,
    UseReducer,
    /// The component itself, or another module binding the analyzer does
    /// not lower.
    Unlowered,
    /// A binding whose declaration already produced a reason; uses add none.
    Poisoned,
    /// A `const` of this block read before its declaration ran: JavaScript
    /// throws a ReferenceError (the temporal dead zone) rather than read an
    /// outer binding of the same name.
    Tdz,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    /// Module constants: no state, no locals, no calls (a module function
    /// may not be initialized yet).
    Const,
    /// Initial state arguments: closed like `Const`, but evaluated at mount,
    /// after the module, so pure module functions may be called.
    Init,
    Render,
    Handler,
    Updater,
    /// The body of a pure function: its own parameters and locals, module
    /// constants and other pure functions.
    Pure,
}

impl Mode {
    fn closed(self) -> bool {
        matches!(self, Mode::Const | Mode::Init)
    }
}

/// A `throw` statement in a pure function: lowered to
/// `Stmt::Unreachable(site)`, which the proof must show unreachable.
pub(crate) struct ThrowSite {
    pub span: Span,
}

struct Lower<'a, 's> {
    cx: Cx<'s>,
    module: HashMap<String, Binding<'a>>,
    scopes: Vec<HashMap<String, Binding<'a>>>,
    consts: Vec<Lit>,
    const_values: Vec<Value>,
    states: Vec<StateDecl>,
    locals: Vec<String>,
    render: Vec<Let>,
    handlers: Vec<Handler>,
    handler_cache: HashMap<usize, u32>,
    inlining: Vec<usize>,
    retained: Vec<String>,
    functions: Vec<ir::Function>,
    function_cache: HashMap<usize, u32>,
    /// Pure functions being lowered (keys), innermost last.
    lowering: Vec<usize>,
    /// Local slots of each function being lowered, innermost last.
    function_locals: Vec<Vec<u32>>,
    /// Scopes below this index belong to the code around the pure function
    /// being lowered; its body may not read them.
    floor: Option<usize>,
    /// Enclosing switch statements in the pure function being lowered.
    switches: usize,
    throws: Vec<ThrowSite>,
}

const MAX_INLINE: usize = 8;

/// React 19 APIs the IR has no model for, with the reason code.
fn react_api_reason(name: &str) -> (&'static str, String) {
    let code = match name {
        "useEffect" | "useLayoutEffect" | "useInsertionEffect" => "unsupported-effect",
        "useRef" | "createRef" | "forwardRef" | "useImperativeHandle" => "ref-escape",
        "useContext" | "createContext" => "unsupported-context",
        "useMemo" | "useCallback" | "memo" => "unsupported-memo",
        "useReducer"
        | "useSyncExternalStore"
        | "useTransition"
        | "useDeferredValue"
        | "useOptimistic"
        | "useActionState"
        | "use"
        | "useId"
        | "startTransition" => "unsupported-hook",
        "Suspense" | "lazy" => "unsupported-suspense",
        _ => "unsupported-react-api",
    };
    (
        code,
        format!("React API `{name}` is not modeled by compiled roots"),
    )
}

impl<'a, 's> Lower<'a, 's> {
    fn new(cx: Cx<'s>) -> Self {
        Self {
            cx,
            module: HashMap::new(),
            scopes: Vec::new(),
            consts: Vec::new(),
            const_values: Vec::new(),
            states: Vec::new(),
            locals: Vec::new(),
            render: Vec::new(),
            handlers: Vec::new(),
            handler_cache: HashMap::new(),
            inlining: Vec::new(),
            retained: Vec::new(),
            functions: Vec::new(),
            function_cache: HashMap::new(),
            lowering: Vec::new(),
            function_locals: Vec::new(),
            floor: None,
            switches: 0,
            throws: Vec::new(),
        }
    }

    fn reason(&mut self, span: Span, code: &str, message: impl Into<String>) {
        self.cx.reason(span, code, message);
    }

    fn local(&mut self, name: &str) -> u32 {
        self.locals.push(name.into());
        let l = self.locals.len() as u32 - 1;
        if let Some(frame) = self.function_locals.last_mut() {
            frame.push(l);
        }
        l
    }

    /// Binds every `const` and `let` a block declares as not yet
    /// initialized: until its declaration runs, a name refers to this
    /// block's binding, never to an outer one.
    fn hoist(&mut self, stmts: &'a [Statement<'a>]) {
        for stmt in stmts {
            let decl = match stmt {
                Statement::VariableDeclaration(d) => d,
                Statement::ExportNamedDeclaration(_) => continue,
                _ => continue,
            };
            if decl.kind == VariableDeclarationKind::Var {
                continue;
            }
            for d in &decl.declarations {
                let mut names = Vec::new();
                pattern_names(&d.id, &mut names);
                for n in names {
                    self.bind(n, Binding::Tdz);
                }
            }
        }
    }

    fn bind(&mut self, name: &str, b: Binding<'a>) {
        self.scopes
            .last_mut()
            .expect("a scope")
            .insert(name.into(), b);
    }

    fn lookup(&self, name: &str) -> Option<Binding<'a>> {
        self.lookup_at(name).map(|(b, _)| b)
    }

    /// The binding and the scope index it was found at (None: module).
    fn lookup_at(&self, name: &str) -> Option<(Binding<'a>, Option<usize>)> {
        self.scopes
            .iter()
            .enumerate()
            .rev()
            .find_map(|(i, s)| s.get(name).map(|b| (*b, Some(i))))
            .or_else(|| self.module.get(name).map(|b| (*b, None)))
    }

    // ---- module ------------------------------------------------------

    fn module_items(
        &mut self,
        program: &'a ast::Program<'a>,
        export: &str,
    ) -> Option<&'a Function<'a>> {
        let mut component = None;
        for stmt in &program.body {
            match stmt {
                Statement::ImportDeclaration(import) => self.import(import),
                Statement::VariableDeclaration(decl) => self.module_const(decl),
                Statement::FunctionDeclaration(f) => {
                    if let Some(id) = &f.id {
                        let b = if id.name == export {
                            Binding::Unlowered
                        } else {
                            Binding::ModuleFn(FnRef::Decl(f))
                        };
                        self.module.insert(id.name.to_string(), b);
                    }
                }
                Statement::ExportNamedDeclaration(e)
                    if e.specifiers.is_empty() || e.export_kind.is_type() => {}
                Statement::ExportDeclaration(e) => match &e.declaration {
                    ast::Declaration::FunctionDeclaration(f) => {
                        if let Some(id) = &f.id {
                            let b = if id.name == export {
                                component = Some(&**f);
                                Binding::Unlowered
                            } else {
                                Binding::ModuleFn(FnRef::Decl(f))
                            };
                            self.module.insert(id.name.to_string(), b);
                        }
                    }
                    ast::Declaration::VariableDeclaration(decl) => self.module_const(decl),
                    d if is_type_declaration(d) => {}
                    _ => self.reason(
                        stmt.span(),
                        "module-declaration",
                        "unsupported exported declaration",
                    ),
                },
                Statement::ExportDefaultDeclaration(e) => match &e.declaration {
                    ast::ExportDefaultDeclarationKind::FunctionDeclaration(f)
                        if export == "default" =>
                    {
                        component = Some(&**f)
                    }
                    ast::ExportDefaultDeclarationKind::FunctionDeclaration(_) => {}
                    _ => self.reason(
                        stmt.span(),
                        "module-declaration",
                        "unsupported default export",
                    ),
                },
                s if s.as_declaration().is_some_and(is_type_declaration) => {}
                Statement::EmptyStatement(_) => {}
                other => self.reason(
                    other.span(),
                    "module-side-effect",
                    format!(
                        "module statement `{}` runs at import",
                        self.cx.text(other.span())
                    ),
                ),
            }
        }
        if component.is_none() {
            // A non-exported or default function component.
            for stmt in &program.body {
                if let Statement::FunctionDeclaration(f) = stmt
                    && f.id.as_ref().is_some_and(|id| id.name == export)
                {
                    component = Some(&**f);
                }
            }
        }
        component
    }

    fn import(&mut self, import: &'a ast::ImportDeclaration<'a>) {
        if import.import_kind.is_type() {
            return;
        }
        let source = import.source.value.as_str().unwrap_or_default();
        let Some(specifiers) = &import.specifiers else {
            if source.ends_with(".css") {
                self.retained.push(format!("stylesheet {source}: stays a document stylesheet (style, cascade and layout run as usual)"));
            } else {
                self.reason(
                    import.span,
                    "unknown-import",
                    format!("side-effect import of {source:?}"),
                );
            }
            return;
        };
        for spec in specifiers {
            match spec {
                ImportDeclarationSpecifier::ImportSpecifier(s) if s.import_kind.is_type() => {}
                ImportDeclarationSpecifier::ImportSpecifier(s) if source == "react" => {
                    let imported = export_name(&s.imported);
                    if imported == "useState" {
                        self.module
                            .insert(s.local.name.to_string(), Binding::UseState);
                    } else if imported == "useReducer" {
                        self.module
                            .insert(s.local.name.to_string(), Binding::UseReducer);
                    } else {
                        let (code, msg) = react_api_reason(imported);
                        self.reason(s.span, code, msg);
                    }
                }
                _ => {
                    self.reason(
                        spec.span(),
                        "unknown-import",
                        format!(
                            "import from {source:?}: the analyzer does not see into other modules"
                        ),
                    );
                }
            }
        }
    }

    fn module_const(&mut self, decl: &'a ast::VariableDeclaration<'a>) {
        if decl.kind != VariableDeclarationKind::Const {
            self.reason(
                decl.span,
                "mutable-module-binding",
                "module `let`/`var` bindings can change between renders",
            );
            for d in &decl.declarations {
                if let BindingPattern::BindingIdentifier(id) = &d.id {
                    self.module.insert(id.name.to_string(), Binding::Poisoned);
                }
            }
            return;
        }
        for d in &decl.declarations {
            let BindingPattern::BindingIdentifier(id) = &d.id else {
                self.reason(d.span, "destructuring", "destructured module constant");
                continue;
            };
            let Some(init) = &d.init else { continue };
            match init.get_inner_expression() {
                Expression::ArrowFunctionExpression(f) => {
                    self.module
                        .insert(id.name.to_string(), Binding::ModuleFn(FnRef::Arrow(f)));
                    continue;
                }
                Expression::FunctionExpression(f) => {
                    self.module
                        .insert(id.name.to_string(), Binding::ModuleFn(FnRef::Decl(f)));
                    continue;
                }
                _ => {}
            }
            self.scopes.push(HashMap::new());
            let lowered = self.expr(init, Mode::Const);
            self.scopes.pop();
            let Some(e) = lowered else {
                self.module.insert(id.name.to_string(), Binding::Poisoned);
                continue;
            };
            let ev = Evaluator {
                consts: &self.const_values,
                functions: &self.functions,
            };
            let mut env = Env {
                state: Default::default(),
                locals: Vec::new(),
            };
            match ev.eval(&mut env, &e) {
                Ok(v) => {
                    self.consts.push(v.to_lit());
                    self.const_values.push(v);
                    self.module.insert(
                        id.name.to_string(),
                        Binding::Const(self.consts.len() as u32 - 1),
                    );
                }
                Err(f) => self.reason(d.span, "constant-fault", f.0),
            }
        }
    }

    // ---- component ---------------------------------------------------

    fn component(&mut self, f: &'a Function<'a>) -> Option<Element> {
        if !f.params.items.is_empty() || f.params.rest.is_some() {
            self.reason(
                f.params.span,
                "component-props",
                "the root component takes props",
            );
        }
        if f.r#async || f.generator {
            self.reason(f.span, "component-shape", "async or generator component");
        }
        let body = f.body.as_ref()?;
        self.scopes.push(HashMap::new());
        self.hoist(&body.statements);
        for stmt in &body.statements {
            if let Statement::FunctionDeclaration(g) = stmt
                && let Some(id) = &g.id
            {
                self.bind(&id.name, Binding::Func(FnRef::Decl(g)));
            }
        }
        let mut root = None;
        let count = body.statements.len();
        for (i, stmt) in body.statements.iter().enumerate() {
            match stmt {
                Statement::VariableDeclaration(decl) => self.component_decl(decl),
                Statement::FunctionDeclaration(_) => {}
                Statement::ReturnStatement(r) if i + 1 == count => {
                    let Some(arg) = &r.argument else {
                        self.reason(r.span, "render-shape", "the component returns nothing");
                        continue;
                    };
                    match arg.get_inner_expression() {
                        Expression::JSXElement(el) => root = self.element(el, false),
                        other => self.reason(
                            other.span(),
                            "render-shape",
                            "the component must return one host element",
                        ),
                    }
                }
                Statement::ExpressionStatement(s) => {
                    if let Expression::CallExpression(c) = s.expression.get_inner_expression()
                        && let Expression::Identifier(id) = c.callee.get_inner_expression()
                        && id.name.starts_with("use")
                    {
                        let (code, msg) = react_api_reason(&id.name);
                        self.reason(s.span, code, msg);
                    } else {
                        self.reason(
                            s.span,
                            "render-side-effect",
                            format!("statement `{}` runs during render", self.cx.text(s.span)),
                        );
                    }
                }
                other => self.reason(
                    other.span(),
                    "render-control-flow",
                    "render control flow other than one final return",
                ),
            }
        }
        root
    }

    fn component_decl(&mut self, decl: &'a ast::VariableDeclaration<'a>) {
        if decl.kind != VariableDeclarationKind::Const {
            self.reason(
                decl.span,
                "mutable-local",
                "`let`/`var` in the component body",
            );
            return;
        }
        for d in &decl.declarations {
            let init = d.init.as_ref().map(|e| e.get_inner_expression());
            match (&d.id, init) {
                (BindingPattern::ArrayPattern(pattern), Some(Expression::CallExpression(call)))
                    if matches!(call.callee.get_inner_expression(), Expression::Identifier(id) if matches!(self.lookup(&id.name), Some(Binding::UseState))) =>
                {
                    self.use_state(pattern, call);
                }
                (BindingPattern::ArrayPattern(pattern), Some(Expression::CallExpression(call)))
                    if matches!(call.callee.get_inner_expression(), Expression::Identifier(id) if matches!(self.lookup(&id.name), Some(Binding::UseReducer))) =>
                {
                    self.use_reducer(pattern, call);
                }
                (
                    BindingPattern::BindingIdentifier(id),
                    Some(Expression::ArrowFunctionExpression(f)),
                ) => {
                    self.bind(&id.name, Binding::Func(FnRef::Arrow(f)));
                }
                (
                    BindingPattern::BindingIdentifier(id),
                    Some(Expression::FunctionExpression(f)),
                ) => {
                    self.bind(&id.name, Binding::Func(FnRef::Decl(f)));
                }
                (BindingPattern::BindingIdentifier(id), Some(init)) => {
                    if let Some(value) = self.expr(init, Mode::Render) {
                        let local = self.local(&id.name);
                        self.render.push(Let { local, value });
                        self.bind(&id.name, Binding::Local(local));
                    } else {
                        self.bind(&id.name, Binding::Poisoned);
                    }
                }
                _ => self.reason(
                    d.span,
                    "destructuring",
                    "unsupported binding pattern in the component",
                ),
            }
        }
    }

    fn use_state(&mut self, pattern: &'a ast::ArrayPattern<'a>, call: &'a ast::CallExpression<'a>) {
        if pattern.rest.is_some() || pattern.elements.len() > 2 || call.arguments.len() > 1 {
            self.reason(call.span, "hook-shape", "unsupported useState shape");
            return;
        }
        let init = match call.arguments.first() {
            None => Some(Expr::Lit(Lit::Undefined)),
            Some(Argument::SpreadElement(s)) => {
                self.reason(s.span, "hook-shape", "spread argument to useState");
                None
            }
            Some(arg) => {
                let e = arg.to_expression();
                // React calls a function initial state once, at mount, with
                // no arguments.
                match self.initializer(e) {
                    Some(Some(f)) => Some(Expr::Call(f, Vec::new())),
                    Some(None) => None,
                    None => {
                        let r = self.expr(e, Mode::Init);
                        if r.is_none() {
                            self.reason(
                                e.span(),
                                "state-init-not-closed",
                                "a useState initial value must be closed over module constants",
                            );
                        }
                        r
                    }
                }
            }
        };
        let Some(init) = init else {
            for el in pattern.elements.iter().flatten() {
                if let BindingPattern::BindingIdentifier(id) = el {
                    self.bind(&id.name, Binding::Poisoned);
                }
            }
            return;
        };
        self.bind_hook(pattern, init, None);
    }

    /// Binds `[value, update]` to a new hook.
    fn bind_hook(&mut self, pattern: &'a ast::ArrayPattern<'a>, init: Expr, reducer: Option<u32>) {
        let slot = self.states.len() as u32;
        let mut name = format!("state{slot}");
        for (i, el) in pattern.elements.iter().enumerate() {
            match el {
                None => {}
                Some(BindingPattern::BindingIdentifier(id)) => {
                    if i == 0 {
                        name = id.name.to_string();
                        self.bind(&id.name, Binding::State(slot));
                    } else if reducer.is_some() {
                        self.bind(&id.name, Binding::Dispatch(slot));
                    } else {
                        self.bind(&id.name, Binding::Setter(slot));
                    }
                }
                Some(other) => self.reason(other.span(), "hook-shape", "destructured hook element"),
            }
        }
        self.states.push(StateDecl {
            name,
            init,
            reducer,
        });
    }

    /// A function argument of a hook (lazy initial state, reducer, init):
    /// Some(Some(index)) when it is a pure function the compiler lowered,
    /// Some(None) when it is a function that cannot be (a reason was
    /// given), None when the expression is not a function.
    fn initializer(&mut self, e: &'a Expression<'a>) -> Option<Option<u32>> {
        match e.get_inner_expression() {
            Expression::ArrowFunctionExpression(f) => {
                Some(self.pure_function(FnRef::Arrow(f), format!("arrow@{}", f.span.start), false))
            }
            Expression::FunctionExpression(f) => Some(self.pure_function(
                FnRef::Decl(f),
                format!("function@{}", f.span.start),
                false,
            )),
            Expression::Identifier(id) => match self.lookup(&id.name) {
                Some(Binding::ModuleFn(f)) => {
                    Some(self.pure_function(f, id.name.to_string(), true))
                }
                Some(Binding::Func(_)) => {
                    self.reason(
                        id.span,
                        "reducer-shape",
                        format!(
                            "`{}` is declared in the component; hook functions must be module functions or closed inline arrows",
                            id.name
                        ),
                    );
                    Some(None)
                }
                _ => None,
            },
            _ => None,
        }
    }

    /// `const [state, dispatch] = useReducer(reducer, initialArg, init?)`.
    /// React 19 queues each dispatched action and, when it renders, applies
    /// the reducer passed to that render to each in order, then bails out
    /// with Object.is. A module function (or a closed arrow) is the same
    /// reducer on every render, so the program can name it once.
    fn use_reducer(
        &mut self,
        pattern: &'a ast::ArrayPattern<'a>,
        call: &'a ast::CallExpression<'a>,
    ) {
        let poison = |l: &mut Self| {
            for el in pattern.elements.iter().flatten() {
                if let BindingPattern::BindingIdentifier(id) = el {
                    l.bind(&id.name, Binding::Poisoned);
                }
            }
        };
        if pattern.rest.is_some()
            || pattern.elements.len() > 2
            || !(2..=3).contains(&call.arguments.len())
            || call
                .arguments
                .iter()
                .any(|a| matches!(a, Argument::SpreadElement(_)))
        {
            self.reason(
                call.span,
                "hook-shape",
                "useReducer takes (reducer, initialArg, init?)",
            );
            return poison(self);
        }
        let args: Vec<&'a Expression<'a>> =
            call.arguments.iter().map(|a| a.to_expression()).collect();
        let reducer = match self.initializer(args[0]) {
            Some(r) => r,
            None => {
                self.reason(
                    args[0].span(),
                    "reducer-shape",
                    "the reducer must be a module function or a closed inline arrow",
                );
                None
            }
        };
        let initial = self.expr(args[1], Mode::Init);
        if initial.is_none() {
            self.reason(
                args[1].span(),
                "state-init-not-closed",
                "useReducer's initial argument must be closed over module constants",
            );
        }
        let init = match args.get(2) {
            None => initial,
            Some(e) => match self.initializer(e) {
                Some(Some(f)) => initial.map(|a| Expr::Call(f, vec![a])),
                Some(None) => None,
                None => {
                    self.reason(
                        e.span(),
                        "reducer-shape",
                        "useReducer's init must be a module function or a closed inline arrow",
                    );
                    None
                }
            },
        };
        match (reducer, init) {
            (Some(r), Some(init)) => self.bind_hook(pattern, init, Some(r)),
            _ => poison(self),
        }
    }

    // ---- expressions -------------------------------------------------

    /// String literal text, or a reason when it holds a lone surrogate the
    /// runtime's UTF-8 strings cannot carry.
    fn js_string(&mut self, s: &ast::StringLiteral<'_>) -> Option<String> {
        match s.value.as_str() {
            Some(v) => Some(v.to_string()),
            None => {
                self.reason(s.span, "string-escape", "a string with a lone surrogate");
                None
            }
        }
    }

    fn expr(&mut self, e: &'a Expression<'a>, mode: Mode) -> Option<Expr> {
        let e = e.get_inner_expression();
        Some(match e {
            Expression::BooleanLiteral(b) => Expr::Lit(Lit::Bool(b.value)),
            Expression::NullLiteral(_) => Expr::Lit(Lit::Null),
            Expression::NumericLiteral(n) => Expr::Lit(Lit::Num(n.value)),
            Expression::StringLiteral(s) => Expr::Lit(Lit::Str(self.js_string(s)?)),
            Expression::TemplateLiteral(t) => {
                let mut quasis = Vec::new();
                for q in &t.quasis {
                    match q.value.cooked.as_ref().and_then(|c| c.as_str()) {
                        Some(s) => quasis.push(s.to_string()),
                        None => {
                            self.reason(
                                q.span,
                                "template-escape",
                                "template text that is not well-formed Unicode",
                            );
                            return None;
                        }
                    }
                }
                let mut exprs = Vec::new();
                for x in &t.expressions {
                    exprs.push(self.expr(x, mode)?);
                }
                Expr::Template(quasis, exprs)
            }
            Expression::Identifier(id) => self.resolve(&id.name, id.span, mode)?,
            Expression::ArrayExpression(a) => {
                let mut items = Vec::new();
                for el in &a.elements {
                    match el {
                        ArrayExpressionElement::SpreadElement(s) => {
                            items.push(Item::Spread(self.expr(&s.argument, mode)?))
                        }
                        ArrayExpressionElement::Elision(x) => {
                            self.reason(x.span, "array-hole", "array holes");
                            return None;
                        }
                        other => items.push(Item::Value(self.expr(other.to_expression(), mode)?)),
                    }
                }
                Expr::Array(items)
            }
            Expression::ObjectExpression(o) => {
                let mut props = Vec::new();
                for p in &o.properties {
                    match p {
                        ObjectPropertyKind::SpreadProperty(s) => {
                            props.push(Prop::Spread(self.expr(&s.argument, mode)?))
                        }
                        ObjectPropertyKind::ObjectProperty(p) => {
                            if p.kind != PropertyKind::Init || p.method {
                                self.reason(
                                    p.span,
                                    "object-accessor",
                                    "getters, setters and methods run user code",
                                );
                                return None;
                            }
                            let key = match &p.key {
                                PropertyKey::StaticIdentifier(k) if !p.computed => {
                                    k.name.to_string()
                                }
                                PropertyKey::StringLiteral(s) => self.js_string(s)?,
                                _ => {
                                    self.reason(
                                        p.span,
                                        "object-key",
                                        "computed or numeric object keys",
                                    );
                                    return None;
                                }
                            };
                            if !ir::plain_key(&key) {
                                self.reason(
                                    p.span,
                                    "object-key",
                                    format!(
                                        "`{key}` in an object literal changes its prototype or its conversion to a string"
                                    ),
                                );
                                return None;
                            }
                            props.push(Prop::Value(key, self.expr(&p.value, mode)?));
                        }
                    }
                }
                Expr::Object(props)
            }
            Expression::StaticMemberExpression(m) => {
                if m.optional {
                    self.reason(m.span, "optional-chain", "optional chaining");
                    return None;
                }
                Expr::Member(
                    Box::new(self.expr(&m.object, mode)?),
                    m.property.name.to_string(),
                )
            }
            Expression::ComputedMemberExpression(m) => {
                if m.optional {
                    self.reason(m.span, "optional-chain", "optional chaining");
                    return None;
                }
                Expr::Index(
                    Box::new(self.expr(&m.object, mode)?),
                    Box::new(self.expr(&m.expression, mode)?),
                )
            }
            Expression::UnaryExpression(u) => {
                let op = match u.operator {
                    UnaryOperator::LogicalNot => UnOp::Not,
                    UnaryOperator::UnaryNegation => UnOp::Neg,
                    UnaryOperator::UnaryPlus => UnOp::Plus,
                    other => {
                        self.reason(
                            u.span,
                            "unsupported-operator",
                            format!("operator `{}`", other.as_str()),
                        );
                        return None;
                    }
                };
                Expr::Unary(op, Box::new(self.expr(&u.argument, mode)?))
            }
            Expression::BinaryExpression(b) => {
                let op = match b.operator {
                    BinaryOperator::Addition => BinOp::Add,
                    BinaryOperator::Subtraction => BinOp::Sub,
                    BinaryOperator::Multiplication => BinOp::Mul,
                    BinaryOperator::Division => BinOp::Div,
                    BinaryOperator::Remainder => BinOp::Rem,
                    BinaryOperator::LessThan => BinOp::Lt,
                    BinaryOperator::GreaterThan => BinOp::Gt,
                    BinaryOperator::LessEqualThan => BinOp::Le,
                    BinaryOperator::GreaterEqualThan => BinOp::Ge,
                    BinaryOperator::StrictEquality => BinOp::StrictEq,
                    BinaryOperator::StrictInequality => BinOp::StrictNe,
                    other => {
                        self.reason(
                            b.span,
                            "unsupported-operator",
                            format!("operator `{}`", other.as_str()),
                        );
                        return None;
                    }
                };
                let l = self.expr(&b.left, mode);
                let r = self.expr(&b.right, mode);
                Expr::Binary(op, Box::new(l?), Box::new(r?))
            }
            Expression::LogicalExpression(l) => {
                let op = match l.operator {
                    LogicalOperator::And => LogOp::And,
                    LogicalOperator::Or => LogOp::Or,
                    LogicalOperator::Coalesce => LogOp::Nullish,
                };
                let a = self.expr(&l.left, mode);
                let b = self.expr(&l.right, mode);
                Expr::Logical(op, Box::new(a?), Box::new(b?))
            }
            Expression::ConditionalExpression(c) => {
                let t = self.expr(&c.test, mode);
                let a = self.expr(&c.consequent, mode);
                let b = self.expr(&c.alternate, mode);
                Expr::Cond(Box::new(t?), Box::new(a?), Box::new(b?))
            }
            Expression::CallExpression(c) => self.call_value(c, mode)?,
            Expression::ArrowFunctionExpression(f) => {
                self.reason(
                    f.span,
                    "function-value",
                    "a function used as a value escapes the analysis",
                );
                return None;
            }
            Expression::FunctionExpression(f) => {
                self.reason(
                    f.span,
                    "function-value",
                    "a function used as a value escapes the analysis",
                );
                return None;
            }
            Expression::JSXElement(x) => {
                self.reason(x.span, "jsx-value", "JSX outside a child position");
                return None;
            }
            Expression::JSXFragment(x) => {
                self.reason(x.span, "fragment", "fragments are not lowered");
                return None;
            }
            Expression::NewExpression(n) => {
                self.reason(
                    n.span,
                    "unsupported-call",
                    format!("`{}` constructs an object", self.cx.text(n.span)),
                );
                return None;
            }
            Expression::AwaitExpression(_) | Expression::YieldExpression(_) => {
                self.reason(e.span(), "async", "asynchronous code");
                return None;
            }
            Expression::AssignmentExpression(_) | Expression::UpdateExpression(_) => {
                self.reason(
                    e.span(),
                    "mutation",
                    format!("`{}` mutates a binding or object", self.cx.text(e.span())),
                );
                return None;
            }
            other => {
                self.reason(
                    other.span(),
                    "unsupported-expression",
                    format!("expression `{}`", self.cx.text(other.span())),
                );
                return None;
            }
        })
    }

    fn resolve(&mut self, name: &str, span: Span, mode: Mode) -> Option<Expr> {
        let found = self.lookup_at(name);
        if let (Some(floor), Some((b, Some(depth)))) = (self.floor, found)
            && depth < floor
        {
            if !matches!(b, Binding::Poisoned) {
                self.reason(
                    span,
                    "function-closure",
                    format!(
                        "`{name}` belongs to the component: hook functions and helpers may read only module bindings, their parameters and their own locals"
                    ),
                );
            }
            return None;
        }
        match found.map(|(b, _)| b) {
            Some(Binding::State(i)) if !mode.closed() => Some(Expr::State(i)),
            Some(Binding::Local(i)) if !mode.closed() => Some(Expr::Local(i)),
            Some(Binding::State(_) | Binding::Local(_)) => {
                self.reason(
                    span,
                    "state-init-not-closed",
                    format!("`{name}` is not a module constant"),
                );
                None
            }
            Some(Binding::Const(i)) => Some(Expr::Const(i)),
            Some(Binding::Setter(_) | Binding::Dispatch(_)) => {
                self.reason(
                    span,
                    "setter-escape",
                    format!("state setter `{name}` used as a value"),
                );
                None
            }
            Some(Binding::Tdz) => {
                self.reason(
                    span,
                    "temporal-dead-zone",
                    format!(
                        "`{name}` is read before its declaration (a ReferenceError in JavaScript)"
                    ),
                );
                None
            }
            Some(Binding::ModuleFn(_)) => {
                self.reason(
                    span,
                    "function-escape",
                    format!("function `{name}` used as a value"),
                );
                None
            }
            Some(Binding::Func(_)) => {
                self.reason(
                    span,
                    "function-escape",
                    format!("function `{name}` used as a value"),
                );
                None
            }
            Some(Binding::Event) => {
                self.reason(
                    span,
                    "event-object-escape",
                    format!("the event object `{name}` is read"),
                );
                None
            }
            Some(Binding::UseState | Binding::UseReducer) => {
                self.reason(
                    span,
                    "hook-position",
                    "a hook outside a top-level `const [value, setValue] = useHook(...)`",
                );
                None
            }
            Some(Binding::Unlowered) => {
                self.reason(
                    span,
                    "unanalyzed-function",
                    format!("module function `{name}` is not lowered"),
                );
                None
            }
            Some(Binding::Poisoned) => None,
            None => match name {
                "undefined" => Some(Expr::Lit(Lit::Undefined)),
                "NaN" => Some(Expr::Lit(Lit::Num(f64::NAN))),
                "Infinity" => Some(Expr::Lit(Lit::Num(f64::INFINITY))),
                _ => {
                    self.reason(
                        span,
                        "unknown-global",
                        format!("`{name}` is a global or host binding (document, window, timers and the like are not modeled)"),
                    );
                    None
                }
            },
        }
    }

    fn call_value(&mut self, c: &'a ast::CallExpression<'a>, mode: Mode) -> Option<Expr> {
        let callee = c.callee.get_inner_expression();
        if let Expression::StaticMemberExpression(m) = callee
            && matches!(m.property.name.as_str(), "map" | "filter")
            && !m.optional
            && !c.optional
            && !mode.closed()
        {
            let cb = self.callback(&m.object, c, mode)?;
            return Some(if m.property.name == "map" {
                Expr::Map(Box::new(cb))
            } else {
                Expr::Filter(Box::new(cb))
            });
        }
        if let Expression::Identifier(id) = callee {
            match self.lookup(&id.name) {
                Some(Binding::ModuleFn(f)) if mode != Mode::Const => {
                    if c.optional
                        || c.arguments
                            .iter()
                            .any(|a| matches!(a, Argument::SpreadElement(_)))
                    {
                        self.reason(c.span, "unsupported-call", "optional or spread call");
                        return None;
                    }
                    let index = self.pure_function(f, id.name.to_string(), true)?;
                    let mut args = Vec::with_capacity(c.arguments.len());
                    for a in &c.arguments {
                        args.push(self.expr(a.to_expression(), mode)?);
                    }
                    return Some(Expr::Call(index, args));
                }
                Some(Binding::Setter(_) | Binding::Dispatch(_)) => {
                    let (code, msg) = match mode {
                        Mode::Updater => (
                            "setter-in-updater",
                            "a state setter runs inside an updater function; React may run updaters more than once",
                        ),
                        Mode::Render | Mode::Const | Mode::Init | Mode::Pure => {
                            ("render-phase-update", "a state setter runs during render")
                        }
                        Mode::Handler => ("setter-escape", "a state setter's return value is used"),
                    };
                    self.reason(c.span, code, msg);
                    return None;
                }
                Some(Binding::Func(_)) if mode == Mode::Updater => {
                    self.reason(
                        c.span,
                        "call-in-updater",
                        "a function call inside an updater function",
                    );
                    return None;
                }
                Some(Binding::UseState | Binding::UseReducer) => {
                    self.reason(
                        c.span,
                        "hook-position",
                        "a hook outside a top-level `const [value, setValue] = useHook(...)`",
                    );
                    return None;
                }
                None if id.name.starts_with("use") => {
                    let (code, msg) = react_api_reason(&id.name);
                    self.reason(c.span, code, msg);
                    return None;
                }
                _ => {}
            }
        }
        self.reason(
            c.span,
            "unsupported-call",
            format!("call `{}`", self.cx.text(c.span)),
        );
        None
    }

    fn callback(
        &mut self,
        array: &'a Expression<'a>,
        c: &'a ast::CallExpression<'a>,
        mode: Mode,
    ) -> Option<Callback> {
        let array = self.expr(array, mode)?;
        let [Argument::ArrowFunctionExpression(f)] = c.arguments.as_slice() else {
            self.reason(
                c.span,
                "callback-shape",
                "array callbacks must be one inline arrow function",
            );
            return None;
        };
        self.scopes.push(HashMap::new());
        let (item, index) = self.callback_params(f)?;
        let result = self.arrow_result(f, mode);
        self.scopes.pop();
        let (lets, body) = result?;
        Some(Callback {
            array,
            item,
            index,
            lets,
            body,
        })
    }

    fn callback_params(
        &mut self,
        f: &'a ArrowFunctionExpression<'a>,
    ) -> Option<(Option<u32>, Option<u32>)> {
        if f.r#async || f.params.rest.is_some() || f.params.items.len() > 2 {
            self.reason(
                f.span,
                "callback-shape",
                "array callbacks take (item, index)",
            );
            return None;
        }
        let mut out = [None, None];
        for (i, p) in f.params.items.iter().enumerate() {
            let BindingPattern::BindingIdentifier(id) = &p.pattern else {
                self.reason(p.span, "destructuring", "destructured callback parameter");
                return None;
            };
            if p.initializer.is_some() {
                self.reason(p.span, "callback-shape", "callback parameter default");
                return None;
            }
            let l = self.local(&id.name);
            self.bind(&id.name, Binding::Local(l));
            out[i] = Some(l);
        }
        Some((out[0], out[1]))
    }

    /// An arrow's result: an expression body, or `const` lines and one
    /// final `return expr`.
    fn arrow_result(
        &mut self,
        f: &'a ArrowFunctionExpression<'a>,
        mode: Mode,
    ) -> Option<(Vec<Let>, Expr)> {
        let stmts = match arrow_body(f) {
            ArrowBody::Expr(e) => return Some((Vec::new(), self.expr(e, mode)?)),
            ArrowBody::Block(stmts) => stmts,
        };
        let (lets, ret) = self.block_result(stmts, mode)?;
        Some((lets, self.expr(ret, mode)?))
    }

    fn block_result(
        &mut self,
        stmts: &'a [Statement<'a>],
        mode: Mode,
    ) -> Option<(Vec<Let>, &'a Expression<'a>)> {
        self.hoist(stmts);
        let mut lets = Vec::new();
        for (i, stmt) in stmts.iter().enumerate() {
            match stmt {
                Statement::VariableDeclaration(d) if d.kind == VariableDeclarationKind::Const => {
                    for decl in &d.declarations {
                        let (BindingPattern::BindingIdentifier(id), Some(init)) =
                            (&decl.id, &decl.init)
                        else {
                            self.reason(decl.span, "destructuring", "unsupported binding");
                            return None;
                        };
                        let value = self.expr(init, mode)?;
                        let local = self.local(&id.name);
                        self.bind(&id.name, Binding::Local(local));
                        lets.push(Let { local, value });
                    }
                }
                Statement::ReturnStatement(r) if i + 1 == stmts.len() && r.argument.is_some() => {
                    return Some((lets, r.argument.as_ref().expect("checked")));
                }
                Statement::ExpressionStatement(s) if mode == Mode::Updater => {
                    // Name the escape precisely (for example a setter call
                    // inside an updater).
                    if self.expr(&s.expression, mode).is_some() {
                        self.reason(
                            s.span,
                            "updater-side-effect",
                            "an updater evaluates a statement for its effect",
                        );
                    }
                    return None;
                }
                other => {
                    self.reason(
                        other.span(),
                        "callback-shape",
                        "callback bodies hold `const` lines and one final return",
                    );
                    return None;
                }
            }
        }
        self.reason(
            stmts.last().map_or(Span::new(0, 0), GetSpan::span),
            "callback-shape",
            "callback without a final return",
        );
        None
    }

    // ---- pure functions ------------------------------------------------

    /// Lowers a function to a pure `ir::Function`, once per function. A
    /// module function (`isolated`) sees module bindings only; an inline
    /// arrow keeps the scopes around it visible so that reading one of them
    /// is a reason rather than a silent read of a module binding.
    fn pure_function(&mut self, f: FnRef<'a>, name: String, isolated: bool) -> Option<u32> {
        if let Some(i) = self.function_cache.get(&f.key()) {
            return Some(*i);
        }
        let (params, is_async, generator) = match f {
            FnRef::Decl(g) => (&*g.params, g.r#async, g.generator),
            FnRef::Arrow(a) => (&*a.params, a.r#async, false),
        };
        if is_async || generator {
            self.reason(f.span(), "async", "async or generator function");
            return None;
        }
        if self.lowering.contains(&f.key()) {
            self.reason(
                f.span(),
                "recursive-function",
                format!("`{name}` calls itself; compiled functions never recurse"),
            );
            return None;
        }
        if self.lowering.len() >= MAX_INLINE * 4 {
            self.reason(f.span(), "recursive-function", "calls nested too deeply");
            return None;
        }
        if params.rest.is_some() {
            self.reason(params.span, "function-shape", "rest parameters");
            return None;
        }
        let saved_scopes = if isolated {
            std::mem::take(&mut self.scopes)
        } else {
            Vec::new()
        };
        let saved_floor = self.floor.replace(self.scopes.len());
        let saved_switches = std::mem::replace(&mut self.switches, 0);
        self.lowering.push(f.key());
        self.function_locals.push(Vec::new());
        self.scopes.push(HashMap::new());
        let mut ok = true;
        let mut param_slots = Vec::new();
        for p in &params.items {
            match &p.pattern {
                BindingPattern::BindingIdentifier(id) if p.initializer.is_none() => {
                    let l = self.local(&id.name);
                    self.bind(&id.name, Binding::Local(l));
                    param_slots.push(l);
                }
                _ => {
                    self.reason(
                        p.span,
                        "function-shape",
                        "destructured or defaulted parameter",
                    );
                    ok = false;
                }
            }
        }
        let mut body = Vec::new();
        if ok {
            ok = match f {
                FnRef::Decl(g) => match &g.body {
                    Some(b) => self.pure_block(&b.statements, &mut body),
                    None => false,
                },
                FnRef::Arrow(a) => match arrow_body(a) {
                    ArrowBody::Expr(e) => match self.expr(e, Mode::Pure) {
                        Some(v) => {
                            body.push(Stmt::Return(v));
                            true
                        }
                        None => false,
                    },
                    ArrowBody::Block(stmts) => self.pure_block(stmts, &mut body),
                },
            };
        }
        self.scopes.pop();
        let locals = self.function_locals.pop().expect("pushed");
        self.lowering.pop();
        self.switches = saved_switches;
        self.floor = saved_floor;
        if isolated {
            self.scopes = saved_scopes;
        }
        if !ok {
            return None;
        }
        self.functions.push(ir::Function {
            name,
            params: param_slots,
            locals,
            body,
        });
        let i = self.functions.len() as u32 - 1;
        self.function_cache.insert(f.key(), i);
        Some(i)
    }

    /// A statement list in its own block scope.
    fn pure_block(&mut self, stmts: &'a [Statement<'a>], out: &mut Vec<Stmt>) -> bool {
        self.scopes.push(HashMap::new());
        self.hoist(stmts);
        let mut ok = true;
        for s in stmts {
            ok &= self.pure_stmt(s, out);
        }
        self.scopes.pop();
        ok
    }

    fn pure_stmt(&mut self, stmt: &'a Statement<'a>, out: &mut Vec<Stmt>) -> bool {
        match stmt {
            Statement::VariableDeclaration(d) if d.kind == VariableDeclarationKind::Const => {
                for decl in &d.declarations {
                    let (BindingPattern::BindingIdentifier(id), Some(init)) =
                        (&decl.id, &decl.init)
                    else {
                        self.reason(decl.span, "destructuring", "unsupported binding");
                        return false;
                    };
                    let Some(value) = self.expr(init, Mode::Pure) else {
                        self.bind(&id.name, Binding::Poisoned);
                        return false;
                    };
                    let local = self.local(&id.name);
                    self.bind(&id.name, Binding::Local(local));
                    out.push(Stmt::Let(Let { local, value }));
                }
                true
            }
            Statement::VariableDeclaration(d) => {
                self.reason(d.span, "mutable-local", "`let`/`var` in a function");
                false
            }
            Statement::IfStatement(s) => {
                let test = self.expr(&s.test, Mode::Pure);
                let mut then = Vec::new();
                let mut otherwise = Vec::new();
                let a = self.pure_branch(&s.consequent, &mut then);
                let b = s
                    .alternate
                    .as_ref()
                    .is_none_or(|alt| self.pure_branch(alt, &mut otherwise));
                match test {
                    Some(test) if a && b => {
                        out.push(Stmt::If(test, then, otherwise));
                        true
                    }
                    _ => false,
                }
            }
            Statement::BlockStatement(b) => self.pure_block(&b.body, out),
            Statement::ReturnStatement(r) => {
                let value = match &r.argument {
                    Some(a) => match self.expr(a, Mode::Pure) {
                        Some(v) => v,
                        None => return false,
                    },
                    None => Expr::Lit(Lit::Undefined),
                };
                out.push(Stmt::Return(value));
                true
            }
            Statement::SwitchStatement(s) => self.switch(s, out),
            Statement::BreakStatement(b) if b.label.is_none() && self.switches > 0 => {
                out.push(Stmt::Break);
                true
            }
            Statement::ThrowStatement(t) => {
                // Never evaluated: the proof must show the site unreachable
                // for every argument the root can pass, or the root stays on
                // React.
                self.throws.push(ThrowSite { span: t.span });
                out.push(Stmt::Unreachable(self.throws.len() as u32 - 1));
                true
            }
            Statement::EmptyStatement(_) => true,
            Statement::ExpressionStatement(s) => {
                if self.expr(&s.expression, Mode::Pure).is_some() {
                    self.reason(
                        s.span,
                        "pure-side-effect",
                        "a function evaluates a statement for its effect",
                    );
                }
                false
            }
            Statement::FunctionDeclaration(f) => {
                self.reason(
                    f.span,
                    "nested-function",
                    "a function declared inside a function",
                );
                false
            }
            other => {
                self.reason(
                    other.span(),
                    "unsupported-statement",
                    format!("function statement `{}`", self.cx.text(other.span())),
                );
                false
            }
        }
    }

    /// An `if` branch: a block, or one statement in a scope of its own.
    fn pure_branch(&mut self, stmt: &'a Statement<'a>, out: &mut Vec<Stmt>) -> bool {
        match stmt {
            Statement::BlockStatement(b) => self.pure_block(&b.body, out),
            other => {
                self.scopes.push(HashMap::new());
                let ok = self.pure_stmt(other, out);
                self.scopes.pop();
                ok
            }
        }
    }

    /// `switch (d) { case t0: … default: … case tn: … }` becomes
    ///
    /// ```text
    /// let d = <discriminant>
    /// let m = d === t0 ? 0 : d === t1 ? 1 : … : <default position, or n>
    /// block { if (m <= 0) body0; if (m <= 1) body1; … }
    /// ```
    ///
    /// which is exactly ECMAScript's CaseBlockEvaluation for tests without
    /// effects: the first strictly equal test in source order selects its
    /// clause, otherwise the default clause; execution falls through the
    /// following bodies until `break` (which ends the block) or `return`.
    /// Tests must be closed over module constants. A `const` declared
    /// directly in a clause is visible only in that clause (elsewhere it
    /// would be in its temporal dead zone).
    fn switch(&mut self, s: &'a ast::SwitchStatement<'a>, out: &mut Vec<Stmt>) -> bool {
        let Some(disc) = self.expr(&s.discriminant, Mode::Pure) else {
            return false;
        };
        let mut tests = Vec::new();
        let mut default = None;
        let mut ok = true;
        for (i, case) in s.cases.iter().enumerate() {
            match &case.test {
                None => default = Some(i),
                Some(t) => match self.expr(t, Mode::Const) {
                    Some(e) => {
                        let ev = Evaluator {
                            consts: &self.const_values,
                            functions: &[],
                        };
                        let mut env = Env {
                            state: Default::default(),
                            locals: Vec::new(),
                        };
                        if let Err(f) = ev.eval(&mut env, &e) {
                            self.reason(t.span(), "constant-fault", f.0);
                            ok = false;
                        }
                        tests.push((i, e));
                    }
                    None => {
                        self.reason(
                            t.span(),
                            "switch-case",
                            "case tests must be closed over module constants",
                        );
                        ok = false;
                    }
                },
            }
        }
        let d = self.local("switch");
        let m = self.local("case");
        let mut chain = Expr::Lit(Lit::Num(default.unwrap_or(s.cases.len()) as f64));
        for (i, t) in tests.into_iter().rev() {
            chain = Expr::Cond(
                Box::new(Expr::Binary(
                    BinOp::StrictEq,
                    Box::new(Expr::Local(d)),
                    Box::new(t),
                )),
                Box::new(Expr::Lit(Lit::Num(i as f64))),
                Box::new(chain),
            );
        }
        out.push(Stmt::Let(Let {
            local: d,
            value: disc,
        }));
        out.push(Stmt::Let(Let {
            local: m,
            value: chain,
        }));
        self.switches += 1;
        // The case block is one scope: a clause's `const` shadows outer
        // names in every clause.
        self.scopes.push(HashMap::new());
        for case in &s.cases {
            self.hoist(&case.consequent);
        }
        let mut block = Vec::new();
        for (i, case) in s.cases.iter().enumerate() {
            if case.consequent.is_empty() {
                continue;
            }
            let mut body = Vec::new();
            ok &= self.pure_block(&case.consequent, &mut body);
            block.push(Stmt::If(
                Expr::Binary(
                    BinOp::Le,
                    Box::new(Expr::Local(m)),
                    Box::new(Expr::Lit(Lit::Num(i as f64))),
                ),
                body,
                Vec::new(),
            ));
        }
        self.scopes.pop();
        self.switches -= 1;
        out.push(Stmt::Block(block));
        ok
    }

    // ---- handlers ----------------------------------------------------

    fn handler(&mut self, value: &'a Expression<'a>, name: &str) -> Option<u32> {
        match value.get_inner_expression() {
            Expression::Identifier(id) => match self.lookup(&id.name) {
                Some(Binding::Func(f)) => {
                    if let Some(h) = self.handler_cache.get(&f.key()) {
                        return Some(*h);
                    }
                    // Component-level functions resolve names in the
                    // component scope, wherever they are referenced.
                    let saved = self.scopes.split_off(1);
                    let actions = self.function_actions(f, None);
                    self.scopes.extend(saved);
                    let h = self.push_handler(id.name.to_string(), actions?);
                    self.handler_cache.insert(f.key(), h);
                    Some(h)
                }
                _ => {
                    self.reason(
                        id.span,
                        "handler-shape",
                        format!("`{name}` must name a component function or be an inline arrow"),
                    );
                    None
                }
            },
            Expression::ArrowFunctionExpression(f) => {
                let actions = self.function_actions(FnRef::Arrow(f), None)?;
                Some(self.push_handler(format!("{name}@{}", f.span.start), actions))
            }
            other => {
                self.reason(
                    other.span(),
                    "handler-shape",
                    format!("`{name}` must name a component function or be an inline arrow"),
                );
                None
            }
        }
    }

    fn push_handler(&mut self, name: String, actions: Vec<Action>) -> u32 {
        self.handlers.push(Handler { name, actions });
        self.handlers.len() as u32 - 1
    }

    /// A handler body (args = None: the parameter is the event) or an
    /// inlined call (args = the call's argument values).
    fn function_actions(&mut self, f: FnRef<'a>, args: Option<Vec<Expr>>) -> Option<Vec<Action>> {
        let (params, is_async, generator) = match f {
            FnRef::Decl(g) => (&*g.params, g.r#async, g.generator),
            FnRef::Arrow(a) => (&*a.params, a.r#async, false),
        };
        if is_async || generator {
            self.reason(f.span(), "async", "async or generator handler");
            return None;
        }
        if self.inlining.contains(&f.key()) || self.inlining.len() >= MAX_INLINE {
            self.reason(
                f.span(),
                "recursive-handler",
                "recursive or deeply nested handler calls",
            );
            return None;
        }
        if params.rest.is_some() {
            self.reason(params.span, "handler-shape", "rest parameters");
            return None;
        }
        self.inlining.push(f.key());
        self.scopes.push(HashMap::new());
        let mut actions = Vec::new();
        let mut ok = true;
        match &args {
            None if params.items.len() > 1 => {
                self.reason(
                    params.span,
                    "handler-shape",
                    "an event handler receives one event",
                );
                ok = false;
            }
            None => {
                if let Some(p) = params.items.first() {
                    if let BindingPattern::BindingIdentifier(id) = &p.pattern {
                        self.bind(&id.name, Binding::Event);
                    } else {
                        self.reason(
                            p.span,
                            "event-object-escape",
                            "the event object is destructured",
                        );
                        ok = false;
                    }
                }
            }
            Some(values) => {
                for (i, p) in params.items.iter().enumerate() {
                    let BindingPattern::BindingIdentifier(id) = &p.pattern else {
                        self.reason(p.span, "destructuring", "destructured parameter");
                        ok = false;
                        continue;
                    };
                    if p.initializer.is_some() {
                        self.reason(p.span, "handler-shape", "parameter default");
                        ok = false;
                        continue;
                    }
                    let local = self.local(&id.name);
                    self.bind(&id.name, Binding::Local(local));
                    let value = values.get(i).cloned().unwrap_or(Expr::Lit(Lit::Undefined));
                    actions.push(Action::Let(Let { local, value }));
                }
            }
        }
        if ok {
            ok = match f {
                FnRef::Decl(g) => match &g.body {
                    Some(body) => self.stmts(&body.statements, &mut actions),
                    None => false,
                },
                FnRef::Arrow(a) => match arrow_body(a) {
                    ArrowBody::Expr(e) => self.call_stmt(e, &mut actions),
                    ArrowBody::Block(stmts) => self.stmts(stmts, &mut actions),
                },
            };
        }
        self.scopes.pop();
        self.inlining.pop();
        ok.then_some(actions)
    }

    fn stmts(&mut self, stmts: &'a [Statement<'a>], out: &mut Vec<Action>) -> bool {
        self.hoist(stmts);
        let mut ok = true;
        for stmt in stmts {
            ok &= self.stmt(stmt, out);
        }
        ok
    }

    fn stmt(&mut self, stmt: &'a Statement<'a>, out: &mut Vec<Action>) -> bool {
        match stmt {
            Statement::ExpressionStatement(s) => self.call_stmt(&s.expression, out),
            Statement::VariableDeclaration(d) if d.kind == VariableDeclarationKind::Const => {
                for decl in &d.declarations {
                    let (BindingPattern::BindingIdentifier(id), Some(init)) =
                        (&decl.id, &decl.init)
                    else {
                        self.reason(decl.span, "destructuring", "unsupported binding");
                        return false;
                    };
                    let Some(value) = self.expr(init, Mode::Handler) else {
                        return false;
                    };
                    let local = self.local(&id.name);
                    self.bind(&id.name, Binding::Local(local));
                    out.push(Action::Let(Let { local, value }));
                }
                true
            }
            Statement::IfStatement(s) => {
                let test = self.expr(&s.test, Mode::Handler);
                let mut then = Vec::new();
                let mut otherwise = Vec::new();
                self.scopes.push(HashMap::new());
                let a = self.stmt(&s.consequent, &mut then);
                self.scopes.pop();
                self.scopes.push(HashMap::new());
                let b = s
                    .alternate
                    .as_ref()
                    .is_none_or(|alt| self.stmt(alt, &mut otherwise));
                self.scopes.pop();
                match test {
                    Some(test) if a && b => {
                        out.push(Action::If(test, then, otherwise));
                        true
                    }
                    _ => false,
                }
            }
            Statement::BlockStatement(b) => {
                self.scopes.push(HashMap::new());
                let ok = self.stmts(&b.body, out);
                self.scopes.pop();
                ok
            }
            Statement::ReturnStatement(r) if r.argument.is_none() => {
                out.push(Action::Return);
                true
            }
            Statement::EmptyStatement(_) => true,
            other => {
                self.reason(
                    other.span(),
                    "unsupported-statement",
                    format!("handler statement `{}`", self.cx.text(other.span())),
                );
                false
            }
        }
    }

    fn call_stmt(&mut self, e: &'a Expression<'a>, out: &mut Vec<Action>) -> bool {
        let Expression::CallExpression(c) = e.get_inner_expression() else {
            self.reason(
                e.span(),
                "unsupported-statement",
                format!("handler expression `{}`", self.cx.text(e.span())),
            );
            return false;
        };
        if c.optional
            || c.arguments
                .iter()
                .any(|a| matches!(a, Argument::SpreadElement(_)))
        {
            self.reason(c.span, "unsupported-call", "optional or spread call");
            return false;
        }
        let Expression::Identifier(id) = c.callee.get_inner_expression() else {
            self.reason(
                c.span,
                "unsupported-call",
                format!("call `{}`", self.cx.text(c.span)),
            );
            return false;
        };
        match self.lookup(&id.name) {
            Some(Binding::Dispatch(state)) => {
                if c.arguments.len() > 1 {
                    self.reason(c.span, "setter-shape", "dispatch takes one action");
                    return false;
                }
                let value = match c.arguments.first() {
                    None => Expr::Lit(Lit::Undefined),
                    Some(a) => match self.expr(a.to_expression(), Mode::Handler) {
                        Some(v) => v,
                        None => return false,
                    },
                };
                out.push(Action::Dispatch { state, value });
                true
            }
            Some(Binding::Setter(state)) => {
                if c.arguments.len() > 1 {
                    self.reason(c.span, "setter-shape", "a state setter takes one argument");
                    return false;
                }
                let Some(arg) = c.arguments.first() else {
                    out.push(Action::Set {
                        state,
                        value: Expr::Lit(Lit::Undefined),
                    });
                    return true;
                };
                match arg.to_expression().get_inner_expression() {
                    Expression::ArrowFunctionExpression(f) => {
                        if f.r#async || f.params.rest.is_some() || f.params.items.len() > 1 {
                            self.reason(
                                f.span,
                                "updater-shape",
                                "an updater takes the previous state",
                            );
                            return false;
                        }
                        self.scopes.push(HashMap::new());
                        let param = match f.params.items.first() {
                            None => Some(None),
                            Some(p) => match &p.pattern {
                                BindingPattern::BindingIdentifier(pid)
                                    if p.initializer.is_none() =>
                                {
                                    let l = self.local(&pid.name);
                                    self.bind(&pid.name, Binding::Local(l));
                                    Some(Some(l))
                                }
                                _ => {
                                    self.reason(
                                        p.span,
                                        "updater-shape",
                                        "destructured or defaulted updater parameter",
                                    );
                                    None
                                }
                            },
                        };
                        let result = param.and_then(|_| self.arrow_result(f, Mode::Updater));
                        self.scopes.pop();
                        match (param, result) {
                            (Some(param), Some((lets, result))) => {
                                out.push(Action::Update {
                                    state,
                                    param,
                                    lets,
                                    result,
                                });
                                true
                            }
                            _ => false,
                        }
                    }
                    Expression::FunctionExpression(f) => {
                        self.reason(f.span, "updater-shape", "updaters must be arrow functions");
                        false
                    }
                    _ => match self.expr(arg.to_expression(), Mode::Handler) {
                        Some(value) => {
                            out.push(Action::Set { state, value });
                            true
                        }
                        None => false,
                    },
                }
            }
            Some(Binding::Func(f)) => {
                let mut values = Vec::new();
                for a in &c.arguments {
                    match self.expr(a.to_expression(), Mode::Handler) {
                        Some(v) => values.push(v),
                        None => return false,
                    }
                }
                let saved = self.scopes.split_off(1);
                let body = self.function_actions(f, Some(values));
                self.scopes.extend(saved);
                match body {
                    Some(body) => {
                        out.push(Action::Call(body));
                        true
                    }
                    None => false,
                }
            }
            _ => {
                // Report the precise reason (unknown global, escape, ...).
                if self.expr(&c.callee, Mode::Handler).is_some() {
                    self.reason(
                        c.span,
                        "unsupported-call",
                        format!("call `{}`", self.cx.text(c.span)),
                    );
                }
                false
            }
        }
    }

    // ---- JSX -----------------------------------------------------------

    fn element(&mut self, el: &'a JSXElement<'a>, in_list: bool) -> Option<Element> {
        let opening = &el.opening_element;
        let tag = match &opening.name {
            JSXElementName::Identifier(id) => id.name.to_string(),
            JSXElementName::IdentifierReference(id) => {
                let (code, msg) =
                    if matches!(self.lookup(&id.name), Some(Binding::Unlowered) | None) {
                        (
                            "unanalyzed-component",
                            format!("component <{}> is not lowered", id.name),
                        )
                    } else {
                        (
                            "unanalyzed-component",
                            format!("<{}> is not a host element", id.name),
                        )
                    };
                self.reason(opening.span, code, msg);
                return None;
            }
            other => {
                self.reason(
                    other.span(),
                    "unanalyzed-component",
                    "namespaced or member element name",
                );
                return None;
            }
        };
        let mut ok = true;
        if tag == "label" {
            self.reason(
                opening.span,
                "label-activation",
                "a click on <label> activates its labeled control, which the runtime does not model",
            );
            ok = false;
        } else if !ir::allowed_tag(&tag) {
            self.reason(
                opening.span,
                "unsupported-element",
                format!("<{tag}> has DOM or React behavior the runtime does not model"),
            );
            ok = false;
        }
        let mut attrs = Vec::new();
        let mut click = None;
        let mut key = None;
        for item in &opening.attributes {
            let attr = match item {
                JSXAttributeItem::SpreadAttribute(s) => {
                    self.reason(
                        s.span,
                        "spread-props",
                        "spread props hide which attributes exist",
                    );
                    ok = false;
                    continue;
                }
                JSXAttributeItem::Attribute(a) => a,
            };
            let name = match &attr.name {
                JSXAttributeName::Identifier(id) => id.name.as_str(),
                JSXAttributeName::NamespacedName(n) => {
                    self.reason(n.span, "unsupported-attribute", "namespaced attribute");
                    ok = false;
                    continue;
                }
            };
            let value = match &attr.value {
                None => Some(Expr::Lit(Lit::Bool(true))),
                Some(JSXAttributeValue::StringLiteral(s)) => {
                    self.js_string(s).map(|v| Expr::Lit(Lit::Str(v)))
                }
                Some(JSXAttributeValue::ExpressionContainer(c)) => match &c.expression {
                    JSXExpression::EmptyExpression(_) => None,
                    other if name == "onClick" => {
                        click = self.handler(other.to_expression(), name);
                        ok &= click.is_some();
                        continue;
                    }
                    other => self.expr(other.to_expression(), Mode::Render),
                },
                Some(other) => {
                    self.reason(
                        other.span(),
                        "unsupported-attribute",
                        "JSX as an attribute value",
                    );
                    None
                }
            };
            let kind = match name {
                "key" if in_list => {
                    key = value;
                    ok &= key.is_some();
                    continue;
                }
                "key" => {
                    self.reason(
                        attr.span,
                        "key-outside-list",
                        "a key outside a list remounts on change",
                    );
                    ok = false;
                    continue;
                }
                "onClick" => {
                    self.reason(attr.span, "handler-shape", "onClick must be a function");
                    ok = false;
                    continue;
                }
                n if n.starts_with("on")
                    && n[2..].starts_with(|c: char| c.is_ascii_uppercase()) =>
                {
                    self.reason(
                        attr.span,
                        "unsupported-event",
                        format!("`{n}`: only onClick is modeled"),
                    );
                    ok = false;
                    continue;
                }
                "ref" => ("", AttrKind::Plain, "ref-escape"),
                "style" => ("", AttrKind::Plain, "style-prop"),
                "dangerouslySetInnerHTML" => ("", AttrKind::Plain, "inner-html"),
                "value" | "defaultValue" | "checked" | "defaultChecked" | "selected" => {
                    ("", AttrKind::Plain, "form-state")
                }
                "autoFocus"
                | "contentEditable"
                | "suppressContentEditableWarning"
                | "suppressHydrationWarning"
                | "popover" => ("", AttrKind::Plain, "unsupported-attribute"),
                "className" => ("class", AttrKind::Plain, ""),
                "htmlFor" => ("for", AttrKind::Plain, ""),
                "tabIndex" => ("tabindex", AttrKind::Plain, ""),
                "id" | "title" | "role" | "type" | "lang" | "dir" | "name" => {
                    (name, AttrKind::Plain, "")
                }
                "disabled" | "hidden" => (name, AttrKind::Boolean, ""),
                n if (n.starts_with("data-") || n.starts_with("aria-"))
                    && n.bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-') =>
                {
                    (n, AttrKind::Data, "")
                }
                _ => ("", AttrKind::Plain, "unsupported-attribute"),
            };
            let (dom, kind, code) = kind;
            if !code.is_empty() {
                self.reason(attr.span, code, format!("prop `{name}` is not modeled"));
                ok = false;
                continue;
            }
            match value {
                Some(value) => attrs.push(Attr {
                    name: dom.to_string(),
                    kind,
                    value,
                }),
                None => ok = false,
            }
        }
        let children = self.children(&el.children);
        let children = children?;
        if !ok {
            return None;
        }
        let mut element = Element {
            tag,
            attrs,
            click,
            key,
            children,
            dynamic: true,
        };
        element.dynamic = dynamic(&element);
        Some(element)
    }

    fn children(&mut self, children: &'a [JSXChild<'a>]) -> Option<Vec<Child>> {
        let mut out = Vec::new();
        let mut ok = true;
        for child in children {
            match child {
                JSXChild::Text(t) => {
                    let text = clean_jsx_text(&t.value);
                    if !text.is_empty() {
                        out.push(Child::Text(text));
                    }
                }
                JSXChild::Element(e) => match self.element(e, false) {
                    Some(e) => out.push(Child::Element(e)),
                    None => ok = false,
                },
                JSXChild::ExpressionContainer(c) => match &c.expression {
                    JSXExpression::EmptyExpression(_) => {}
                    other => match self.region(other.to_expression()) {
                        Some(r) => out.push(Child::Region(r)),
                        None => ok = false,
                    },
                },
                JSXChild::Fragment(f) => {
                    self.reason(f.span, "fragment", "fragments are not lowered");
                    ok = false;
                }
                JSXChild::Spread(s) => {
                    self.reason(s.span, "spread-children", "spread children");
                    ok = false;
                }
            }
        }
        ok.then_some(out)
    }

    fn region(&mut self, e: &'a Expression<'a>) -> Option<Region> {
        let e = e.get_inner_expression();
        match e {
            Expression::JSXElement(el) => Some(Region::Element(Box::new(self.element(el, false)?))),
            Expression::ConditionalExpression(c) => {
                let t = self.expr(&c.test, Mode::Render);
                let a = self.region(&c.consequent);
                let b = self.region(&c.alternate);
                Some(Region::Cond(t?, Box::new(a?), Box::new(b?)))
            }
            Expression::LogicalExpression(l) if l.operator != LogicalOperator::Coalesce => {
                let t = self.expr(&l.left, Mode::Render);
                let r = self.region(&l.right);
                let (t, r) = (t?, Box::new(r?));
                Some(if l.operator == LogicalOperator::And {
                    Region::And(t, r)
                } else {
                    Region::Or(t, r)
                })
            }
            Expression::CallExpression(c)
                if matches!(c.callee.get_inner_expression(), Expression::StaticMemberExpression(m) if m.property.name == "map" && !m.optional)
                    && matches!(c.arguments.as_slice(), [Argument::ArrowFunctionExpression(f)] if returns_jsx(f)) =>
            {
                self.list(c)
            }
            _ => Some(Region::Value(self.expr(e, Mode::Render)?)),
        }
    }

    fn list(&mut self, c: &'a ast::CallExpression<'a>) -> Option<Region> {
        let Expression::StaticMemberExpression(m) = c.callee.get_inner_expression() else {
            return None;
        };
        let [Argument::ArrowFunctionExpression(f)] = c.arguments.as_slice() else {
            return None;
        };
        let array = self.expr(&m.object, Mode::Render)?;
        self.scopes.push(HashMap::new());
        let params = self.callback_params(f);
        let body = params.and_then(|_| match arrow_body(f) {
            ArrowBody::Expr(e) => Some((Vec::new(), e)),
            ArrowBody::Block(stmts) => self.block_result(stmts, Mode::Render),
        });
        let element = body.and_then(|(lets, ret)| match ret.get_inner_expression() {
            Expression::JSXElement(el) => self.element(el, true).map(|e| (lets, e)),
            other => {
                self.reason(
                    other.span(),
                    "callback-shape",
                    "a list item must be one host element",
                );
                None
            }
        });
        self.scopes.pop();
        let (item, index) = params?;
        let (lets, body) = element?;
        let list = ListRegion {
            array,
            item,
            index,
            lets,
            body,
        };
        if let Err(msg) = self.prove_keys(&list) {
            self.reason(c.span, "key-uniqueness-unproven", msg);
            return None;
        }
        Some(Region::List(Box::new(list)))
    }

    /// React keys must be distinct among siblings; a duplicate makes React
    /// keep or drop items in ways the runtime does not model. Accept index
    /// keys, and item-derived keys over arrays built only from module
    /// constants whose keys are distinct (filtered subsets and choices
    /// between such arrays keep that property).
    fn prove_keys(&self, list: &ListRegion) -> Result<(), String> {
        let Some(key) = &list.body.key else {
            return Ok(()); // implicit index keys
        };
        if list.index.is_some() && *key == Expr::Local(list.index.expect("checked")) {
            return Ok(());
        }
        if !list.lets.is_empty() {
            return Err("item keys computed from callback locals are not proven".into());
        }
        let mut sources = Vec::new();
        if !constant_sources(&list.array, &mut sources) {
            return Err("item keys over an array that is not built from module constants".into());
        }
        for source in sources {
            let Value::Array(items) = &self.const_values[source as usize] else {
                return Err("list source is not an array".into());
            };
            let ev = Evaluator {
                consts: &self.const_values,
                functions: &self.functions,
            };
            let mut env = Env {
                state: Default::default(),
                locals: vec![Value::Undefined; self.locals.len()],
            };
            let mut seen = std::collections::HashSet::new();
            for (i, item) in items.iter().enumerate() {
                if let Some(l) = list.item {
                    env.locals[l as usize] = item.clone();
                }
                if let Some(l) = list.index {
                    env.locals[l as usize] = Value::Num(i as f64);
                }
                if !closed_over_item(key, list.item, list.index) {
                    return Err("the key depends on state or render values".into());
                }
                let k = ev.eval(&mut env, key).map_err(|f| f.0)?.to_js_string();
                if !seen.insert(k.clone()) {
                    return Err(format!("duplicate key {k:?} in a module constant"));
                }
            }
        }
        Ok(())
    }
}

/// The module constants an array expression can evaluate to, if it can
/// only produce one of them or a filtered subset of one.
fn constant_sources(e: &Expr, out: &mut Vec<u32>) -> bool {
    match e {
        Expr::Const(i) => {
            out.push(*i);
            true
        }
        Expr::Filter(cb) => constant_sources(&cb.array, out),
        Expr::Cond(_, a, b) => constant_sources(a, out) && constant_sources(b, out),
        _ => false,
    }
}

fn closed_over_item(e: &Expr, item: Option<u32>, index: Option<u32>) -> bool {
    let ok = |x: &Expr| closed_over_item(x, item, index);
    match e {
        Expr::Lit(_) | Expr::Const(_) => true,
        Expr::Local(l) => Some(*l) == item || Some(*l) == index,
        Expr::State(_) | Expr::Map(_) | Expr::Filter(_) => false,
        Expr::Array(items) => items.iter().all(|(Item::Value(x) | Item::Spread(x))| ok(x)),
        Expr::Object(props) => props.iter().all(|p| match p {
            Prop::Value(_, x) | Prop::Spread(x) => ok(x),
        }),
        Expr::Member(x, _) | Expr::Unary(_, x) => ok(x),
        Expr::Index(a, b) | Expr::Binary(_, a, b) | Expr::Logical(_, a, b) => ok(a) && ok(b),
        Expr::Cond(a, b, c) => ok(a) && ok(b) && ok(c),
        Expr::Template(_, xs) => xs.iter().all(ok),
        // A pure function of its arguments.
        Expr::Call(_, args) => args.iter().all(ok),
    }
}

/// The names a binding pattern declares.
fn pattern_names<'a>(p: &'a BindingPattern<'a>, out: &mut Vec<&'a str>) {
    match p {
        BindingPattern::BindingIdentifier(id) => out.push(id.name.as_str()),
        BindingPattern::ArrayPattern(a) => {
            for el in a.elements.iter().flatten() {
                pattern_names(el, out);
            }
            if let Some(r) = &a.rest {
                pattern_names(&r.argument, out);
            }
        }
        BindingPattern::ObjectPattern(o) => {
            for prop in &o.properties {
                pattern_names(&prop.value, out);
            }
            if let Some(r) = &o.rest {
                pattern_names(&r.argument, out);
            }
        }
        BindingPattern::AssignmentPattern(a) => pattern_names(&a.left, out),
    }
}

enum ArrowBody<'a> {
    Expr(&'a Expression<'a>),
    Block(&'a [Statement<'a>]),
}

fn arrow_body<'a>(f: &'a ArrowFunctionExpression<'a>) -> ArrowBody<'a> {
    match &f.body {
        ast::ArrowFunctionBody::FunctionBody(b) => ArrowBody::Block(&b.statements),
        other => ArrowBody::Expr(other.as_expression().expect("an expression body")),
    }
}

fn returns_jsx<'a>(f: &'a ArrowFunctionExpression<'a>) -> bool {
    match arrow_body(f) {
        ArrowBody::Expr(e) => matches!(e.get_inner_expression(), Expression::JSXElement(_)),
        ArrowBody::Block(stmts) => matches!(
            stmts.last(),
            Some(Statement::ReturnStatement(r)) if matches!(r.argument.as_ref().map(|a| a.get_inner_expression()), Some(Expression::JSXElement(_)))
        ),
    }
}

fn is_type_declaration(d: &ast::Declaration<'_>) -> bool {
    matches!(
        d,
        ast::Declaration::TSTypeAliasDeclaration(_) | ast::Declaration::TSInterfaceDeclaration(_)
    ) || matches!(d, ast::Declaration::TSEnumDeclaration(e) if e.declare)
}

fn export_name<'a>(n: &'a ModuleExportName<'a>) -> &'a str {
    match n {
        ModuleExportName::IdentifierName(i) => i.name.as_str(),
        ModuleExportName::IdentifierReference(i) => i.name.as_str(),
        ModuleExportName::StringLiteral(s) => s.value.as_str().unwrap_or_default(),
    }
}

/// Babel's and TypeScript's JSX text rule: trim whitespace around line
/// breaks, drop blank lines, join the rest with single spaces.
fn clean_jsx_text(value: &str) -> String {
    let lines: Vec<&str> = value
        .split("\r\n")
        .flat_map(|l| l.split(['\n', '\r']))
        .collect();
    // Babel starts `lastNonEmptyLine` at 0: a text whose lines are all
    // blank keeps its first line as typed (`{a} {b}` renders " ").
    let last_non_empty = lines
        .iter()
        .rposition(|l| l.chars().any(|c| c != ' ' && c != '\t'))
        .unwrap_or(0);
    let mut out = String::new();
    for (i, line) in lines.iter().enumerate() {
        let mut t = line.replace('\t', " ");
        if i != 0 {
            t = t.trim_start_matches(' ').to_string();
        }
        if i != lines.len() - 1 {
            t = t.trim_end_matches(' ').to_string();
        }
        if !t.is_empty() {
            if i != last_non_empty {
                t.push(' ');
            }
            out.push_str(&t);
        }
    }
    out
}

fn expr_dynamic(e: &Expr) -> bool {
    match e {
        Expr::Lit(_) | Expr::Const(_) => false,
        Expr::State(_) | Expr::Local(_) | Expr::Map(_) | Expr::Filter(_) => true,
        Expr::Array(items) => items
            .iter()
            .any(|(Item::Value(x) | Item::Spread(x))| expr_dynamic(x)),
        Expr::Object(props) => props.iter().any(|p| match p {
            Prop::Value(_, x) | Prop::Spread(x) => expr_dynamic(x),
        }),
        Expr::Member(x, _) | Expr::Unary(_, x) => expr_dynamic(x),
        Expr::Index(a, b) | Expr::Binary(_, a, b) | Expr::Logical(_, a, b) => {
            expr_dynamic(a) || expr_dynamic(b)
        }
        Expr::Cond(a, b, c) => expr_dynamic(a) || expr_dynamic(b) || expr_dynamic(c),
        Expr::Template(_, xs) => xs.iter().any(expr_dynamic),
        Expr::Call(_, args) => args.iter().any(expr_dynamic),
    }
}

/// Whether an update must visit this element. A click handler counts: its
/// closure snapshot changes on every render.
fn dynamic(el: &Element) -> bool {
    el.click.is_some()
        || el.attrs.iter().any(|a| expr_dynamic(&a.value))
        || el.children.iter().any(|c| match c {
            Child::Text(_) => false,
            Child::Element(e) => e.dynamic,
            Child::Region(_) => true,
        })
}

/// The element templates a child slot can hold over time.
fn slot_elements(c: &Child) -> Vec<&Element> {
    fn region<'e>(r: &'e Region, out: &mut Vec<&'e Element>) {
        match r {
            Region::Value(_) => {}
            Region::Element(e) => out.push(e),
            Region::Cond(_, a, b) => {
                region(a, out);
                region(b, out);
            }
            Region::And(_, a) | Region::Or(_, a) => region(a, out),
            Region::List(l) => out.push(&l.body),
        }
    }
    let mut out = Vec::new();
    match c {
        Child::Text(_) => {}
        Child::Element(e) => out.push(e),
        Child::Region(r) => region(r, &mut out),
    }
    out
}

/// React reuses a host node when the same tag reappears at the same child
/// position and diffs its children by position. The runtime's positional
/// reconciliation matches React exactly when both templates have the same
/// number of child slots at every level React would compare.
fn reuse_compatible(a: &Element, b: &Element) -> Result<(), String> {
    if std::ptr::eq(a, b) {
        return Ok(());
    }
    if a.children.len() != b.children.len() {
        return Err(format!(
            "<{}> appears with {} and {} children at one position",
            a.tag,
            a.children.len(),
            b.children.len()
        ));
    }
    for (x, y) in a.children.iter().zip(&b.children) {
        for p in slot_elements(x) {
            for q in slot_elements(y) {
                if p.tag == q.tag {
                    reuse_compatible(p, q)?;
                }
            }
        }
    }
    Ok(())
}

fn check_reuse(el: &Element) -> Result<(), String> {
    for c in &el.children {
        let candidates = slot_elements(c);
        for (i, p) in candidates.iter().enumerate() {
            for q in &candidates[i + 1..] {
                if p.tag == q.tag {
                    reuse_compatible(p, q)?;
                }
            }
            check_reuse(p)?;
        }
    }
    Ok(())
}

/// Lowers the component `export` of a module, or explains why it stays on
/// React.
pub fn lower_component(
    file: &str,
    source: &str,
    export: &str,
    container: &str,
    files: Vec<(String, String)>,
) -> Result<ir::Program, Vec<Reason>> {
    let alloc = Allocator::default();
    let mut cx = Cx::new(file, source);
    let Some(program) = parse(&alloc, &mut cx, file, source) else {
        return Err(cx.reasons);
    };
    let program = alloc.alloc(program);
    let mut l = Lower::new(cx);
    let component = l.module_items(program, export);
    let root = match component {
        Some(f) => l.component(f),
        None => {
            l.reason(
                Span::new(0, 0),
                "component-not-found",
                format!("no function component `{export}` in the module"),
            );
            None
        }
    };
    if let Some(root) = &root
        && let Err(msg) = check_reuse(root)
    {
        l.reason(
            component.map_or(Span::new(0, 0), |f| f.span),
            "branch-reuse-shape",
            msg,
        );
    }
    if !l.cx.reasons.is_empty() {
        return Err(l.cx.reasons);
    }
    let root = root.ok_or_else(Vec::new)?;
    let p = ir::Program {
        kind: ir::KIND.into(),
        schema: ir::SCHEMA,
        source: super::super::ir::SourceInfo {
            component: export.into(),
            container: container.into(),
            files,
        },
        consts: l.consts,
        functions: l.functions,
        states: l.states,
        locals: l.locals.len() as u32,
        local_names: l.locals,
        render: l.render,
        root,
        handlers: l.handlers,
        retained: l.retained,
    };
    p.validate().map_err(|e| {
        vec![Reason {
            code: "lowering-invalid".into(),
            message: e.0,
            file: file.into(),
            line: 0,
            column: 0,
        }]
    })?;
    // Every `throw` must be unreachable from every call the root can make.
    match super::proof::reachable_throws(&p) {
        Ok(reached) => {
            for r in reached {
                let span = l.throws[r.site as usize].span;
                l.cx.reason(
                    span,
                    "reachable-throw",
                    format!(
                        "this throw is reachable from {} (React would report the error and unmount the root)",
                        r.context
                    ),
                );
            }
        }
        Err(msg) => l.cx.reason(Span::new(0, 0), "proof-budget", msg),
    }
    if !l.cx.reasons.is_empty() {
        return Err(l.cx.reasons);
    }
    Ok(p)
}

/// Checks that the entry module does nothing but mount the declared root
/// into the declared container.
/// The stylesheets an entry imports for their side effect, in order: what
/// a bundler injects as `<link>` elements where the module script was.
pub fn entry_stylesheets(file: &str, source: &str) -> Vec<String> {
    let alloc = Allocator::default();
    let mut cx = Cx::new(file, source);
    let Some(program) = parse(&alloc, &mut cx, file, source) else {
        return Vec::new();
    };
    program
        .body
        .iter()
        .filter_map(|stmt| match stmt {
            Statement::ImportDeclaration(import) if import.specifiers.is_none() => {
                let source = import.source.value.as_str().unwrap_or_default();
                source.ends_with(".css").then(|| source.to_string())
            }
            _ => None,
        })
        .collect()
}

pub fn check_entry(
    file: &str,
    source: &str,
    module_spec: &str,
    export: &str,
    container: &str,
) -> Vec<Reason> {
    let alloc = Allocator::default();
    let mut cx = Cx::new(file, source);
    let Some(program) = parse(&alloc, &mut cx, file, source) else {
        return cx.reasons;
    };
    let program = alloc.alloc(program);
    let mut component_local = None;
    let mut strict_local = None;
    let mut create_root_local = None;
    let mut mounts = 0;
    let module_matches = |s: &str| {
        s == module_spec
            || s.strip_suffix(".tsx")
                .or_else(|| s.strip_suffix(".jsx"))
                .or_else(|| s.strip_suffix(".ts"))
                .or_else(|| s.strip_suffix(".js"))
                == Some(module_spec)
    };
    for stmt in &program.body {
        match stmt {
            Statement::ImportDeclaration(import) if import.import_kind.is_type() => {}
            Statement::ImportDeclaration(import) => {
                let source = import.source.value.as_str().unwrap_or_default();
                let Some(specs) = &import.specifiers else {
                    if !source.ends_with(".css") {
                        cx.reason(
                            import.span,
                            "entry-import",
                            format!("side-effect import of {source:?}"),
                        );
                    }
                    continue;
                };
                for spec in specs {
                    let (imported, local) = match spec {
                        ImportDeclarationSpecifier::ImportSpecifier(s) => {
                            (export_name(&s.imported), s.local.name.as_str())
                        }
                        ImportDeclarationSpecifier::ImportDefaultSpecifier(s) => {
                            ("default", s.local.name.as_str())
                        }
                        ImportDeclarationSpecifier::ImportNamespaceSpecifier(s) => {
                            cx.reason(s.span, "entry-import", "namespace import");
                            continue;
                        }
                    };
                    match (source, imported) {
                        ("react", "StrictMode") => strict_local = Some(local.to_string()),
                        ("react-dom/client", "createRoot") => {
                            create_root_local = Some(local.to_string())
                        }
                        (s, i) if module_matches(s) && i == export => {
                            component_local = Some(local.to_string())
                        }
                        _ => cx.reason(
                            spec.span(),
                            "entry-import",
                            format!("entry imports `{imported}` from {source:?}"),
                        ),
                    }
                }
            }
            Statement::ExpressionStatement(s) => {
                match mount_call(&s.expression, create_root_local.as_deref(), container) {
                    Some(jsx)
                        if root_jsx(jsx, component_local.as_deref(), strict_local.as_deref()) =>
                    {
                        mounts += 1
                    }
                    _ => cx.reason(
                        s.span,
                        "entry-escape",
                        format!("entry statement `{}`", cx.text(s.span)),
                    ),
                }
            }
            Statement::EmptyStatement(_) => {}
            other => cx.reason(
                other.span(),
                "entry-escape",
                format!("entry statement `{}`", cx.text(other.span())),
            ),
        }
    }
    if mounts != 1 && cx.reasons.is_empty() {
        cx.reason(
            Span::new(0, 0),
            "entry-root-not-found",
            format!("the entry must mount the root into #{container} exactly once"),
        );
    }
    cx.reasons
}

/// `createRoot(document.getElementById("<container>")!).render(<jsx>)`.
fn mount_call<'a>(
    e: &'a Expression<'a>,
    create_root: Option<&str>,
    container: &str,
) -> Option<&'a JSXElement<'a>> {
    let Expression::CallExpression(render) = e.get_inner_expression() else {
        return None;
    };
    let Expression::StaticMemberExpression(m) = render.callee.get_inner_expression() else {
        return None;
    };
    if m.property.name != "render" || render.arguments.len() != 1 {
        return None;
    }
    let Expression::CallExpression(create) = m.object.get_inner_expression() else {
        return None;
    };
    let Expression::Identifier(f) = create.callee.get_inner_expression() else {
        return None;
    };
    if Some(f.name.as_str()) != create_root || create.arguments.len() != 1 {
        return None;
    }
    let Expression::CallExpression(get) =
        create.arguments[0].to_expression().get_inner_expression()
    else {
        return None;
    };
    let Expression::StaticMemberExpression(gm) = get.callee.get_inner_expression() else {
        return None;
    };
    let Expression::Identifier(doc) = gm.object.get_inner_expression() else {
        return None;
    };
    if doc.name != "document" || gm.property.name != "getElementById" || get.arguments.len() != 1 {
        return None;
    }
    let Expression::StringLiteral(id) = get.arguments[0].to_expression().get_inner_expression()
    else {
        return None;
    };
    if id.value != container {
        return None;
    }
    match render.arguments[0].to_expression().get_inner_expression() {
        Expression::JSXElement(el) => Some(el),
        _ => None,
    }
}

/// `<App />` or `<StrictMode><App /></StrictMode>`, no props. StrictMode has
/// no effect on a production build's DOM.
fn root_jsx(el: &JSXElement<'_>, component: Option<&str>, strict: Option<&str>) -> bool {
    let name = |el: &JSXElement<'_>| match &el.opening_element.name {
        JSXElementName::IdentifierReference(id) => Some(id.name.to_string()),
        _ => None,
    };
    let bare = |el: &JSXElement<'_>| el.opening_element.attributes.is_empty();
    let Some(n) = name(el) else { return false };
    if Some(n.as_str()) == component {
        return bare(el) && el.children.is_empty();
    }
    if Some(n.as_str()) == strict && bare(el) {
        let mut inner = el
            .children
            .iter()
            .filter(|c| !matches!(c, JSXChild::Text(t) if t.value.trim().is_empty()));
        if let (Some(JSXChild::Element(child)), None) = (inner.next(), inner.next()) {
            return name(child).as_deref() == component && bare(child) && child.children.is_empty();
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::clean_jsx_text;

    #[test]
    fn jsx_text_follows_the_jsx_whitespace_rule() {
        assert_eq!(clean_jsx_text("\n    Reset\n  "), "Reset");
        assert_eq!(clean_jsx_text("History ("), "History (");
        assert_eq!(clean_jsx_text("  a  \n  b  "), "  a b  ");
        assert_eq!(clean_jsx_text("\n   \n"), "");
        assert_eq!(clean_jsx_text("-"), "-");
        // Whitespace on one line between two expressions stays as typed.
        assert_eq!(clean_jsx_text(" "), " ");
        assert_eq!(clean_jsx_text("  "), "  ");
        assert_eq!(clean_jsx_text("\t"), " ");
        assert_eq!(clean_jsx_text("  \n  "), "");
        assert_eq!(clean_jsx_text(" \n x"), "x");
    }
}
