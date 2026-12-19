// SPDX-License-Identifier: MIT
//! The compiled-root runtime: state queues, snapshots, conditions, node
//! lifetimes and id reuse, validation of malformed programs, and faults
//! instead of silent divergence. Every batch goes through oxreact-journal's
//! validator (via `Mirror`).

use oxreact_roots::compiler::lower_component;
use oxreact_roots::eval::Fault;
use oxreact_roots::ir::{Expr, Program, Region};
use oxreact_roots::journal::HostSeed;
use oxreact_roots::mirror::Mirror;
use oxreact_roots::runtime::RootRuntime;
use oxreact_roots::value::{Lit, Value};
use oxreact_roots::{Script, Step, host_prelude, run_script};
use oxreact_types::NodeId;

fn compile(source: &str) -> Program {
    lower_component("test.tsx", source, "App", "root", Vec::new())
        .unwrap_or_else(|r| panic!("{r:#?}"))
}

/// A root mounted into the minimal host document, with its mirror.
struct Harness {
    root: RootRuntime,
    mirror: Mirror,
    container: u32,
}

impl Harness {
    fn new(program: Program) -> Self {
        Self::with_slots(program, oxreact_roots::ROOT_SLOTS)
    }

    fn with_slots(program: Program, slots: u32) -> Self {
        let (prelude, document, container) = host_prelude("root");
        let mut mirror = Mirror::new(document).unwrap();
        mirror.apply(&prelude).unwrap();
        let root =
            RootRuntime::new(program, NodeId::from_raw(container), &mirror.seed(slots)).unwrap();
        Self {
            root,
            mirror,
            container,
        }
    }

    fn apply(&mut self, batches: Vec<Vec<u8>>) {
        for b in batches {
            self.mirror.apply(&b).unwrap();
        }
        self.root.acknowledge();
    }

    fn attach(&mut self) -> &mut Self {
        let b = self.root.attach().unwrap();
        self.apply(b);
        self
    }

    fn click(&mut self, id: &str) -> &mut Self {
        let b = self.root.click(id).unwrap();
        self.apply(b);
        self
    }

    fn html(&self) -> String {
        self.mirror.inner_html(self.container)
    }

    fn num(&self, slot: usize) -> f64 {
        match self.root.state()[slot] {
            Value::Num(n) => n,
            ref v => panic!("{v:?}"),
        }
    }
}

const QUEUE: &str = r#"
import { useState } from "react";
export function App() {
  const [n, setN] = useState(0);
  return (
    <div>
      <button data-testid="value-then-fn" onClick={() => { setN(5); setN((x) => x + 1); }}>a</button>
      <button data-testid="fn-then-value" onClick={() => { setN((x) => x + 1); setN(0); }}>b</button>
      <button data-testid="snapshot" onClick={() => { setN(n + 1); setN(n + 1); setN(n + 1); }}>c</button>
      <button data-testid="queue" onClick={() => { setN((x) => x + 1); setN((x) => x + 1); setN((x) => x + 1); }}>d</button>
      <button data-testid="early" onClick={() => { setN(n + 100); if (n > 0) { return; } setN(n + 7); }}>e</button>
      <span data-testid="out">{n}</span>
    </div>
  );
}
"#;

