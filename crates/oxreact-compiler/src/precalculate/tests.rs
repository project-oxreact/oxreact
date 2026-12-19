// SPDX-License-Identifier: MIT
//! Precalculation tests: unit cases, budgets, determinism, and differential
//! checks against JavaScript. The recorded JavaScript results make the
//! expression test hermetic; the live checks run `node` when it is on PATH.

use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::{Value as Json, json};

use super::*;

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/aot/precalculate")
}

fn script() -> Options {
    Options {
        source_type: SourceKind::Script,
        ..Options::default()
    }
}

fn experimental(source_type: SourceKind) -> Options {
    Options {
        source_type,
        rewrite: RewriteMode::Experimental,
        ..Options::default()
    }
}

/// (original text, literal) of every fold, in source order.
fn folds(source: &str, options: &Options) -> Vec<(String, String)> {
    let report = analyze_with(source, options);
    assert!(report.parsed, "{source}");
    report
        .folds
        .iter()
        .map(|f| {
            (
                source[f.start as usize..f.end as usize].to_owned(),
                report.constants[f.constant as usize].literal.clone(),
            )
        })
        .collect()
}

fn module_folds(source: &str) -> Vec<(String, String)> {
    folds(source, &Options::default())
}

fn pairs(list: &[(&str, &str)]) -> Vec<(String, String)> {
    list.iter()
        .map(|(a, b)| ((*a).to_owned(), (*b).to_owned()))
        .collect()
}

fn node() -> Option<&'static str> {
    Command::new("node")
        .arg("--version")
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|_| "node")
}

#[test]
fn folds_closed_primitive_expressions() {
    let got = module_folds(
        "export const a = [1 + 2, `x${3 * 4}`, 'ab'.length, (1, 2) ? 'y' : z, 2 ** 3 | 0];",
    );
    assert_eq!(
        got,
        pairs(&[
            ("1 + 2", "3"),
            ("`x${3 * 4}`", "\"x12\""),
            ("'ab'.length", "2"),
            ("(1, 2) ? 'y' : z", "\"y\""),
            ("2 ** 3 | 0", "8")
        ])
    );
}

#[test]
fn statement_values_and_literal_idioms_are_not_folds() {
    let report = analyze_with(
        "1 + 2; f(!0, void 0, -1, 1/0, `a`); 'use' + ' strict';",
        &Options::default(),
    );
    assert!(report.folds.is_empty(), "{:?}", report.folds);
    assert_eq!(report.trivial, 5);
}

#[test]
fn const_bindings_fold_after_initialization_in_the_same_function() {
    let source = "
        const A = 6;
        const B = A * 7;
        f(A, B, `${B}!`);
        function g() { return A; }
        const h = () => B;
        { f(A + 1); }
        export { A };
    ";
    // Semantics 1: only references in the declaring function fold.
    let minimal = Options {
        passes: Passes::minimal(),
        ..Options::default()
    };
    let got = folds(source, &minimal);
    assert_eq!(
        got,
        pairs(&[
            ("A * 7", "42"),
            ("A", "6"),
            ("B", "42"),
            ("`${B}!`", "\"42!\""),
            ("A + 1", "7")
        ])
    );
    let report = analyze_with(source, &minimal);
    let reasons = &report.dynamic.reasons;
    assert_eq!(reasons.get("binding-capture"), Some(&2), "{reasons:?}");
    let a = report.bindings.iter().find(|b| b.name == "A").unwrap();
    // A*7, f(A), g's A, A + 1 and the export; g's capture stays.
    assert_eq!(
        (a.value, a.refs, a.folded_refs, a.reason),
        ("primitive", 5, 3, None)
    );
    // Default passes: the hoisted `g` cannot run before `A` (nothing
    // before it calls anything and the module imports nothing), and `h`
    // is created after `B`.
    let got = module_folds(source);
    assert_eq!(
        got,
        pairs(&[
            ("A * 7", "42"),
            ("A", "6"),
            ("B", "42"),
            ("`${B}!`", "\"42!\""),
            ("A", "6"),
            ("B", "42"),
            ("A + 1", "7")
        ])
    );
    let a = analyze_with(source, &Options::default());
    let a = a.bindings.iter().find(|b| b.name == "A").unwrap();
    assert_eq!((a.refs, a.folded_refs), (5, 4));
}

