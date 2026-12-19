// SPDX-License-Identifier: MIT
//! Tests for partial evaluation beyond closed expressions: scope
//! resolution, flow-sensitive locals, merged branches, bounded loops,
//! partial tables, safe module initialization, dead-branch removal,
//! guarded specialization, budgets under stress, determinism, and
//! differential runs of random programs against JavaScript engines.

use std::path::{Path, PathBuf};
use std::process::Command;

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

/// Every pass, both structural rewrites, and room for variants.
fn everything(source_type: SourceKind) -> Options {
    let mut options = Options {
        source_type,
        rewrite: RewriteMode::Experimental,
        ..Options::default()
    };
    options.passes.branches = true;
    options.passes.specialize = true;
    options.passes.closed_calls = true;
    options.passes.write_once = true;
    options.budget.max_specialization_bytes = 1 << 20;
    options.budget.specialization_min_calls = 1;
    options
}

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
fn locals_follow_control_flow_and_merge_branches() {
    let source = "
        function f(c) {
            let a = 1; a += 2; g(a);
            let b = 1; if (c) b = 2; g(b);
            let m = 1; if (c) { m = 4; } else { m = 4; } g(m);
            let n = 1; c && (n = 2); g(n);
            let o = 1; c || (o = 1); g(o);
            let s = 'a'; s ||= 'b'; s += s; g(s);
            let u; u ??= 7; g(u);
            var v; g(v);
            let w = 0; w++; ++w; g(w);
        }
    ";
    assert_eq!(
        folds(source, &Options::default()),
        pairs(&[
            ("a", "3"),
            ("m", "4"),
            ("o", "1"),
            ("s", "\"a\""),
            ("s", "\"aa\""),
            ("u", "7"),
            ("v", "(void 0)"),
            ("w", "2"),
        ])
    );
    let report = analyze_with(source, &Options::default());
    assert!(
        report
            .dynamic
            .reasons
            .get("binding-flow")
            .is_some_and(|&n| n >= 2)
    );
    // Without the pass, only closed expressions fold.
    let minimal = Options {
        passes: Passes::minimal(),
        ..Options::default()
    };
    assert!(folds(source, &minimal).is_empty());
}

#[test]
fn reused_names_are_independent_bindings_and_captures_are_not_followed() {
    let source = "
        function a(e) { let t = 1; t += 1; return g(t); }
        function b(e) { let t = 5; return g(t * 2); }
        function c() { let t = 1; const h = () => t; t = 2; return h() + t; }
        function d(p) { arguments[0] = 2; return g(p); }
    ";
    assert_eq!(
        folds(source, &Options::default()),
        pairs(&[("t", "2"), ("t * 2", "10")])
    );
    let report = analyze_with(source, &Options::default());
    assert_eq!(report.flow.rejected.get("binding-captured"), Some(&1));
    assert_eq!(report.flow.rejected.get("arguments-alias"), Some(&1));
}

#[test]
fn script_globals_are_never_followed() {
    // Top-level `let` and `var` of a script are shared with every other
    // script, so their values are not followed; a block's `let` is local.
    let source = "let g1 = 1; var g2 = 2; f(g1, g2); { let b = 3; f(b + 1); }";
    assert_eq!(folds(source, &script()), pairs(&[("b + 1", "4")]));
    assert_eq!(
        analyze_with(source, &script())
            .flow
            .rejected
            .get("global-binding"),
        Some(&2)
    );
    // In a module the same bindings are private to it.
    let module = folds(source, &Options::default());
    assert_eq!(module, pairs(&[("g1", "1"), ("g2", "2"), ("b + 1", "4")]));
}

#[test]
fn destructuring_defaults_and_parameter_defaults_are_conditional() {
    let source = "
        function f(arr) {
            let x = 0;
            const [p = (x = 5), q = x] = arr;
            g(x, q);
            let y = 1;
            ({ k: y = 9 } = arr);
            g(y);
        }
        function h(n, m = (n = 4)) { return g(n); }
    ";
    assert!(folds(source, &Options::default()).is_empty());
}

