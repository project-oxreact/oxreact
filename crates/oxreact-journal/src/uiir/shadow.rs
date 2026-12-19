// SPDX-License-Identifier: MIT
//! The shadow path: match templates in real journal flushes, encode the
//! compact transport, expand it again and check that the expansion validates
//! and equals the original records. The batch the mirror receives is never
//! changed.

use std::collections::HashMap;
use std::io::Read;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use oxreact_types::journal::Record;
use oxreact_types::pack::{
    BATCH_DIR_ENTRY_SIZE, BatchDirEntry, DOCUMENT_HEADER_SIZE, DOCUMENT_PATH, DocumentHeader,
};
use oxreact_types::{DocumentId, NodeId};

use super::compact;
use super::matcher::{CompiledModule, string_operands};
use super::plan::{DocumentPlan, Plan, PlanConfig, PlanStats};
use super::pools::{PoolCategories, PoolIndex, PoolScratch, PoolStats};
use crate::{BatchDecoder, JournalError, JournalTap, StringTable, TapError, TapEvent, TapReader};

/// Whether the shadow runs. Off is the default; there is no mode that
/// changes what the mirror receives.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ShadowMode {
    #[default]
    Off,
    /// Match, encode, expand and compare every flush.
    Compare,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShadowConfig {
    pub mode: ShadowMode,
    /// Divergences kept in the report; matching stops at the first one.
    pub max_divergences: usize,
    /// Pool categories the sender may name instead of sending their text.
    pub pools: PoolCategories,
    /// Run the sender's planned validation under the default cost guard,
    /// which may retire templates and so send more bytes.
    pub cost_guard: bool,
}

impl Default for ShadowConfig {
    fn default() -> Self {
        Self {
            mode: ShadowMode::Off,
            max_divergences: 8,
            pools: PoolCategories::NONE,
            cost_guard: false,
        }
    }
}

/// Why a session stopped matching.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Stop {
    /// The original batch did not validate, so the shadow state is unknown.
    Invalid(String),
    /// Expansion failed or differed from the original.
    Diverged(Divergence),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Divergence {
    pub batch: u64,
    /// The first differing record of the batch, when the records differ.
    pub record: Option<usize>,
    pub reason: String,
}

/// Totals for one document. Times are wall-clock nanoseconds on the
/// thread that delivered the flushes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ShadowReport {
    pub batches: u64,
    pub records: u64,
    pub matched_records: u64,
    pub instances: u64,
    /// Instances per template index.
    pub per_template: Vec<u64>,
    pub original_bytes: u64,
    pub original_record_bytes: u64,
    pub compact_bytes: u64,
    pub compact_body_bytes: u64,
    pub expanded_bytes: u64,
    /// Pool candidates and strings sent by reference, per category.
    pub pools: PoolStats,
    /// The sender's planned validation, which also finds the instances.
    pub validate_ns: u64,
    /// Collecting the records for the encoder and finding pooled strings.
    pub match_ns: u64,
    pub encode_ns: u64,
    pub expand_ns: u64,
    /// Validating the expansion and comparing it with the original.
    pub compare_ns: u64,
    pub divergences: Vec<Divergence>,
    pub stopped: Option<Stop>,
}

/// What one flush produced.
#[derive(Debug, Default)]
pub struct BatchOutcome {
    pub compact: Vec<u8>,
    /// The ordinary batch rebuilt from `compact`.
    pub expanded: Vec<u8>,
    pub instances: usize,
    pub matched_records: usize,
}

/// The shadow for one document: a sender whose decoder validates with a
/// capturing plan and encodes the compact transport, and a receiver whose
/// decoder instantiates and validates it.
#[derive(Debug)]
pub struct ShadowSession {
    module: Arc<CompiledModule>,
    config: ShadowConfig,
    decoder: BatchDecoder,
    receiver: BatchDecoder,
    buffer: Vec<u8>,
    pools: PoolIndex,
    pool_scratch: PoolScratch,
    pooled: Vec<(u32, u32)>,
    report: ShadowReport,
}

