// SPDX-License-Identifier: MIT
//! Projection of the optimizer's internal data onto a bounded explain report.
//! Raw literals, binding names and parser messages can contain application data.

use std::collections::BTreeMap;
use std::time::Instant;

use serde_json::{Value, json};

use crate::{Kind, precalculate};

#[derive(Default)]
pub(super) struct Precalculation {
    modules: BTreeMap<String, Value>,
    pub elapsed_us: u128,
}

impl Precalculation {
    pub fn observe(&mut self, id: &str, source: &str, kind: Kind) -> Result<(), String> {
        if self.modules.contains_key(id) {
            return Ok(());
        }
        let start = Instant::now();
        let source_type = match kind {
            Kind::Classic
            | Kind::DynamicScript
            | Kind::ImportScripts
            | Kind::Prelude
            | Kind::ScriptPreload => precalculate::SourceKind::Script,
            Kind::Worker | Kind::ModuleWorker => precalculate::SourceKind::Unambiguous,
            _ => precalculate::SourceKind::Module,
        };
        let options = precalculate::Options {
            source_type,
            ..Default::default()
        };
        let raw = serde_json::to_value(precalculate::analyze_with(source, &options))
            .map_err(|e| e.to_string())?;
        self.modules.insert(id.to_owned(), raw);
        self.elapsed_us += start.elapsed().as_micros();
        Ok(())
    }

    pub fn finish(mut self) -> Value {
        let totals = precalculate::aggregate(self.modules.values());
        for raw in self.modules.values_mut() {
            let count = |key: &str| raw[key].as_array().map_or(0, Vec::len);
            let folds: Vec<_> = raw["folds"]
                .as_array()
                .into_iter()
                .flatten()
                .take(64)
                .map(|fold| {
                    json!({
                        "line":fold["line"], "column":fold["column"], "kind":fold["kind"],
                        "start":fold["start"], "end":fold["end"], "rewritable":fold["rewritable"], "keep":fold["keep"],
                        "originalBytes":fold["originalBytes"], "literalBytes":fold["literalBytes"]
                    })
                })
                .collect();
            *raw = json!({
                "schema":raw["schema"], "sourceType":raw["sourceType"], "parsed":raw["parsed"],
                "digest":raw["digest"], "sourceDigest":raw["sourceDigest"], "parseErrors":raw["parseErrors"],
                "constants":count("constants"), "folds":count("folds"), "branches":count("branches"),
                "foldSamples":folds, "dynamic":raw["dynamic"], "bytes":raw["bytes"],
                "budgetExhausted":raw["budgetExhausted"]
            });
        }
        json!({"mode":"report-only","rewrites":0,"totals":totals,"modules":self.modules})
    }
}
