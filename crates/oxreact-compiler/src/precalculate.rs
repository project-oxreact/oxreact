// SPDX-License-Identifier: MIT
//! M5 precalculation: bounded partial evaluation of final build output.
//!
//! The analysis parses one JavaScript source with oxc and interprets its AST
//! abstractly. It never runs the program, never reads the build machine's
//! environment and never treats an observed execution as proof. A fold is
//! reported only when evaluating the expression at runtime must produce the
//! same primitive, with no effect and no exception, on every conforming
//! engine. Everything else stays dynamic, with the leaf reason recorded.
//!
//! Beyond closed expressions the evaluator follows `let`, `var` and
//! parameters that no other function can touch, merges branches, runs
//! loops with known bounds abstractly, reads partially known object
//! tables and folds module constants inside functions that cannot run
//! before the constant is initialized. A guarded specialization pass can
//! duplicate a function body for a parameter value seen at its call sites.
//!
//! [`analyze`] is report-only and is what the planner calls. [`rewrite`] is
//! experimental and refuses to run unless [`RewriteMode::Experimental`] is
//! requested explicitly. See `docs/aot-precalculation.md`.

mod collect;
mod eval;
mod value;

#[cfg(test)]
mod closed_tests;
#[cfg(test)]
mod partial_tests;
#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, HashMap};

use oxc_allocator::Allocator;
use oxc_ast_visit::Visit;
use oxc_parser::Parser;
use oxc_span::SourceType;
use serde::Serialize;
use serde_json::{Value as Json, json};
use sha2::{Digest, Sha256};

use collect::{BindingId, Facts};
use eval::{CallSite, Eval, RawBranch, RawFold, Removal};
use value::Value;

pub const SCHEMA: &str = "oxreact.precalculate/3";
/// Bump when a change can alter which folds are proven; it keys caches.
pub const SEMANTICS_VERSION: u32 = 3;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum SourceKind {
    #[default]
    Module,
    Script,
    Unambiguous,
}

/// Rewriting is off unless a caller opts in for an experiment.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum RewriteMode {
    #[default]
    Off,
    Experimental,
}

/// How rewritten text is laid out.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Layout {
    /// Shortest text: edits may change offsets after them.
    #[default]
    Compact,
    /// Every byte offset, line and column stays where it was, so existing
    /// source maps and stack positions remain valid. Edits that cannot
    /// keep positions are reported with `keep: "position-layout"`.
    Preserve,
}

/// Analyses and transformations. The analyses only find more folds; the
/// two structural transformations change more than literals and are off
/// unless requested.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Passes {
    /// Follow `let`, `var` and parameters through control flow, merging
    /// branches.
    pub locals: bool,
    /// Run `for`, `while` and `do-while` loops abstractly within budget.
    pub loops: bool,
    /// Fold `const` reads in closures that cannot run before the
    /// declaration is initialized.
    pub captures: bool,
    /// Objects and arrays with some unknown slots or effects.
    pub partial_tables: bool,
    /// Rewrite: remove the dead branch of an `if` with a known, pure test.
    pub branches: bool,
    /// Rewrite: guarded function variants for a frequent literal argument.
    pub specialize: bool,
    /// Seed a parameter with the value every call passes, for functions
    /// whose every call is visible: specialization with the guard proven
    /// instead of emitted, so no body is duplicated.
    ///
    /// Sound only on engines that never hand out a strict function object
    /// to script, as V8 does. QuickJS-ng 0.18 returns strict functions from
    /// `CallSite.getFunction()` under `Error.prepareStackTrace`, so code a
    /// closed function calls can call it again with other arguments: do
    /// not enable this for the compact runtime until it matches V8.
    pub closed_calls: bool,
    /// Treat a `let` or `var` that is initialized once and never assigned
    /// as a `const` declaration.
    pub write_once: bool,
}

impl Default for Passes {
    fn default() -> Self {
        Self {
            locals: true,
            loops: true,
            captures: true,
            partial_tables: true,
            branches: false,
            specialize: false,
            closed_calls: false,
            write_once: false,
        }
    }
}

impl Passes {
    /// Closed primitive expressions and same-function constants only: the
    /// semantics-1 analysis.
    pub fn minimal() -> Self {
        Self {
            locals: false,
            loops: false,
            captures: false,
            partial_tables: false,
            branches: false,
            specialize: false,
            closed_calls: false,
            write_once: false,
        }
    }
}

/// Limits for one source. Every limit is counted, not timed, so a build is
/// reproducible on any machine. Exhaustion keeps the original code and is
/// reported; it never freezes a partial result.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Budget {
    pub max_source_bytes: usize,
    /// Nesting of analyzed expressions and of statement lists; deeper code
    /// stays dynamic.
    pub max_depth: u32,
    /// Expression nodes analyzed per source.
    pub max_nodes: u64,
    /// UTF-16 length of a computed string.
    pub max_string_units: usize,
    pub max_folds: usize,
    /// Total bytes the fold rewrites may add over the original (net growth).
    pub max_growth_bytes: usize,
    /// Iterations one loop may be run abstractly.
    pub max_loop_iterations: u32,
    /// Expression nodes evaluated while running loops, per source.
    pub max_unroll_steps: u64,
    /// Functions analyzed for a guarded variant, per source.
    pub max_specializations: usize,
    /// Bytes all applied variants may add (guards plus duplicated bodies).
    /// Zero discards every variant: none has a measured benefit by default.
    pub max_specialization_bytes: usize,
    /// Call sites that must pass the same literal before a variant is tried.
    pub specialization_min_calls: u32,
    /// Analyses of the whole source with `closed_calls`: each round seeds
    /// the parameters the previous round proved.
    pub max_call_rounds: u32,
}

