// SPDX-License-Identifier: MIT
//! Tests for the opt-in families that shrink code without guards: closed
//! calls (a guarded specialization whose guard is proven for every call),
//! write-once bindings and dead operands. Each comes with the negative
//! cases that must stay dynamic and with its byte accounting.

use std::path::{Path, PathBuf};

use serde_json::json;

use super::*;

fn options(source_type: SourceKind) -> Options {
    let mut options = Options {
        source_type,
        rewrite: RewriteMode::Experimental,
        ..Options::default()
    };
    options.passes.closed_calls = true;
    options.passes.write_once = true;
    options.passes.branches = true;
    options
}

fn module() -> Options {
    options(SourceKind::Module)
}

fn params(report: &Report) -> Vec<(String, String, String)> {
    report
        .parameters
        .iter()
        .map(|p| (p.name.clone(), p.param.clone(), p.literal.clone()))
        .collect()
}

fn triples(list: &[(&str, &str, &str)]) -> Vec<(String, String, String)> {
    list.iter()
        .map(|(a, b, c)| ((*a).to_owned(), (*b).to_owned(), (*c).to_owned()))
        .collect()
}

#[test]
fn closed_functions_know_what_every_call_passes() {
    let source = "function f(a, b) { return a === null ? b + 1 : 0; }\nf(null, 2); f(null, 2);\n";
    let out = rewrite(source, &module()).unwrap();
    assert_eq!(
        out.source,
        "function f(a, b) { return 3; }\nf(null, 2); f(null, 2);\n"
    );
    assert_eq!(
        params(&out.report),
        triples(&[("f", "a", "null"), ("f", "b", "2")])
    );
    assert_eq!(out.report.parameters[0].calls, 2);
    assert_eq!(out.report.flow.closed_functions, 1);
    // Off by default: the same analysis without the pass knows nothing.
    let plain = rewrite(
        source,
        &Options {
            rewrite: RewriteMode::Experimental,
            ..Options::default()
        },
    )
    .unwrap();
    assert_eq!(plain.source, source);
    assert!(plain.report.parameters.is_empty());
    assert_eq!(plain.report.flow.call_rounds, 0);

    // An omitted argument is `undefined`, like `void 0`; a value the
    // analysis proves at the call counts like a literal.
    let source = "const K = 3;\nfunction g(a, b) { return b === undefined ? a * 2 : b; }\ng(K); g(1 + 2, void 0);\n";
    let out = rewrite(source, &module()).unwrap();
    assert_eq!(
        params(&out.report),
        triples(&[("g", "a", "3"), ("g", "b", "(void 0)")])
    );
    assert!(out.source.contains("{ return 6; }"), "{}", out.source);

    // A parameter that is written is followed from its proven value.
    let out = rewrite(
        "const h = (a) => { a = a + 1; return a * 10; };\nh(1);\n",
        &module(),
    )
    .unwrap();
    assert!(out.source.contains("return 20;"), "{}", out.source);

    // Proven values flow into the next function's calls, one round each.
    let source = "function a(x) { return b(x + 1); }\nfunction b(y) { return y * 2; }\na(1);\n";
    let out = rewrite(source, &module()).unwrap();
    assert_eq!(
        params(&out.report),
        triples(&[("a", "x", "1"), ("b", "y", "2")])
    );
    assert_eq!(out.report.flow.call_rounds, 3);
    assert_eq!(
        out.source,
        "function a(x) { return b(2); }\nfunction b(y) { return 4; }\na(1);\n"
    );
    // A round limit stops early and says so; what it proved still holds.
    let mut limited = module();
    limited.budget.max_call_rounds = 2;
    let out = rewrite(source, &limited).unwrap();
    assert_eq!(params(&out.report), triples(&[("a", "x", "1")]));
    assert_eq!(out.report.flow.limits, vec!["call-rounds"]);
    assert!(out.report.budget_exhausted.is_empty());

    // Strict scripts qualify below the top level, which other scripts see.
    let script = "(function () {\n  \"use strict\";\n  function f(p) { return p + 1; }\n  log(f(1), f(1));\n})();\n";
    let out = rewrite(script, &options(SourceKind::Script)).unwrap();
    assert_eq!(params(&out.report), triples(&[("f", "p", "1")]));
    assert!(out.source.contains("return 2;"));
}

