// SPDX-License-Identifier: MIT
//! Experimental compiler-owned React roots (roadmap M7).
//!
//! A root qualifies only when an opt-in declaration names it and the
//! analyzer understands its complete behavior: `useState` hooks, closed
//! expressions, host elements, click handlers, conditions and keyed lists
//! with provably distinct keys. Anything else keeps the root on React. A
//! qualifying root is lowered to a [`ir::Program`]; [`runtime::RootRuntime`]
//! then owns it from before mount and writes ordinary journal batches.
//!
//! The `compiler` feature holds the analyzer and its JavaScript parser. A
//! compiled-root executable builds without it.

#![forbid(unsafe_code)]

pub mod eval;
pub mod ir;
pub mod journal;
pub mod mirror;
pub mod runtime;
pub mod value;

#[cfg(feature = "compiler")]
pub mod compiler;
#[cfg(feature = "native")]
pub mod native;

use serde::{Deserialize, Serialize};

use crate::mirror::{Identity, Mirror, Traffic};
use crate::runtime::{RootRuntime, Stats};

/// An interaction script shared by the React harness and the compiled
/// runtime. Mount is implicit and is the first checkpoint.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Script {
    pub steps: Vec<Step>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "op", rename_all = "lowercase", deny_unknown_fields)]
pub enum Step {
    /// `element.click()` on the element with this `data-testid`.
    Click {
        target: String,
        #[serde(default = "one")]
        repeat: u32,
    },
    Checkpoint {
        name: String,
    },
    /// `root.unmount()`; always followed by a checkpoint.
    Unmount,
    /// A key press and release through the native input controller
    /// (`oxreact-roots-app` only): `Tab`, `Enter`, `" "` and so on.
    Key {
        key: String,
        #[serde(default)]
        shift: bool,
    },
    /// Moves the pointer to the element's center (native host only).
    Hover {
        target: String,
    },
}

fn one() -> u32 {
    1
}

/// One checkpoint of a run: the batches since the previous checkpoint and
/// the container's markup after applying them.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Checkpoint {
    pub name: String,
    pub batches: Vec<String>,
    pub html: String,
}

/// A recorded run. The React harness writes the same shape.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Trace {
    pub engine: String,
    /// Batches that build the document before the root mounts.
    pub prelude: Vec<String>,
    pub document: u32,
    pub container: u32,
    pub checkpoints: Vec<Checkpoint>,
}

pub fn to_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn from_hex(s: &str) -> Result<Vec<u8>, String> {
    if !s.len().is_multiple_of(2) {
        return Err("odd hex length".into());
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).map_err(|e| e.to_string()))
        .collect()
}

/// Slots reserved for a compiled root after the host's own nodes.
pub const ROOT_SLOTS: u32 = 1 << 20;

/// Runs a script against a compiled root that continues a host prelude
/// (the document as the React harness built it). Every batch goes through
/// the journal validator before it counts.
pub fn run_script(
    program: ir::Program,
    prelude: &[Vec<u8>],
    document: u32,
    container: u32,
    script: &Script,
) -> Result<(Trace, Stats, Traffic), String> {
    let mut mirror = Mirror::new(document)?;
    for b in prelude {
        mirror.apply(b)?;
    }
    let base = mirror.traffic.clone();
    let seed = mirror.seed(ROOT_SLOTS);
    let mut root = RootRuntime::new(program, oxreact_types::NodeId::from_raw(container), &seed)
        .map_err(|e| e.to_string())?;
    let mut checkpoints = Vec::new();
    let mut pending: Vec<String> = Vec::new();
    let apply = |mirror: &mut Mirror,
                 root: &mut RootRuntime,
                 batches: Vec<Vec<u8>>,
                 pending: &mut Vec<String>|
     -> Result<(), String> {
        for b in batches {
            mirror.apply(&b)?;
            pending.push(to_hex(&b));
        }
        root.acknowledge();
        Ok(())
    };
    let batches = root.attach().map_err(|e| e.to_string())?;
    apply(&mut mirror, &mut root, batches, &mut pending)?;
    checkpoints.push(Checkpoint {
        name: "mount".into(),
        batches: std::mem::take(&mut pending),
        html: mirror.inner_html(container),
    });
    for step in &script.steps {
        match step {
            Step::Click { target, repeat } => {
                for _ in 0..*repeat {
                    let batches = root.click(target).map_err(|e| e.to_string())?;
                    apply(&mut mirror, &mut root, batches, &mut pending)?;
                }
            }
            Step::Checkpoint { name } => {
                checkpoints.push(Checkpoint {
                    name: name.clone(),
                    batches: std::mem::take(&mut pending),
                    html: mirror.inner_html(container),
                });
            }
            Step::Key { .. } | Step::Hover { .. } => {
                return Err("key and hover steps need the native host's input controller".into());
            }
            Step::Unmount => {
                let batches = root.release().map_err(|e| e.to_string())?;
                apply(&mut mirror, &mut root, batches, &mut pending)?;
                checkpoints.push(Checkpoint {
                    name: "unmount".into(),
                    batches: std::mem::take(&mut pending),
                    html: mirror.inner_html(container),
                });
                if root.live_nodes() != 0 {
                    return Err(format!(
                        "{} nodes still live after release",
                        root.live_nodes()
                    ));
                }
            }
        }
    }
    let mut traffic = mirror.traffic.clone();
    traffic.batches -= base.batches;
    traffic.bytes -= base.bytes;
    traffic.records -= base.records;
    for (k, v) in base.by_op {
        if let Some(n) = traffic.by_op.get_mut(&k) {
            *n -= v;
        }
    }
    traffic.by_op.retain(|_, v| *v != 0);
    let trace = Trace {
        engine: "oxreact-roots".into(),
        prelude: prelude.iter().map(|b| to_hex(b)).collect(),
        document,
        container,
        checkpoints,
    };
    Ok((trace, root.stats.clone(), traffic))
}

