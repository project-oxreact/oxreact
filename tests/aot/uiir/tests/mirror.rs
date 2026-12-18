// SPDX-License-Identifier: MIT
//! UIIR shadow differential test on real recorded React output (roadmap M6).
//!
//! Engine A receives the recorded flushes. Engine B receives the flushes the
//! UIIR shadow rebuilt from its compact encoding (template index plus live
//! ids and operands). After every recorded frame both are laid out and their
//! DOM, fragments, display lists, property trees, hit targets on a grid and
//! accessibility trees must be identical.
//!
//! `OXREACT_UIIR_TAPS` lists the taps (comma separated) that
//! `tests/aot/uiir/record.mjs` wrote; `node tests/aot/uiir/run.mjs` records
//! them and runs this test. Without taps the test says so and passes, so
//! `cargo test` stays usable without a runtime or window system.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use oxreact_journal::uiir::{CompiledModule, ShadowConfig, ShadowMode, ShadowSession};
use oxreact_types::uiir::ValidModule;
use oxreact_uiir_evidence::{Engine, Event, Outcome, grid, pack_from_assets, read_trace};

fn taps() -> Vec<PathBuf> {
    std::env::var("OXREACT_UIIR_TAPS")
        .map(|list| {
            list.split(',')
                .filter(|s| !s.is_empty())
                .map(PathBuf::from)
                .collect()
        })
        .unwrap_or_default()
}

fn module() -> Arc<CompiledModule> {
    let path = std::env::var("OXREACT_UIIR_MODULE").unwrap_or_else(|_| {
        concat!(env!("CARGO_MANIFEST_DIR"), "/virtual-list-rows.uiir").to_owned()
    });
    let bytes = std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"));
    CompiledModule::new(ValidModule::decode(&bytes).expect("the module validates"))
}

fn compare(a: &Outcome, b: &Outcome, frame: u64) {
    if let Some(field) = a.first_difference(b) {
        let (x, y) = match field {
            "dom" => (&a.dom, &b.dom),
            "fragments" => (&a.fragments, &b.fragments),
            "display list" => (&a.display_list, &b.display_list),
            "property trees" => (&a.properties, &b.properties),
            "accessibility" => (&a.accessibility, &b.accessibility),
            _ => panic!(
                "frame {frame}: hit tests differ: {:?} vs {:?}",
                a.hits, b.hits
            ),
        };
        let at = x
            .chars()
            .zip(y.chars())
            .position(|(p, q)| p != q)
            .unwrap_or(x.len().min(y.len()));
        let from = at.saturating_sub(200);
        panic!(
            "frame {frame}: {field} differs at {at}\nA: {}\nB: {}",
            &x[from..(at + 200).min(x.len())],
            &y[from..(at + 200).min(y.len())]
        );
    }
}

#[derive(Debug, Default)]
struct Totals {
    batches: u64,
    frames: u64,
    instances: u64,
    hit_probes: u64,
    peak_elements: usize,
}

/// Replays one tap through both engines and compares every frame.
fn differential(path: &std::path::Path, module: &Arc<CompiledModule>) -> Totals {
    let trace = read_trace(path).expect("tap");
    let pack = pack_from_assets(&trace.assets).expect("pack");
    let base = Instant::now();
    let mut a = Engine::new(&pack, base).expect("engine A");
    let mut b = Engine::new(&pack, base).expect("engine B");
    let initial = pack.document().expect("document");
    let initial_batches: Vec<&[u8]> = initial.batches().collect();
    let mut session = ShadowSession::new(
        Arc::clone(module),
        ShadowConfig {
            mode: ShadowMode::Compare,
            ..ShadowConfig::default()
        },
        initial.id,
        &initial_batches,
    )
    .expect("session");
    let mut totals = Totals::default();
    for event in &trace.events {
        match event {
            Event::Batch { bytes, staged } => {
                a.flush(bytes, staged)
                    .expect("engine A applies the recorded flush");
                let outcome = session.batch(bytes).unwrap_or_else(|| {
                    panic!(
                        "batch {}: the shadow stopped: {:?}",
                        totals.batches,
                        session.report().stopped
                    )
                });
                b.flush(&outcome.expanded, staged)
                    .expect("engine B applies the expanded flush");
                totals.batches += 1;
                totals.instances += outcome.instances as u64;
            }
            Event::Frame(frame) => {
                a.frame(frame).expect("layout A");
                b.frame(frame).expect("layout B");
                let points = grid(frame.css[0], frame.css[1], 24.0);
                let x = a.outcome(frame.scale, &points).expect("outcome A");
                let y = b.outcome(frame.scale, &points).expect("outcome B");
                compare(&x, &y, frame.sequence);
                totals.frames += 1;
                totals.hit_probes += points.len() as u64;
                totals.peak_elements = totals.peak_elements.max(x.element_count());
            }
        }
    }
    assert_eq!(a.records, b.records, "both engines applied as many records");
    totals
}

