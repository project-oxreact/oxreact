// SPDX-License-Identifier: MIT
//! Runs the UIIR shadow over a recorded journal tap and prints a JSON report
//! of matches, bytes and CPU time (roadmap M6).
//!
//! ```text
//! cargo run -p oxreact-journal --features uiir --release --example uiir_shadow -- \
//!     --train train.oxjtap --test test.oxjtap [--module-out rows.uiir] \
//!     [--module rows.uiir] [--repeat 15] [--per-batch] [--dump BATCH]
//! ```
//!
//! Templates are inferred from `--train` (or read from `--module`) and the
//! shadow runs on `--test`, so a template is never judged on the trace that
//! produced it unless both are the same file.

use std::sync::Arc;
use std::time::Instant;

use oxreact_journal::uiir::{
    CompiledModule, InferConfig, Inference, ShadowConfig, ShadowMode, ShadowReport, ShadowSession,
    initial_batches,
};
use oxreact_journal::{BatchDecoder, TapEvent, TapReader};
use oxreact_types::journal::{Opcode, Record};
use oxreact_types::pack::DOCUMENT_PATH;
use oxreact_types::uiir::{Operand, ValidModule};
use oxreact_types::{DocumentId, NodeId};

struct Trace {
    document: Vec<u8>,
    batches: Vec<Vec<u8>>,
}

fn read_trace(path: &str) -> Trace {
    let file = std::fs::File::open(path).unwrap_or_else(|e| panic!("{path}: {e}"));
    let mut reader = TapReader::new(std::io::BufReader::new(file)).expect("tap header");
    let mut document = None;
    let mut batches = Vec::new();
    while let Some(event) = reader.next_event().expect("tap event") {
        match event {
            TapEvent::Asset(asset) if asset.path == DOCUMENT_PATH => document = Some(asset.bytes),
            TapEvent::Batch(batch) if batch.document == DocumentId::ROOT.0 => {
                batches.push(batch.bytes)
            }
            _ => {}
        }
    }
    Trace {
        document: document.expect("the tap holds document.bin"),
        batches,
    }
}

