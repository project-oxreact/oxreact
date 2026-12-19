// SPDX-License-Identifier: MIT
//! UIIR template matching for React-owned roots (roadmap M6), shadow only.
//!
//! React keeps ownership of every root and still creates every DOM node.
//! At a journal flush the shadow looks for runs of records that exactly
//! match a template from a validated [`oxreact_types::uiir`] module, encodes
//! each run as a template index plus the instance's live node ids and
//! operands, expands that encoding back into ordinary records, and checks
//! that the expansion validates and equals the original. The mirror always
//! receives the original batch: there is no mode that applies an expansion.
//!
//! Matching never crosses a batch, so it never crosses a flush, a forced
//! read (which flushes), or a document (each document has its own session).
//! A record that is not one of the template opcodes, including DEFINE_ATOM,
//! ends any candidate run, and callers that know of a reentrant callback
//! inside one flush pass its record index as a barrier.

mod compact;
mod infer;
mod matcher;
mod plan;
mod pools;
mod select;
mod shadow;

pub(crate) use compact::expand_into;
pub use compact::{
    COMPACT_HEADER_SIZE, COMPACT_MAGIC, COMPACT_VERSION, CompactBatchError, CompactError,
    encode as encode_compact, expand_to_batch, template_opcode,
};
pub use infer::{InferConfig, Inference};
pub use matcher::{
    AtomBinding, CompiledModule, Divergence as RecordDivergence, ExpandError, Expanded, Matcher,
    Matches, Segment, Word, compare, expand, string_operands,
};
pub use plan::{
    CostModel, DocumentPlan, MAX_CANDIDATES, Plan, PlanConfig, PlanStats, PlanSummary,
    TemplateStats,
};
pub use pools::{
    AtomText, MIN_UNITS as POOL_MIN_UNITS, PoolCandidate, PoolCategories, PoolCounts, PoolIndex,
    PoolScratch, PoolStats, PoolTrainer, RejectedEntry, add_pools, pool_operand, scan_svg_paths,
};
pub use select::{
    MAX_SELECTION_ROUNDS, SelectionReport, add_template_stats, replay_config, select,
};
pub use shadow::{
    BatchOutcome, Divergence, ShadowConfig, ShadowFileError, ShadowMode, ShadowReport,
    ShadowSession, ShadowTap, Stop, initial_batches, same_records, shadow_tap_file,
};
