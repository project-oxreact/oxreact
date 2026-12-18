// SPDX-License-Identifier: MIT
//! M5 precalculation: bounded partial evaluation of pure, closed expressions
//! in final build output.
//!
//! The analysis parses one JavaScript source with oxc and interprets its AST
//! abstractly. It never runs the program, never reads the build machine's
//! environment and never treats an observed execution as proof. A fold is
//! reported only when evaluating the expression at runtime must produce the
//! same primitive, with no effect and no exception, on every conforming
//! engine. Everything else stays dynamic, with the leaf reason recorded.
//!
//! [`analyze`] is report-only and is what the planner calls. [`rewrite`] is
//! experimental and refuses to run unless [`RewriteMode::Experimental`] is
//! requested explicitly. See `docs/aot-precalculation.md`.

mod collect;
mod eval;
mod value;

#[cfg(test)]
mod tests;

use std::collections::BTreeMap;

use oxc_allocator::Allocator;
use oxc_ast_visit::Visit;
use oxc_parser::Parser;
use oxc_span::SourceType;
use serde::Serialize;
use serde_json::{Value as Json, json};
use sha2::{Digest, Sha256};

use eval::{Eval, RawFold};
use value::Value;

pub const SCHEMA: &str = "oxreact.precalculate/1";
/// Bump when a change can alter which folds are proven; it keys caches.
pub const SEMANTICS_VERSION: u32 = 1;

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

/// Limits for one source. Every limit is counted, not timed, so a build is
/// reproducible on any machine. Exhaustion keeps the original code and is
/// reported; it never freezes a partial result.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Budget {
    pub max_source_bytes: usize,
    /// Nesting of analyzed expressions; deeper code stays dynamic.
    pub max_depth: u32,
    /// Expression nodes analyzed per source.
    pub max_nodes: u64,
    /// UTF-16 length of a computed string.
    pub max_string_units: usize,
    pub max_folds: usize,
    /// Total bytes a rewrite may add over the original (net growth).
    pub max_growth_bytes: usize,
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
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Options {
    pub source_type: SourceKind,
    pub budget: Budget,
    pub rewrite: RewriteMode,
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
    pub line: usize,
    pub column: usize,
    pub kind: &'static str,
    pub taken: &'static str,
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

/// Every byte a rewrite would add or remove. Guards, duplicate functions and
/// fallback code are listed so the accounting is complete: this pass emits
/// none of them.
#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Bytes {
    pub source: usize,
    pub folded_original: usize,
    pub folded_literals: usize,
    pub rewritable_original: usize,
    pub rewritable_literals: usize,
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
    pub dynamic: Dynamic,
    pub bytes: Bytes,
    /// sha256 of this report serialized with an empty digest.
    pub digest: String,
}

#[derive(Clone, Debug)]
pub struct Rewritten {
    pub source: String,
    pub applied: usize,
    pub report: Report,
}

const SAMPLES: usize = 64;