#[test]
fn functions_reachable_other_than_by_direct_calls_stay_open() {
    for (case, kind, why) in [
        (
            "export function f(a) { return a; } f(1);",
            SourceKind::Module,
            "exported",
        ),
        (
            "export default function f(a) { return a; } f(1);",
            SourceKind::Module,
            "exported",
        ),
        (
            "export const f = (a) => a; f(1);",
            SourceKind::Module,
            "exported",
        ),
        (
            "function f(a) { return a; } f(1); export { f };",
            SourceKind::Module,
            "escapes",
        ),
        (
            "function f(a) { return a; } f(1); g(f);",
            SourceKind::Module,
            "escapes",
        ),
        (
            "function f(a) { return a; } f(1); new f(1);",
            SourceKind::Module,
            "escapes",
        ),
        (
            "function f(a) { return a; } f(1); f.call(null, 2);",
            SourceKind::Module,
            "escapes",
        ),
        (
            "function f(a) { return a; } f(1); f`x`;",
            SourceKind::Module,
            "escapes",
        ),
        (
            "function f(a) { return a; } f(1); log(typeof f);",
            SourceKind::Module,
            "escapes",
        ),
        (
            "function f(a) { return a; } f(1); (0, f)(2);",
            SourceKind::Module,
            "escapes",
        ),
        (
            "function f(a) { return a; } f(1); const o = { f };",
            SourceKind::Module,
            "escapes",
        ),
        (
            "const f = function g(a) { return a + (g === 1); }; f(1);",
            SourceKind::Module,
            "self-reference",
        ),
        (
            "function f(a) { return a; } f(1); eval('f(2)');",
            SourceKind::Module,
            "dynamic-scope",
        ),
        // `g.caller` inside a function a sloppy `f` calls returns `f`.
        (
            "(function () { function f(a) { return g(a); } f(1); })();",
            SourceKind::Script,
            "sloppy",
        ),
        (
            "'use strict'; function f(a) { return a; } f(1);",
            SourceKind::Script,
            "global-binding",
        ),
        (
            "'use strict'; const f = (a) => a; f(1);",
            SourceKind::Script,
            "global-binding",
        ),
    ] {
        let report = analyze_with(case, &options(kind));
        assert!(report.parameters.is_empty(), "{case}");
        assert_eq!(report.flow.closed_functions, 0, "{case}");
        assert_eq!(
            report.flow.open_functions.get(why),
            Some(&1),
            "{case}: {:?}",
            report.flow.open_functions
        );
    }
}

#[test]
fn only_arguments_every_call_agrees_on_are_proven() {
    for (case, proven) in [
        // Different values, or values === cannot tell from each other.
        ("function f(a) { return a; } f(1); f(2);", &[][..]),
        ("function f(a) { return a; } f(0); f(-0);", &[]),
        ("function f(a) { return a; } f(1); f('1');", &[]),
        ("function f(a) { return a; } f(undefined); f(null);", &[]),
        // SameValue: every call passes the same -0, or NaN.
        (
            "function f(a) { return 1 / a; } f(-0); f(-0);",
            &[("f", "a", "(-0)")],
        ),
        (
            "function f(a) { return a !== a; } f(NaN); f(0 / 0);",
            &[("f", "a", "(0/0)")],
        ),
        // A spread hides every later position.
        (
            "function f(a, b) { return b; } f(1, ...xs); f(1, 2);",
            &[("f", "a", "1")],
        ),
        ("function f(a) { return a; } f(...[1]);", &[]),
        // An argument with effects is evaluated at runtime, unknown here.
        ("function f(a) { return a; } f(g()); f(g());", &[]),
        // `arguments` aliases parameters; defaults and patterns are not
        // simple parameters.
        ("function f(a) { return arguments.length + a; } f(1);", &[]),
        ("function f(a = 1) { return a; } f(1);", &[]),
        ("function f({ a }) { return a; } f({ a: 1 });", &[]),
        // A parameter a closure writes is not followed.
        (
            "function f(a) { const s = () => { a = 2; }; s(); return a; } f(1);",
            &[],
        ),
        // Recursion passes a value the analysis cannot know.
        ("function f(n) { return n ? f(n - 1) : 0; } f(3);", &[]),
        // A loop's iterations are not facts about every call.
        (
            "function f(a) { return a * 2; } for (let i = 0; i < 3; i++) log(f(i));",
            &[],
        ),
        (
            "function f(a) { return a * 2; } for (let i = 0; i < 3; i++) log(f(5));",
            &[("f", "a", "5")],
        ),
        // Calls inside a guarded variant hold only under its guard.
        (
            "function g(m) { return h(m); } function h(x) { return x === 'a'; } g('a'); g('a'); g('b');",
            &[],
        ),
        // Calls in code that never runs still count.
        ("function f(a) { return a; } f(1); if (false) f(2);", &[]),
    ] {
        // Guarded variants analyze bodies again under their guard; calls
        // seen there must not count.
        let mut guarded = module();
        guarded.passes.specialize = true;
        guarded.budget.max_specialization_bytes = 1 << 20;
        guarded.budget.specialization_min_calls = 1;
        for options in [module(), guarded] {
            let report = analyze_with(case, &options);
            assert_eq!(params(&report), triples(proven), "{case}");
        }
    }
    // A later parameter is still in its TDZ in an earlier default.
    let source = "function f(a = b, b) { return [a, b]; } f(undefined, 1); f(undefined, 1);";
    let report = analyze_with(source, &module());
    assert_eq!(params(&report), triples(&[("f", "b", "1")]));
    let b_in_default = source.find("= b").unwrap() as u32 + 2;
    assert!(
        !report.folds.iter().any(|f| f.start == b_in_default),
        "{:?}",
        report.folds
    );
}

