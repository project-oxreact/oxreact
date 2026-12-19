// SPDX-License-Identifier: MIT
//! Eligibility analysis and lowering for compiler-owned roots.
//!
//! The analyzer reads the entry module and the root component's module
//! with oxc. It accepts a construct only when it can state the construct's
//! complete behavior in the IR; every other construct is a [`Reason`] and
//! the root stays on React. Being incomplete here is safe: a missed
//! construct costs an optimization, never correctness.

mod lower;
mod proof;
mod shell;

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::ir::Program;

pub mod app;
pub use lower::{check_entry, entry_stylesheets, lower_component};

/// The opt-in: a root is never compiled unless a declaration names it.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RootDecl {
    /// The module that calls `createRoot(...).render(...)`.
    pub entry: Option<PathBuf>,
    /// The module that defines the root component.
    pub module: PathBuf,
    /// The component's export name (`default` for a default export).
    pub export: String,
    /// The container element's id attribute.
    pub container: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Declarations {
    pub roots: Vec<RootDecl>,
}

/// Why a construct keeps the root on React.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reason {
    pub code: String,
    pub message: String,
    pub file: String,
    pub line: u32,
    pub column: u32,
}

impl std::fmt::Display for Reason {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{}:{}:{}: {} ({})",
            self.file, self.line, self.column, self.message, self.code
        )
    }
}

#[derive(Debug, Serialize)]
pub struct Report {
    pub root: RootDecl,
    pub eligible: bool,
    /// What the runtime does with this root.
    pub ownership: &'static str,
    pub reasons: Vec<Reason>,
    pub program: Option<Program>,
    pub program_bytes: Option<usize>,
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn read(path: &Path) -> Result<String, String> {
    std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))
}

/// Analyzes one declared root. I/O errors are errors; ineligibility is a
/// report with reasons.
pub fn compile_root(decl: &RootDecl, base: &Path) -> Result<Report, String> {
    let module_path = base.join(&decl.module);
    let source = read(&module_path)?;
    let label = decl.module.display().to_string();
    let mut reasons = Vec::new();
    let mut files = vec![(label.clone(), sha256_hex(source.as_bytes()))];
    if let Some(entry) = &decl.entry {
        let entry_source = read(&base.join(entry))?;
        files.push((
            entry.display().to_string(),
            sha256_hex(entry_source.as_bytes()),
        ));
        let spec = module_specifier(entry, &decl.module);
        reasons.extend(check_entry(
            &entry.display().to_string(),
            &entry_source,
            &spec,
            &decl.export,
            &decl.container,
        ));
    } else {
        reasons.push(Reason {
            code: "entry-unknown".into(),
            message: "no entry module: the analyzer cannot see what else touches the container"
                .into(),
            file: label.clone(),
            line: 0,
            column: 0,
        });
    }
    let lowered = lower_component(&label, &source, &decl.export, &decl.container, files);
    let program = match lowered {
        Ok(p) if reasons.is_empty() => Some(p),
        Ok(_) => None,
        Err(r) => {
            reasons.extend(r);
            None
        }
    };
    let program_bytes = program
        .as_ref()
        .map(|p| serde_json::to_vec(p).map(|v| v.len()).unwrap_or(0));
    Ok(Report {
        root: decl.clone(),
        eligible: program.is_some(),
        ownership: if program.is_some() {
            "compiler"
        } else {
            "react"
        },
        reasons,
        program,
        program_bytes,
    })
}

/// The specifier an entry would use to import `module` (`./App` for
/// `src/App.tsx` from `src/main.tsx`).
fn module_specifier(entry: &Path, module: &Path) -> String {
    let stem = module.with_extension("");
    let dir = entry.parent().unwrap_or(Path::new(""));
    match stem.strip_prefix(dir) {
        Ok(rel) => format!("./{}", rel.display()),
        Err(_) => stem.display().to_string(),
    }
}