#[test]
fn loops_run_to_a_known_exit_or_forget_what_they_write() {
    let source = "
        function f(x) {
            let s = 0; for (let i = 0; i < 4; i++) s += i; g(s);
            let k = 0; while (k < 10) k += 3; g(k);
            let d = 0; do { d++; } while (d < 3); g(d);
            let u = 0; for (let i = 0; i < x; i++) u++; g(u);
            let j = 0; for (let i = 0; i < 5; i++) { if (i === 2) break; j++; } g(j);
            let z = 0; for (;;) { z++; if (z > 3) return; }
            let w = 0; while (true) { w++; if (w > 3) return; }
            let big = 0; for (let i = 0; i < 1e6; i++) big++; g(big);
            for (const v of [1, 2]) g(v);
        }
    ";
    let report = analyze_with(source, &Options::default());
    let loops: Vec<_> = report
        .loops
        .iter()
        .map(|l| (l.kind, l.verdict, l.iterations, l.reason))
        .collect();
    assert_eq!(
        loops,
        [
            ("for", "unrolled", 4, None),
            ("while", "unrolled", 4, None),
            ("do-while", "unrolled", 3, None),
            ("for", "widened", 0, Some("loop-test")),
            ("for", "widened", 0, Some("jump")),
            ("for", "widened", 0, Some("unbounded")),
            ("while", "widened", 0, Some("unbounded")),
            ("for", "widened", 0, Some("budget")),
            ("for-of", "widened", 0, Some("iteration")),
        ]
    );
    assert_eq!(
        folds(source, &Options::default()),
        pairs(&[("s", "6"), ("k", "12"), ("d", "3")])
    );
    // An iteration bound limits precision; it is not unanalyzed code.
    assert!(report.budget_exhausted.is_empty());
    assert_eq!(report.flow.limits, ["loop-iterations"]);
    assert_eq!(
        (report.flow.loops_unrolled, report.flow.loops_widened),
        (3, 6)
    );
}

#[test]
fn folds_inside_a_loop_hold_on_every_iteration() {
    let source = "
        function f() {
            let t = 0;
            let k = 7;
            for (let i = 0; i < 3; i++) { g(t, k, i); t = 5; }
            g(t);
        }
    ";
    // Inside the body `t` is 0 then 5 and `i` varies: neither folds; `k`
    // is the same on every iteration.
    assert_eq!(
        folds(source, &Options::default()),
        pairs(&[("k", "7"), ("t", "5")])
    );
}

#[test]
fn partial_tables_fold_known_own_slots_only() {
    let source = "
        const o = { a: 1, ...src, b: 2 }; g(o.a, o.b, o.c);
        const p = { a: h(), b: 3 }; g(p.b, p.a);
        const q = [h(), 2, , 4]; g(q[1], q.length, q[2], q[0]);
        const r = { __proto__: base, own: 1 }; g(r.own, r.inh);
        g(({ a: h(), b: 2 }).b);
        const s = [...src, 1]; g(s.length);
    ";
    assert_eq!(
        folds(source, &Options::default()),
        pairs(&[
            ("o.b", "2"),
            ("p.b", "3"),
            ("q[1]", "2"),
            ("q.length", "4"),
            ("r.own", "1")
        ])
    );
    let reasons = analyze_with(source, &Options::default()).dynamic.reasons;
    assert_eq!(reasons.get("table-slot"), Some(&3), "{reasons:?}");
    assert_eq!(reasons.get("table-open"), Some(&2), "{reasons:?}");
    assert_eq!(reasons.get("prototype-dependent"), Some(&2), "{reasons:?}");
    let minimal = Options {
        passes: Passes::minimal(),
        ..Options::default()
    };
    assert!(folds(source, &minimal).is_empty());
}