#[test]
fn a_call_the_analysis_never_reached_keeps_its_function_open() {
    let mut deep = String::from("function f(a) { return a + 1; }\nf(1);\nlog(");
    for _ in 0..12 {
        deep.push('[');
    }
    deep.push_str("f(1)");
    for _ in 0..12 {
        deep.push(']');
    }
    deep.push_str(");\n");
    let mut options = module();
    options.budget.max_depth = 6;
    let report = analyze_with(&deep, &options);
    assert_eq!(report.budget_exhausted, vec!["depth"]);
    assert!(report.parameters.is_empty());
    assert_eq!(report.flow.open_functions.get("unvisited-call"), Some(&1));
    // With room, both calls are seen and agree.
    let report = analyze_with(&deep, &module());
    assert_eq!(params(&report), triples(&[("f", "a", "1")]));
}

#[test]
fn write_once_bindings_fold_like_constants() {
    let source = "let n = 4;\nvar s = \"a\";\nexport function f() { return n * 2 + s; }\nconst g = () => s + s;\nlog(g());\n";
    let out = rewrite(source, &module()).unwrap();
    assert_eq!(
        out.source,
        "let n = 4;\nvar s = \"a\";\nexport function f() { return \"8a\"; }\nconst g = () => \"aa\";\nlog(g());\n"
    );
    let plain = rewrite(
        source,
        &Options {
            rewrite: RewriteMode::Experimental,
            ..Options::default()
        },
    )
    .unwrap();
    assert_eq!(plain.source, source);

    for case in [
        // Written somewhere: not write-once.
        "let n = 4; n = 5; export const f = () => n;",
        "let n = 4; export const f = () => n; export const w = () => { n++; };",
        "let n = 4; export const f = () => n; [n] = [5];",
        // Declared twice.
        "var n = 4; var n = 4; export const f = () => n;",
        // A hoisted function may run before the initializer.
        "export function f() { return n; } f(); let n = 4;",
        "export function f() { return v; } f(); var v = 4;",
        // A closure created before the declaration may run before it.
        "const r = () => v; var v = 4; log(r());",
        "const r = () => n; r(); let n = 4;",
        // A `var` outside its block may not have run its initializer.
        "if (c) { var v = 4; } export const f = () => v;",
        // In a loop head or a case clause.
        "for (let i = 0; i < 1; i++) log(() => i);",
        "switch (k) { case 1: var v = 4; log(() => v); }",
    ] {
        let out = rewrite(case, &module()).unwrap();
        assert_eq!(out.report.folds.len(), 0, "{case}: {:?}", out.report.folds);
    }
    // Script top-level `let` and `var` are shared with other scripts.
    let script = "let n = 4; var v = 5; function f() { return n + v; }";
    let out = rewrite(script, &options(SourceKind::Script)).unwrap();
    assert!(out.report.folds.is_empty(), "{:?}", out.report.folds);
    // Inside a function they are not.
    let script = "(function () { let n = 4; var v = 5; return () => n + v; })();";
    let out = rewrite(script, &options(SourceKind::Script)).unwrap();
    assert!(out.source.contains("() => 9"), "{}", out.source);
}