impl Default for Budget {
    fn default() -> Self {
        Self {
            max_source_bytes: 64 << 20,
            max_depth: 256,
            max_nodes: 20_000_000,
            max_string_units: 1024,
            max_folds: 100_000,
            max_growth_bytes: 0,
            max_loop_iterations: 1024,
            max_unroll_steps: 1_000_000,
            max_specializations: 16,
            max_specialization_bytes: 0,
            specialization_min_calls: 2,
            max_call_rounds: 3,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Options {
    pub source_type: SourceKind,
    pub budget: Budget,
    pub rewrite: RewriteMode,
    pub passes: Passes,
    pub layout: Layout,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Constant {
    pub id: u32,
    #[serde(rename = "type")]
    pub ty: &'static str,
    /// Source text that recreates the value in any scope.
    pub literal: String,
    pub value: Json,
    /// IEEE-754 bits for numbers, so -0 and NaN are unambiguous.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bits: Option<String>,
    pub uses: u32,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Fold {
    pub start: u32,
    pub end: u32,
    pub line: usize,
    pub column: usize,
    pub constant: u32,
    pub kind: &'static str,
    pub original_bytes: usize,
    pub literal_bytes: usize,
    pub rewritable: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub keep: Option<&'static str>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Branch {
    pub start: u32,
    pub end: u32,
    pub line: usize,
    pub column: usize,
    pub kind: &'static str,
    pub taken: &'static str,
    /// The dead branch is removed by the rewrite.
    pub rewritable: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub keep: Option<&'static str>,
    /// Source bytes the removal deletes (before any padding).
    pub removed_bytes: usize,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Binding {
    pub name: String,
    pub line: usize,
    pub column: usize,
    pub value: &'static str,
    pub refs: u32,
    pub folded_refs: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<&'static str>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Loop {
    pub start: u32,
    pub line: usize,
    pub column: usize,
    pub kind: &'static str,
    /// `unrolled`: every iteration ran abstractly to a known exit.
    /// `widened`: every value the loop writes was forgotten.
    pub verdict: &'static str,
    pub iterations: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<&'static str>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Specialization {
    pub start: u32,
    pub line: usize,
    pub column: usize,
    pub name: String,
    pub param: String,
    pub index: u32,
    /// The guarded value, as source text.
    pub literal: String,
    /// Call sites passing that literal.
    pub calls: u32,
    /// Folds and dead branches only the variant proves.
    pub benefit: u32,
    pub applied: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<&'static str>,
    pub guard_bytes: usize,
    pub duplicate_bytes: usize,
    pub fallback_bytes: usize,
}

/// A parameter every call of its function passes the same value for, used
/// as a known local throughout the body.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Parameter {
    /// The function.
    pub start: u32,
    pub line: usize,
    pub column: usize,
    pub name: String,
    pub param: String,
    pub index: u32,
    pub literal: String,
    pub calls: u32,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Sample {
    pub start: u32,
    pub end: u32,
    pub line: usize,
    pub column: usize,
    pub reason: &'static str,
}

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Dynamic {
    pub total: u64,
    pub reasons: BTreeMap<&'static str, u64>,
    pub effects: BTreeMap<&'static str, u64>,
    /// The first causes by source position.
    pub samples: Vec<Sample>,
}

/// What the flow analysis followed.
#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Flow {
    /// Names followed through control flow.
    pub tracked: u64,
    /// Why other `let`, `var` and parameter names were not.
    pub rejected: BTreeMap<&'static str, u64>,
    pub loops_unrolled: u64,
    pub loops_widened: u64,
    /// Expression nodes evaluated while running loops.
    pub unroll_steps: u64,
    /// Precision bounds reached (`loop-iterations`, `unroll-steps`,
    /// `specializations`, `call-rounds`). Unlike `budgetExhausted`, all
    /// code was analyzed.
    pub limits: Vec<&'static str>,
    /// Named functions whose every call is a visible direct call.
    pub closed_functions: u64,
    /// Why other named functions with calls are not.
    pub open_functions: BTreeMap<&'static str, u64>,
    /// Whole-source analyses run (`closed_calls`).
    pub call_rounds: u32,
}

/// Every byte a rewrite would add or remove, including guards, duplicated
/// function bodies and the generic fallback kept for guard failures.
#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Bytes {
    pub source: usize,
    pub folded_original: usize,
    pub folded_literals: usize,
    pub rewritable_original: usize,
    pub rewritable_literals: usize,
    /// Dead-branch bytes the rewrite deletes.
    pub branch_removed: usize,
    /// Exact length change of the rewrite: `output - source`.
    pub rewrite_delta: i64,
    pub constant_pool: usize,
    pub guards: usize,
    pub duplicate_functions: usize,
    pub fallback: usize,
    pub report: usize,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Report {
    pub schema: &'static str,
    pub semantics: u32,
    pub mode: &'static str,
    pub source_type: &'static str,
    pub layout: &'static str,
    pub passes: Passes,
    pub parsed: bool,
    pub parse_errors: usize,
    pub source_digest: String,
    pub budget: Budget,
    pub budget_exhausted: Vec<&'static str>,
    pub nodes: u64,
    pub constants: Vec<Constant>,
    pub folds: Vec<Fold>,
    /// Literal idioms (`!0`, `void 0`, `-1`) that are already constant.
    pub trivial: u64,
    pub branches: Vec<Branch>,
    pub bindings: Vec<Binding>,
    pub loops: Vec<Loop>,
    pub specializations: Vec<Specialization>,
    pub parameters: Vec<Parameter>,
    pub flow: Flow,
    pub dynamic: Dynamic,
    pub bytes: Bytes,
    /// sha256 of this report serialized with an empty digest.
    pub digest: String,
}

/// One replacement in the rewritten source.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Edit {
    pub start: u32,
    pub end: u32,
    /// `fold`, `branch` or `specialization`.
    pub kind: &'static str,
    pub text: String,
}

#[derive(Clone, Debug)]
pub struct Rewritten {
    pub source: String,
    /// Folds, removed branches and variants applied.
    pub applied: usize,
    /// The edits, sorted and non-overlapping, as applied to the source.
    pub edits: Vec<Edit>,
    pub report: Report,
}

const SAMPLES: usize = 64;

fn effect(reason: &str) -> &'static str {
    match reason {
        "call" | "new" | "tagged-template" | "dynamic-import" | "super" | "eval" => "call",
        "assignment" | "update" | "delete" => "write",
        "await" | "yield" => "schedule",
        "global-read" | "this" | "import-meta" | "new-target" | "dynamic-scope" => "environment",
        "allocation" | "accessor" => "allocation",
        "throws" => "exception",
        "budget-depth" | "budget-string" => "budget",
        r if r.starts_with("binding-")
            || matches!(
                r,
                "property-read"
                    | "prototype-dependent"
                    | "private-field"
                    | "optional-chain"
                    | "switch-scope"
                    | "loop-head"
                    | "declaration-context"
                    | "global-binding"
                    | "arguments-alias"
                    | "table-slot"
                    | "table-open"
            ) =>
        {
            "read"
        }
        _ => "unsupported",
    }
}

fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

struct Lines(Vec<usize>);

impl Lines {
    fn new(source: &str) -> Self {
        let mut starts = vec![0];
        starts.extend(source.match_indices('\n').map(|(i, _)| i + 1));
        Self(starts)
    }

    /// One-based line and UTF-8 byte column, as the planner reports them.
    fn at(&self, byte: u32) -> (usize, usize) {
        let byte = byte as usize;
        let line = self.0.partition_point(|&s| s <= byte) - 1;
        (line + 1, byte - self.0[line] + 1)
    }
}

fn source_type(kind: SourceKind) -> (SourceType, &'static str) {
    match kind {
        SourceKind::Module => (SourceType::mjs(), "module"),
        SourceKind::Script => (SourceType::script(), "script"),
        SourceKind::Unambiguous => (SourceType::unambiguous(), "unambiguous"),
    }
}

fn constant_value(v: &Value) -> (Json, Option<String>) {
    match v {
        Value::Undefined | Value::Null => (Json::Null, None),
        Value::Bool(b) => (json!(b), None),
        // NaN payloads differ by CPU and are unobservable: one canonical NaN.
        Value::Number(n) => {
            let bits = if n.is_nan() {
                f64::NAN.to_bits()
            } else {
                n.to_bits()
            };
            (
                json!(value::number_to_string(*n)),
                Some(format!("{bits:016x}")),
            )
        }
        Value::String(s) => (json!(s), None),
    }
}

/// `text` padded to the length of `original` without moving any later
/// byte, line or column, or `None` when that is impossible. Line breaks of
/// the original stay where they were. Moving the replacement across a
/// newline after `return` can trigger automatic semicolon insertion.
fn preserve(original: &str, text: &str) -> Option<String> {
    if !original.is_ascii() || !text.is_ascii() || text.contains(['\n', '\r']) {
        return None;
    }
    let bytes = original.as_bytes();
    if original.get(..text.len())?.contains(['\n', '\r']) {
        return None;
    }
    let mut out: Vec<u8> = bytes
        .iter()
        .map(|&b| if b == b'\n' || b == b'\r' { b } else { b' ' })
        .collect();
    out[..text.len()].copy_from_slice(text.as_bytes());
    String::from_utf8(out).ok()
}

/// Apply sorted, non-overlapping edits to `source[range]`.
fn apply(source: &str, range: (u32, u32), edits: &[Edit]) -> String {
    let mut out = String::with_capacity((range.1 - range.0) as usize);
    let mut at = range.0 as usize;
    for e in edits {
        out.push_str(&source[at..e.start as usize]);
        out.push_str(&e.text);
        at = e.end as usize;
    }
    out.push_str(&source[at..range.1 as usize]);
    out
}

/// Drop edits that overlap an earlier-starting or enclosing edit.
fn disjoint(mut edits: Vec<Edit>) -> Vec<Edit> {
    edits.sort_by_key(|e| (e.start, std::cmp::Reverse(e.end)));
    let mut last_end = 0;
    edits.retain(|e| {
        let keep = e.start >= last_end;
        if keep {
            last_end = e.end;
        }
        keep
    });
    edits
}

/// The edits that remove a dead `if` branch, or why there are none.
fn branch_edits(
    source: &str,
    b: &RawBranch,
    removal: Removal,
    layout: Layout,
) -> Result<Vec<Edit>, &'static str> {
    let whole = (b.span.start, b.span.end);
    let edit = |start: u32, end: u32, text: String| Edit {
        start,
        end,
        kind: "branch",
        text,
    };
    let region = |start: u32, end: u32| &source[start as usize..end as usize];
    if let Some(dead) = removal.operand {
        // An operand slot takes any primary expression; `0` has no effect
        // and cannot join a neighbouring token.
        let bytes = source.as_bytes();
        let mut text = "0".to_owned();
        if dead.start > 0 && eval::is_ident_byte(bytes[dead.start as usize - 1]) {
            text.insert(0, ' ');
        }
        if bytes
            .get(dead.end as usize)
            .is_some_and(|&b| eval::is_ident_byte(b) || b == b'.')
        {
            text.push(' ');
        }
        if text.len() >= (dead.end - dead.start) as usize {
            return Err("no-saving");
        }
        let text = match layout {
            Layout::Compact => text,
            Layout::Preserve => {
                preserve(region(dead.start, dead.end), &text).ok_or("position-layout")?
            }
        };
        return Ok(vec![edit(dead.start, dead.end, text)]);
    }
    let Some(kept) = removal.kept else {
        // Nothing remains: an empty statement keeps the grammar slot and
        // ends any directive prologue as the `if` did.
        let text = match layout {
            Layout::Compact => ";".to_owned(),
            Layout::Preserve => preserve(region(whole.0, whole.1), ";").ok_or("position-layout")?,
        };
        return Ok(vec![edit(whole.0, whole.1, text)]);
    };
    // In a list, `;` keeps the kept statement from continuing the previous
    // line and from becoming a directive. As a sub-statement nothing
    // precedes it but `)`, `else`, `do` or a label.
    let prefix = if removal.list { ";" } else { "" };
    let suffix = if removal.terminated || kept.end == whole.1 {
        ""
    } else {
        ";"
    };
    let mut edits = Vec::new();
    for (start, end, text) in [(whole.0, kept.start, prefix), (kept.end, whole.1, suffix)] {
        if start == end {
            continue;
        }
        let text = match layout {
            Layout::Compact => text.to_owned(),
            Layout::Preserve => preserve(region(start, end), text).ok_or("position-layout")?,
        };
        edits.push(edit(start, end, text));
    }
    Ok(edits)
}

/// The analysis plus the edits a rewrite would apply.
#[allow(clippy::too_many_lines)]
fn run(source: &str, options: &Options) -> (Report, Vec<Edit>) {
    let (syntax, type_name) = source_type(options.source_type);
    let budget = options.budget.clone();
    let mut report = Report {
        schema: SCHEMA,
        semantics: SEMANTICS_VERSION,
        mode: if options.rewrite == RewriteMode::Experimental {
            "rewrite-experimental"
        } else {
            "report"
        },
        source_type: type_name,
        layout: match options.layout {
            Layout::Compact => "compact",
            Layout::Preserve => "preserve",
        },
        passes: options.passes.clone(),
        parsed: false,
        parse_errors: 0,
        source_digest: digest(source.as_bytes()),
        budget: budget.clone(),
        budget_exhausted: Vec::new(),
        nodes: 0,
        constants: Vec::new(),
        folds: Vec::new(),
        trivial: 0,
        branches: Vec::new(),
        bindings: Vec::new(),
        loops: Vec::new(),
        specializations: Vec::new(),
        parameters: Vec::new(),
        flow: Flow::default(),
        dynamic: Dynamic::default(),
        bytes: Bytes {
            source: source.len(),
            ..Bytes::default()
        },
        digest: String::new(),
    };
    if source.len() > budget.max_source_bytes || u32::try_from(source.len()).is_err() {
        report.budget_exhausted.push("source");
        finish(&mut report);
        return (report, Vec::new());
    }
    let arena = Allocator::default();
    let parsed = Parser::new(&arena, source, syntax).parse();
    report.parse_errors = parsed.diagnostics.errors().count();
    // A program with any syntax error is not analyzed: its AST may not be
    // the program an engine would run.
    if parsed.fatal_error || report.parse_errors > 0 {
        finish(&mut report);
        return (report, Vec::new());
    }
    report.parsed = true;

    let mut collect = collect::Collect::default();
    collect.visit_program(&parsed.program);
    let facts = collect.facts;
    // Each round analyzes the whole source with the parameters the previous
    // round proved; every round's facts hold given the previous round's.
    let closed_calls = options.passes.closed_calls && options.passes.locals;
    let mut seeds = HashMap::new();
    let mut rounds = 0;
    let mut open = BTreeMap::new();
    let mut pass = loop {
        rounds += 1;
        let mut pass = Eval::new(source, &budget, &facts, &options.passes, seeds);
        pass.visit_program(&parsed.program);
        if !closed_calls {
            break pass;
        }
        let (next, why) = prove(&facts, &pass.call_sites);
        open = why;
        if same_seeds(&next, &pass.seeds) {
            break pass;
        }
        if rounds >= budget.max_call_rounds {
            pass.limits.push("call-rounds");
            break pass;
        }
        seeds = next;
    };
    if closed_calls {
        report.flow.call_rounds = rounds;
        report.flow.open_functions = open;
        report.flow.closed_functions = facts.callees.values().filter(|c| c.closed.is_ok()).count()
            as u64
            - report
                .flow
                .open_functions
                .get("unvisited-call")
                .copied()
                .unwrap_or(0);
    }

    let lines = Lines::new(source);
    report.nodes = pass.nodes;
    report.trivial = pass.trivial;
    report.budget_exhausted = pass.exhausted.clone();
    report.budget_exhausted.sort_unstable();

    for info in &facts.bindings {
        if info.local.is_none() && info.local_rejected.is_none() {
            continue;
        }
        if info.tracked && options.passes.locals {
            report.flow.tracked += 1;
        } else if let Some(why) = info
            .local_rejected
            .or((!options.passes.locals).then_some("pass-disabled"))
        {
            *report.flow.rejected.entry(why).or_default() += 1;
        }
    }
    report.flow.unroll_steps = pass.steps;
    report.flow.limits = pass.limits.clone();
    report.flow.limits.sort_unstable();

    // Folds, then structural edits that may contain or delete them.
    let mut folds = std::mem::take(&mut pass.folds);
    folds.sort_by_key(|f| (f.span.start, f.span.end));
    let mut last_end = 0;
    folds.retain(|f| {
        let keep = f.span.start >= last_end;
        last_end = last_end.max(f.span.end);
        keep
    });

    let mut branches = std::mem::take(&mut pass.branches);
    branches.sort_by_key(|b| (b.span.start, b.span.end));
    // Branch removals first: a fold inside a deleted region disappears.
    let mut branch_plan: Vec<(usize, Vec<Edit>)> = Vec::new();
    let mut branch_keep: Vec<Option<&'static str>> = Vec::with_capacity(branches.len());
    // Accepted edit ranges, sorted. A removal inside the statement or arm
    // another removal keeps still applies; one inside a deleted region is
    // moot.
    let mut claimed: Vec<(u32, u32)> = Vec::new();
    for (i, b) in branches.iter().enumerate() {
        let verdict = match b.removal {
            Err(why) => Err(why),
            Ok(_) if !options.passes.branches => Err("pass-disabled"),
            Ok(removal) => branch_edits(source, b, removal, options.layout).and_then(|edits| {
                let overlaps = edits.iter().any(|e| {
                    let k = claimed.partition_point(|&(s, _)| s < e.end);
                    k > 0 && claimed[k - 1].1 > e.start
                });
                if overlaps { Err("nested") } else { Ok(edits) }
            }),
        };
        match verdict {
            Ok(edits) => {
                for e in &edits {
                    let k = claimed.partition_point(|&(s, _)| s < e.start);
                    claimed.insert(k, (e.start, e.end));
                }
                branch_plan.push((i, edits));
                branch_keep.push(None);
            }
            Err(why) => branch_keep.push(Some(why)),
        }
    }
    let deleted = claimed;
    let in_deleted = |start: u32, end: u32| {
        let i = deleted.partition_point(|&(s, _)| s <= start);
        i > 0 && end <= deleted[i - 1].1 && start >= deleted[i - 1].0
    };

    let mut pool: BTreeMap<(u8, u64, String), u32> = BTreeMap::new();
    let mut growth = 0usize;
    let fold_spans: Vec<(u32, u32)> = folds.iter().map(|f| (f.span.start, f.span.end)).collect();
    let mut edits: Vec<Edit> = Vec::new();
    for RawFold {
        span,
        value: v,
        kind,
        keep,
        replacement,
    } in folds
    {
        let key = v.pool_key();
        let id = match pool.get(&key) {
            Some(&id) => {
                report.constants[id as usize].uses += 1;
                id
            }
            None => {
                let id =
                    u32::try_from(report.constants.len()).expect("fold budget bounds the pool");
                let (json_value, bits) = constant_value(&v);
                report.constants.push(Constant {
                    id,
                    ty: v.type_name(),
                    literal: value::literal(&v),
                    value: json_value,
                    bits,
                    uses: 1,
                });
                pool.insert(key, id);
                id
            }
        };
        let original = &source[span.start as usize..span.end as usize];
        let original_bytes = original.len();
        let literal_bytes = replacement.len();
        let added = literal_bytes.saturating_sub(original_bytes);
        // A fold inside a removed branch disappears with it.
        let dead = in_deleted(span.start, span.end).then_some("dead-code");
        let mut keep = keep.or(dead).or_else(|| {
            (added > 0 && growth + added > budget.max_growth_bytes).then_some("size-budget")
        });
        let text = match (keep, options.layout) {
            (Some(_), _) => None,
            (None, Layout::Compact) => Some(replacement),
            (None, Layout::Preserve) => {
                let padded = if original.contains(['\n', '\r']) {
                    None
                } else {
                    preserve(original, &replacement)
                };
                if padded.is_none() {
                    keep = Some("position-layout");
                }
                padded
            }
        };
        let rewritable = keep.is_none();
        report.bytes.folded_original += original_bytes;
        report.bytes.folded_literals += literal_bytes;
        if let Some(text) = text {
            growth += added;
            report.bytes.rewritable_original += original_bytes;
            report.bytes.rewritable_literals += literal_bytes;
            edits.push(Edit {
                start: span.start,
                end: span.end,
                kind: "fold",
                text,
            });
        }
        let (line, column) = lines.at(span.start);
        report.folds.push(Fold {
            start: span.start,
            end: span.end,
            line,
            column,
            constant: id,
            kind,
            original_bytes,
            literal_bytes,
            rewritable,
            keep,
        });
    }
    report.bytes.constant_pool = serde_json::to_vec(&report.constants).map_or(0, |b| b.len());

    let mut removed = vec![0usize; branches.len()];
    for (i, list) in branch_plan {
        removed[i] = list.iter().map(|e| (e.end - e.start) as usize).sum();
        report.bytes.branch_removed += removed[i];
        edits.extend(list);
    }
    report.branches = branches
        .iter()
        .zip(&branch_keep)
        .zip(&removed)
        .map(|((b, keep), removed)| {
            let (line, column) = lines.at(b.span.start);
            Branch {
                start: b.span.start,
                end: b.span.end,
                line,
                column,
                kind: b.kind,
                taken: if b.taken { "consequent" } else { "alternate" },
                rewritable: keep.is_none(),
                keep: *keep,
                removed_bytes: *removed,
            }
        })
        .collect();
    let mut edits = disjoint(edits);

    // Guarded variants: `if (p === V) { <variant> return } <generic>`. The
    // generic body keeps its own edits; the variant gets the edits proven
    // with the parameter known.
    let mut specializations = std::mem::take(&mut pass.specializations);
    specializations.sort_by_key(|s| s.function.start);
    let mut spent = 0usize;
    let mut claimed_until = 0;
    for raw in specializations {
        let range = (raw.statements.start, raw.statements.end);
        let literal = value::literal(&raw.value);
        let guard = format!("if({}==={literal}){{", raw.param);
        let close = "\nreturn}";
        let mut verdict = raw.verdict;
        let (mut duplicate, mut fallback) = (0, 0);
        let mut text = None;
        if verdict.is_ok() {
            if !options.passes.specialize {
                verdict = Err("pass-disabled");
            } else if options.layout == Layout::Preserve {
                verdict = Err("position-layout");
            } else if range.0 < claimed_until {
                verdict = Err("nested");
            }
        }
        if verdict.is_ok() {
            let inner: Vec<Edit> = edits
                .iter()
                .filter(|e| e.start >= range.0 && e.end <= range.1)
                .cloned()
                .collect();
            let straddles = edits.iter().any(|e| {
                e.start < range.1 && e.end > range.0 && !(e.start >= range.0 && e.end <= range.1)
            });
            let mut variant_edits: Vec<Edit> = raw
                .folds
                .iter()
                .filter(|f| f.keep.is_none() && f.span.start >= range.0 && f.span.end <= range.1)
                .map(|f| Edit {
                    start: f.span.start,
                    end: f.span.end,
                    kind: "fold",
                    text: f.replacement.clone(),
                })
                .collect();
            let mut variant_branches: Vec<&RawBranch> = raw.branches.iter().collect();
            variant_branches.sort_by_key(|b| b.span.start);
            let mut until = 0;
            for b in variant_branches {
                if let Ok(removal) = b.removal
                    && b.span.start >= until
                    && b.span.start >= range.0
                    && b.span.end <= range.1
                    && let Ok(list) = branch_edits(source, b, removal, Layout::Compact)
                {
                    until = b.span.end;
                    variant_edits.extend(list);
                }
            }
            let variant_edits = {
                // Folds inside removed regions disappear with them.
                let mut v = variant_edits;
                v.sort_by_key(|e| (e.start, std::cmp::Reverse(e.end)));
                let branches: Vec<(u32, u32)> = v
                    .iter()
                    .filter(|e| e.kind == "branch")
                    .map(|e| (e.start, e.end))
                    .collect();
                v.retain(|e| {
                    e.kind == "branch"
                        || !branches
                            .iter()
                            .any(|&(s, end)| e.start >= s && e.end <= end)
                });
                disjoint(v)
            };
            let generic = apply(source, range, &inner);
            let variant = apply(source, range, &variant_edits);
            let cost = guard.len() + close.len() + variant.len();
            if straddles {
                verdict = Err("overlap");
            } else if spent + cost > budget.max_specialization_bytes {
                verdict = Err("size-budget");
            } else {
                spent += cost;
                duplicate = variant.len();
                fallback = generic.len();
                text = Some(format!("{guard}{variant}{close}{generic}"));
            }
        }
        let applied = text.is_some();
        if let Some(text) = text {
            claimed_until = range.1;
            edits.retain(|e| !(e.start >= range.0 && e.end <= range.1));
            edits.push(Edit {
                start: range.0,
                end: range.1,
                kind: "specialization",
                text,
            });
            edits.sort_by_key(|e| (e.start, e.end));
            report.bytes.guards += guard.len() + close.len();
            report.bytes.duplicate_functions += duplicate;
            report.bytes.fallback += fallback;
        }
        let (line, column) = lines.at(raw.function.start);
        report.specializations.push(Specialization {
            start: raw.function.start,
            line,
            column,
            name: raw.name,
            param: raw.param,
            index: raw.index,
            literal,
            calls: raw.calls,
            benefit: raw.benefit,
            applied,
            reason: verdict.err(),
            guard_bytes: if applied {
                guard.len() + close.len()
            } else {
                0
            },
            duplicate_bytes: duplicate,
            fallback_bytes: fallback,
        });
    }
    let edits = disjoint(edits);
    let delta: i64 = edits
        .iter()
        .map(|e| e.text.len() as i64 - i64::from(e.end - e.start))
        .sum();
    report.bytes.rewrite_delta = delta;

    let mut loops = std::mem::take(&mut pass.loops);
    loops.sort_by_key(|l| l.span.start);
    report.loops = loops
        .into_iter()
        .map(|l| {
            if l.unrolled {
                report.flow.loops_unrolled += 1;
            } else {
                report.flow.loops_widened += 1;
            }
            let (line, column) = lines.at(l.span.start);
            Loop {
                start: l.span.start,
                line,
                column,
                kind: l.kind,
                verdict: if l.unrolled { "unrolled" } else { "widened" },
                iterations: l.iterations,
                reason: l.reason,
            }
        })
        .collect();

    let mut bindings = std::mem::take(&mut pass.bindings);
    bindings.sort_by_key(|b| b.span.start);
    report.bindings = bindings
        .into_iter()
        .map(|b| {
            let (line, column) = lines.at(b.span.start);
            let info = facts.bindings.get(b.binding);
            let refs = info.map_or(0, |n| n.refs);
            // References a rewrite of the reported folds would remove.
            let folded = info.map_or(0, |n| {
                n.ref_starts
                    .iter()
                    .filter(|&&at| {
                        let i = fold_spans.partition_point(|&(start, _)| start <= at);
                        i > 0 && at < fold_spans[i - 1].1
                    })
                    .count()
            });
            let folded = u32::try_from(folded).unwrap_or(u32::MAX);
            Binding {
                name: b.name,
                line,
                column,
                value: b.value,
                refs,
                folded_refs: folded,
                reason: b.reason,
            }
        })
        .collect();

    let mut parameters: Vec<Parameter> = Vec::new();
    for (&(start, _), callee) in &facts.callees {
        let calls = facts.calls.get(&callee.binding).map_or(0, |c| c.total);
        for (index, p) in callee.params.iter().enumerate() {
            let Some(v) = p.and_then(|p| pass.seeds.get(&p).map(|v| (p, v))) else {
                continue;
            };
            let (p, v) = v;
            let (line, column) = lines.at(start);
            parameters.push(Parameter {
                start,
                line,
                column,
                name: callee.name.clone(),
                param: facts.bindings[p].name.clone(),
                index: u32::try_from(index).unwrap_or(u32::MAX),
                literal: value::literal(v),
                calls,
            });
        }
    }
    parameters.sort_by_key(|p| (p.start, p.index));
    report.parameters = parameters;

    let mut causes = std::mem::take(&mut pass.causes);
    causes.sort_by_key(|(span, why)| (span.start, span.end, *why));
    report.dynamic.total = causes.len() as u64;
    for (_, why) in &causes {
        *report.dynamic.reasons.entry(why).or_default() += 1;
        *report.dynamic.effects.entry(effect(why)).or_default() += 1;
    }
    report.dynamic.samples = causes
        .iter()
        .take(SAMPLES)
        .map(|(span, why)| {
            let (line, column) = lines.at(span.start);
            Sample {
                start: span.start,
                end: span.end,
                line,
                column,
                reason: why,
            }
        })
        .collect();
    finish(&mut report);
    (report, edits)
}

/// Parameter values proven by one round: for each closed function whose
/// every direct call was analyzed, the parameters all calls pass the same
/// value for. Also why other functions with calls stay open.
fn prove(
    facts: &Facts,
    sites: &HashMap<u32, CallSite>,
) -> (HashMap<BindingId, Value>, BTreeMap<&'static str, u64>) {
    let mut by_callee: HashMap<BindingId, Vec<&CallSite>> = HashMap::new();
    for site in sites.values() {
        by_callee.entry(site.callee).or_default().push(site);
    }
    let mut seeds = HashMap::new();
    let mut open: BTreeMap<&'static str, u64> = BTreeMap::new();
    for callee in facts.callees.values() {
        if let Err(why) = callee.closed {
            if why != "no-calls" {
                *open.entry(why).or_default() += 1;
            }
            continue;
        }
        let total = facts.calls.get(&callee.binding).map_or(0, |c| c.total);
        let list = by_callee
            .get(&callee.binding)
            .map_or(&[][..], Vec::as_slice);
        // A call site the analysis never reached (a budget, or code only
        // run abstractly) could pass anything.
        if list.len() != total as usize {
            *open.entry("unvisited-call").or_default() += 1;
            continue;
        }
        for (index, p) in callee.params.iter().enumerate() {
            let Some(p) = *p else { continue };
            if !facts.bindings[p].tracked {
                continue;
            }
            let mut agreed: Option<&Value> = None;
            let ok = list.iter().all(|site| {
                let v = match site.args.get(index) {
                    Some(Some(v)) => v,
                    Some(None) => return false,
                    None if site.spread => return false,
                    None => &UNDEFINED,
                };
                match agreed {
                    None => {
                        agreed = Some(v);
                        true
                    }
                    Some(a) => a.pool_key() == v.pool_key(),
                }
            });
            if ok && let Some(v) = agreed {
                seeds.insert(p, v.clone());
            }
        }
    }
    (seeds, open)
}

static UNDEFINED: Value = Value::Undefined;

fn same_seeds(a: &HashMap<BindingId, Value>, b: &HashMap<BindingId, Value>) -> bool {
    a.len() == b.len()
        && a.iter()
            .all(|(k, v)| b.get(k).is_some_and(|w| w.pool_key() == v.pool_key()))
}

fn finish(report: &mut Report) {
    report.digest.clear();
    report.bytes.report = 0;
    let size = serde_json::to_vec(report).map_or(0, |b| b.len());
    report.bytes.report = size;
    let bytes = serde_json::to_vec(report).expect("report serializes");
    report.digest = digest(&bytes);
}

/// Report-only analysis of one ES module, as the planner calls it.
pub fn analyze(source: &str) -> Json {
    serde_json::to_value(analyze_with(source, &Options::default())).expect("report serializes")
}

/// Report-only analysis with explicit options. `options.rewrite` only
/// changes the reported mode; nothing is rewritten.
pub fn analyze_with(source: &str, options: &Options) -> Report {
    run(source, options).0
}

/// Experimental: apply the proven edits. Refuses unless `options.rewrite`
/// is [`RewriteMode::Experimental`]. With default [`Passes`] the only
/// edits are folds. The output is parsed again and rejected on any syntax
/// error, so a failure emits nothing.
pub fn rewrite(source: &str, options: &Options) -> Result<Rewritten, String> {
    if options.rewrite != RewriteMode::Experimental {
        return Err(
            "precalculation rewrite is disabled; RewriteMode::Experimental is required".into(),
        );
    }
    let (report, edits) = run(source, options);
    if !report.parsed {
        return Err(format!(
            "source was not analyzed ({} parse errors, budget {:?})",
            report.parse_errors, report.budget_exhausted
        ));
    }
    let end = u32::try_from(source.len()).expect("analyzed sources fit in u32");
    let out = apply(source, (0, end), &edits);
    if options.layout == Layout::Preserve && out.len() != source.len() {
        return Err("rewrite moved source positions; nothing emitted".into());
    }
    let arena = Allocator::default();
    let check = Parser::new(&arena, &out, source_type(options.source_type).0).parse();
    if check.fatal_error || check.diagnostics.errors().next().is_some() {
        return Err("rewrite produced a source that does not parse; nothing emitted".into());
    }
    let applied = report.folds.iter().filter(|f| f.rewritable).count()
        + report.branches.iter().filter(|b| b.rewritable).count()
        + report.specializations.iter().filter(|s| s.applied).count();
    Ok(Rewritten {
        source: out,
        applied,
        edits,
        report,
    })
}

/// Sum per-source reports (as returned by [`analyze`]) for a build report.
/// Keys of `reports` order nothing: totals are commutative and maps sorted.
pub fn aggregate<'a>(reports: impl IntoIterator<Item = &'a Json>) -> Json {
    let mut sources = 0u64;
    let mut unparsed = 0u64;
    let mut exhausted = 0u64;
    let mut folds = 0u64;
    let mut rewritable = 0u64;
    let mut trivial = 0u64;
    let mut branches = 0u64;
    let mut removable = 0u64;
    let mut dynamic = 0u64;
    let mut unrolled = 0u64;
    let mut widened = 0u64;
    let mut tracked = 0u64;
    let mut variants = 0u64;
    let mut reasons: BTreeMap<String, u64> = BTreeMap::new();
    let mut effects: BTreeMap<String, u64> = BTreeMap::new();
    let mut bytes: BTreeMap<String, i64> = BTreeMap::new();
    let mut constants: BTreeMap<(String, String), u64> = BTreeMap::new();
    let n = |v: &Json| v.as_u64().unwrap_or(0);
    for report in reports {
        sources += 1;
        unparsed += u64::from(report["parsed"] != Json::Bool(true));
        exhausted += u64::from(
            report["budgetExhausted"]
                .as_array()
                .is_some_and(|a| !a.is_empty()),
        );
        if let Some(list) = report["folds"].as_array() {
            folds += list.len() as u64;
            rewritable += list
                .iter()
                .filter(|f| f["rewritable"] == Json::Bool(true))
                .count() as u64;
        }
        trivial += n(&report["trivial"]);
        if let Some(list) = report["branches"].as_array() {
            branches += list.len() as u64;
            removable += list
                .iter()
                .filter(|b| b["rewritable"] == Json::Bool(true))
                .count() as u64;
        }
        dynamic += n(&report["dynamic"]["total"]);
        unrolled += n(&report["flow"]["loopsUnrolled"]);
        widened += n(&report["flow"]["loopsWidened"]);
        tracked += n(&report["flow"]["tracked"]);
        variants += report["specializations"].as_array().map_or(0, |s| {
            s.iter()
                .filter(|s| s["applied"] == Json::Bool(true))
                .count() as u64
        });
        for (target, field) in [(&mut reasons, "reasons"), (&mut effects, "effects")] {
            if let Some(map) = report["dynamic"][field].as_object() {
                for (k, v) in map {
                    *target.entry(k.clone()).or_default() += n(v);
                }
            }
        }
        if let Some(map) = report["bytes"].as_object() {
            for (k, v) in map {
                *bytes.entry(k.clone()).or_default() += v.as_i64().unwrap_or(0);
            }
        }
        if let Some(list) = report["constants"].as_array() {
            for c in list {
                let key = (
                    c["type"].as_str().unwrap_or("").to_owned(),
                    c["literal"].as_str().unwrap_or("").to_owned(),
                );
                *constants.entry(key).or_default() += n(&c["uses"]);
            }
        }
    }
    json!({
        "schema": SCHEMA, "semantics": SEMANTICS_VERSION, "mode": "report-only",
        "sources": sources, "unparsed": unparsed, "budgetExhausted": exhausted,
        "folds": folds, "rewritable": rewritable, "trivial": trivial, "branches": branches,
        "removableBranches": removable, "distinctConstants": constants.len(),
        "flow": {"tracked": tracked, "loopsUnrolled": unrolled, "loopsWidened": widened},
        "specializations": variants,
        "dynamic": {"total": dynamic, "reasons": reasons, "effects": effects},
        "bytes": bytes,
    })
}