impl ShadowSession {
    /// Seeds both sides with the document's initial batches from
    /// `document.bin`, which the mirror applied before any flush.
    pub fn new(
        module: Arc<CompiledModule>,
        config: ShadowConfig,
        document: NodeId,
        initial: &[&[u8]],
    ) -> Result<Self, JournalError> {
        let mut decoder = BatchDecoder::new(document)?;
        let mut receiver = BatchDecoder::new(document)?;
        for bytes in initial {
            decoder.validate(bytes)?.commit();
            receiver.validate(bytes)?.commit();
        }
        let plan = Plan::new(Arc::clone(&module));
        // The shadow measures bytes: by default its sender tries every
        // template and never switches itself off.
        let sender = if config.cost_guard {
            PlanConfig {
                capture: true,
                ..PlanConfig::default()
            }
        } else {
            PlanConfig::bytes_first()
        };
        decoder.install_plan(DocumentPlan::new(Arc::clone(&plan), sender));
        receiver.install_plan(DocumentPlan::new(plan, PlanConfig::default()));
        Ok(Self {
            decoder,
            receiver,
            buffer: Vec::new(),
            pools: PoolIndex::new(module.module()),
            pool_scratch: PoolScratch::default(),
            pooled: Vec::new(),
            report: ShadowReport {
                per_template: vec![0; module.template_count()],
                ..ShadowReport::default()
            },
            module,
            config,
        })
    }

    pub fn report(&self) -> &ShadowReport {
        &self.report
    }

    pub fn matching(&self) -> bool {
        self.config.mode == ShadowMode::Compare && self.report.stopped.is_none()
    }

    /// Shadows one flush. Returns `None` when the shadow is off or stopped.
    pub fn batch(&mut self, bytes: &[u8]) -> Option<BatchOutcome> {
        self.batch_with_barriers(bytes, &[])
    }

    /// As [`Self::batch`], with record indices no instance may straddle,
    /// for a caller that knows of a forced read or reentrant callback
    /// inside one flush.
    pub fn batch_with_barriers(
        &mut self,
        bytes: &[u8],
        barriers: &[usize],
    ) -> Option<BatchOutcome> {
        if !self.matching() {
            return None;
        }
        let batch = self.report.batches;
        let started = Instant::now();
        if let Some(plan) = self.decoder.plan_mut() {
            plan.set_barriers(barriers);
        }
        let decoded = match self.decoder.validate(bytes) {
            Ok(decoded) => decoded,
            Err(error) => {
                self.report.stopped = Some(Stop::Invalid(error.to_string()));
                return None;
            }
        };
        let validated = Instant::now();
        let records: Vec<Record> = decoded.records().collect();
        let strings = decoded.strings();
        let matches = decoded.plan().expect("installed").matches();
        let atom = |id: u32| decoded.atom(id).map(|atom| (atom.kind, &*atom.text));
        let mut pool_stats = PoolStats::default();
        self.pools.assign(
            &records,
            strings,
            &atom,
            self.config.pools,
            &mut self.pool_scratch,
            &mut pool_stats,
            &mut self.pooled,
        );
        let collected = Instant::now();
        let compact = compact::encode(&self.module, &records, strings, matches, &self.pooled);
        let encoded = Instant::now();
        let received = self.receiver.validate_compact(&compact, &mut self.buffer);
        let expanded_at = Instant::now();
        let result = received
            .map_err(|error| (None, format!("compact batch was refused: {error}")))
            .and_then(|check| {
                let other: Vec<Record> = check.records().collect();
                same_records(&other, check.strings(), &records, strings)
                    .map_err(|record| (Some(record), "expanded record differs".to_owned()))?;
                check.commit();
                Ok(())
            });
        let compared = Instant::now();
        let nanos = |from: Instant, to: Instant| to.duration_since(from).as_nanos() as u64;
        let (instances, matched_records) = (matches.instances, matches.matched_records);
        let report = &mut self.report;
        report.validate_ns += nanos(started, validated);
        report.match_ns += nanos(validated, collected);
        report.encode_ns += nanos(collected, encoded);
        report.expand_ns += nanos(encoded, expanded_at);
        report.compare_ns += nanos(expanded_at, compared);
        match result {
            Ok(()) => {
                for segment in &matches.segments {
                    if let super::Segment::Instance { template, .. } = segment {
                        report.per_template[*template as usize] += 1;
                    }
                }
                // The original stream is acknowledged whatever the shadow found.
                decoded.commit();
                report.batches += 1;
                report.records += records.len() as u64;
                report.matched_records += matched_records as u64;
                report.instances += instances as u64;
                report.original_bytes += bytes.len() as u64;
                report.original_record_bytes += (records.len() * 16) as u64;
                report.compact_bytes += compact.len() as u64;
                report.compact_body_bytes +=
                    u32::from_le_bytes(compact[8..12].try_into().expect("compact header")) as u64;
                report.expanded_bytes += self.buffer.len() as u64;
                report.pools.add(&pool_stats);
                Some(BatchOutcome {
                    compact,
                    expanded: self.buffer.clone(),
                    instances,
                    matched_records,
                })
            }
            Err((record, reason)) => {
                decoded.commit();
                let divergence = Divergence {
                    batch,
                    record,
                    reason,
                };
                if report.divergences.len() < self.config.max_divergences {
                    report.divergences.push(divergence.clone());
                }
                report.stopped = Some(Stop::Diverged(divergence));
                None
            }
        }
    }