#[test]
fn dead_operands_become_zero_only_when_asked() {
    let source = "const K = 1, L = 0;\nexport const f = (c) => K ? g(c) : h(c);\nexport const n = (c) => K ? (L ? a() : b()) : c();\nexport const t = () => [tick()] ? a() : b();\n";
    let out = rewrite(source, &module()).unwrap();
    assert_eq!(
        out.source,
        "const K = 1, L = 0;\nexport const f = (c) => 1 ? g(c) : 0;\nexport const n = (c) => 1 ? (0 ? 0 : b()) : 0;\nexport const t = () => [tick()] ? a() : 0;\n"
    );
    let removed: Vec<_> = out
        .report
        .branches
        .iter()
        .map(|b| (b.kind, b.taken, b.rewritable))
        .collect();
    assert_eq!(
        removed,
        vec![
            ("conditional", "consequent", true),
            ("conditional", "consequent", true),
            ("conditional", "alternate", true),
            ("conditional", "consequent", true),
        ]
    );
    // Not asked: reported only.
    let mut off = module();
    off.passes.branches = false;
    let out = rewrite(source, &off).unwrap();
    assert!(
        out.report
            .branches
            .iter()
            .all(|b| b.keep == Some("pass-disabled"))
    );
    // One byte saves nothing; a dead operand before `.` or a name keeps
    // its token boundary.
    let out = rewrite(
        "const K = 1; export const f = () => K ? a() : b;",
        &module(),
    )
    .unwrap();
    assert_eq!(out.report.branches[0].keep, Some("no-saving"));
    // Positions can be kept.
    let mut preserve = module();
    preserve.layout = Layout::Preserve;
    let out = rewrite(source, &preserve).unwrap();
    assert_eq!(out.source.len(), source.len());
    assert!(out.source.contains("1 ? g(c) : 0   ;"), "{}", out.source);
}

#[test]
fn proven_families_never_add_bytes() {
    // With no growth budget and no guarded variants, every edit of these
    // families is no longer than the text it replaces: the break-even
    // point is reached by construction.
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/aot/precalculate/programs");
    let mut paths: Vec<PathBuf> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    paths.sort();
    let mut options = options(SourceKind::Script);
    options.budget.max_growth_bytes = 0;
    let mut saved = 0;
    for path in &paths {
        let source = std::fs::read_to_string(path).unwrap();
        let out = rewrite(&source, &options).unwrap();
        assert!(out.report.bytes.rewrite_delta <= 0, "{}", path.display());
        assert!(
            out.edits
                .iter()
                .all(|e| e.text.len() <= (e.end - e.start) as usize),
            "{}",
            path.display()
        );
        assert_eq!(
            out.source.len() as i64 - source.len() as i64,
            out.report.bytes.rewrite_delta
        );
        saved -= out.report.bytes.rewrite_delta;
    }
    assert!(saved > 0);
}

