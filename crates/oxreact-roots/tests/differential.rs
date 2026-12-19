// SPDX-License-Identifier: MIT
//! Differential test against upstream React: the React harness records the
//! journal react-dom writes through @oxreact/dom for each eligible fixture,
//! the compiled root replays the same script on the same document prelude,
//! and the documents (including node identity) must agree at every
//! checkpoint. Mutated programs must be caught.
//!
//! Needs Node with the workspace's npm install (react, react-dom,
//! typescript and a built @oxreact/dom). Without them the test reports a
//! skip, unless OXREACT_ROOTS_REQUIRE_REACT=1 makes that a failure.

use std::path::{Path, PathBuf};
use std::process::Command;

use oxreact_roots::compiler::{RootDecl, compile_root};
use oxreact_roots::ir::{Child, Program, Region};
use oxreact_roots::mirror::Mirror;
use oxreact_roots::{Script, Trace, compare, from_hex, run_script};

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("repo root")
}

struct Fixture {
    dir: &'static str,
    export: &'static str,
}

const FIXTURES: &[Fixture] = &[
    Fixture {
        dir: "counter",
        export: "Counter",
    },
    Fixture {
        dir: "list",
        export: "default",
    },
    Fixture {
        dir: "reducer",
        export: "Checklist",
    },
    // Not an app: pins switch, call, lazy-init and identity semantics.
    Fixture {
        dir: "semantics",
        export: "App",
    },
];

fn react_available(repo: &Path) -> Result<(), String> {
    for p in [
        "node_modules/react/package.json",
        "node_modules/react-dom/package.json",
        "node_modules/typescript/package.json",
        "packages/@oxreact/dom/dist/index.js",
    ] {
        if !repo.join(p).exists() {
            return Err(format!("{p} is missing"));
        }
    }
    Command::new("node")
        .arg("--version")
        .output()
        .map_err(|e| format!("node: {e}"))?;
    Ok(())
}

fn skip_or_fail(why: String) {
    if std::env::var("OXREACT_ROOTS_REQUIRE_REACT").as_deref() == Ok("1") {
        panic!("React differential unavailable: {why}");
    }
    eprintln!("skipping the React differential: {why}");
}

fn react_trace(repo: &Path, fixture: &Fixture) -> Trace {
    let dir = repo.join("tests/aot/roots/fixtures").join(fixture.dir);
    static RUNS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let run = RUNS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let out = std::env::temp_dir().join(format!(
        "oxreact-roots-{}-{}-{run}.react.json",
        fixture.dir,
        std::process::id()
    ));
    let status = Command::new("node")
        .current_dir(repo)
        .args([
            "scripts/with-timeout.mjs",
            "120",
            "node",
            "tests/aot/roots/react-trace.mjs",
        ])
        .arg("--module")
        .arg(dir.join("App.tsx"))
        .args([
            "--export",
            fixture.export,
            "--container",
            "root",
            "--script",
        ])
        .arg(dir.join("script.json"))
        .arg("--out")
        .arg(&out)
        .status()
        .expect("run node");
    assert!(
        status.success(),
        "react-trace.mjs failed for {}",
        fixture.dir
    );
    let trace: Trace =
        serde_json::from_slice(&std::fs::read(&out).expect("trace")).expect("trace json");
    let _ = std::fs::remove_file(&out);
    trace
}

struct Prepared {
    react: Trace,
    prelude: Vec<Vec<u8>>,
    script: Script,
    program: Program,
}

fn prepare(repo: &Path, fixture: &Fixture) -> Prepared {
    let dir = repo.join("tests/aot/roots/fixtures").join(fixture.dir);
    let mut react = react_trace(repo, fixture);
    let prelude: Vec<Vec<u8>> = react
        .prelude
        .iter()
        .map(|b| from_hex(b).expect("hex"))
        .collect();
    let mut mirror = Mirror::new(react.document).expect("mirror");
    for b in &prelude {
        mirror.apply(b).expect("React prelude validates");
    }
    react.container = mirror.find_attr("id", "root").expect("container");
    let decl = RootDecl {
        entry: Some("main.tsx".into()),
        module: "App.tsx".into(),
        export: fixture.export.into(),
        container: "root".into(),
    };
    let report = compile_root(&decl, &dir).expect("analyze");
    assert!(
        report.eligible,
        "{} must be eligible: {:?}",
        fixture.dir, report.reasons
    );
    let script: Script =
        serde_json::from_slice(&std::fs::read(dir.join("script.json")).expect("script"))
            .expect("script json");
    Prepared {
        react,
        prelude,
        script,
        program: report.program.expect("program"),
    }
}

