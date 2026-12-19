// SPDX-License-Identifier: MIT
use std::{
    fs,
    path::{Path, PathBuf},
};

use super::{nested_cargo, prepare_workspace, write_if_changed};
use crate::{
    config::{ProjectConfig, resolve_path},
    error::CliError,
};

const HELPER_MANIFEST: &str = r#"[package]
name = "oxreact-type-helper"
version = "0.0.0"
edition = "2024"
publish = false

[[bin]]
name = "oxreact-type-helper"
path = "main.rs"

[dependencies]
app.workspace = true
oxreact-native = { workspace = true, features = ["type-export"] }
serde_json = "1"
"#;

fn io_error(path: &Path, source: std::io::Error) -> CliError {
    CliError::Io {
        path: path.to_owned(),
        source,
    }
}

pub(super) fn prepare_helper(workspace: &Path) -> Result<(), CliError> {
    let dir = workspace.join("type-helper");
    fs::create_dir_all(&dir).map_err(|e| io_error(&dir, e))?;
    write_if_changed(&dir.join("Cargo.toml"), HELPER_MANIFEST.as_bytes())?;
    write_if_changed(&dir.join("main.rs"), include_bytes!("type_helper.rs.in"))
}

pub fn generate_types(
    dir: &Path,
    config: Option<&Path>,
    out: Option<&Path>,
    check: bool,
) -> Result<PathBuf, CliError> {
    let cwd = std::env::current_dir().map_err(|e| io_error(Path::new("."), e))?;
    let project = ProjectConfig::load(&cwd, dir, config)?;
    let native = &project.raw.native;
    let crate_dir = native.crate_dir.as_deref().ok_or_else(|| {
        CliError::Usage("oxreact types requires native.crate in the app configuration".into())
    })?;
    let workspace = prepare_workspace(
        &project.dir,
        native,
        crate_dir,
        true,
        super::Engine::Reference,
    )?;
    let temp = tempfile::tempdir_in(&workspace.dir).map_err(|e| io_error(&workspace.dir, e))?;
    let declaration = temp.path().join("bindings.d.ts");
    let modules = temp.path().join("modules.json");
    fs::write(&modules, serde_json::to_vec(&native.modules)?).map_err(|e| io_error(&modules, e))?;
    let status = nested_cargo(workspace.channel.as_deref())
        .current_dir(&workspace.dir)
        .args([
            "run",
            "--locked",
            "--quiet",
            "--package",
            "oxreact-type-helper",
            "--target",
            "host-tuple",
            "--target-dir",
        ])
        .arg(workspace.dir.join("target"))
        .arg("--")
        .arg(&modules)
        .arg(&declaration)
        .status()
        .map_err(|e| io_error(&workspace.dir, e))?;
    if !status.success() {
        return Err(CliError::CommandFailed {
            command: "cargo run (native type helper)".into(),
            detail: status.to_string(),
        });
    }
    let contents = fs::read(&declaration).map_err(|e| io_error(&declaration, e))?;
    let out = out.map_or_else(
        || project.dir.join("oxreact-native.d.ts"),
        |path| resolve_path(&cwd, path),
    );
    if check {
        match fs::read(&out) {
            Ok(current) if current == contents => {}
            Ok(_) => {
                return Err(CliError::Usage(format!(
                    "stale native declarations at {}. Run oxreact types to regenerate them",
                    out.display()
                )));
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Err(CliError::Usage(format!(
                    "missing native declarations at {}. Run oxreact types to generate them",
                    out.display()
                )));
            }
            Err(e) => return Err(io_error(&out, e)),
        }
    } else {
        if let Some(parent) = out.parent() {
            fs::create_dir_all(parent).map_err(|e| io_error(parent, e))?;
        }
        write_if_changed(&out, &contents)?;
    }
    Ok(out)
}