#[test]
fn guarded_variants_break_even_only_at_their_exact_cost() {
    // A guarded variant always keeps the generic body: it can only cost
    // bytes. The budget admits it exactly when the cost fits.
    let source = "function render(mode, v) {\n  if (mode === \"short\") { return v; }\n  return \"long:\" + v;\n}\nrender(\"short\", 1); render(\"short\", 2); render(\"long\", 3);\n";
    let mut options = options(SourceKind::Script);
    options.passes.specialize = true;
    options.budget.max_specialization_bytes = 1 << 20;
    let applied = rewrite(source, &options).unwrap();
    let s = &applied.report.specializations[0];
    assert!(s.applied);
    let cost = s.guard_bytes + s.duplicate_bytes;
    assert_eq!(
        applied.report.bytes.rewrite_delta,
        i64::try_from(cost).unwrap()
            + applied
                .edits
                .iter()
                .filter(|e| e.kind != "specialization")
                .map(|e| e.text.len() as i64 - i64::from(e.end - e.start))
                .sum::<i64>()
            + i64::try_from(s.fallback_bytes).unwrap()
            - i64::try_from(
                applied
                    .edits
                    .iter()
                    .find(|e| e.kind == "specialization")
                    .map(|e| (e.end - e.start) as usize)
                    .unwrap(),
            )
            .unwrap()
    );
    options.budget.max_specialization_bytes = cost;
    assert!(rewrite(source, &options).unwrap().report.specializations[0].applied);
    options.budget.max_specialization_bytes = cost - 1;
    let out = rewrite(source, &options).unwrap();
    assert_eq!(out.report.specializations[0].reason, Some("size-budget"));
    assert!(out.report.bytes.rewrite_delta <= 0);

    // A closed function whose every call agrees needs no guard at all.
    let closed = "(function () {\"use strict\";\nfunction render(mode, v) {\n  if (mode === \"short\") { return v; }\n  return \"long:\" + v;\n}\nlog(render(\"short\", 1), render(\"short\", 2));\n})();\n";
    let out = rewrite(closed, &options).unwrap();
    assert!(
        out.report.specializations.is_empty(),
        "{:?}",
        out.report.specializations
    );
    assert_eq!(
        params(&out.report),
        triples(&[("render", "mode", "\"short\"")])
    );
    assert!(out.report.bytes.rewrite_delta < 0);
    assert_eq!(out.report.bytes.guards, 0);
}

#[test]
fn reports_name_the_new_families() {
    let report = analyze_with("function f(a) { return a; } f(1); export { f };", &module());
    let json = serde_json::to_value(&report).unwrap();
    assert_eq!(json["schema"], json!("oxreact.precalculate/3"));
    assert_eq!(json["passes"]["closedCalls"], json!(true));
    assert_eq!(json["passes"]["writeOnce"], json!(true));
    assert_eq!(json["budget"]["maxCallRounds"], json!(3));
    assert_eq!(json["flow"]["openFunctions"]["escapes"], json!(1));
    assert_eq!(json["parameters"], json!([]));
    // The default analysis does not run the new passes.
    let json = analyze("function f(a) { return a; } f(1);");
    assert_eq!(json["passes"]["closedCalls"], json!(false));
    assert_eq!(json["flow"]["callRounds"], json!(0));
    assert_eq!(json["parameters"], json!([]));
}

#[test]
fn fixtures_exercise_each_family() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/aot/precalculate/programs");
    let rewrite_fixture = |name: &str| {
        let source = std::fs::read_to_string(dir.join(name)).unwrap();
        let out = rewrite(&source, &options(SourceKind::Script)).unwrap();
        eprintln!("--- {name}\n{}", out.source);
        out
    };
    let out = rewrite_fixture("closed-calls.js");
    let proven: Vec<_> = params(&out.report);
    for expected in [
        ("mode", "kind", "\"wide\""),
        ("mode", "scale", "3"),
        ("sign", "z", "(-0)"),
        ("optional", "a", "1"),
        ("optional", "b", "(void 0)"),
        ("effects", "b", "\"x\""),
        ("tdz", "later", "1"),
        ("reads", "k", "\"value\""),
        ("loop", "limit", "4"),
        ("chain", "x", "2"),
        ("next", "y", "3"),
        ("nan", "n", "(0/0)"),
    ] {
        assert!(
            proven.contains(&(expected.0.into(), expected.1.into(), expected.2.into())),
            "{expected:?} not in {proven:?}"
        );
    }
    // Arguments with effects are unknown; `open` is passed to `map` and
    // `arrow.length` is read, so neither is closed.
    assert!(!proven.iter().any(|p| p.0 == "effects" && p.1 == "a"));
    assert!(!proven.iter().any(|p| p.0 == "open" || p.0 == "arrow"));
    assert_eq!(out.report.flow.open_functions.get("escapes"), Some(&2));
    assert!(out.source.contains("return [a, 1];"), "{}", out.source);
    assert!(out.source.contains("function tdz(a = later, later)"));
    assert!(out.source.contains("return true ? o[k] + o[k] : 0;"));

    let out = rewrite_fixture("write-once.js");
    assert!(
        out.source.contains("const read = () => \"n106\";"),
        "{}",
        out.source
    );
    assert!(out.source.contains("return late * 2;"));
    assert!(out.source.contains("const seeInner = () => inner;"));

    let out = rewrite_fixture("dead-operands.js");
    assert!(
        out.report
            .branches
            .iter()
            .filter(|b| b.kind == "conditional" && b.rewritable)
            .count()
            >= 4,
        "{:?}",
        out.report.branches
    );
    assert!(out.source.contains("[effect(1)] ? effect(\"box\") : 0"));
    assert!(out.source.contains("(DEBUG ? null : thisCheck.m)()"));
}