    /// The sending side's planned validation counters.
    pub fn sender_stats(&self) -> Option<PlanStats> {
        self.decoder.plan().map(DocumentPlan::stats)
    }

    /// The receiving side's planned validation counters.
    pub fn receiver_stats(&self) -> Option<PlanStats> {
        self.receiver.plan().map(DocumentPlan::stats)
    }
}

/// Compares two record lists, resolving string operands to their text.
/// Returns the index of the first record that differs.
pub fn same_records(
    a: &[Record],
    a_strings: StringTable<'_>,
    b: &[Record],
    b_strings: StringTable<'_>,
) -> Result<(), usize> {
    for (index, (x, y)) in a.iter().zip(b).enumerate() {
        if x.op != y.op || x.flags != y.flags {
            return Err(index);
        }
        let strings = string_operands(x);
        for (i, (p, q)) in [x.a, x.b, x.c].into_iter().zip([y.a, y.b, y.c]).enumerate() {
            let same = if strings[i] {
                match (a_strings.get(p), b_strings.get(q)) {
                    (Some(p), Some(q)) => p.units().eq(q.units()),
                    _ => false,
                }
            } else {
                p == q
            };
            if !same {
                return Err(index);
            }
        }
    }
    if a.len() == b.len() {
        Ok(())
    } else {
        Err(a.len().min(b.len()))
    }
}

/// The document node and initial batches of a `document.bin`.
pub fn initial_batches(document: &[u8]) -> Result<(NodeId, Vec<&[u8]>), &'static str> {
    let header = document
        .first_chunk::<DOCUMENT_HEADER_SIZE>()
        .ok_or("document header")?;
    let header = DocumentHeader::decode(header).map_err(|_| "document header")?;
    let range = |offset: u64, len: u64| -> Result<&[u8], &'static str> {
        let start = usize::try_from(offset).map_err(|_| "document range")?;
        let len = usize::try_from(len).map_err(|_| "document range")?;
        let end = start.checked_add(len).ok_or("document range")?;
        if start < DOCUMENT_HEADER_SIZE {
            return Err("document range");
        }
        document.get(start..end).ok_or("document range")
    };
    let directory = range(
        header.batch_dir_offset,
        u64::from(header.batch_count) * BATCH_DIR_ENTRY_SIZE as u64,
    )?;
    let mut batches = Vec::with_capacity(header.batch_count as usize);
    for entry in directory.as_chunks::<BATCH_DIR_ENTRY_SIZE>().0 {
        let entry = BatchDirEntry::decode(entry);
        batches.push(range(entry.offset, entry.len)?);
    }
    Ok((header.document_node_id, batches))
}

struct TapState {
    module: Arc<CompiledModule>,
    config: ShadowConfig,
    document: Option<(NodeId, Vec<Vec<u8>>)>,
    sessions: HashMap<u64, Option<ShadowSession>>,
}

