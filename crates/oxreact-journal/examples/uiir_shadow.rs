// SPDX-License-Identifier: MIT
//! Measures UIIR planned validation, the compact transport and typed pools
//! on a recorded journal tap, and prints a JSON report (roadmap M6).
//!
//! ```text
//! cargo run -p oxreact-journal --features uiir --release --example uiir_shadow -- \
//!     --test test.oxjtap [--train train.oxjtap | --module rows.uiir]
//!     [--module-out rows.uiir] [--pools all|none|paths,styles,resources]
//!     [--scan-js BUILD_DIR] [--min-instances 4] [--min-count 2]
//!     [--min-count-once 1] [--repeat 21]
//!     [--select] [--keep-templates ID,ID]
//!     [--per-batch] [--dump BATCH] [--variants a,b] [--assets]
//! ```
//!
//! `--select` replays the training trace with the built module and keeps the
//! templates whose attempts, checks and proofs cost less than they saved
//! under the default cost model (`uiir::select`). `--keep-templates` keeps
//! only the listed template ids, for calibration.
//!
//! Templates and pools come from `--train` (or `--module`) and are measured
//! on `--test`, so nothing is judged on the trace that produced it unless
//! both are the same file. `--scan-js` adds the SVG path literals of the
//! app's built JavaScript to the path pool: a build-time source that needs
//! no trace.
//!
//! Every timed variant starts from fresh decoders seeded with the pack's
//! initial batches, and the variants run interleaved, rotating the order in
//! each round. Before timing, the program checks that planned validation
//! leaves the same decoder state as plain validation and that every received
//! compact batch has the original records.

use std::sync::Arc;
use std::time::Instant;

use oxreact_journal::uiir::{
    AtomBinding, AtomText, CompiledModule, CostModel, DocumentPlan, InferConfig, Inference,
    Matcher, Plan, PlanConfig, PlanStats, PoolCategories, PoolIndex, PoolScratch, PoolStats,
    PoolTrainer, ShadowConfig, ShadowMode, ShadowReport, ShadowSession, TemplateStats, add_pools,
    add_template_stats, encode_compact, expand_to_batch, initial_batches, same_records,
    scan_svg_paths, select,
};
use oxreact_journal::{BatchDecoder, StringTable, TapEvent, TapReader};
use oxreact_types::journal::{Opcode, Record};
use oxreact_types::pack::DOCUMENT_PATH;
use oxreact_types::uiir::{Operand, PoolCategory, PoolKind, ValidModule};
use oxreact_types::{DocumentId, NodeId};

struct Trace {
    document: Vec<u8>,
    batches: Vec<Vec<u8>>,
    scripts: Vec<String>,
    assets: Vec<(String, usize)>,
}

fn read_trace(path: &str) -> Trace {
    let file = std::fs::File::open(path).unwrap_or_else(|e| panic!("{path}: {e}"));
    let mut reader = TapReader::new(std::io::BufReader::new(file)).expect("tap header");
    let mut document = None;
    let mut batches = Vec::new();
    let mut scripts = Vec::new();
    let mut assets = Vec::new();
    while let Some(event) = reader.next_event().expect("tap event") {
        if let TapEvent::Asset(asset) = &event {
            assets.push((asset.path.clone(), asset.bytes.len()));
        }
        match event {
            TapEvent::Asset(asset) if asset.path == DOCUMENT_PATH => document = Some(asset.bytes),
            TapEvent::Asset(asset)
                if asset.path.ends_with(".js") || asset.path.ends_with(".mjs") =>
            {
                scripts.push(String::from_utf8_lossy(&asset.bytes).into_owned());
            }
            TapEvent::Batch(batch) if batch.document == DocumentId::ROOT.0 => {
                batches.push(batch.bytes)
            }
            _ => {}
        }
    }
    Trace {
        document: document.expect("the tap holds document.bin"),
        batches,
        scripts,
        assets,
    }
}