fn copy_tree(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_tree(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}

/// Real module evaluation. Every module of the built apps (and of any
/// dist named in `OXREACT_PRECALC_DISTS`, `:`-separated, by default the
/// Excalidraw build when present) is rewritten by each family alone, by
/// all proven families together and by guarded variants with no byte
/// limit. Each rewrite must parse, be deterministic and match its byte
/// accounting; the proven families must never add bytes. With
/// `OXREACT_PRECALC_OUT=dir` each app is also written there as original,
/// default and proven dists, and with the built CLI and runtime
/// (`OXREACT_CLI`, `OXREACT_COMPACT`, default `target/dist/`) every dist is
/// packed to verified bytecode and run headless through the same trace by
/// `real-modules.mjs`. `OXREACT_PRECALC_EVIDENCE=path` writes the result.
#[test]
#[ignore = "needs built apps/*/dist"]
fn real_modules_rewrite_soundly_and_measure_each_family() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut dists: Vec<(String, PathBuf)> = Vec::new();
    for app in std::fs::read_dir(root.join("apps")).unwrap() {
        let app = app.unwrap().path();
        if app.join("dist/index.html").exists() {
            dists.push((
                app.file_name().unwrap().to_string_lossy().into_owned(),
                app.join("dist"),
            ));
        }
    }
    let extra = std::env::var("OXREACT_PRECALC_DISTS").unwrap_or_else(|_| {
        root.join("vendor/excalidraw/excalidraw-app/build")
            .to_string_lossy()
            .into_owned()
    });
    for dir in extra.split(':').filter(|d| !d.is_empty()) {
        let dir = PathBuf::from(dir);
        if dir.join("index.html").exists() {
            dists.push(("excalidraw".into(), dir));
        }
    }
    dists.sort();
    assert!(!dists.is_empty(), "build an app first");

    let base = Options {
        source_type: SourceKind::Module,
        rewrite: RewriteMode::Experimental,
        ..Options::default()
    };
    let with = |f: &dyn Fn(&mut Options)| {
        let mut o = base.clone();
        f(&mut o);
        o
    };
    let proven = with(&|o| {
        o.passes.closed_calls = true;
        o.passes.write_once = true;
        o.passes.branches = true;
    });
    let modes: Vec<(&str, Options)> = vec![
        ("default", base.clone()),
        ("closedCalls", with(&|o| o.passes.closed_calls = true)),
        ("writeOnce", with(&|o| o.passes.write_once = true)),
        ("branches", with(&|o| o.passes.branches = true)),
        ("proven", proven.clone()),
        ("provenPreserve", {
            let mut o = proven.clone();
            o.layout = Layout::Preserve;
            o
        }),
        (
            "guarded",
            with(&|o| {
                o.passes.specialize = true;
                o.budget.max_specialization_bytes = usize::MAX / 2;
                o.budget.max_specializations = usize::MAX / 2;
            }),
        ),
    ];
    let out_dir = std::env::var_os("OXREACT_PRECALC_OUT").map(PathBuf::from);
    let mut corpora = serde_json::Map::new();
    let mut cases = Vec::new();
    for (name, dist) in &dists {
        let assets = dist.join("assets");
        let mut files: Vec<PathBuf> = std::fs::read_dir(&assets)
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.extension().is_some_and(|x| x == "js"))
            .collect();
        files.sort();
        let mut totals: BTreeMap<&str, BTreeMap<String, serde_json::Value>> = BTreeMap::new();
        let mut written: BTreeMap<&str, Vec<(PathBuf, String)>> = BTreeMap::new();
        for path in &files {
            let source = std::fs::read_to_string(path).unwrap();
            for (mode, options) in &modes {
                let started = std::time::Instant::now();
                let out = rewrite(&source, options)
                    .unwrap_or_else(|e| panic!("{mode} {}: {e}", path.display()));
                let ms = started.elapsed().as_millis() as u64;
                let r = &out.report;
                assert_eq!(
                    out.source.len() as i64 - source.len() as i64,
                    r.bytes.rewrite_delta,
                    "{mode} {}",
                    path.display()
                );
                if *mode != "guarded" {
                    assert!(r.bytes.rewrite_delta <= 0, "{mode} {}", path.display());
                }
                if *mode == "proven" {
                    let again = rewrite(&source, options).unwrap();
                    assert_eq!(again.source, out.source, "{}", path.display());
                    assert_eq!(again.report.digest, r.digest, "{}", path.display());
                }
                let t = totals.entry(mode).or_default();
                let mut add = |k: &str, v: i64| {
                    let e = t.entry(k.to_owned()).or_insert(json!(0));
                    *e = json!(e.as_i64().unwrap() + v);
                };
                add("files", 1);
                add("sourceBytes", source.len() as i64);
                add("rewriteDelta", r.bytes.rewrite_delta);
                add("applied", out.applied as i64);
                add("parameters", r.parameters.len() as i64);
                add("closedFunctions", r.flow.closed_functions as i64);
                add(
                    "branchesRemoved",
                    r.branches.iter().filter(|b| b.rewritable).count() as i64,
                );
                add("budgetExhausted", i64::from(!r.budget_exhausted.is_empty()));
                add("analysisMs", ms as i64);
                let variants: Vec<&Specialization> =
                    r.specializations.iter().filter(|s| s.applied).collect();
                add("variants", variants.len() as i64);
                add(
                    "variantBenefit",
                    variants.iter().map(|s| i64::from(s.benefit)).sum(),
                );
                for (why, n) in &r.flow.open_functions {
                    add(&format!("open:{why}"), *n as i64);
                }
                for limit in &r.flow.limits {
                    add(&format!("limit:{limit}"), 1);
                }
                if matches!(*mode, "default" | "proven" | "provenPreserve") {
                    written
                        .entry(mode)
                        .or_default()
                        .push((path.strip_prefix(dist).unwrap().to_owned(), out.source));
                }
            }
        }
        corpora.insert(name.clone(), json!(totals));
        if let Some(out_dir) = &out_dir {
            let case = out_dir.join(name);
            let _ = std::fs::remove_dir_all(&case);
            copy_tree(dist, &case.join("original"));
            for (mode, list) in written {
                let target = case.join(mode);
                copy_tree(dist, &target);
                for (rel, text) in list {
                    std::fs::write(target.join(rel), text).unwrap();
                }
            }
            cases.push(case);
        }
    }
    let mut evidence = json!({ "schema": SCHEMA, "corpora": corpora });
    eprintln!("{}", serde_json::to_string_pretty(&evidence).unwrap());

    let dist = root.join("target/dist");
    let binary = |var: &str, name: &str| {
        std::env::var_os(var)
            .map(PathBuf::from)
            .unwrap_or_else(|| dist.join(name))
    };
    let (cli, compact) = (
        binary("OXREACT_CLI", "oxreact"),
        binary("OXREACT_COMPACT", "oxreact-compact"),
    );
    if let Some(out_dir) = &out_dir
        && cli.exists()
        && compact.exists()
    {
        let run = std::process::Command::new("node")
            .arg(root.join("tests/aot/precalculate/real-modules.mjs"))
            .arg("--cli")
            .arg(&cli)
            .arg("--compact")
            .arg(&compact)
            .arg("--work")
            .arg(out_dir.join("work"))
            .args(&cases)
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&run.stdout).into_owned();
        let lines: Vec<serde_json::Value> = stdout
            .lines()
            .filter_map(|l| serde_json::from_str(l).ok())
            .collect();
        evidence["compact"] = json!(lines);
        eprintln!("{stdout}{}", String::from_utf8_lossy(&run.stderr));
        if let Ok(path) = std::env::var("OXREACT_PRECALC_EVIDENCE") {
            std::fs::write(path, serde_json::to_vec_pretty(&evidence).unwrap()).unwrap();
        }
        assert!(run.status.success(), "a real module diverged on bytecode");
    } else if let Ok(path) = std::env::var("OXREACT_PRECALC_EVIDENCE") {
        std::fs::write(path, serde_json::to_vec_pretty(&evidence).unwrap()).unwrap();
    }
}