#[test]
fn constants_fold_in_functions_that_cannot_run_before_them() {
    let module = "const K = 2; function f() { return K * 3; } export { f };";
    assert_eq!(folds(module, &Options::default()), pairs(&[("K * 3", "6")]));
    // In an import cycle another module may call f before K is set.
    let cycle = "import x from './x.js'; const K = 2; export function f() { return K * 3; }";
    assert!(folds(cycle, &Options::default()).is_empty());
    assert_eq!(
        analyze_with(cycle, &Options::default())
            .dynamic
            .reasons
            .get("binding-capture"),
        Some(&1)
    );
    let called_early = "function f() { return K * 3; } f(); const K = 2;";
    assert!(folds(called_early, &script()).is_empty());
    let inert_prefix = "function f() { return K * 3; } const A = 1, B = [A]; const K = 2; f();";
    assert_eq!(
        folds(inert_prefix, &script()),
        pairs(&[("K * 3", "6"), ("A", "1")])
    );
    // A top-level `var` assignment can run a setter on the global object.
    let setter = "var x = 1; function f() { return K; } const K = 2; f();";
    assert!(folds(setter, &script()).is_empty());
    let after = "f(); const K = 2; const g = () => K + 1; class C { static s = K + 2; }";
    assert_eq!(
        folds(after, &script()),
        pairs(&[("K + 1", "3"), ("K + 2", "4")])
    );
    let minimal = Options {
        passes: Passes::minimal(),
        ..Options::default()
    };
    assert!(folds(module, &minimal).is_empty());
}

#[test]
fn dead_branches_are_removed_only_when_asked_and_safe() {
    let source = "const D = false;\nif (D) { f(); } else { g(); }\nh();\n";
    let default = rewrite(
        source,
        &Options {
            rewrite: RewriteMode::Experimental,
            ..Options::default()
        },
    )
    .unwrap();
    assert_eq!(default.report.branches[0].keep, Some("pass-disabled"));
    assert!(default.edits.iter().all(|e| e.kind == "fold"));
    let out = rewrite(source, &everything(SourceKind::Module)).unwrap();
    assert_eq!(out.source, "const D = false;\n;{ g(); }\nh();\n");
    assert!(out.report.branches[0].rewritable);
    assert_eq!(
        out.report.branches[0].removed_bytes,
        "if (D) { f(); } else ".len()
    );
    assert_eq!(out.report.folds[0].keep, Some("dead-code"));

    for (case, why) in [
        ("const D = 0; if (D) { var v = 1; } g(v);", "hoisting"),
        ("const D = 0; if (D) { function q() {} } g();", "hoisting"),
        (
            "const D = 1; if (D) function q() {} else g();",
            "function-declaration",
        ),
        ("const D = 1; if ([f()]) g(); else h();", "test-effects"),
        (
            "const D = 1; if (D) l: g(); else h();",
            "function-declaration",
        ),
    ] {
        let report = analyze_with(case, &everything(SourceKind::Script));
        assert_eq!(report.branches[0].keep, Some(why), "{case}");
    }
    // A known true test with nothing else is unwrapped.
    let out = rewrite(
        "const D = 1; if (D) g()\nh()",
        &everything(SourceKind::Script),
    )
    .unwrap();
    assert_eq!(out.source, "const D = 1; ;g()\nh()");
    // A known test with no dead side left becomes an empty statement.
    let out = rewrite(
        "const D = 0; while (x) if (D) g();",
        &everything(SourceKind::Script),
    )
    .unwrap();
    assert_eq!(out.source, "const D = 0; while (x) ;");

    // Preserve layout keeps every offset and line.
    let mut preserve = everything(SourceKind::Module);
    preserve.layout = Layout::Preserve;
    let source = "const D = false;\nif (D) {\n  f();\n} else g()\nh();\n";
    let out = rewrite(source, &preserve).unwrap();
    assert_eq!(out.source.len(), source.len());
    assert_eq!(out.source.lines().count(), source.lines().count());
    assert_eq!(
        out.source,
        "const D = false;\n;       \n      \n       g()\nh();\n"
    );
}

