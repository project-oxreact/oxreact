// SPDX-License-Identifier: MIT
//! Optional live journal validation. Only the trusted host environment
//! selects a file. The DOM continues to submit ordinary, untrusted batches.
use super::{BatchDecoder, State};
use oxreact_journal::uiir::{CompiledModule, DocumentPlan, Plan, PlanConfig};
use oxreact_types::{
    pack::runtime_hooks::RuntimeHooks,
    uiir::{ValidModule, limits::MODULE_BYTES},
};
use std::{
    ffi::OsString,
    fs::{self, File},
    io::{Read, Write},
    path::Path,
    sync::{Arc, OnceLock},
};

const PLAN: &str = "OXREACT_UIIR_PLAN";
const STATS: &str = "OXREACT_UIIR_STATS";

struct Settings {
    plan: Arc<Plan>,
    report: bool,
}

fn read_plan(path: &Path) -> Result<Arc<Plan>, String> {
    // Reject pipes and devices before opening. Check the open handle too,
    // then bound the actual read even if the file grows after the stat.
    let check = |meta: fs::Metadata| {
        if !meta.is_file() {
            return Err("expected a regular file".to_owned());
        }
        if meta.len() > MODULE_BYTES as u64 {
            return Err(format!("plan exceeds {MODULE_BYTES} bytes"));
        }
        Ok(())
    };
    check(fs::metadata(path).map_err(super::message)?)?;
    let file = File::open(path).map_err(super::message)?;
    check(file.metadata().map_err(super::message)?)?;
    let mut bytes = Vec::new();
    file.take(MODULE_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(super::message)?;
    let module = ValidModule::decode(&bytes).map_err(super::message)?;
    if module.templates().is_empty() {
        return Err("plan has no journal templates".into());
    }
    Ok(Plan::new(CompiledModule::new(module)))
}

fn settings(
    hooks: RuntimeHooks,
    env: impl Fn(&str) -> Option<OsString>,
) -> Result<Option<Settings>, String> {
    // Same executable policy as --trace. A sealed app must not even inspect
    // these variables, including when using a developer-capable template.
    if !matches!(hooks, RuntimeHooks::Template | RuntimeHooks::Enabled) {
        return Ok(None);
    }
    let Some(path) = env(PLAN) else {
        return Ok(None);
    };
    let path = Path::new(&path);
    let plan = read_plan(path).map_err(|e| format!("{PLAN} {path:?}: {e}"))?;
    Ok(Some(Settings {
        plan,
        report: env(STATS).is_some_and(|v| v == "1"),
    }))
}

pub(super) fn install(decoder: &mut BatchDecoder) -> Result<Option<Report>, String> {
    // Resolve the host input once, before app code. Subsequent documents
    // reuse the immutable plan, never bindings, scratch space or probation.
    static STARTUP: OnceLock<Result<Option<Settings>, String>> = OnceLock::new();
    let config = STARTUP
        .get_or_init(|| settings(RuntimeHooks::current(), |key| std::env::var_os(key)))
        .as_ref()
        .map_err(Clone::clone)?;
    let Some(config) = config else {
        return Ok(None);
    };
    decoder.install_plan(DocumentPlan::new(
        config.plan.clone(),
        PlanConfig::default(),
    ));
    Ok(config.report.then(Report::default))
}

pub(super) fn child_decoder(mut decoder: BatchDecoder, parent: &BatchDecoder) -> BatchDecoder {
    if let Some(plan) = parent.plan() {
        decoder.install_plan(DocumentPlan::new(plan.plan().clone(), plan.config()));
    }
    decoder
}

// PlanStats counts validation work, including attempts that might subsequently
// fail resource checks. Count acknowledgements separately, only after commit.
#[derive(Default)]
pub(super) struct Report {
    batches: u64,
    records: u64,
}

impl Report {
    pub(super) fn committed(&mut self, records: u32) {
        self.batches += 1;
        self.records += u64::from(records);
    }
}

impl State {
    pub(super) fn finish_plan(&mut self) {
        // Detach may precede drop by an arbitrary time when old JS methods
        // retain a generation. Release the binding and report exactly once.
        let Some(plan) = self.decoder.take_plan() else {
            return;
        };
        let Some(committed) = self.uiir_report.take() else {
            return;
        };
        let stats = plan.stats();
        let event = serde_json::json!({
            "document": self.frame.id.0,
            "batches": stats.batches,
            "planned_batches": stats.planned_batches,
            "records": stats.records,
            "matched_records": stats.matched_records,
            "instances": stats.instances,
            "attempts": stats.attempts,
            "screened": stats.screened,
            "refuted": stats.refuted,
            "disabled": stats.disabled,
            "committed_batches": committed.batches,
            "committed_records": committed.records,
        });
        // A closed diagnostics pipe must not panic while dropping a document.
        let _ = writeln!(std::io::stderr().lock(), "{STATS} {event}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bridge::tests::document;
    use oxreact_journal::BatchWriter;
    use oxreact_types::{journal::Opcode, realm::DocumentHost};

    const ROWS: &str = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/aot/uiir/virtual-list-rows.uiir"
    );

    #[test]
    fn sealed_policy_cannot_consult_environment_or_open_a_file() {
        let disabled = settings(RuntimeHooks::Disabled, |_| panic!("consulted environment"));
        assert!(disabled.unwrap().is_none());
        for policy in [RuntimeHooks::Template, RuntimeHooks::Enabled] {
            let absent = settings(policy, |key| {
                assert_eq!(key, PLAN);
                None
            });
            assert!(absent.unwrap().is_none());
            for flag in [None, Some("0"), Some("1")] {
                let config = settings(policy, |key| match key {
                    PLAN => Some(ROWS.into()),
                    STATS => flag.map(Into::into),
                    _ => panic!("unexpected key"),
                })
                .unwrap()
                .unwrap();
                assert_eq!(config.report, flag == Some("1"));
                assert!(config.plan.shortest() > 0);
            }
        }
    }

    #[test]
    fn bad_host_input_fails_before_any_decoder_gets_a_plan() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rows.uiir");
        let failure = |path: &Path| {
            let err = settings(RuntimeHooks::Enabled, |_| Some(path.into()))
                .err()
                .unwrap();
            assert!(err.contains(PLAN));
            err
        };
        assert!(failure(dir.path()).contains("regular file"));
        assert!(failure(&path).contains("rows.uiir"));
        let file = File::create(&path).unwrap();
        file.set_len(MODULE_BYTES as u64 + 1).unwrap();
        drop(file);
        assert!(failure(&path).contains("exceeds"));
        let mut bytes = fs::read(ROWS).unwrap();
        bytes.pop();
        fs::write(&path, bytes).unwrap();
        assert!(failure(&path).contains("invalid UIIR module"));
        let empty = oxreact_types::uiir::Module::default().validate().unwrap();
        fs::write(&path, empty.encode()).unwrap();
        assert!(failure(&path).contains("no journal templates"));
    }

    #[test]
    fn failed_resource_ack_and_navigation_keep_validation_document_local() {
        let doc = document(None);
        let plan = read_plan(Path::new(ROWS)).unwrap();
        let bridge = doc.bridge();
        let root = bridge.with_snapshot(|_, mirror| mirror.document());
        let snapshot = {
            let mut s = bridge.0.borrow_mut();
            s.decoder
                .install_plan(DocumentPlan::new(plan.clone(), PlanConfig::default()));
            s.uiir_report = Some(Report::default());
            s.decoder.snapshot()
        };
        let mut writer = BatchWriter::new();
        // Validation proposes a real slot allocation before resource staging
        // fails. The next DOM write must still be able to allocate that slot.
        let fresh = oxreact_types::NodeId::new(snapshot.slots.last().unwrap().0 + 1, 0).unwrap();
        writer
            .record(Opcode::CreateText, 0, fresh.raw(), "pending", 0u32)
            .unwrap();
        writer
            .record(Opcode::CanvasSubmit, 0, root.raw(), 9u32, 1u32)
            .unwrap();
        let bytes = writer.finish();
        let error = bridge.clone().flush(&bytes[0]).unwrap_err();
        assert_eq!(error.message, "missing staged buffer 9");
        {
            let s = bridge.0.borrow();
            assert_eq!(s.decoder.snapshot(), snapshot);
            assert_eq!(s.decoder.plan().unwrap().stats().records, 2);
            assert_eq!(s.uiir_report.as_ref().unwrap().records, 0);
        }
        doc.eval(
            r#"
            globalThis.owner=document.body.appendChild(document.createElement('iframe'));
            owner.contentDocument.body.innerHTML='<p>first</p>';
            "#,
        )
        .unwrap();
        doc.frame().unwrap();
        let child = || {
            bridge
                .0
                .borrow()
                .frame
                .children
                .values()
                .next()
                .unwrap()
                .clone()
        };
        let old = child();
        {
            let s = old.0.borrow();
            let binding = s.decoder.plan().unwrap();
            assert!(Arc::ptr_eq(binding.plan(), &plan));
            assert!(binding.stats().records > 0);
            assert_eq!(
                s.uiir_report.as_ref().unwrap().records,
                binding.stats().records
            );
        }
        doc.eval("owner.srcdoc='<div>replacement</div>'").unwrap();
        doc.frame().unwrap();
        let new = child();
        assert_ne!(new.document_id(), old.document_id());
        assert!(old.0.borrow().decoder.plan().is_none());
        assert!(old.0.borrow().uiir_report.is_none());
        assert!(Arc::ptr_eq(
            new.0.borrow().decoder.plan().unwrap().plan(),
            &plan
        ));
        assert!(bridge.0.borrow().uiir_report.as_ref().unwrap().records > 0);
        doc.shutdown().unwrap();
    }
}
