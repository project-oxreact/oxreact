// SPDX-License-Identifier: MIT
//! Local-only whole-root experiment. Keep the original React input intact
//! until both the document and the component qualify.

use super::*;
use crate::{build::BuildOptions, config::ProjectConfig};
use oxreact_roots::compiler::app;
use tempfile::TempDir;

#[derive(Debug)]
pub(crate) struct Decision {
    // Keep the directory private and alive through the last pack read.
    prepared: Option<TempDir>,
    report: Value,
}

impl Decision {
    pub(crate) fn web_dir(&self) -> Option<PathBuf> {
        self.prepared.as_ref().map(|dir| dir.path().join("web"))
    }

    pub(crate) fn record(&self, plan: &mut BuildPlan) {
        plan.report["passes"]["compiledRoots"] = json!(self.prepared.is_some());
        plan.report["compiledRoots"] = self.report.clone();
        plan.roots = self.prepared.is_some();
    }
}

pub(crate) fn decide(
    project: &ProjectConfig,
    options: &BuildOptions,
) -> Result<Decision, CliError> {
    let fallback = |reason| Decision {
        prepared: None,
        report: json!({"eligible": false, "reasons":[{"code": reason}]}),
    };
    if !project
        .dir
        .join(app::DECLARATION)
        .try_exists()
        .map_err(|source| CliError::Io {
            path: project.dir.join(app::DECLARATION),
            source,
        })?
    {
        return Ok(fallback("not-declared"));
    }
    // A web build override or an Oxreact config can introduce additional
    // executable inputs and native services outside the source proof.
    if project.config_path.is_some()
        || options.dist_dir.is_some()
        || !options.developer_hooks
        || options.include_sourcemaps
        || !options.no_installer
    {
        return Ok(fallback("requires-compatibility-host"));
    }
    let dir = tempfile::Builder::new()
        .prefix("oxreact-roots-")
        .tempdir()
        .map_err(|source| CliError::Io {
            path: env::temp_dir(),
            source,
        })?;
    let report = app::build(&project.dir, &dir.path().join("web")).map_err(CliError::Usage)?;
    Ok(Decision {
        prepared: report.eligible.then_some(dir),
        report: serde_json::to_value(report)?,
    })
}

pub(crate) fn runtime() -> Result<PathBuf, CliError> {
    let path = match env::var_os("OXREACT_ROOTS_BIN") {
        Some(path) => path.into(),
        None => env::current_exe()
            .map_err(|source| CliError::Io {
                path: ".".into(),
                source,
            })?
            .with_file_name(format!("oxreact-roots-app{}", env::consts::EXE_SUFFIX)),
    };
    if !path.is_file() {
        return Err(CliError::Usage(format!(
            "build oxreact-roots-app without default features or set OXREACT_ROOTS_BIN (missing {})",
            path.display()
        )));
    }
    Ok(path)
}

pub(super) fn verify(bytes: &[u8]) -> Result<(), CliError> {
    let file = target_image(bytes)?;
    let marker = oxreact_roots::ir::APP_ABI;
    if file.sections().any(|section| {
        matches!(
            section.kind(),
            SectionKind::ReadOnlyData | SectionKind::ReadOnlyString
        ) && section
            .data()
            .is_ok_and(|data| memchr::memmem::find(data, marker).is_some())
    }) && !crate::runtime_hooks::supports_lazy_pack(bytes)
    {
        return Ok(());
    }
    Err(CliError::Usage(
        "incompatible compiled-root runtime template".into(),
    ))
}