#[test]
fn expanded_flushes_produce_identical_mirror_outcomes() {
    let taps = taps();
    if taps.is_empty() {
        eprintln!("OXREACT_UIIR_TAPS is not set; run node tests/aot/uiir/run.mjs");
        return;
    }
    let module = module();
    for path in taps {
        let totals = differential(&path, &module);
        eprintln!("{}: {totals:?}", path.display());
        assert!(totals.frames > 0, "the tap has frames");
        assert!(totals.instances > 0, "the module matched real rows");
    }
}

/// A negative control: if the compact encoding is changed after matching,
/// the expansion no longer equals the original and engine B's mirror
/// visibly differs, so the comparison above is able to fail.
#[test]
fn a_tampered_instance_is_detected_at_record_and_mirror_level() {
    let Some(path) = taps().into_iter().next() else {
        eprintln!("OXREACT_UIIR_TAPS is not set; run node tests/aot/uiir/run.mjs");
        return;
    };
    let module = module();
    let trace = read_trace(&path).expect("tap");
    let pack = pack_from_assets(&trace.assets).expect("pack");
    let base = Instant::now();
    let mut a = Engine::new(&pack, base).expect("engine A");
    let mut b = Engine::new(&pack, base).expect("engine B");
    let initial = pack.document().expect("document");
    let initial_batches: Vec<&[u8]> = initial.batches().collect();
    let config = ShadowConfig {
        mode: ShadowMode::Compare,
        ..ShadowConfig::default()
    };
    let mut session = ShadowSession::new(Arc::clone(&module), config, initial.id, &initial_batches)
        .expect("session");
    // A second binding stands in for the receiving side of the transport.
    let mut receiver = oxreact_journal::uiir::AtomBinding::new(Arc::clone(&module));
    let mut decoder = oxreact_journal::BatchDecoder::new(initial.id).expect("node");
    for bytes in &initial_batches {
        let decoded = decoder.validate(bytes).expect("initial batch");
        for record in decoded.records() {
            receiver.observe(&record, decoded.strings());
        }
        decoded.commit();
    }
    receiver.commit();
    let mut tampered = false;
    let mut checked_frame = false;
    for event in &trace.events {
        match event {
            Event::Batch { bytes, staged } => {
                a.flush(bytes, staged).expect("A");
                let outcome = session.batch(bytes).expect("shadow");
                let expanded = if !tampered && outcome.instances > 0 {
                    tampered = true;
                    // The first instance follows the first raw run, if any.
                    // Swap its first two text slot values: two strings of
                    // the same batch, so the result still validates.
                    let mut compact = outcome.compact.clone();
                    let body_end = oxreact_journal::uiir::COMPACT_HEADER_SIZE
                        + u32::from_le_bytes(compact[8..12].try_into().unwrap()) as usize;
                    // Find an instance with two text slots, skipping raw runs
                    // and smaller instances.
                    let mut at = oxreact_journal::uiir::COMPACT_HEADER_SIZE;
                    let (s0, s1) = loop {
                        assert!(
                            at < body_end,
                            "the batch has an instance with two text slots"
                        );
                        let head = u32::from_le_bytes(compact[at..at + 4].try_into().unwrap());
                        let n = (head & 0xFF_FFFF) as usize;
                        if head >> 24 == 1 {
                            at += 4 + n * 16;
                            continue;
                        }
                        let template = &module.module().templates()[n];
                        let nodes = usize::from(template.nodes);
                        let texts: Vec<usize> = template
                            .slots
                            .iter()
                            .enumerate()
                            .filter(|(_, kind)| **kind == oxreact_types::uiir::SlotKind::Text)
                            .map(|(i, _)| at + 4 + (nodes + i) * 4)
                            .collect();
                        if texts.len() >= 2 {
                            break (texts[0], texts[1]);
                        }
                        at += 4 + module.width(n) * 4;
                    };
                    // Swap two text operands: both name strings of this
                    // batch, so the result still validates.
                    let first: [u8; 4] = compact[s0..s0 + 4].try_into().unwrap();
                    let second: [u8; 4] = compact[s1..s1 + 4].try_into().unwrap();
                    assert_ne!(first, second);
                    compact[s0..s0 + 4].copy_from_slice(&second);
                    compact[s1..s1 + 4].copy_from_slice(&first);
                    oxreact_journal::uiir::expand_to_batch(&module, &mut receiver, &compact)
                        .expect("the tampered stream still expands")
                } else {
                    oxreact_journal::uiir::expand_to_batch(&module, &mut receiver, &outcome.compact)
                        .expect("expands")
                };
                receiver.commit();
                b.flush(&expanded, staged).expect("B");
            }
            Event::Frame(frame) => {
                a.frame(frame).expect("A");
                b.frame(frame).expect("B");
                if tampered && !checked_frame {
                    checked_frame = true;
                    let points = grid(frame.css[0], frame.css[1], 24.0);
                    let x = a.outcome(frame.scale, &points).expect("A");
                    let y = b.outcome(frame.scale, &points).expect("B");
                    assert_eq!(
                        x.first_difference(&y),
                        Some("dom"),
                        "the tampered row text reaches the mirror"
                    );
                }
            }
        }
    }
    assert!(
        tampered && checked_frame,
        "the trace had an instance and a later frame"
    );
}