impl TapState {
    fn batch(&mut self, document: DocumentId, bytes: &[u8]) {
        let session = self.sessions.entry(document.0).or_insert_with(|| {
            let (node, initial) = match (&self.document, document == DocumentId::ROOT) {
                (Some((node, initial)), true) => {
                    (*node, initial.iter().map(Vec::as_slice).collect())
                }
                _ => (NodeId::NONE, Vec::new()),
            };
            ShadowSession::new(Arc::clone(&self.module), self.config, node, &initial).ok()
        });
        if let Some(session) = session {
            session.batch(bytes);
        }
    }
}

/// A [`JournalTap`] that shadows every real flush and forwards everything
/// unchanged to an optional inner tap. Install it only behind an explicit
/// opt-in: with [`ShadowMode::Off`] it does no work besides forwarding.
pub struct ShadowTap {
    inner: Option<Arc<dyn JournalTap>>,
    state: Mutex<TapState>,
}

impl std::fmt::Debug for ShadowTap {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ShadowTap")
            .field("inner", &self.inner.is_some())
            .finish_non_exhaustive()
    }
}

impl ShadowTap {
    /// `document` is the pack's `document.bin`, which seeds the root document.
    pub fn new(
        module: Arc<CompiledModule>,
        config: ShadowConfig,
        document: Option<&[u8]>,
        inner: Option<Arc<dyn JournalTap>>,
    ) -> Result<Self, &'static str> {
        let document = document
            .map(|bytes| {
                initial_batches(bytes).map(|(node, batches)| {
                    (node, batches.into_iter().map(<[u8]>::to_vec).collect())
                })
            })
            .transpose()?;
        Ok(Self {
            inner,
            state: Mutex::new(TapState {
                module,
                config,
                document,
                sessions: HashMap::new(),
            }),
        })
    }

    /// Reports per document id. A document whose seed failed is `None`.
    pub fn reports(&self) -> Vec<(u64, Option<ShadowReport>)> {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let mut reports: Vec<_> = state
            .sessions
            .iter()
            .map(|(id, session)| (*id, session.as_ref().map(|s| s.report().clone())))
            .collect();
        reports.sort_by_key(|(id, _)| *id);
        reports
    }
}

impl JournalTap for ShadowTap {
    fn batch(&self, document: DocumentId, bytes: &[u8], staged: &[(u32, &[u8])]) {
        if let Some(inner) = &self.inner {
            inner.batch(document, bytes, staged);
        }
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.config.mode == ShadowMode::Off {
            return;
        }
        state.batch(document, bytes);
    }

    fn frame(&self, frame: crate::TapFrame) {
        if let Some(inner) = &self.inner {
            inner.frame(frame);
        }
    }

    fn note(&self, flags: u32) {
        if let Some(inner) = &self.inner {
            inner.note(flags);
        }
    }
}

/// Errors from [`shadow_tap_file`].
#[derive(Debug)]
pub enum ShadowFileError {
    Tap(TapError),
    Document(&'static str),
    Journal(JournalError),
}

/// Shadows the root document of a recorded session, calling `each` with every
/// flush and what the shadow made of it.
pub fn shadow_tap_file(
    input: impl Read,
    module: Arc<CompiledModule>,
    config: ShadowConfig,
    mut each: impl FnMut(&[u8], Option<&BatchOutcome>),
) -> Result<ShadowReport, ShadowFileError> {
    let mut reader = TapReader::new(input).map_err(ShadowFileError::Tap)?;
    let mut document = None;
    let mut session = None;
    while let Some(event) = reader.next_event().map_err(ShadowFileError::Tap)? {
        match event {
            TapEvent::Asset(asset) if asset.path == DOCUMENT_PATH => document = Some(asset.bytes),
            TapEvent::Batch(batch) if batch.document == DocumentId::ROOT.0 => {
                if session.is_none() {
                    let bytes = document
                        .as_deref()
                        .ok_or(ShadowFileError::Document("no document.bin"))?;
                    let (node, initial) =
                        initial_batches(bytes).map_err(ShadowFileError::Document)?;
                    session = Some(
                        ShadowSession::new(Arc::clone(&module), config, node, &initial)
                            .map_err(ShadowFileError::Journal)?,
                    );
                }
                let session = session.as_mut().expect("created above");
                let outcome = session.batch(&batch.bytes);
                each(&batch.bytes, outcome.as_ref());
            }
            _ => {}
        }
    }
    Ok(session
        .map(|session| session.report().clone())
        .unwrap_or_default())
}