fn run(p: &Prepared, program: Program) -> Result<oxreact_roots::Comparison, String> {
    let (compiled, _, _) = run_script(
        program,
        &p.prelude,
        p.react.document,
        p.react.container,
        &p.script,
    )?;
    compare(&p.react, &compiled)
}

#[test]
fn compiled_roots_match_react_and_mutations_are_caught() {
    let repo = repo();
    if let Err(why) = react_available(&repo) {
        return skip_or_fail(why);
    }
    for fixture in FIXTURES {
        let p = prepare(&repo, fixture);
        let comparison = run(&p, p.program.clone()).expect("run");
        for c in &comparison.checkpoints {
            assert!(
                c.equal,
                "{}: {} diverged: {:?}",
                fixture.dir, c.name, c.divergence
            );
        }
        assert!(comparison.equal);
        // The mirror model agrees with the JavaScript DOM's serializer.
        for (r, c) in p.react.checkpoints.iter().zip(&comparison.checkpoints) {
            assert_eq!(r.html, c.html, "{}: {}", fixture.dir, r.name);
        }
        assert_eq!(
            comparison.checkpoints.last().map(|c| c.html.as_str()),
            Some("")
        );
    }
}

/// Mutations the comparison must detect. A comparison that only looked at
/// markup would miss the identity ones.
#[test]
fn the_differential_detects_wrong_output_and_wrong_identity() {
    let repo = repo();
    if let Err(why) = react_available(&repo) {
        return skip_or_fail(why);
    }
    let counter = prepare(&repo, &FIXTURES[0]);
    // 1. A wrong static attribute.
    let mut wrong_attr = counter.program.clone();
    wrong_attr.root.attrs[0].value =
        oxreact_roots::ir::Expr::Lit(oxreact_roots::value::Lit::Str("counters".into()));
    let c = run(&counter, wrong_attr).expect("run");
    assert!(!c.equal && c.checkpoints[0].divergence.is_some());

    // 2. Updater semantics replaced by snapshot semantics: diverges at the
    //    first checkpoint that queues two updaters.
    let mut snapshot = counter.program.clone();
    for h in &mut snapshot.handlers {
        for a in &mut h.actions {
            if let oxreact_roots::ir::Action::Update {
                state,
                result,
                param,
                lets,
            } = a
            {
                let value = match (param, result.clone()) {
                    (Some(p), r) => substitute(r, *p, *state),
                    (None, r) => r,
                };
                assert!(lets.is_empty());
                *a = oxreact_roots::ir::Action::Set {
                    state: *state,
                    value,
                };
            }
        }
    }
    let c = run(&counter, snapshot).expect("run");
    assert!(!c.equal);
    assert_eq!(
        c.checkpoints.last().map(|x| x.name.as_str()),
        Some("queued-updaters")
    );

    // 3. Identity: index keys instead of item keys make the reversed list
    //    reuse nodes React moves. The markup still matches; identity does not.
    let list = prepare(&repo, &FIXTURES[1]);
    let mut index_keys = list.program.clone();
    let mut changed = 0;
    visit_lists(&mut index_keys.root.children, &mut |l| {
        if matches!(l.body.key, Some(oxreact_roots::ir::Expr::Member(..))) {
            l.body.key = None;
            changed += 1;
        }
    });
    assert_eq!(changed, 1);
    let c = run(&list, index_keys).expect("run");
    assert!(!c.equal);
    let d = c
        .checkpoints
        .last()
        .and_then(|x| x.divergence.as_ref())
        .expect("divergence");
    assert!(d.detail.starts_with("identity"), "{}", d.detail);

    // 4. Element state: the same markup without the DOM's `:disabled`
    //    bookkeeping (SET_STATE records) must diverge at mount, where the
    //    decrement button starts disabled.
    let (mut compiled, _, _) = run_script(
        counter.program.clone(),
        &counter.prelude,
        counter.react.document,
        counter.react.container,
        &counter.script,
    )
    .expect("run");
    let mut stripped = 0;
    for checkpoint in &mut compiled.checkpoints {
        for batch in &mut checkpoint.batches {
            let (bytes, n) = without_op(&from_hex(batch).expect("hex"), 0x09);
            stripped += n;
            *batch = oxreact_roots::to_hex(&bytes);
        }
    }
    assert!(
        stripped >= 3,
        "the counter writes SET_STATE when dec toggles"
    );
    let c = compare(&counter.react, &compiled).expect("compare");
    let first = c.checkpoints.iter().find(|x| !x.equal).expect("divergence");
    assert_eq!(first.name, "mount");
    let d = first.divergence.as_ref().expect("detail");
    assert!(d.detail.starts_with("element state"), "{}", d.detail);
}