#[test]
fn temporal_dead_zone_and_switch_scope_stay_dynamic() {
    let source = "
        f(X);
        const X = X0 + 1;
        const Y = 1, Z = Y + 1;
        switch (k) { case 1: const S = 1; f(S); }
        for (const L = 1; ;) f(L);
    ";
    let got = module_folds(source);
    assert_eq!(got, pairs(&[("Y + 1", "2")]));
    let reasons = analyze_with(source, &Options::default()).dynamic.reasons;
    for why in ["binding-order", "switch-scope", "loop-head"] {
        assert!(reasons.contains_key(why), "{why}: {reasons:?}");
    }
}

#[test]
fn references_resolve_to_their_binding_and_ambiguity_never_folds() {
    // The parameter is another binding: the outer constant still folds.
    let shadowed = "const N = 1; function f(N) { return N + 0; } g(N + 1);";
    assert_eq!(module_folds(shadowed), pairs(&[("N + 1", "2")]));
    let undefined_param =
        "function f(undefined) { return typeof undefined; } g(typeof undefined, NaN + 1);";
    // `typeof undefined` is a literal idiom, counted as trivial.
    assert_eq!(
        module_folds(undefined_param),
        pairs(&[("NaN + 1", "(0/0)")])
    );
    assert_eq!(
        analyze_with(undefined_param, &Options::default()).trivial,
        1
    );
    // Block functions are also bound in the function scope (Annex B): the
    // outer constant may be either binding, so it never folds.
    let annex = "const K = 1; function h() { { function K() {} } return typeof K; } g(K + 1);";
    assert!(folds(annex, &script()).is_empty());
    assert!(module_folds(annex).is_empty());
    let duplicate = "function h() { var x = 1; function x() {} return x + 1; } g(h());";
    assert!(module_folds(duplicate).is_empty());
    let arguments = "function h() { let arguments = 1; return arguments + 1; }";
    assert!(folds(arguments, &script()).is_empty());
    // A parameter default cannot see the body's declarations.
    let params = "const D = 2; function h(a = D * 3) { const D = 5; return a + D; } g(h());";
    assert_eq!(
        folds(params, &script()),
        pairs(&[("D * 3", "6"), ("D", "5")])
    );
    let written = "const W = 1; try { W = 2 } catch {} g(W + 1);";
    assert!(module_folds(written).is_empty());
    let with = "const V = 1; with (o) { g(V + 1, 2 * 3); }";
    assert_eq!(folds(with, &script()), pairs(&[("2 * 3", "6")]));
    let eval = "const V = 1; function h(s) { eval(s); return V + 1; }";
    assert!(folds(eval, &script()).is_empty());
    assert!(
        analyze_with(eval, &script())
            .dynamic
            .reasons
            .contains_key("dynamic-scope")
    );
}

#[test]
fn objects_fold_only_while_they_cannot_be_observed() {
    let source = "
        const T = { a: 1, 'b-c': 'x', 2: 'two' };
        const L = ['p', 'q'];
        const M = { n: 1 };
        const P = { n: 1 };
        const E = { n: 1 };
        const G = { get n() { return 1; } };
        export const X = { n: 1 };
        f(T.a, T['b-c'], T[2], L[1], L.length, T.missing);
        M.n = 2; f(M.n);
        h(P); f(P.n);
        E.n++; f(E.n);
        f(G.n, X.n);
    ";
    let got = module_folds(source);
    assert_eq!(
        got,
        pairs(&[
            ("T.a", "1"),
            ("T['b-c']", "\"x\""),
            ("T[2]", "\"two\""),
            ("L[1]", "\"q\""),
            ("L.length", "2")
        ])
    );
    let report = analyze_with(source, &Options::default());
    let reason = |name: &str| {
        report
            .bindings
            .iter()
            .find(|b| b.name == name)
            .and_then(|b| b.reason)
    };
    assert_eq!(reason("T"), None);
    assert_eq!(reason("M"), Some("binding-escaped"));
    assert_eq!(reason("P"), Some("binding-escaped"));
    assert_eq!(reason("E"), Some("binding-escaped"));
    assert_eq!(reason("X"), Some("binding-escaped"));
    assert!(report.dynamic.reasons.contains_key("prototype-dependent"));
}

#[test]
fn receivers_and_reference_contexts_are_escapes() {
    for use_ in [
        "T.a()",
        "(T.a)()",
        "T.a`x`",
        "delete T.a",
        "[T.a] = [1]",
        "({ v: T.a } = o)",
        "for (T.a in o);",
        "T.a = 1",
        "g(T)",
        "g(...T)",
        "typeof T",
    ] {
        let source = format!("const T = {{ a: 1 }}; {use_}; f(T.a);");
        let report = analyze_with(&source, &script());
        let t = report.bindings.iter().find(|b| b.name == "T").unwrap();
        assert_eq!(t.reason, Some("binding-escaped"), "{use_}");
        assert_eq!(t.folded_refs, 0, "{use_}");
    }
}