fn effect(reason: &str) -> &'static str {
    match reason {
        "call" | "new" | "tagged-template" | "dynamic-import" | "super" | "eval" => "call",
        "assignment" | "update" | "delete" => "write",
        "await" | "yield" => "schedule",
        "global-read" | "this" | "import-meta" | "new-target" | "dynamic-scope" => "environment",
        "allocation" => "allocation",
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

/// The analysis plus the replacements a rewrite would apply.
fn run(source: &str, options: &Options) -> (Report, Vec<(u32, u32, String)>) {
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
        dynamic: Dynamic::default(),
        bytes: Bytes {
            source: source.len(),
            ..Bytes::default()
        },
        digest: String::new(),
    };
    let mut plan = Vec::new();
    if source.len() > budget.max_source_bytes || u32::try_from(source.len()).is_err() {
        report.budget_exhausted.push("source");
        finish(&mut report);
        return (report, plan);
    }
    let arena = Allocator::default();
    let parsed = Parser::new(&arena, source, syntax).parse();
    report.parse_errors = parsed.diagnostics.errors().count();
    // A program with any syntax error is not analyzed: its AST may not be
    // the program an engine would run.
    if parsed.fatal_error || report.parse_errors > 0 {
        finish(&mut report);
        return (report, plan);
    }
    report.parsed = true;

    let mut collect = collect::Collect::default();
    collect.visit_program(&parsed.program);
    let facts = collect.facts;
    let mut pass = Eval::new(source, &budget, &facts);
    pass.visit_program(&parsed.program);

    let lines = Lines::new(source);
    report.nodes = pass.nodes;
    report.trivial = pass.trivial;
    report.budget_exhausted = pass.exhausted.clone();
    report.budget_exhausted.sort_unstable();

    let mut folds = std::mem::take(&mut pass.folds);
    folds.sort_by_key(|f| (f.span.start, f.span.end));
    // Overlap cannot happen by construction; drop any rather than emit a
    // nested rewrite.
    let mut last_end = 0;
    folds.retain(|f| {
        let keep = f.span.start >= last_end;
        last_end = last_end.max(f.span.end);
        keep
    });

    let mut pool: BTreeMap<(u8, u64, String), u32> = BTreeMap::new();
    let mut growth = 0usize;
    let fold_spans: Vec<(u32, u32)> = folds.iter().map(|f| (f.span.start, f.span.end)).collect();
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
        let original_bytes = (span.end - span.start) as usize;
        let literal_bytes = replacement.len();
        let added = literal_bytes.saturating_sub(original_bytes);
        let keep = keep.or_else(|| {
            (added > 0 && growth + added > budget.max_growth_bytes).then_some("size-budget")
        });
        let rewritable = keep.is_none();
        report.bytes.folded_original += original_bytes;
        report.bytes.folded_literals += literal_bytes;
        if rewritable {
            growth += added;
            report.bytes.rewritable_original += original_bytes;
            report.bytes.rewritable_literals += literal_bytes;
            plan.push((span.start, span.end, replacement));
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
    report.bytes.rewrite_delta =
        report.bytes.rewritable_literals as i64 - report.bytes.rewritable_original as i64;
    report.bytes.constant_pool = serde_json::to_vec(&report.constants).map_or(0, |b| b.len());

    let mut branches = std::mem::take(&mut pass.branches);
    branches.sort_by_key(|b| b.span.start);
    report.branches = branches
        .into_iter()
        .map(|b| {
            let (line, column) = lines.at(b.span.start);
            Branch {
                start: b.span.start,
                line,
                column,
                kind: b.kind,
                taken: if b.taken { "consequent" } else { "alternate" },
            }
        })
        .collect();

    let mut bindings = std::mem::take(&mut pass.bindings);
    bindings.sort_by_key(|b| b.span.start);
    report.bindings = bindings
        .into_iter()
        .map(|b| {
            let (line, column) = lines.at(b.span.start);
            let info = facts.names.get(&b.name);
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
    (report, plan)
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

/// Experimental: replace proven folds with literals. Refuses unless
/// `options.rewrite` is [`RewriteMode::Experimental`]. The output is parsed
/// again and rejected on any syntax error, so a failure emits nothing.
pub fn rewrite(source: &str, options: &Options) -> Result<Rewritten, String> {
    if options.rewrite != RewriteMode::Experimental {
        return Err(
            "precalculation rewrite is disabled; RewriteMode::Experimental is required".into(),
        );
    }
    let (report, plan) = run(source, options);
    if !report.parsed {
        return Err(format!(
            "source was not analyzed ({} parse errors, budget {:?})",
            report.parse_errors, report.budget_exhausted
        ));
    }
    let mut out = String::with_capacity(source.len());
    let mut at = 0usize;
    for (start, end, text) in &plan {
        out.push_str(&source[at..*start as usize]);
        out.push_str(text);
        at = *end as usize;
    }
    out.push_str(&source[at..]);
    let arena = Allocator::default();
    let check = Parser::new(&arena, &out, source_type(options.source_type).0).parse();
    if check.fatal_error || check.diagnostics.errors().next().is_some() {
        return Err("rewrite produced a source that does not parse; nothing emitted".into());
    }
    Ok(Rewritten {
        source: out,
        applied: plan.len(),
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
    let mut dynamic = 0u64;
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
        branches += report["branches"].as_array().map_or(0, |b| b.len() as u64);
        dynamic += n(&report["dynamic"]["total"]);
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
        "distinctConstants": constants.len(),
        "dynamic": {"total": dynamic, "reasons": reasons, "effects": effects},
        "bytes": bytes,
    })
}