/// Validates every batch of a trace in order and hands each to `each`, with
/// a function that resolves the document's atoms.
fn walk(trace: &Trace, mut each: impl FnMut(bool, &[Record], StringTable<'_>, AtomText<'_>)) {
    let (node, initial) = initial_batches(&trace.document).expect("document.bin");
    let mut decoder = BatchDecoder::new(node).expect("document node");
    let batches = initial
        .iter()
        .map(|b| (true, *b))
        .chain(trace.batches.iter().map(|b| (false, b.as_slice())));
    for (initial, bytes) in batches {
        let decoded = decoder.validate(bytes).expect("recorded batch");
        let records: Vec<Record> = decoded.records().collect();
        let atom = |id: u32| decoded.atom(id).map(|atom| (atom.kind, &*atom.text));
        each(initial, &records, decoded.strings(), &atom);
        decoded.commit();
    }
}

/// The JavaScript files under `dir`: the app's build output.
fn read_scripts(dir: &std::path::Path, out: &mut Vec<String>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        panic!("{}: not a directory", dir.display());
    };
    let mut paths: Vec<_> = entries.filter_map(|e| e.ok().map(|e| e.path())).collect();
    paths.sort();
    for path in paths {
        if path.is_dir() {
            read_scripts(&path, out);
        } else if path
            .extension()
            .is_some_and(|ext| ext == "js" || ext == "mjs")
        {
            out.push(std::fs::read_to_string(&path).unwrap_or_default());
        }
    }
}

struct Built {
    module: ValidModule,
    blocks: usize,
    rejected_templates: usize,
    rejected_pools: usize,
    scanned_paths: usize,
}

fn build(train: &Trace, args: &Args) -> Built {
    let config = InferConfig {
        min_instances: args.min_instances,
        ..InferConfig::default()
    };
    let mut inference = Inference::new();
    let mut trainer = PoolTrainer::new();
    walk(train, |initial, records, strings, atom| {
        if initial {
            inference.observe_atoms(records, strings);
        } else if args.templates {
            inference.add_batch(records, strings, &config);
        }
        trainer.add_batch(records, strings, atom);
    });
    let mut scanned_paths = 0;
    let mut scripts = train.scripts.clone();
    if let Some(dir) = &args.scan_js {
        read_scripts(std::path::Path::new(dir), &mut scripts);
    }
    for script in &scripts {
        for path in scan_svg_paths(script) {
            trainer.add_static(PoolKind::SvgPath, &path, args.min_count);
            scanned_paths += 1;
        }
    }
    let blocks = inference.blocks();
    let (module, rejected) = inference.finish(&config);
    let rejected_templates = rejected.len();
    let entries = trainer.candidates(
        |kind| match kind {
            PoolKind::FontFace | PoolKind::StyleSheet => args.min_count_once,
            _ => args.min_count,
        },
        1 << 20,
        args.pools,
    );
    let (module, rejected) = add_pools(module, &entries).expect("pools validate");
    for entry in &rejected {
        let short: String = entry.text.chars().take(60).collect();
        eprintln!(
            "rejected {:?} pool entry ({}): {short:?}",
            entry.kind, entry.reason
        );
    }
    Built {
        module,
        blocks,
        rejected_templates,
        rejected_pools: rejected.len(),
        scanned_paths,
    }
}