#[test]
fn error_text_and_statement_starts_are_reported_but_not_rewritten() {
    let source = "const N = 5;\nN();\nnew N();\nfor (const x of N);\nconst [a] = N;\n(1 + 2).toFixed();\nvar w = log\n1 - 2 + t\nf(N + 1);\n";
    let report = analyze_with(source, &script());
    let kept: Vec<_> = report
        .folds
        .iter()
        .map(|f| (&source[f.start as usize..f.end as usize], f.keep))
        .collect();
    assert_eq!(
        kept,
        vec![
            ("N", Some("error-text")),
            ("N", Some("error-text")),
            ("N", Some("error-text")),
            ("N", Some("error-text")),
            ("(1 + 2)", Some("error-text")),
            ("1 - 2", Some("statement-start")),
            ("N + 1", None),
        ]
    );
    let out = rewrite(source, &experimental(SourceKind::Script)).unwrap();
    assert_eq!(out.applied, 1);
    assert!(out.source.contains("f(6);") && out.source.contains("log\n1 - 2 + t"));
}

#[test]
fn replacements_stay_separate_from_neighbouring_tokens() {
    let source = "function f() { return(1+2) }\nswitch (k) { case(1+2): }\ny = (2*2).toString;\nz = (1+1)in o;\n";
    let out = rewrite(source, &experimental(SourceKind::Script)).unwrap();
    assert_eq!(
        out.source,
        "function f() { return 3 }\nswitch (k) { case 3: }\ny = (4).toString;\nz = 2 in o;\n"
    );
}

#[test]
fn rewrite_is_off_unless_requested() {
    let err = rewrite("f(1 + 2);", &Options::default()).unwrap_err();
    assert!(err.contains("disabled"), "{err}");
    assert_eq!(analyze("f(1 + 2);")["mode"], json!("report"));
}

#[test]
fn rewrite_reparses_shrinks_and_reaches_a_fixed_point() {
    let source = "const A = 2 ** 8;\nexport function f(x) { return x * (A - 1) + `${A}`.length; }\nexport const s = 'a' + \"b\" + `c${1/4}`;\n";
    let options = experimental(SourceKind::Module);
    let once = rewrite(source, &options).unwrap();
    assert!(once.applied > 0);
    assert!(once.source.len() < source.len(), "{}", once.source);
    let twice = rewrite(&once.source, &options).unwrap();
    assert_eq!(twice.applied, 0, "{}", twice.source);
    assert_eq!(twice.source, once.source);
    assert_eq!(
        once.report.bytes.rewrite_delta,
        once.source.len() as i64 - source.len() as i64
    );
}

#[test]
fn growth_needs_an_explicit_byte_budget() {
    let source = "f(1 / 3);";
    let mut options = experimental(SourceKind::Module);
    let report = analyze_with(source, &options);
    assert_eq!(report.folds[0].keep, Some("size-budget"));
    assert_eq!(rewrite(source, &options).unwrap().applied, 0);
    options.budget.max_growth_bytes = 64;
    let out = rewrite(source, &options).unwrap();
    assert_eq!(out.source, "f(0.3333333333333333);");
}

#[test]
fn budgets_keep_original_code_and_say_why() {
    let deep = format!("f({}1{});", "(1+".repeat(300), ")".repeat(300));
    let mut options = Options::default();
    options.budget.max_depth = 64;
    let report = analyze_with(&deep, &options);
    assert!(report.budget_exhausted.contains(&"depth"));
    assert!(report.dynamic.reasons.contains_key("budget-depth"));
    assert!(report.folds.iter().all(|f| f.end - f.start < 300));

    let mut options = Options::default();
    options.budget.max_nodes = 10;
    let report = analyze_with("f(1+2); g(3+4); h(5+6); i(7+8); j(9+10);", &options);
    assert!(report.budget_exhausted.contains(&"nodes"));
    assert!(report.folds.len() < 5);

    let mut options = Options::default();
    options.budget.max_string_units = 8;
    let report = analyze_with("f('abcd' + 'efgh', 'abcd' + 'efghi');", &options);
    assert_eq!(report.folds.len(), 1);
    assert_eq!(report.dynamic.reasons.get("budget-string"), Some(&1));

    let mut options = Options::default();
    options.budget.max_source_bytes = 4;
    let report = analyze_with("f(1+2);", &options);
    assert!(!report.parsed && report.budget_exhausted == ["source"]);
    assert!(
        rewrite(
            "f(1+2);",
            &Options {
                rewrite: RewriteMode::Experimental,
                ..options
            }
        )
        .is_err()
    );
}