#[test]
fn guarded_specialization_is_bounded_and_measured() {
    let source = "function render(mode, v) {\n  if (mode === \"short\") { return v; }\n  return \"long:\" + v;\n}\nrender(\"short\", 1); render(\"short\", 2); render(\"long\", 3);\n";
    let mut options = everything(SourceKind::Script);
    options.budget.specialization_min_calls = 2;
    let out = rewrite(source, &options).unwrap();
    assert_eq!(
        out.source,
        "function render(mode, v) {\n  if(mode===\"short\"){;{ return v; }\n  return \"long:\" + v;\n\nreturn}if (mode === \"short\") { return v; }\n  return \"long:\" + v;\n}\nrender(\"short\", 1); render(\"short\", 2); render(\"long\", 3);\n"
    );
    let s = &out.report.specializations[0];
    assert_eq!(
        (s.name.as_str(), s.param.as_str(), s.literal.as_str()),
        ("render", "mode", "\"short\"")
    );
    assert_eq!((s.calls, s.applied, s.reason), (2, true, None));
    assert!(s.benefit >= 1);
    let bytes = &out.report.bytes;
    assert_eq!(bytes.guards, s.guard_bytes);
    assert_eq!(bytes.duplicate_functions, s.duplicate_bytes);
    assert_eq!(bytes.fallback, s.fallback_bytes);
    assert_eq!(
        i64::try_from(out.source.len()).unwrap() - i64::try_from(source.len()).unwrap(),
        bytes.rewrite_delta
    );
    // A second rewrite finds the guard and leaves the function alone.
    let again = rewrite(&out.source, &options).unwrap();
    assert_eq!(again.source, out.source);
    assert_eq!(
        again.report.specializations[0].reason,
        Some("already-specialized")
    );

    // The default byte budget is zero: every variant is discarded.
    let mut options = everything(SourceKind::Script);
    options.budget = Budget::default();
    let report = analyze_with(source, &options);
    assert_eq!(report.specializations[0].reason, Some("size-budget"));
    assert_eq!(rewrite(source, &options).unwrap().report.bytes.guards, 0);
    // Too little evidence: not even considered.
    let mut options = everything(SourceKind::Script);
    options.budget.specialization_min_calls = 3;
    assert!(analyze_with(source, &options).specializations.is_empty());
    // 0, -0 and NaN are never guards; nothing to gain is discarded.
    let zero = "function z(p) { return p; } z(0); z(0); z(-0);";
    assert!(
        analyze_with(zero, &everything(SourceKind::Script))
            .specializations
            .is_empty()
    );
    let flat = "function n(p) { return g(); } n(1); n(1);";
    let report = analyze_with(flat, &everything(SourceKind::Script));
    assert_eq!(report.specializations[0].reason, Some("no-benefit"));
}

#[test]
fn bounds_hold_under_stress() {
    // The stack the CLI gives the optimizer thread: deep nesting must fit.
    std::thread::Builder::new()
        .stack_size(32 << 20)
        .spawn(stress)
        .unwrap()
        .join()
        .unwrap();
}

fn stress() {
    let budget = Budget::default();
    // 24 nested loops of 3 iterations: 3^24 abstract iterations unless the
    // step bound stops them.
    let mut nest = String::from("function f() { let n = 0;");
    for i in 0..24 {
        nest.push_str(&format!("for (let i{i} = 0; i{i} < 3; i{i}++) "));
    }
    nest.push_str("n++; g(n); }");
    let report = analyze_with(&nest, &Options::default());
    assert!(report.budget_exhausted.is_empty());
    assert_eq!(report.flow.limits, ["unroll-steps"]);
    assert_eq!(report.flow.unroll_steps, budget.max_unroll_steps);

    // Thousands of small loops: each unrolls until the shared step bound.
    let mut many = String::from("function f() {");
    for i in 0..4000 {
        many.push_str(&format!(
            "let s{i} = 0; for (let i = 0; i < 100; i++) s{i} += i; g(s{i});"
        ));
    }
    many.push('}');
    let report = analyze_with(&many, &Options::default());
    assert!(report.flow.loops_unrolled > 100 && report.flow.loops_widened > 100);
    assert!(report.flow.unroll_steps <= budget.max_unroll_steps);
    assert!(report.folds.len() as u64 >= report.flow.loops_unrolled);

    // Strings built in a loop stop at the length bound without marking the
    // source as unanalyzed.
    let strings =
        "function f() { let s = ''; for (let i = 0; i < 600; i++) s += 'ab'; g(s.length, s); }";
    let report = analyze_with(strings, &Options::default());
    assert!(report.budget_exhausted.is_empty());
    assert!(report.flow.limits.contains(&"string"));
    assert!(report.folds.is_empty());

    // Statement nesting past the depth bound is skipped, not recursed.
    let blocks = format!(
        "function f() {{ let x = 1; {} x = 2; {} g(x); }}",
        "{".repeat(3000),
        "}".repeat(3000)
    );
    let report = analyze_with(&blocks, &Options::default());
    assert!(report.parsed);
    assert!(report.budget_exhausted.contains(&"depth"));
    assert!(report.folds.is_empty(), "{:?}", report.folds);

    // Specialization candidates beyond the bound are reported, not tried.
    let mut calls = String::new();
    for i in 0..40 {
        calls.push_str(&format!(
            "function f{i}(p) {{ if (p === 1) return 'a'; return 'b'; }} f{i}(1); f{i}(1);"
        ));
    }
    let report = analyze_with(&calls, &everything(SourceKind::Script));
    assert_eq!(report.specializations.len(), 40);
    assert_eq!(
        report
            .specializations
            .iter()
            .filter(|s| s.reason == Some("budget"))
            .count(),
        40 - budget.max_specializations
    );
    assert!(report.flow.limits.contains(&"specializations"));
    let out = rewrite(&calls, &everything(SourceKind::Script)).unwrap();
    assert_eq!(
        out.report
            .specializations
            .iter()
            .filter(|s| s.applied)
            .count(),
        budget.max_specializations
    );
}