#[test]
fn updates_queue_in_order_and_handlers_see_their_snapshot() {
    let mut h = Harness::new(compile(QUEUE));
    h.attach();
    h.click("value-then-fn");
    assert_eq!(h.num(0), 6.0);
    h.click("fn-then-value");
    assert_eq!(h.num(0), 0.0);
    h.click("snapshot");
    assert_eq!(h.num(0), 1.0);
    h.click("queue");
    assert_eq!(h.num(0), 4.0);
    h.click("early");
    assert_eq!(
        h.num(0),
        104.0,
        "return stops the handler after the first update"
    );
    h.click("fn-then-value").click("early");
    assert_eq!(
        h.num(0),
        7.0,
        "both updates queue when n is 0; the last wins"
    );
    assert!(
        h.html()
            .ends_with(r#"<span data-testid="out">7</span></div>"#),
        "{}",
        h.html()
    );
}

#[test]
fn a_same_value_update_bails_out_without_writing() {
    let src = r#"
import { useState } from "react";
export function App() {
  const [n, setN] = useState(1);
  return <button data-testid="b" onClick={() => setN(n)}>{n}</button>;
}"#;
    let mut h = Harness::new(compile(src));
    h.attach();
    let before = h.root.stats.records;
    let batches = h.root.click("b").unwrap();
    assert!(batches.is_empty());
    assert_eq!(h.root.stats.bailouts, 1);
    assert_eq!(h.root.stats.records, before);
}

const TOGGLE: &str = r#"
import { useState } from "react";
export function App() {
  const [on, setOn] = useState(false);
  return (
    <div>
      <button data-testid="t" aria-pressed={on} onClick={() => setOn((v) => !v)}>toggle</button>
      {on ? <p data-testid="p"><b>on</b> state</p> : <span>off</span>}
      {on && <i>{"italic"}</i>}
    </div>
  );
}"#;

#[test]
fn conditional_subtrees_release_every_node_and_slots_are_reused() {
    let mut h = Harness::new(compile(TOGGLE));
    h.attach();
    let live = h.root.live_nodes();
    for _ in 0..300 {
        h.click("t");
    }
    // An even number of toggles: back to the mounted shape.
    assert_eq!(h.root.live_nodes(), live);
    assert_eq!(
        h.html(),
        r#"<div><button data-testid="t" aria-pressed="false">toggle</button><span>off</span></div>"#
    );
    // Slots come back with the next generation; 300 toggles do not grow
    // the slot range past the largest live set.
    let highest = h
        .mirror
        .nodes
        .keys()
        .map(|id| NodeId::from_raw(*id).slot())
        .max()
        .unwrap();
    assert!(highest < 6 + 16, "highest slot {highest}");
    assert!(
        h.mirror
            .nodes
            .keys()
            .any(|id| NodeId::from_raw(*id).generation() > 0)
    );
    let b = h.root.release().unwrap();
    h.apply(b);
    assert_eq!(h.root.live_nodes(), 0);
    assert_eq!(h.html(), "");
    // Only the host document's own five nodes remain.
    assert_eq!(h.mirror.nodes.len(), 5);
}

#[test]
fn lifecycle_misuse_is_an_error() {
    let mut h = Harness::new(compile(TOGGLE));
    assert!(h.root.click("t").is_err(), "click before attach");
    h.attach();
    assert!(h.root.attach().is_err(), "attach twice");
    assert!(h.root.click("missing").is_err());
    let b = h.root.release().unwrap();
    h.apply(b);
    assert!(h.root.release().is_err());
    assert!(h.root.attach().is_err(), "no remount after release");
}

#[test]
fn the_slot_range_is_a_hard_bound() {
    // The mount needs five nodes (div, button, its text, span, its text).
    assert!(
        Harness::with_slots(compile(TOGGLE), 4)
            .root
            .attach()
            .is_err()
    );
    let mut h = Harness::with_slots(compile(TOGGLE), 5);
    h.attach();
    // Toggling creates the new branch before the old one's slots return.
    let err: Fault = h.root.click("t").unwrap_err();
    assert!(err.0.contains("exhausted"), "{err}");
}

#[test]
fn batches_continue_the_host_atom_table_or_fail_validation() {
    let program = compile(TOGGLE);
    let (prelude, document, container) = host_prelude("root");
    let mut mirror = Mirror::new(document).unwrap();
    mirror.apply(&prelude).unwrap();
    // A seed that ignores the host's atoms redefines atom 1 differently.
    let wrong = HostSeed {
        first_slot: 100,
        end_slot: 200,
        ..HostSeed::default()
    };
    let mut root = RootRuntime::new(program, NodeId::from_raw(container), &wrong).unwrap();
    let batches = root.attach().unwrap();
    let err = mirror.apply(&batches[0]).unwrap_err();
    assert!(err.contains("record"), "{err}");
}

#[test]
fn the_container_must_be_a_host_node() {
    let (_, _, container) = host_prelude("root");
    let seed = HostSeed {
        first_slot: 2,
        end_slot: 100,
        ..HostSeed::default()
    };
    assert!(RootRuntime::new(compile(TOGGLE), NodeId::from_raw(container), &seed).is_err());
    assert!(
        RootRuntime::new(
            compile(TOGGLE),
            NodeId::NONE,
            &HostSeed {
                first_slot: 10,
                end_slot: 20,
                ..HostSeed::default()
            }
        )
        .is_err()
    );
}

#[test]
fn malformed_programs_are_rejected_before_running() {
    let good = compile(TOGGLE);
    good.validate().unwrap();
    type Mutation = Box<dyn Fn(&mut Program)>;
    let mutations: Vec<(&str, Mutation)> = vec![
        ("kind", Box::new(|p| p.kind = "something-else".into())),
        ("schema", Box::new(|p| p.schema = 99)),
        (
            "state",
            Box::new(|p| {
                p.root.attrs.push(oxreact_roots::ir::Attr {
                    name: "title".into(),
                    kind: oxreact_roots::ir::AttrKind::Plain,
                    value: Expr::State(9),
                })
            }),
        ),
        ("tag", Box::new(|p| p.root.tag = "script".into())),
        (
            "event attribute",
            Box::new(|p| {
                p.root.attrs.push(oxreact_roots::ir::Attr {
                    name: "onclick".into(),
                    kind: oxreact_roots::ir::AttrKind::Plain,
                    value: Expr::Lit(Lit::Str("x".into())),
                })
            }),
        ),
        (
            "style attribute",
            Box::new(|p| {
                p.root.attrs.push(oxreact_roots::ir::Attr {
                    name: "style".into(),
                    kind: oxreact_roots::ir::AttrKind::Plain,
                    value: Expr::Lit(Lit::Str("x".into())),
                })
            }),
        ),
        (
            "data kind",
            Box::new(|p| {
                p.root.attrs.push(oxreact_roots::ir::Attr {
                    name: "title".into(),
                    kind: oxreact_roots::ir::AttrKind::Data,
                    value: Expr::Lit(Lit::Null),
                })
            }),
        ),
        ("handler", Box::new(|p| p.root.click = Some(42))),
        (
            "key outside list",
            Box::new(|p| p.root.key = Some(Expr::Lit(Lit::Num(1.0)))),
        ),
        (
            "local",
            Box::new(|p| {
                p.root.attrs.push(oxreact_roots::ir::Attr {
                    name: "title".into(),
                    kind: oxreact_roots::ir::AttrKind::Plain,
                    value: Expr::Local(999),
                })
            }),
        ),
        (
            "state init not closed",
            Box::new(|p| p.states[0].init = Expr::State(0)),
        ),
        ("local table", Box::new(|p| p.locals += 1)),
        (
            "template shape",
            Box::new(|p| {
                p.root.attrs.push(oxreact_roots::ir::Attr {
                    name: "title".into(),
                    kind: oxreact_roots::ir::AttrKind::Plain,
                    value: Expr::Template(vec![], vec![]),
                })
            }),
        ),
    ];
    for (name, mutate) in mutations {
        let mut p = good.clone();
        mutate(&mut p);
        assert!(p.validate().is_err(), "{name} must be rejected");
        let (_, _, container) = host_prelude("root");
        assert!(
            RootRuntime::new(
                p,
                NodeId::from_raw(container),
                &HostSeed {
                    first_slot: 10,
                    end_slot: 20,
                    ..HostSeed::default()
                }
            )
            .is_err()
        );
    }
    // Unknown fields and deep nesting fail at load.
    let mut json: serde_json::Value = serde_json::to_value(&good).unwrap();
    json["extra"] = serde_json::Value::Bool(true);
    assert!(serde_json::from_value::<Program>(json).is_err());
    let mut deep = Expr::Lit(Lit::Num(1.0));
    for _ in 0..200 {
        deep = Expr::Unary(oxreact_roots::ir::UnOp::Neg, Box::new(deep));
    }
    let mut p = good.clone();
    p.render.push(oxreact_roots::ir::Let {
        local: 0,
        value: deep,
    });
    p.locals = p.locals.max(1);
    p.local_names.resize(p.locals as usize, String::new());
    assert!(p.validate().is_err());
}

#[test]
fn a_broken_key_proof_faults_instead_of_diverging() {
    let src = r#"
import { useState } from "react";
const ITEMS = ["a", "b"];
export function App() {
  const [n, setN] = useState(0);
  return <ul onClick={() => setN(n + 1)}>{ITEMS.map((item) => <li key={item}>{item}</li>)}</ul>;
}"#;
    let mut p = compile(src);
    // Tamper with the program: every item gets the same key.
    fn find(
        children: &mut [oxreact_roots::ir::Child],
    ) -> Option<&mut oxreact_roots::ir::ListRegion> {
        children.iter_mut().find_map(|c| match c {
            oxreact_roots::ir::Child::Region(Region::List(l)) => Some(&mut **l),
            _ => None,
        })
    }
    find(&mut p.root.children).unwrap().body.key = Some(Expr::Lit(Lit::Str("same".into())));
    let mut h = Harness::new(p);
    let err = h.root.attach().unwrap_err();
    assert!(err.0.contains("duplicate key"), "{err}");
}

#[test]
fn reading_a_member_of_null_faults() {
    let src = r#"
import { useState } from "react";
export function App() {
  const [item, setItem] = useState<{ label: string } | null>({ label: "x" });
  return <p data-testid="p" onClick={() => setItem(null)}>{item.label}</p>;
}"#;
    let mut h = Harness::new(compile(src));
    h.attach();
    let err = h.root.click("p").unwrap_err();
    assert!(err.0.contains("TypeError"), "{err}");
}

#[test]
fn disabled_buttons_ignore_clicks() {
    let src = r#"
import { useState } from "react";
export function App() {
  const [n, setN] = useState(0);
  return (
    <div onClick={() => setN((x) => x + 10)}>
      <button data-testid="b" disabled={n > 0} onClick={() => setN((x) => x + 1)}>
        <span data-testid="inner">{n}</span>
      </button>
    </div>
  );
}"#;
    let mut h = Harness::new(compile(src));
    h.attach();
    h.click("b");
    assert_eq!(h.num(0), 11.0, "bubbles: button then div");
    h.click("b");
    assert_eq!(h.num(0), 11.0, "click() on a disabled button does nothing");
    h.click("inner");
    assert_eq!(
        h.num(0),
        21.0,
        "React skips the disabled button's onClick but not the div's"
    );
}

#[test]
fn run_script_rejects_leaks_and_records_traffic() {
    let program = compile(TOGGLE);
    let (prelude, document, container) = host_prelude("root");
    let script = Script {
        steps: vec![
            Step::Click {
                target: "t".into(),
                repeat: 3,
            },
            Step::Checkpoint {
                name: "three".into(),
            },
            Step::Unmount,
        ],
    };
    let (trace, stats, traffic) =
        run_script(program, &[prelude], document, container, &script).unwrap();
    assert_eq!(trace.checkpoints.len(), 3);
    assert!(trace.checkpoints[1].html.contains("<p data-testid=\"p\">"));
    assert_eq!(trace.checkpoints[2].html, "");
    assert_eq!(stats.renders, 4);
    assert_eq!(stats.events, 3);
    assert!(traffic.by_op.contains_key("Release"));
    assert_eq!(
        traffic.by_op.get("Release"),
        traffic
            .by_op
            .get("CreateElement")
            .map(|e| e + traffic.by_op["CreateText"])
            .as_ref()
    );
}

const REDUCER: &str = r#"
import { useReducer, useState } from "react";
const ZERO = { n: 0 };
function reducer(s: { n: number }, a: { type: "add"; by: number } | { type: "same" } | { type: "zero" }) {
  switch (a.type) {
    case "add":
      return { n: s.n + a.by };
    case "same":
      return s;
    case "zero":
      return ZERO;
    default:
      throw new Error("unknown");
  }
}
export function App() {
  const [s, dispatch] = useReducer(reducer, ZERO);
  const [lazy] = useState(() => {
    const unused = 1;
    return 6;
  });
  return (
    <div>
      <button data-testid="twice" onClick={() => { dispatch({ type: "add", by: 1 }); dispatch({ type: "add", by: 10 }); }}>{s.n}</button>
      <button data-testid="same" onClick={() => dispatch({ type: "same" })}>same</button>
      <button data-testid="zero" onClick={() => dispatch({ type: "zero" })}>zero {lazy}</button>
    </div>
  );
}
"#;

fn n_of(v: &Value) -> f64 {
    match v {
        Value::Object(props) => match props.iter().find(|(k, _)| k == "n") {
            Some((_, Value::Num(n))) => *n,
            other => panic!("{other:?}"),
        },
        other => panic!("{other:?}"),
    }
}

#[test]
fn dispatched_actions_reduce_in_order_and_bail_out_with_object_is() {
    let p = compile(REDUCER);
    assert_eq!(p.states[0].reducer, Some(0));
    let mut h = Harness::new(p);
    h.attach();
    // A lazy initializer with a const line: React calls it once (this used
    // to lower to undefined).
    assert!(matches!(h.root.state()[1], Value::Num(n) if n == 6.0));
    assert!(h.html().contains("zero 6"), "{}", h.html());
    // Two dispatches in one event: the second sees the first's result.
    h.click("twice");
    assert_eq!(n_of(&h.root.state()[0]), 11.0);
    assert_eq!(h.root.stats.renders, 2);
    // The reducer returns the same object: no render, no records.
    let records = h.root.stats.records;
    let batches = h.root.click("same").unwrap();
    assert!(batches.is_empty());
    assert_eq!(h.root.stats.records, records);
    assert_eq!(h.root.stats.bailouts, 1);
    // The module constant again: a render, then a bailout on identity.
    h.click("zero");
    assert_eq!(n_of(&h.root.state()[0]), 0.0);
    assert_eq!(h.root.stats.renders, 3);
    assert!(h.root.click("zero").unwrap().is_empty());
    assert_eq!(h.root.stats.bailouts, 2);
}

#[test]
fn a_throw_the_proof_did_not_cover_faults_instead_of_diverging() {
    let mut p = compile(REDUCER);
    // Swap the "same" dispatch for an action type no case names.
    let same = p
        .handlers
        .iter_mut()
        .find(|h| {
            matches!(&h.actions[..], [oxreact_roots::ir::Action::Dispatch { value: Expr::Object(props), .. }]
                if matches!(&props[..], [oxreact_roots::ir::Prop::Value(_, Expr::Lit(Lit::Str(t)))] if t == "same"))
        })
        .expect("the same handler");
    same.actions = vec![oxreact_roots::ir::Action::Dispatch {
        state: 0,
        value: Expr::Object(vec![oxreact_roots::ir::Prop::Value(
            "type".into(),
            Expr::Lit(Lit::Str("boom".into())),
        )]),
    }];
    p.validate().expect("still well-formed");
    let mut h = Harness::new(p);
    h.attach();
    let err = h.root.click("same").unwrap_err();
    assert!(err.0.contains("throw site"), "{err}");
}

#[test]
fn hook_kinds_functions_and_keys_are_validated() {
    use oxreact_roots::ir::{Action, Function, Prop, Stmt};
    let good = compile(REDUCER);
    good.validate().unwrap();
    let toggle = compile(TOGGLE);
    type Mutation = Box<dyn Fn(&mut Program)>;
    let reducer_mutations: Vec<(&str, Mutation)> = vec![
        (
            "set on a reducer hook",
            Box::new(|p| {
                p.handlers[0].actions = vec![Action::Set {
                    state: 0,
                    value: Expr::Lit(Lit::Null),
                }]
            }),
        ),
        (
            "reducer out of range",
            Box::new(|p| p.states[0].reducer = Some(99)),
        ),
        (
            "a function calls itself",
            Box::new(|p| {
                let f = p.functions.len() as u32 - 1;
                p.functions[f as usize].body = vec![Stmt::Return(Expr::Call(f, Vec::new()))];
            }),
        ),
        (
            "render reads a function's local",
            Box::new(|p| {
                let l = p.functions[0].params[0];
                p.root.attrs.push(oxreact_roots::ir::Attr {
                    name: "title".into(),
                    kind: oxreact_roots::ir::AttrKind::Plain,
                    value: Expr::Local(l),
                })
            }),
        ),
        (
            "a function reads state",
            Box::new(|p| p.functions[0].body = vec![Stmt::Return(Expr::State(0))]),
        ),
        (
            "break outside a switch block",
            Box::new(|p| p.functions[0].body = vec![Stmt::Break]),
        ),
        (
            "two functions share a slot",
            Box::new(|p| {
                let l = p.functions[0].locals[0];
                p.functions.push(Function {
                    name: "copy".into(),
                    params: vec![l],
                    locals: vec![l],
                    body: Vec::new(),
                })
            }),
        ),
        (
            "toString key",
            Box::new(|p| {
                p.root.attrs.push(oxreact_roots::ir::Attr {
                    name: "title".into(),
                    kind: oxreact_roots::ir::AttrKind::Plain,
                    value: Expr::Member(
                        Box::new(Expr::Object(vec![Prop::Value(
                            "toString".into(),
                            Expr::Lit(Lit::Null),
                        )])),
                        "x".into(),
                    ),
                })
            }),
        ),
        (
            "toString constant",
            Box::new(|p| {
                p.consts
                    .push(Lit::Object(vec![("toString".into(), Lit::Num(1.0))]))
            }),
        ),
    ];
    let toggle_mutations: Vec<(&str, Mutation)> = vec![(
        "dispatch to a state hook",
        Box::new(|p| {
            p.handlers[0].actions = vec![Action::Dispatch {
                state: 0,
                value: Expr::Lit(Lit::Null),
            }]
        }),
    )];
    // The control: the same attribute with an ordinary key is valid.
    let mut ok = good.clone();
    ok.root.attrs.push(oxreact_roots::ir::Attr {
        name: "title".into(),
        kind: oxreact_roots::ir::AttrKind::Plain,
        value: Expr::Member(
            Box::new(Expr::Object(vec![Prop::Value(
                "x".into(),
                Expr::Lit(Lit::Null),
            )])),
            "x".into(),
        ),
    });
    ok.validate().unwrap();
    for (base, mutations) in [(&good, reducer_mutations), (&toggle, toggle_mutations)] {
        for (name, mutate) in mutations {
            let mut p = base.clone();
            mutate(&mut p);
            assert!(p.validate().is_err(), "{name} must be rejected");
        }
    }
}