/// The reducer's `switch` must fall through grouped and unterminated
/// clauses as ECMAScript does. Exact-match clause selection keeps every
/// checkpoint equal until the grouped `case "complete-all": case "finish":`
/// clause runs, then diverges from React.
#[test]
fn the_differential_detects_switch_fall_through_mistakes() {
    use oxreact_roots::ir::{BinOp, Expr, Stmt};
    let repo = repo();
    if let Err(why) = react_available(&repo) {
        return skip_or_fail(why);
    }
    let reducer = prepare(&repo, &FIXTURES[2]);
    let index = reducer.program.states[0].reducer.expect("a reducer hook") as usize;
    let mut exact = reducer.program.clone();
    let mut changed = 0;
    for stmt in &mut exact.functions[index].body {
        if let Stmt::Block(clauses) = stmt {
            for clause in clauses {
                if let Stmt::If(Expr::Binary(op @ BinOp::Le, ..), ..) = clause {
                    *op = BinOp::StrictEq;
                    changed += 1;
                }
            }
        }
    }
    assert_eq!(changed, 6, "six non-empty clauses");
    let c = run(&reducer, exact).expect("run");
    let first = c.checkpoints.iter().find(|x| !x.equal).expect("divergence");
    assert_eq!(first.name, "complete-all");
}

/// A batch without the records of one opcode (none of which name strings).
fn without_op(batch: &[u8], op: u8) -> (Vec<u8>, usize) {
    let len = u32::from_le_bytes(batch[0..4].try_into().unwrap()) as usize;
    let mut records = Vec::new();
    let mut removed = 0;
    for r in batch[16..16 + len].chunks(16) {
        if r[0] == op {
            removed += 1;
        } else {
            records.extend_from_slice(r);
        }
    }
    let mut out = batch[..16].to_vec();
    out[0..4].copy_from_slice(&(records.len() as u32).to_le_bytes());
    out.extend_from_slice(&records);
    out.extend_from_slice(&batch[16 + len..]);
    (out, removed)
}

fn substitute(e: oxreact_roots::ir::Expr, param: u32, state: u32) -> oxreact_roots::ir::Expr {
    use oxreact_roots::ir::Expr;
    match e {
        Expr::Local(l) if l == param => Expr::State(state),
        Expr::Binary(op, a, b) => Expr::Binary(
            op,
            Box::new(substitute(*a, param, state)),
            Box::new(substitute(*b, param, state)),
        ),
        Expr::Unary(op, a) => Expr::Unary(op, Box::new(substitute(*a, param, state))),
        Expr::Cond(a, b, c) => Expr::Cond(
            Box::new(substitute(*a, param, state)),
            Box::new(substitute(*b, param, state)),
            Box::new(substitute(*c, param, state)),
        ),
        other => other,
    }
}

fn visit_lists(children: &mut [Child], f: &mut dyn FnMut(&mut oxreact_roots::ir::ListRegion)) {
    fn region(r: &mut Region, f: &mut dyn FnMut(&mut oxreact_roots::ir::ListRegion)) {
        match r {
            Region::List(l) => {
                f(l);
                visit_lists(&mut l.body.children, f);
            }
            Region::Element(e) => visit_lists(&mut e.children, f),
            Region::Cond(_, a, b) => {
                region(a, f);
                region(b, f);
            }
            Region::And(_, a) | Region::Or(_, a) => region(a, f),
            Region::Value(_) => {}
        }
    }
    for c in children {
        match c {
            Child::Element(e) => visit_lists(&mut e.children, f),
            Child::Region(r) => region(r, f),
            Child::Text(_) => {}
        }
    }
}