/// Rewrite every program with `options` into `dir` and return the pairs.
fn rewrite_all(programs: &[PathBuf], options: &Options, dir: &Path) -> (Vec<PathBuf>, [u64; 5]) {
    std::fs::create_dir_all(dir).unwrap();
    let mut pairs = Vec::new();
    let mut totals = [0u64; 5];
    for path in programs {
        let source = std::fs::read_to_string(path).unwrap();
        let out = rewrite(&source, options).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        let report = &out.report;
        totals[0] += report.folds.iter().filter(|f| f.rewritable).count() as u64;
        totals[1] += report.branches.iter().filter(|b| b.rewritable).count() as u64;
        totals[2] += report.specializations.iter().filter(|s| s.applied).count() as u64;
        totals[3] += report.flow.loops_unrolled;
        totals[4] += report.parameters.len() as u64;
        if options.layout == Layout::Preserve {
            assert_eq!(out.source.len(), source.len(), "{}", path.display());
        }
        // Deterministic: the same input gives the same bytes and report.
        let again = rewrite(&source, options).unwrap();
        assert_eq!(again.source, out.source, "{}", path.display());
        assert_eq!(again.report.digest, out.report.digest, "{}", path.display());
        let target = dir.join(path.file_name().unwrap());
        std::fs::write(&target, &out.source).unwrap();
        pairs.push(path.clone());
        pairs.push(target);
    }
    (pairs, totals)
}

fn compare_in_node(node: &str, pairs: &[PathBuf]) {
    let out = Command::new(node)
        .arg(fixtures().join("run-batch.mjs"))
        .args(pairs)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success(),
        "{}{}",
        &stdout[..stdout.len().min(8000)],
        String::from_utf8_lossy(&out.stderr)
    );
}

fn generate(node: &str, seed: u64, count: u64, dir: &Path) -> Vec<PathBuf> {
    let status = Command::new(node)
        .arg(fixtures().join("fuzz-programs.mjs"))
        .args([
            "--seed",
            &seed.to_string(),
            "--count",
            &count.to_string(),
            "--out",
        ])
        .arg(dir)
        .status()
        .unwrap();
    assert!(status.success());
    let mut programs: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    programs.sort();
    programs
}