fn dump(trace: &Trace, wanted: usize) {
    let mut atoms = std::collections::HashMap::new();
    let mut index = 0usize;
    walk(trace, |initial, records, strings, _| {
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

struct Args {
    test: String,
    train: Option<String>,
    module: Option<String>,
    module_out: Option<String>,
    pools: PoolCategories,
    scan_js: Option<String>,
    templates: bool,
    min_instances: usize,
    min_count: u32,
    min_count_once: u32,
    repeat: usize,
    per_batch: bool,
    dump: Option<usize>,
    variants: Option<String>,
    select: bool,
    keep_templates: Option<Vec<u32>>,
}

fn parse_pools(list: &str) -> PoolCategories {
    let mut set = PoolCategories::NONE;
    for name in list.split(',') {
        match name {
            "all" => set = PoolCategories::ALL,
            "none" | "" => {}
            "paths" => set.svg_paths = true,
            "styles" => set.styles = true,
            "resources" => set.resources = true,
            other => panic!("unknown pool category {other}"),
        }
    }
    set
}

fn args() -> Args {
    let raw: Vec<String> = std::env::args().skip(1).collect();
    let value = |name: &str| {
        raw.iter()
            .position(|a| a == name)
            .and_then(|i| raw.get(i + 1))
            .cloned()
    };
    let flag = |name: &str| raw.iter().any(|a| a == name);
    Args {
        test: value("--test").expect("--test TAP"),
        train: value("--train"),
        module: value("--module"),
        module_out: value("--module-out"),
        pools: parse_pools(&value("--pools").unwrap_or_else(|| "all".into())),
        scan_js: value("--scan-js"),
        templates: !flag("--no-templates"),
        min_instances: value("--min-instances").map_or(4, |v| v.parse().expect("count")),
        min_count: value("--min-count").map_or(2, |v| v.parse().expect("count")),
        min_count_once: value("--min-count-once").map_or(1, |v| v.parse().expect("count")),
        repeat: value("--repeat").map_or(21, |v| v.parse().expect("count")),
        per_batch: flag("--per-batch"),
        dump: value("--dump").map(|v| v.parse().expect("batch index")),
        variants: value("--variants"),
        select: flag("--select"),
        keep_templates: value("--keep-templates").map(|v| {
            v.split(',')
                .map(|id| id.parse().expect("template id"))
                .collect()
        }),
    }
}

/// What every timed variant starts from.
struct Bench {
    node: NodeId,
    initial: Vec<Vec<u8>>,
    batches: Vec<Vec<u8>>,
    compiled: Arc<CompiledModule>,
    plan: Arc<Plan>,
    pools: PoolIndex,
    compact: Vec<Vec<u8>>,
}

impl Bench {
    fn seeded(&self) -> BatchDecoder {
        let mut decoder = BatchDecoder::new(self.node).expect("document node");
        for bytes in &self.initial {
            decoder.validate(bytes).expect("initial batch").commit();
        }
        decoder
    }

    fn planned_with(&self, config: PlanConfig) -> BatchDecoder {
        let mut decoder = self.seeded();
        decoder.install_plan(DocumentPlan::new(Arc::clone(&self.plan), config));
        decoder
    }

    /// The planned path with the cost guard tripped before the first batch:
    /// what a document pays once matching is off.
    fn planned_off(&self) -> u64 {
        self.validate_with(PlanConfig {
            probation_records: 0,
            min_matched_percent: 100,
            ..PlanConfig::default()
        })
        .0
    }

    /// Planned validation of every batch with `config`: the time and the
    /// document's counters.
    fn validate_with(&self, config: PlanConfig) -> (u64, PlanStats, Vec<TemplateStats>) {
        let mut decoder = self.planned_with(config);
        let started = Instant::now();
        for bytes in &self.batches {
            let decoded = decoder.validate(bytes).expect("batch");
            std::hint::black_box(decoded.records().count());
            decoded.commit();
        }
        let elapsed = started.elapsed().as_nanos() as u64;
        let plan = decoder.plan().expect("plan");
        (elapsed, plan.stats(), plan.template_stats().collect())
    }

    fn plain(&self) -> u64 {
        let mut decoder = self.seeded();
        let started = Instant::now();
        for bytes in &self.batches {
            let decoded = decoder.validate(bytes).expect("batch");
            std::hint::black_box(decoded.records().count());
            decoded.commit();
        }
        started.elapsed().as_nanos() as u64
    }

    /// The sending side: planned validation with capture, pooled strings,
    /// and the compact encoding.
    fn sender(&self, pools: PoolCategories, config: PlanConfig) -> (u64, u64) {
        let mut decoder = self.planned_with(config);
        let mut pooled = Vec::new();
        let mut scratch = PoolScratch::default();
        let mut stats = PoolStats::default();
        let mut bytes_out = 0u64;
        let started = Instant::now();
        for bytes in &self.batches {
            let decoded = decoder.validate(bytes).expect("batch");
            let records: Vec<Record> = decoded.records().collect();
            let atom = |id: u32| decoded.atom(id).map(|atom| (atom.kind, &*atom.text));
            self.pools.assign(
                &records,
                decoded.strings(),
                &atom,
                pools,
                &mut scratch,
                &mut stats,
                &mut pooled,
            );
            let matches = decoded.plan().expect("plan").matches();
            let compact = encode_compact(
                &self.compiled,
                &records,
                decoded.strings(),
                matches,
                &pooled,
            );
            bytes_out += compact.len() as u64;
            std::hint::black_box(&compact);
            decoded.commit();
        }
        (started.elapsed().as_nanos() as u64, bytes_out)
    }

    /// The receiving side: instantiate and validate each compact batch.
    fn receiver(&self) -> u64 {
        let mut decoder = self.planned_with(PlanConfig::default());
        let mut buffer = Vec::new();
        let started = Instant::now();
        for compact in &self.compact {
            let decoded = decoder
                .validate_compact(compact, &mut buffer)
                .expect("compact batch");
            std::hint::black_box(decoded.records().count());
            decoded.commit();
        }
        started.elapsed().as_nanos() as u64
    }

    /// The first shadow's sender: plain validation, then a separate matcher.
    fn old_sender(&self) -> u64 {
        let mut decoder = self.seeded();
        let mut matcher = Matcher::new(Arc::clone(&self.compiled));
        // Teach the matcher the initial atoms.
        {
            let mut seed = BatchDecoder::new(self.node).expect("node");
            for bytes in &self.initial {
                let decoded = seed.validate(bytes).expect("initial");
                let records: Vec<Record> = decoded.records().collect();
                matcher.observe_batch(&records, decoded.strings());
                decoded.commit();
                matcher.commit();
            }
        }
        let started = Instant::now();
        for bytes in &self.batches {
            let decoded = decoder.validate(bytes).expect("batch");
            let records: Vec<Record> = decoded.records().collect();
            let matches = matcher.match_batch(&records, decoded.strings(), &[]);
            let compact =
                encode_compact(&self.compiled, &records, decoded.strings(), &matches, &[]);
            std::hint::black_box(&compact);
            decoded.commit();
            matcher.commit();
        }
        started.elapsed().as_nanos() as u64
    }

    /// The first shadow's receiver: expand, then validate plainly.
    fn old_receiver(&self) -> u64 {
        let mut decoder = self.seeded();
        let mut binding = AtomBinding::new(Arc::clone(&self.compiled));
        {
            let mut seed = BatchDecoder::new(self.node).expect("node");
            for bytes in &self.initial {
                let decoded = seed.validate(bytes).expect("initial");
                for record in decoded.records() {
                    binding.observe(&record, decoded.strings());
                }
                decoded.commit();
                binding.commit();
            }
        }
        let started = Instant::now();
        for compact in &self.compact {
            let expanded = expand_to_batch(&self.compiled, &mut binding, compact).expect("expand");
            let decoded = decoder.validate(&expanded).expect("expanded batch");
            std::hint::black_box(decoded.records().count());
            decoded.commit();
            binding.commit();
        }
        started.elapsed().as_nanos() as u64
    }

    /// The equivalence checks that precede any timing.
    fn check(&self) {
        let mut plain = self.seeded();
        let mut planned: Vec<BatchDecoder> = configs()
            .into_iter()
            .map(|(_, config)| self.planned_with(config))
            .collect();
        let mut receiver = self.planned_with(PlanConfig::default());
        let mut buffer = Vec::new();
        for (index, (bytes, compact)) in self.batches.iter().zip(&self.compact).enumerate() {
            let a = plain.validate(bytes).expect("batch");
            for decoder in &mut planned {
                let b = decoder.validate(bytes).expect("planned batch");
                assert_eq!(a.record_bytes(), b.record_bytes(), "batch {index}");
                b.commit();
            }
            let c = receiver
                .validate_compact(compact, &mut buffer)
                .expect("compact batch");
            let (ra, rc): (Vec<Record>, Vec<Record>) =
                (a.records().collect(), c.records().collect());
            assert_eq!(
                same_records(&rc, c.strings(), &ra, a.strings()),
                Ok(()),
                "batch {index}"
            );
            a.commit();
            c.commit();
            for decoder in &planned {
                assert_eq!(plain.snapshot(), decoder.snapshot(), "batch {index}");
            }
            assert_eq!(plain.snapshot(), receiver.snapshot(), "batch {index}");
        }
    }
}

/// Validates a training trace with `plan`, for template selection.
fn replay(trace: &Trace, plan: Arc<Plan>, config: PlanConfig) -> Vec<TemplateStats> {
    let (node, initial) = initial_batches(&trace.document).expect("document.bin");
    let mut decoder = BatchDecoder::new(node).expect("document node");
    for bytes in initial {
        decoder.validate(bytes).expect("initial batch").commit();
    }
    decoder.install_plan(DocumentPlan::new(plan, config));
    for bytes in &trace.batches {
        decoder.validate(bytes).expect("training batch").commit();
    }
    let mut total = Vec::new();
    add_template_stats(&mut total, decoder.plan().expect("plan").template_stats());
    total
}

/// The planned validation configurations every report compares.
fn configs() -> [(&'static str, PlanConfig); 3] {
    [
        // The cost guard (the default).
        ("planned_validate", PlanConfig::default()),
        // Every template tried for the whole trace.
        (
            "planned_unguarded",
            PlanConfig {
                costs: None,
                ..PlanConfig::default()
            },
        ),
        // The first guard: 30% of records matched after 8,192.
        (
            "planned_share_guard",
            PlanConfig {
                costs: None,
                min_matched_percent: 30,
                ..PlanConfig::default()
            },
        ),
    ]
}

fn stats_json(stats: &PlanStats) -> String {
    format!(
        "{{\"records\": {}, \"matched_records\": {}, \"instances\": {}, \"lookups\": {}, \"attempts\": {}, \"screened\": {}, \"refuted\": {}, \"retired\": {}, \"net_units\": {}, \"planned_batches\": {}, \"disabled\": {}}}",
        stats.records,
        stats.matched_records,
        stats.instances,
        stats.lookups,
        stats.attempts,
        stats.screened,
        stats.refuted,
        stats.retired,
        stats.net_units,
        stats.planned_batches,
        stats.disabled
    )
}

fn template_stats_json(stats: &[TemplateStats]) -> String {
    stats
        .iter()
        .map(|t| {
            format!(
                "[{}, {}, {}, {}, {}, {}]",
                t.attempts, t.screened, t.refuted, t.instances, t.net_units, t.retired
            )
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn percentile(values: &[u64], p: usize) -> u64 {
    let mut sorted = values.to_vec();
    sorted.sort_unstable();
    sorted[(sorted.len() - 1) * p / 100]
}

fn timing(values: &[u64]) -> String {
    format!(
        "{{\"p10\": {}, \"median\": {}, \"p90\": {}}}",
        percentile(values, 10),
        percentile(values, 50),
        percentile(values, 90)
    )
}

fn shadow(
    bench: &Bench,
    pools: PoolCategories,
    per_batch: bool,
) -> (ShadowReport, Vec<Vec<u8>>, PlanStats) {
    shadow_session(bench, pools, per_batch, false)
}

/// The shadow with the sender under the cost guard.
fn shadow_with(
    bench: &Bench,
    pools: PoolCategories,
    cost_guard: bool,
) -> (ShadowReport, Vec<Vec<u8>>, PlanStats) {
    shadow_session(bench, pools, false, cost_guard)
}

fn shadow_session(
    bench: &Bench,
    pools: PoolCategories,
    per_batch: bool,
    cost_guard: bool,
) -> (ShadowReport, Vec<Vec<u8>>, PlanStats) {
    let config = ShadowConfig {
        mode: ShadowMode::Compare,
        pools,
        cost_guard,
        ..ShadowConfig::default()
    };
    let initial: Vec<&[u8]> = bench.initial.iter().map(Vec::as_slice).collect();
    let mut session = ShadowSession::new(Arc::clone(&bench.compiled), config, bench.node, &initial)
        .expect("session");
    let mut compact = Vec::new();
    for (index, bytes) in bench.batches.iter().enumerate() {
        let outcome = session.batch(bytes).unwrap_or_else(|| {
            panic!(
                "the shadow stopped at batch {index}: {:?}",
                session.report().stopped
            )
        });
        if per_batch {
            eprintln!(
                "batch {index}: {} bytes, {} matched records, {} instances, {} compact bytes",
                bytes.len(),
                outcome.matched_records,
                outcome.instances,
                outcome.compact.len(),
            );
        }
        compact.push(outcome.compact);
    }
    (
        session.report().clone(),
        compact,
        session.sender_stats().unwrap_or_default(),
    )
}

fn templates_json(module: &ValidModule, report: &ShadowReport) -> String {
    module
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
                        Operand::String(i) | Operand::Atom(i) => {
                            let text: String =
                                String::from_utf16_lossy(module.string(i)).chars().take(40).collect();
                            format!("{text:?}")
                        }
                    };
                    format!("{:?} {} {} {}", op.kind, operand(op.a), operand(op.b), operand(op.c))
                        .replace('\\', "\\\\")
                        .replace('"', "'")
                })
                .collect();
            format!(
                "{{\"id\": {}, \"nodes\": {}, \"slots\": {}, \"ops\": {}, \"instances\": {}, \"ops_text\": [{}]}}",
                template.id,
                template.nodes,
                template.slots.len(),
                template.ops.len(),
                report.per_template[index],
                ops.iter().map(|o| format!("\"{o}\"")).collect::<Vec<_>>().join(", ")
            )
        })
        .collect::<Vec<_>>()
        .join(",\n    ")
}

fn pools_json(module: &ValidModule) -> String {
    let kinds = [
        PoolKind::SvgPath,
        PoolKind::Declaration,
        PoolKind::DeclarationList,
        PoolKind::StyleSheet,
        PoolKind::FontFace,
        PoolKind::Url,
    ];
    kinds
        .iter()
        .map(|kind| {
            let entries: Vec<_> = module.pools().iter().filter(|p| p.kind == *kind).collect();
            let units: usize = entries.iter().map(|p| module.string(p.string).len()).sum();
            format!(
                "\"{kind:?}\": {{\"entries\": {}, \"units\": {units}}}",
                entries.len()
            )
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn counts_json(stats: &PoolStats) -> String {
    [PoolCategory::SvgPaths, PoolCategory::Styles, PoolCategory::Resources]
        .iter()
        .map(|category| {
            let c = stats.get(*category);
            format!(
                "\"{category:?}\": {{\"candidates\": {}, \"candidate_units\": {}, \"pooled\": {}, \"pooled_units\": {}}}",
                c.candidates, c.candidate_units, c.pooled, c.pooled_units
            )
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn main() {
    let args = args();
    let test = read_trace(&args.test);
    if std::env::args().any(|a| a == "--assets") {
        for (path, len) in &test.assets {
            println!("{len:10} {path}");
        }
        return;
    }
    if let Some(batch) = args.dump {
        dump(&test, batch);
        return;
    }
    let train = args.train.as_deref().map(read_trace);
    let mut built = match (&args.module, &train) {
        (Some(path), _) => {
            let bytes = std::fs::read(path).expect("module file");
            Built {
                module: ValidModule::decode(&bytes).expect("valid module"),
                blocks: 0,
                rejected_templates: 0,
                rejected_pools: 0,
                scanned_paths: 0,
            }
        }
        (None, Some(train)) => build(train, &args),
        (None, None) => build(&test, &args),
    };
    if let Some(keep) = &args.keep_templates {
        let mut module = built.module.into_module();
        module.templates.retain(|t| keep.contains(&t.id));
        built.module = module.validate().expect("a subset validates");
    }
    if std::env::args().any(|a| a == "--opcodes") {
        let mut counts = std::collections::BTreeMap::new();
        walk(&test, |initial, records, _, _| {
            if !initial {
                for record in records {
                    *counts.entry(format!("{:?}", record.op)).or_insert(0usize) += 1;
                }
            }
        });
        eprintln!("opcodes {counts:?}");
        let (node, initial) = initial_batches(&test.document).expect("document.bin");
        let mut decoder = BatchDecoder::new(node).expect("node");
        for bytes in initial {
            decoder.validate(bytes).expect("initial").commit();
        }
        let snapshot = decoder.snapshot();
        eprintln!(
            "initial atoms {} slots {}",
            snapshot.atoms.len(),
            snapshot.slots.len()
        );
    }
    let mut selection_json = "null".to_owned();
    let mut inferred_module = None;
    if args.select {
        inferred_module = Some(built.module.clone());
        let train = train.as_ref().expect("--select replays the --train trace");
        let (module, report) = select(built.module, CostModel::default(), |plan, config| {
            replay(train, plan, config)
        })
        .expect("the selected module validates");
        built.module = module;
        selection_json = format!(
            "{{\"rounds\": {}, \"kept\": {:?}, \"dropped\": {:?}, \"train_templates\": [{}]}}",
            report.rounds,
            report.kept,
            report.dropped,
            template_stats_json(&report.stats)
        );
    }
    let module = built.module.clone();
    let module_bytes = module.encode();
    if let Some(out) = &args.module_out {
        std::fs::write(out, &module_bytes).expect("write module");
    }

    let (node, initial) = initial_batches(&test.document).expect("document.bin");
    let bench_for = |module: &ValidModule| {
        let compiled = CompiledModule::new(module.clone());
        Bench {
            node,
            initial: initial.iter().map(|b| b.to_vec()).collect(),
            batches: test.batches.clone(),
            plan: Plan::new(Arc::clone(&compiled)),
            pools: PoolIndex::new(module),
            compiled,
            compact: Vec::new(),
        }
    };
    let mut bench = bench_for(&module);
    let (report, compact, plan_stats) = shadow(&bench, args.pools, args.per_batch);
    bench.compact = compact;
    bench.check();
    // With --select, the module before selection, checked and measured on
    // the same trace.
    let inferred = inferred_module.map(|module| {
        let mut inferred = bench_for(&module);
        let (report, compact, _) = shadow(&inferred, args.pools, false);
        inferred.compact = compact;
        inferred.check();
        (inferred, report, module.templates().len())
    });
    // Each pool category on its own, for bytes.
    let categories: Vec<(PoolCategory, ShadowReport)> = [
        PoolCategory::SvgPaths,
        PoolCategory::Styles,
        PoolCategory::Resources,
    ]
    .into_iter()
    .filter(|c| args.pools.contains(*c))
    .map(|c| (c, shadow(&bench, PoolCategories::only(c), false).0))
    .collect();
    let none = shadow(&bench, PoolCategories::NONE, false).0;

    // Timed variants, interleaved and rotated each round.
    type Variant<'a> = (&'static str, Box<dyn Fn() -> u64 + 'a>);
    let bench = &bench;
    let mut variants: Vec<Variant> = vec![("plain_validate", Box::new(|| bench.plain()))];
    for (name, config) in configs() {
        variants.push((name, Box::new(move || bench.validate_with(config).0)));
    }
    variants.extend::<[Variant; 4]>([
        ("planned_matching_off", Box::new(|| bench.planned_off())),
        (
            "sender",
            Box::new(|| bench.sender(args.pools, PlanConfig::bytes_first()).0),
        ),
        (
            "sender_guarded",
            Box::new(|| {
                let config = PlanConfig {
                    capture: true,
                    ..PlanConfig::default()
                };
                bench.sender(args.pools, config).0
            }),
        ),
        (
            "sender_no_pools",
            Box::new(|| {
                bench
                    .sender(PoolCategories::NONE, PlanConfig::bytes_first())
                    .0
            }),
        ),
    ]);
    variants.extend::<[Variant; 3]>([
        ("receiver", Box::new(|| bench.receiver())),
        ("old_sender", Box::new(|| bench.old_sender())),
        ("old_receiver", Box::new(|| bench.old_receiver())),
    ]);
    if let Some((inferred, _, _)) = &inferred {
        for (name, config) in [
            ("inferred_validate", PlanConfig::default()),
            (
                "inferred_unguarded",
                PlanConfig {
                    costs: None,
                    ..PlanConfig::default()
                },
            ),
        ] {
            variants.push((name, Box::new(move || inferred.validate_with(config).0)));
        }
    }
    for (category, _) in &categories {
        let name: &'static str = match category {
            PoolCategory::SvgPaths => "sender_paths_only",
            PoolCategory::Styles => "sender_styles_only",
            PoolCategory::Resources => "sender_resources_only",
        };
        let only = PoolCategories::only(*category);
        variants.push((
            name,
            Box::new(move || bench.sender(only, PlanConfig::bytes_first()).0),
        ));
    }
    if let Some(only) = &args.variants {
        variants.retain(|(name, _)| only.split(',').any(|o| o == *name));
    }
    let mut samples: Vec<Vec<u64>> = vec![Vec::with_capacity(args.repeat); variants.len()];
    // One warm-up round.
    for (_, run) in &variants {
        run();
    }
    for round in 0..args.repeat {
        for k in 0..variants.len() {
            let index = (k + round) % variants.len();
            samples[index].push((variants[index].1)());
        }
    }
    let timings: Vec<String> = variants
        .iter()
        .zip(&samples)
        .map(|((name, _), values)| format!("\"{name}\": {}", timing(values)))
        .collect();
    let per_category: Vec<String> = categories
        .iter()
        .map(|(category, r)| {
            format!(
                "\"{category:?}\": {{\"compact_bytes\": {}, \"saved_vs_no_pools\": {}, \"pools\": {{{}}}}}",
                r.compact_bytes,
                none.compact_bytes as i64 - r.compact_bytes as i64,
                counts_json(&r.pools)
            )
        })
        .collect();
    let sender = report;
    // The counters of each planned configuration, and of the sender.
    let summary = bench.plan.summary();
    let mut plans = vec![format!(
        "\"summary\": {{\"templates\": {}, \"dispatched\": {}, \"duplicates\": {}, \"over_limit\": {}, \"max_candidates\": {}, \"max_compared\": {}, \"try_order\": {:?}}}",
        summary.templates,
        summary.dispatched,
        summary.duplicates,
        summary.over_limit,
        summary.max_candidates,
        summary.max_compared,
        bench.plan.try_order()
    )];
    for (name, config) in configs() {
        let (_, stats, templates) = bench.validate_with(config);
        plans.push(format!(
            "\"{name}\": {{\"stats\": {}, \"templates\": [{}]}}",
            stats_json(&stats),
            template_stats_json(&templates)
        ));
    }
    plans.push(format!("\"sender\": {}", stats_json(&plan_stats)));
    let guarded = shadow_with(bench, args.pools, true);
    plans.push(format!(
        "\"sender_guarded\": {{\"stats\": {}, \"compact_bytes\": {}, \"matched_records\": {}}}",
        stats_json(&guarded.2),
        guarded.0.compact_bytes,
        guarded.0.matched_records
    ));
    if let Some((inferred, report, templates)) = &inferred {
        let (_, guarded, _) = inferred.validate_with(PlanConfig::default());
        let (_, unguarded, _) = inferred.validate_with(PlanConfig {
            costs: None,
            ..PlanConfig::default()
        });
        plans.push(format!(
            "\"inferred\": {{\"templates\": {templates}, \"compact_bytes\": {}, \"matched_records\": {}, \"instances\": {}, \"validate\": {}, \"unguarded\": {}}}",
            report.compact_bytes,
            report.matched_records,
            report.instances,
            stats_json(&guarded),
            stats_json(&unguarded)
        ));
    }
    let plan_json = format!("{{\n    {}\n  }}", plans.join(",\n    "));
    println!(
        "{{\n  \"test\": {:?},\n  \"train\": {:?},\n  \"module\": {{\"bytes\": {}, \"templates\": {}, \"pools\": {{{}}}, \"train_blocks\": {}, \"rejected_templates\": {}, \"rejected_pool_entries\": {}, \"scanned_path_literals\": {}}},\n  \"templates\": [\n    {}\n  ],\n  \"trace\": {{\"batches\": {}, \"records\": {}, \"bytes\": {}, \"record_bytes\": {}}},\n  \"selection\": {},\n  \"plan\": {},\n  \"matched_records\": {},\n  \"instances\": {},\n  \"compact_bytes\": {},\n  \"compact_bytes_templates_only\": {},\n  \"compact_body_bytes\": {},\n  \"pools\": {{{}}},\n  \"pool_categories_alone\": {{{}}},\n  \"repeat\": {},\n  \"ns\": {{\n    {}\n  }}\n}}",
        args.test,
        args.train
            .as_deref()
            .or(args.module.as_deref())
            .unwrap_or(&args.test),
        module_bytes.len(),
        module.templates().len(),
        pools_json(&module),
        built.blocks,
        built.rejected_templates,
        built.rejected_pools,
        built.scanned_paths,
        templates_json(&module, &sender),
        sender.batches,
        sender.records,
        sender.original_bytes,
        sender.original_record_bytes,
        selection_json,
        plan_json,
        sender.matched_records,
        sender.instances,
        sender.compact_bytes,
        none.compact_bytes,
        sender.compact_body_bytes,
        counts_json(&sender.pools),
        per_category.join(", "),
        args.repeat,
        timings.join(",\n    "),
    );
}