/// Validates every batch of a trace in order and hands each to `each`.
fn walk(trace: &Trace, mut each: impl FnMut(bool, &[Record], oxreact_journal::StringTable<'_>)) {
    let (node, initial) = initial_batches(&trace.document).expect("document.bin");
    let mut decoder = BatchDecoder::new(node).expect("document node");
    for bytes in &initial {
        let decoded = decoder.validate(bytes).expect("initial batch");
        let records: Vec<Record> = decoded.records().collect();
        each(true, &records, decoded.strings());
        decoded.commit();
    }
    for bytes in &trace.batches {
        let decoded = decoder.validate(bytes).expect("recorded batch");
        let records: Vec<Record> = decoded.records().collect();
        each(false, &records, decoded.strings());
        decoded.commit();
    }
}

fn infer(trace: &Trace) -> (ValidModule, usize) {
    let config = InferConfig::default();
    let mut inference = Inference::new();
    walk(trace, |initial, records, strings| {
        if initial {
            inference.observe_atoms(records, strings);
        } else {
            inference.add_batch(records, strings, &config);
        }
    });
    let blocks = inference.blocks();
    let (module, rejected) = inference.finish(&config);
    for error in rejected {
        eprintln!("rejected candidate: {error}");
    }
    (module, blocks)
}

fn dump(trace: &Trace, wanted: usize) {
    let mut atoms = std::collections::HashMap::new();
    let mut index = 0usize;
    walk(trace, |initial, records, strings| {
        let text = |i: u32| {
            strings
                .get(i)
                .map(|t| format!("{:?}", t.to_string_lossy()))
                .unwrap_or_else(|| format!("#{i}"))
        };
        for r in records {
            if r.op == Opcode::DefineAtom {
                atoms.insert(r.a, text(r.b));
            }
        }
        if initial {
            return;
        }
        if index == wanted {
            for (i, r) in records.iter().enumerate() {
                let atom = |a: u32| atoms.get(&a).cloned().unwrap_or_else(|| a.to_string());
                let strs = oxreact_journal::uiir::string_operands(r);
                let show = |k: usize, w: u32| {
                    if strs[k] {
                        text(w)
                    } else if matches!(
                        (r.op, k),
                        (Opcode::CreateElement, 1 | 2) | (Opcode::SetAttr | Opcode::SetStyle, 1)
                    ) {
                        atom(w)
                    } else {
                        let id = NodeId::from_raw(w);
                        format!("{}g{}", id.slot(), id.generation())
                    }
                };
                println!(
                    "{i:4} {:?} f{} {} {} {}",
                    r.op,
                    r.flags,
                    show(0, r.a),
                    show(1, r.b),
                    show(2, r.c)
                );
            }
        }
        index += 1;
    });
}

fn median(values: &mut [u64]) -> u64 {
    values.sort_unstable();
    values[values.len() / 2]
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let arg = |name: &str| {
        args.iter()
            .position(|a| a == name)
            .and_then(|i| args.get(i + 1))
            .cloned()
    };
    let test = read_trace(&arg("--test").expect("--test TAP"));
    if let Some(batch) = arg("--dump") {
        dump(&test, batch.parse().expect("batch index"));
        return;
    }
    let (module, blocks, train_batches) = match (arg("--module"), arg("--train")) {
        (Some(path), _) => {
            let bytes = std::fs::read(&path).expect("module file");
            (ValidModule::decode(&bytes).expect("valid module"), 0, 0)
        }
        (None, Some(path)) => {
            let train = read_trace(&path);
            let (module, blocks) = infer(&train);
            (module, blocks, train.batches.len())
        }
        (None, None) => {
            let (module, blocks) = infer(&test);
            (module, blocks, test.batches.len())
        }
    };
    let module_bytes = module.encode();
    if let Some(out) = arg("--module-out") {
        std::fs::write(&out, &module_bytes).expect("write module");
    }
    let per_batch = args.iter().any(|a| a == "--per-batch");
    let repeat: usize = arg("--repeat").and_then(|r| r.parse().ok()).unwrap_or(9);

    // The ordinary path alone: validate every batch, repeat times.
    let (node, initial) = initial_batches(&test.document).expect("document.bin");
    let mut baseline = Vec::with_capacity(repeat);
    for _ in 0..repeat {
        let mut decoder = BatchDecoder::new(node).expect("node");
        for bytes in &initial {
            decoder.validate(bytes).expect("initial").commit();
        }
        let started = Instant::now();
        for bytes in &test.batches {
            let decoded = decoder.validate(bytes).expect("batch");
            let records = decoded.records().count();
            std::hint::black_box(records);
            decoded.commit();
        }
        baseline.push(started.elapsed().as_nanos() as u64);
    }

    let compiled = CompiledModule::new(module.clone());
    let config = ShadowConfig {
        mode: ShadowMode::Compare,
        ..ShadowConfig::default()
    };
    let mut reports: Vec<ShadowReport> = Vec::with_capacity(repeat);
    for _ in 0..repeat {
        let mut session =
            ShadowSession::new(Arc::clone(&compiled), config, node, &initial).expect("session");
        for (index, bytes) in test.batches.iter().enumerate() {
            let outcome = session.batch(bytes);
            if per_batch && reports.is_empty() {
                eprintln!(
                    "batch {index}: {} bytes, {} matched records, {} instances, {} compact bytes",
                    bytes.len(),
                    outcome.as_ref().map_or(0, |o| o.matched_records),
                    outcome.as_ref().map_or(0, |o| o.instances),
                    outcome.as_ref().map_or(0, |o| o.compact.len()),
                );
            }
        }
        reports.push(session.report().clone());
    }
    let report = reports.last().expect("one run").clone();
    let pick = |f: fn(&ShadowReport) -> u64| {
        let mut values: Vec<u64> = reports.iter().map(f).collect();
        median(&mut values)
    };

    let templates: Vec<String> = module
        .templates()
        .iter()
        .enumerate()
        .map(|(index, template)| {
            let ops: Vec<String> = template
                .ops
                .iter()
                .map(|op| {
                    let operand = |o: Operand| match o {
                        Operand::Zero => "0".to_owned(),
                        Operand::Local(l) => format!("L{l}"),
                        Operand::Slot(s) => format!("${s}"),
                        Operand::String(i) | Operand::Atom(i) => format!(
                            "{:?}",
                            String::from_utf16_lossy(module.string(i))
                        ),
                    };
                    format!(
                        "{:?} {} {} {}",
                        op.kind,
                        operand(op.a),
                        operand(op.b),
                        operand(op.c)
                    )
                    .replace('"', "'")
                })
                .collect();
            format!(
                "{{\"id\":{},\"nodes\":{},\"slots\":{},\"ops\":{},\"instances\":{},\"template_record_bytes\":{},\"ops_text\":[{}]}}",
                template.id,
                template.nodes,
                template.slots.len(),
                template.ops.len(),
                report.per_template[index],
                template.record_bytes(),
                ops.iter()
                    .map(|o| format!("\"{o}\""))
                    .collect::<Vec<_>>()
                    .join(",")
            )
        })
        .collect();
    let stopped = match &report.stopped {
        None => "null".to_owned(),
        Some(stop) => format!("\"{}\"", format!("{stop:?}").replace('"', "'")),
    };
    println!(
        "{{\n  \"train_batches\": {train_batches},\n  \"train_blocks\": {blocks},\n  \"module_bytes\": {},\n  \"templates\": [{}],\n  \"test_batches\": {},\n  \"records\": {},\n  \"matched_records\": {},\n  \"instances\": {},\n  \"original_bytes\": {},\n  \"original_record_bytes\": {},\n  \"compact_bytes\": {},\n  \"compact_body_bytes\": {},\n  \"expanded_bytes\": {},\n  \"repeat\": {repeat},\n  \"median_ns\": {{\"baseline_validate\": {}, \"validate\": {}, \"match\": {}, \"encode\": {}, \"expand\": {}, \"compare\": {}}},\n  \"stopped\": {stopped}\n}}",
        module_bytes.len(),
        templates.join(","),
        report.batches,
        report.records,
        report.matched_records,
        report.instances,
        report.original_bytes,
        report.original_record_bytes,
        report.compact_bytes,
        report.compact_body_bytes,
        report.expanded_bytes,
        median(&mut baseline),
        pick(|r| r.validate_ns),
        pick(|r| r.match_ns),
        pick(|r| r.encode_ns),
        pick(|r| r.expand_ns),
        pick(|r| r.compare_ns),
    );
}