#[test]
fn syntax_errors_are_not_analyzed() {
    let report = analyze_with("f(1 + 2", &Options::default());
    assert!(!report.parsed && report.parse_errors > 0 && report.folds.is_empty());
    // oxc leaves early errors such as `with` in a module to semantic
    // analysis. An engine rejects such a program before it runs, so nothing
    // folded in it can execute; name folding is still disabled.
    let module_with = analyze_with("const V = 1; with (o) { f(V + 1); }", &Options::default());
    assert!(module_with.folds.is_empty());
}

#[test]
fn reports_are_deterministic_and_self_describing() {
    let dir = fixtures().join("programs");
    let mut names: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    names.sort();
    for path in names {
        let source = std::fs::read_to_string(&path).unwrap();
        let a = serde_json::to_vec(&analyze_with(&source, &script())).unwrap();
        // Fresh hash-map seeds and allocation addresses on every run.
        let b = serde_json::to_vec(&analyze_with(&source, &script())).unwrap();
        assert_eq!(a, b, "{}", path.display());
        let report = analyze_with(&source, &script());
        let mut blank = report.clone();
        blank.digest.clear();
        blank.bytes.report = 0;
        let size = serde_json::to_vec(&blank).unwrap().len();
        blank.bytes.report = size;
        assert_eq!(report.bytes.report, size);
        assert_eq!(report.digest, digest(&serde_json::to_vec(&blank).unwrap()));
    }
}

#[test]
fn byte_accounting_matches_the_rewrite() {
    let source = std::fs::read_to_string(fixtures().join("programs/tables.js")).unwrap();
    let out = rewrite(&source, &experimental(SourceKind::Script)).unwrap();
    let bytes = &out.report.bytes;
    assert_eq!(bytes.source, source.len());
    assert_eq!(
        out.source.len() as i64 - source.len() as i64,
        bytes.rewrite_delta
    );
    let folded: usize = out.report.folds.iter().map(|f| f.original_bytes).sum();
    assert_eq!(folded, bytes.folded_original);
    assert_eq!(
        (bytes.guards, bytes.duplicate_functions, bytes.fallback),
        (0, 0, 0)
    );
    assert_eq!(
        bytes.constant_pool,
        serde_json::to_vec(&out.report.constants).unwrap().len()
    );
}

#[test]
fn aggregate_sums_module_reports() {
    let a = analyze("export const x = 1 + 2; f(g());");
    let b = analyze("export const y = 'a' + 'b'; f(1 + 2);");
    let total = aggregate([&a, &b]);
    assert_eq!(total["sources"], json!(2));
    assert_eq!(total["folds"], json!(3));
    assert_eq!(total["distinctConstants"], json!(2));
    assert_eq!(total["dynamic"]["reasons"]["call"], json!(3));
    assert_eq!(
        total["bytes"]["source"],
        json!(a["bytes"]["source"].as_i64().unwrap() + b["bytes"]["source"].as_i64().unwrap())
    );
}

// ---------------------------------------------------------------------------
// Differential tests against JavaScript.

struct Case {
    fold: bool,
    reason: String,
    expr: String,
}

fn corpus() -> Vec<Case> {
    let text = std::fs::read_to_string(fixtures().join("expressions.txt")).unwrap();
    text.lines()
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(|l| {
            let parts: Vec<&str> = l.split('\t').collect();
            match parts.as_slice() {
                ["fold", e] => Case {
                    fold: true,
                    reason: String::new(),
                    expr: (*e).to_owned(),
                },
                ["keep", r, e] => Case {
                    fold: false,
                    reason: (*r).to_owned(),
                    expr: (*e).to_owned(),
                },
                _ => panic!("malformed corpus line {l:?}"),
            }
        })
        .collect()
}

