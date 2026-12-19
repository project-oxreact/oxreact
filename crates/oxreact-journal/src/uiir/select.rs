// SPDX-License-Identifier: MIT
//! Build-time template selection (roadmap M6): keep the templates that paid
//! for themselves when training journals were validated with the plan.
//!
//! A template inferred from a trace can still cost more than it saves: a
//! common first record (a `div`, an SVG `path`) makes every such record try
//! it, and a longer template may cover its instances. [`select`] replays the
//! training journals with every template tried and never retired, weighs
//! each template's attempts, checks and proofs with a [`CostModel`], and
//! drops those whose net is not positive. Dropping one template can let
//! another match where it used to, so the replay repeats on the smaller
//! module until nothing changes. The result depends only on the module, the
//! journals and the weights.

use std::sync::Arc;

use oxreact_types::uiir::{UiirError, ValidModule};

use super::matcher::CompiledModule;
use super::plan::{CostModel, Plan, PlanConfig, TemplateStats};

/// The most replays [`select`] runs before it keeps what it has.
pub const MAX_SELECTION_ROUNDS: usize = 8;

/// What [`select`] did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SelectionReport {
    /// Template ids kept and dropped, in module order.
    pub kept: Vec<u32>,
    pub dropped: Vec<u32>,
    /// Replays run.
    pub rounds: usize,
    /// Each kept template's counters in the last replay, in module order.
    pub stats: Vec<TemplateStats>,
}

/// The configuration of a training replay: no capture, every template tried
/// for the whole journal, and every event weighed with `costs`.
pub fn replay_config(costs: CostModel) -> PlanConfig {
    PlanConfig {
        probation_records: u64::MAX,
        min_matched_percent: 0,
        capture: false,
        costs: Some(CostModel {
            template_allowance: u32::MAX,
            document_allowance: u32::MAX,
            ..costs
        }),
    }
}

/// Keeps the templates of `module` whose net, over every journal `replay`
/// validates, is positive. `replay` validates the training journals with a
/// fresh `DocumentPlan` per document for the plan and configuration it is
/// given, and returns the per-template counters summed over documents, in
/// module order.
pub fn select(
    module: ValidModule,
    costs: CostModel,
    mut replay: impl FnMut(Arc<Plan>, PlanConfig) -> Vec<TemplateStats>,
) -> Result<(ValidModule, SelectionReport), UiirError> {
    let config = replay_config(costs);
    let mut current = module;
    let mut report = SelectionReport::default();
    loop {
        let plan = Plan::new(CompiledModule::new(current.clone()));
        let stats = replay(plan, config);
        assert_eq!(
            stats.len(),
            current.templates().len(),
            "one entry per template"
        );
        report.rounds += 1;
        let keep: Vec<bool> = stats.iter().map(|s| s.net_units > 0).collect();
        if keep.iter().all(|&k| k) || report.rounds == MAX_SELECTION_ROUNDS {
            report.kept = current.templates().iter().map(|t| t.id).collect();
            report.stats = stats;
            return Ok((current, report));
        }
        let mut module = current.into_module();
        let mut index = 0;
        module.templates.retain(|template| {
            let kept = keep[index];
            index += 1;
            if !kept {
                report.dropped.push(template.id);
            }
            kept
        });
        current = module.validate()?;
    }
}

/// Sums per-template counters of several documents.
pub fn add_template_stats(
    total: &mut Vec<TemplateStats>,
    more: impl Iterator<Item = TemplateStats>,
) {
    for (index, stats) in more.enumerate() {
        if total.len() <= index {
            total.push(TemplateStats::default());
        }
        let sum = &mut total[index];
        sum.attempts += stats.attempts;
        sum.screened += stats.screened;
        sum.refuted += stats.refuted;
        sum.instances += stats.instances;
        sum.net_units += stats.net_units;
        sum.retired |= stats.retired;
    }
}