fn fixture_programs() -> Vec<PathBuf> {
    let mut programs: Vec<_> = std::fs::read_dir(fixtures().join("programs"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    programs.sort();
    programs
}

/// Random programs (and the fixtures) behave identically after rewriting
/// with the default passes, with every pass, and with positions preserved.
/// `OXREACT_PRECALC_FUZZ=N` and `OXREACT_PRECALC_FUZZ_SEED=S` scale it up.
#[test]
fn random_programs_behave_identically_after_every_rewrite() {
    let Some(node) = node() else {
        eprintln!("skipped: node is not on PATH");
        return;
    };
    let env = |name: &str, default: u64| {
        std::env::var(name)
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(default)
    };
    let count = env("OXREACT_PRECALC_FUZZ", 120);
    let seed = env("OXREACT_PRECALC_FUZZ_SEED", 1);
    let scratch = tempfile::tempdir().unwrap();
    let mut programs = generate(node, seed, count, &scratch.path().join("programs"));
    programs.extend(fixture_programs());
    let mut preserve = everything(SourceKind::Script);
    preserve.layout = Layout::Preserve;
    let default = Options {
        source_type: SourceKind::Script,
        rewrite: RewriteMode::Experimental,
        ..Options::default()
    };
    for (name, options) in [
        ("default", default),
        ("everything", everything(SourceKind::Script)),
        ("preserve", preserve),
    ] {
        let (pairs, [folds, branches, variants, unrolled, params]) =
            rewrite_all(&programs, &options, &scratch.path().join(name));
        compare_in_node(node, &pairs);
        // A fold can remove a closure's last read of a binding, so a second
        // pass may find more. It must be just as safe.
        let once: Vec<PathBuf> = pairs.iter().skip(1).step_by(2).cloned().collect();
        let (twice, _) = rewrite_all(
            &once,
            &options,
            &scratch.path().join(format!("{name}-twice")),
        );
        let pairs: Vec<PathBuf> = programs
            .iter()
            .zip(twice.iter().skip(1).step_by(2))
            .flat_map(|(a, b)| [a.clone(), b.clone()])
            .collect();
        compare_in_node(node, &pairs);
        eprintln!(
            "{name}: {} programs, {folds} folds, {branches} branches, {variants} variants, {unrolled} loops unrolled, {params} parameters",
            programs.len()
        );
        // The programs exercise every transformation.
        assert!(folds >= 20 * count, "{name}: {folds}");
        assert!(unrolled >= count, "{name}: {unrolled}");
        if name == "everything" {
            assert!(
                branches >= count / 2 && variants >= count / 4,
                "{branches} {variants}"
            );
        }
    }
}

/// The same comparison on verified QuickJS-ng bytecode in the compact
/// runtime: each program is packed by `oxreact build --runtime compact` and
/// run headless. Needs the built CLI and runtime (`OXREACT_CLI`,
/// `OXREACT_COMPACT`, default `target/dist/`).
#[test]
#[ignore = "needs target/dist/oxreact and target/dist/oxreact-compact"]
fn programs_behave_identically_on_verified_bytecode() {
    let node = node().expect("node is required");
    let dist = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/dist");
    let binary = |var: &str, name: &str| {
        std::env::var_os(var)
            .map(PathBuf::from)
            .unwrap_or_else(|| dist.join(name))
    };
    let (cli, compact) = (
        binary("OXREACT_CLI", "oxreact"),
        binary("OXREACT_COMPACT", "oxreact-compact"),
    );
    assert!(
        cli.exists() && compact.exists(),
        "{} {}",
        cli.display(),
        compact.display()
    );
    let scratch = tempfile::tempdir().unwrap();
    let mut programs = fixture_programs();
    programs.extend(generate(node, 7, 24, &scratch.path().join("programs")));
    let mut pairs = Vec::new();
    for (name, options) in [
        (
            "default",
            Options {
                source_type: SourceKind::Script,
                rewrite: RewriteMode::Experimental,
                ..Options::default()
            },
        ),
        ("everything", everything(SourceKind::Script)),
    ] {
        pairs.extend(rewrite_all(&programs, &options, &scratch.path().join(name)).0);
    }
    let out = Command::new(node)
        .arg(fixtures().join("compact-differential.mjs"))
        .arg("--cli")
        .arg(&cli)
        .arg("--compact")
        .arg(&compact)
        .arg("--work")
        .arg(scratch.path().join("work"))
        .args(&pairs)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    if let Ok(path) = std::env::var("OXREACT_PRECALC_EVIDENCE") {
        std::fs::write(path, stdout.as_bytes()).unwrap();
    }
    assert!(
        out.status.success(),
        "{}{}",
        stdout
            .lines()
            .filter(|l| l.contains("\"equal\":false"))
            .collect::<Vec<_>>()
            .join("\n"),
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(stdout.lines().count(), pairs.len() / 2);
}