/// The same typed encoding as eval-expressions.mjs.
fn encode(v: &Value) -> Json {
    match v {
        Value::Undefined => json!({"type": "undefined"}),
        Value::Null => json!({"type": "null"}),
        Value::Bool(b) => json!({"type": "boolean", "value": b}),
        Value::Number(n) => {
            let bits = if n.is_nan() {
                f64::NAN.to_bits()
            } else {
                n.to_bits()
            };
            json!({"type": "number", "bits": format!("{bits:016x}")})
        }
        Value::String(s) => {
            json!({"type": "string", "units": s.encode_utf16().collect::<Vec<u16>>()})
        }
    }
}

/// Fold the corpus expression through the whole pipeline, then re-read the
/// emitted literal: what a rewrite would write is what is compared.
fn compile(expr: &str) -> (Option<Json>, Report) {
    let prefix = "var __r = ";
    let source = format!("{prefix}[({expr})][0];");
    let report = analyze_with(&source, &script());
    assert!(report.parsed, "{expr}");
    let fold = report
        .folds
        .iter()
        .find(|f| f.start as usize == prefix.len() && f.end as usize == source.len() - 1);
    let value = fold.map(|f| {
        let literal = &report.constants[f.constant as usize].literal;
        let reread = analyze_with(&format!("var __r = [{literal}][0];"), &script());
        let c = &reread.constants[reread.folds[0].constant as usize];
        assert_eq!(&c.literal, literal, "literal of {expr} does not round-trip");
        literal_value(literal)
    });
    (value, report)
}

/// Evaluate an emitted literal with the precalculator itself (literals are
/// closed), returning its typed encoding.
fn literal_value(literal: &str) -> Json {
    let source = format!("var __r = [{literal}, 0][0];");
    let arena = Allocator::default();
    let parsed = Parser::new(&arena, &source, SourceType::script()).parse();
    assert!(parsed.diagnostics.errors().next().is_none(), "{literal}");
    let facts = collect::Facts::default();
    let budget = Budget::default();
    let passes = Passes::default();
    let mut pass = Eval::new(&source, &budget, &facts, &passes, HashMap::new());
    let oxc_ast::ast::Statement::VariableDeclaration(decl) = &parsed.program.body[0] else {
        panic!()
    };
    let init = decl.declarations[0].init.as_ref().unwrap();
    let oxc_ast::ast::Expression::ComputedMemberExpression(m) = init else {
        panic!()
    };
    let oxc_ast::ast::Expression::ArrayExpression(a) = &m.object else {
        panic!()
    };
    match pass.expr(a.elements[0].as_expression().unwrap()) {
        eval::Abs::Known(v) => encode(&v),
        other => panic!("{literal} is not a closed literal: {other:?}"),
    }
}

#[test]
fn differential_expressions_match_recorded_javascript() {
    let expected: Json =
        serde_json::from_str(&std::fs::read_to_string(fixtures().join("expected.json")).unwrap())
            .unwrap();
    let recorded: std::collections::HashMap<&str, &Json> = expected["cases"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| (c["expr"].as_str().unwrap(), &c["result"]))
        .collect();
    let mut failures = Vec::new();
    let (mut folded, mut kept) = (0, 0);
    for case in corpus() {
        let (value, report) = compile(&case.expr);
        if case.fold {
            let want = recorded.get(case.expr.as_str()).unwrap_or_else(|| {
                panic!(
                    "no recorded result for {}; run eval-expressions.mjs --write",
                    case.expr
                )
            });
            match value {
                Some(got) if &&got == want => folded += 1,
                Some(got) => {
                    failures.push(format!("{}: compiler {got}, JavaScript {want}", case.expr))
                }
                None => failures.push(format!(
                    "{}: not folded; causes {:?}",
                    case.expr, report.dynamic.reasons
                )),
            }
        } else if let Some(got) = value {
            failures.push(format!(
                "{}: folded to {got}, expected to stay dynamic",
                case.expr
            ));
        } else if !report.dynamic.reasons.contains_key(case.reason.as_str()) {
            failures.push(format!(
                "{}: causes {:?} lack {}",
                case.expr, report.dynamic.reasons, case.reason
            ));
        } else {
            kept += 1;
        }
    }
    assert!(
        failures.is_empty(),
        "{} failures:\n{}",
        failures.len(),
        failures.join("\n")
    );
    assert!(folded > 150 && kept > 25, "{folded} folded, {kept} kept");
}