#[derive(Debug, Serialize)]
pub struct CheckpointReport {
    pub name: String,
    pub equal: bool,
    pub html: String,
    pub divergence: Option<mirror::Divergence>,
    pub left_records: u64,
    pub right_records: u64,
    pub left_bytes: u64,
    pub right_bytes: u64,
}

#[derive(Debug, Serialize)]
pub struct Comparison {
    pub left: String,
    pub right: String,
    pub equal: bool,
    pub checkpoints: Vec<CheckpointReport>,
}

/// Replays two traces through validating mirrors and compares the
/// container's subtree, including node identity, at every checkpoint.
pub fn compare(left: &Trace, right: &Trace) -> Result<Comparison, String> {
    if left.checkpoints.len() != right.checkpoints.len() {
        return Err(format!(
            "{} checkpoints vs {}",
            left.checkpoints.len(),
            right.checkpoints.len()
        ));
    }
    let open = |t: &Trace| -> Result<Mirror, String> {
        let mut m = Mirror::new(t.document)?;
        for b in &t.prelude {
            m.apply(&from_hex(b)?)?;
        }
        Ok(m)
    };
    let (mut l, mut r) = (open(left)?, open(right)?);
    let mut identity = Identity::default();
    let mut reports = Vec::new();
    let mut equal = true;
    for (a, b) in left.checkpoints.iter().zip(&right.checkpoints) {
        if a.name != b.name {
            return Err(format!("checkpoint {} vs {}", a.name, b.name));
        }
        let (lr, rr, lb, rb) = (
            l.traffic.records,
            r.traffic.records,
            l.traffic.bytes,
            r.traffic.bytes,
        );
        for x in &a.batches {
            l.apply(&from_hex(x)?)
                .map_err(|e| format!("{}: {e}", left.engine))?;
        }
        for x in &b.batches {
            r.apply(&from_hex(x)?)
                .map_err(|e| format!("{}: {e}", right.engine))?;
        }
        let divergence = identity
            .compare(&l, left.container, &r, right.container)
            .err();
        equal &= divergence.is_none();
        reports.push(CheckpointReport {
            name: a.name.clone(),
            equal: divergence.is_none(),
            html: l.inner_html(left.container),
            divergence,
            left_records: l.traffic.records - lr,
            right_records: r.traffic.records - rr,
            left_bytes: l.traffic.bytes - lb,
            right_bytes: r.traffic.bytes - rb,
        });
        if !equal {
            break;
        }
    }
    Ok(Comparison {
        left: left.engine.clone(),
        right: right.engine.clone(),
        equal,
        checkpoints: reports,
    })
}

/// A minimal host document for running a compiled root without a page:
/// `<html><head></head><body><div id=container></div></body></html>` as
/// one journal batch over document node 1. Returns (batch, document,
/// container).
pub fn host_prelude(container: &str) -> (Vec<u8>, u32, u32) {
    use oxreact_types::journal::{AtomKind, Opcode};
    let mut out = journal::JournalOut::new(&journal::HostSeed::default());
    let ns = out.intern(AtomKind::Namespace, journal::HTML_NAMESPACE);
    let element = |out: &mut journal::JournalOut, id: u32, tag: &str| {
        let tag = out.intern(AtomKind::Tag, tag);
        out.record(Opcode::CreateElement, 0, id, tag, ns);
    };
    for (id, tag) in [(2, "html"), (3, "head"), (4, "body"), (5, "div")] {
        element(&mut out, id, tag);
    }
    let attr = out.intern(AtomKind::Attribute, "id");
    out.record(Opcode::SetAttr, 0, 5, attr, container);
    for (parent, child) in [(1, 2), (2, 3), (2, 4), (4, 5)] {
        out.record(Opcode::Insert, 0, parent, child, 0u32);
    }
    let mut batches = out.take();
    (batches.remove(0), 1, 5)
}