#[test]
fn differential_expressions_match_live_javascript() {
    let Some(node) = node() else {
        eprintln!("skipped: node is not on PATH; recorded results were still compared");
        return;
    };
    let out = Command::new(node)
        .arg(fixtures().join("eval-expressions.mjs"))
        .arg("--check")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

/// Program header lines: `// expect-kept: TEXT` must survive the rewrite.
fn expectations(source: &str) -> Vec<&str> {
    source
        .lines()
        .filter_map(|l| l.strip_prefix("// expect-kept: "))
        .collect()
}

#[test]
fn differential_programs_behave_identically_after_rewrite() {
    let dir = fixtures().join("programs");
    let mut paths: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    paths.sort();
    assert!(paths.len() >= 12);
    let scratch = tempfile::tempdir().unwrap();
    let node = node();
    let mut applied = Vec::new();
    for path in &paths {
        let source = std::fs::read_to_string(path).unwrap();
        let out = rewrite(&source, &experimental(SourceKind::Script)).unwrap();
        for kept in expectations(&source) {
            let body: String = out
                .source
                .lines()
                .filter(|l| !l.starts_with("//"))
                .collect::<Vec<_>>()
                .join("\n");
            assert!(
                body.contains(kept),
                "{}: `{kept}` was rewritten:\n{}",
                path.display(),
                out.source
            );
        }
        let name = path.file_name().unwrap().to_str().unwrap().to_owned();
        applied.push((name.clone(), out.applied));
        let Some(node) = node else { continue };
        let rewritten = scratch.path().join(&name);
        std::fs::write(&rewritten, &out.source).unwrap();
        let run = Command::new(node)
            .arg(fixtures().join("run-program.mjs"))
            .arg(path)
            .arg(&rewritten)
            .output()
            .unwrap();
        assert!(
            run.status.success(),
            "{name} diverged after rewrite:\n{}\n{}\n--- rewritten ---\n{}",
            String::from_utf8_lossy(&run.stdout),
            String::from_utf8_lossy(&run.stderr),
            out.source
        );
    }
    if node.is_none() {
        eprintln!("skipped live program runs: node is not on PATH");
    }
    // Every program but the purely negative ones proves at least one fold.
    let total: usize = applied.iter().map(|(_, n)| n).sum();
    assert!(total >= 40, "{applied:?}");
    for (name, n) in &applied {
        if !matches!(name.as_str(), "asi.js" | "escape.js" | "getter.js") {
            assert!(*n > 0, "{name} proved nothing: {applied:?}");
        }
    }
}

/// Evidence on real build output. Not run by default: the dist directories
/// are build products. `OXREACT_PRECALC_EVIDENCE=path` writes the result.
#[test]
#[ignore = "needs built apps/*/dist"]
fn real_builds() {
    let apps = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../apps");
    let mut files = Vec::new();
    for app in std::fs::read_dir(&apps).unwrap() {
        let assets = app.unwrap().path().join("dist/assets");
        if let Ok(entries) = std::fs::read_dir(&assets) {
            for e in entries {
                let p = e.unwrap().path();
                if p.extension().is_some_and(|x| x == "js") {
                    files.push(p);
                }
            }
        }
    }
    files.sort();
    assert!(!files.is_empty(), "build an app first");
    let mut reports = Vec::new();
    let mut summary = Vec::new();
    for path in &files {
        let source = std::fs::read_to_string(path).unwrap();
        let started = std::time::Instant::now();
        let report = analyze(&source);
        let elapsed = started.elapsed();
        assert_eq!(report, analyze(&source), "{}", path.display());
        let out = rewrite(&source, &experimental(SourceKind::Module)).unwrap();
        let again = rewrite(&out.source, &experimental(SourceKind::Module)).unwrap();
        assert_eq!(again.applied, 0, "{} is not a fixed point", path.display());
        let name = path.strip_prefix(&apps).unwrap().display().to_string();
        summary.push(json!({
            "file": name, "bytes": source.len(), "analysisMs": elapsed.as_millis(),
            "parsed": report["parsed"], "folds": report["folds"].as_array().unwrap().len(),
            "rewritable": out.applied, "rewriteDelta": out.report.bytes.rewrite_delta,
            "trivial": report["trivial"], "dynamic": report["dynamic"]["total"],
            "budgetExhausted": report["budgetExhausted"], "digest": report["digest"],
        }));
        reports.push(report);
    }
    let evidence = json!({"files": summary, "aggregate": aggregate(&reports)});
    eprintln!("{}", serde_json::to_string_pretty(&evidence).unwrap());
    if let Ok(path) = std::env::var("OXREACT_PRECALC_EVIDENCE") {
        std::fs::write(path, serde_json::to_vec_pretty(&evidence).unwrap()).unwrap();
    }
}
