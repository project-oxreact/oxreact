// SPDX-License-Identifier: MIT
//! `oxreact replay` implementation: runs a journal recording through
//! `oxreact-runtime --replay`, which needs no JavaScript and, unless pixels
//! are asked for, no GPU.

use std::fs;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crate::error::CliError;
use crate::screenshot::resolve_runtime_binary;

/// Options for `oxreact replay`.
#[derive(Clone, Debug)]
pub struct ReplayOptions {
    pub input: PathBuf,
    /// Render the last frame to this PNG.
    pub out: Option<PathBuf>,
    /// Render every frame into this directory.
    pub frames_dir: Option<PathBuf>,
    pub gpu_adapter: String,
    pub runtime_binary: Option<PathBuf>,
    pub timeout_secs: u64,
}

/// What the runtime printed: the summary of the recording.
pub fn run_replay(options: &ReplayOptions) -> Result<String, CliError> {
    if !matches!(
        options.gpu_adapter.as_str(),
        "auto" | "software" | "hardware"
    ) {
        return Err(CliError::Usage(format!(
            "invalid --gpu-adapter {:?}: expected auto, software, or hardware",
            options.gpu_adapter
        )));
    }
    let input = fs::canonicalize(&options.input).map_err(|source| CliError::Io {
        path: options.input.clone(),
        source,
    })?;
    let runtime = resolve_runtime_binary(options.runtime_binary.as_deref())?;
    for path in options.out.iter() {
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            fs::create_dir_all(parent).map_err(|source| CliError::Io {
                path: parent.to_path_buf(),
                source,
            })?;
        }
    }
    let failed = |detail: String| CliError::CommandFailed {
        command: runtime.display().to_string(),
        detail,
    };
    let mut command = Command::new(&runtime);
    command.arg("--replay").arg(&input);
    if let Some(out) = &options.out {
        command.arg("--replay-out").arg(out);
    }
    if let Some(dir) = &options.frames_dir {
        command.arg("--replay-frames").arg(dir);
    }
    command
        .args(["--gpu-adapter", &options.gpu_adapter])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command
        .spawn()
        .map_err(|source| failed(source.to_string()))?;
    let deadline = Instant::now() + Duration::from_secs(options.timeout_secs.max(1));
    loop {
        if child
            .try_wait()
            .map_err(|source| failed(source.to_string()))?
            .is_some()
        {
            break;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(failed(format!("timed out after {}s", options.timeout_secs)));
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let output = child
        .wait_with_output()
        .map_err(|source| failed(source.to_string()))?;
    let summary = String::from_utf8_lossy(&output.stdout).into_owned();
    if !output.status.success() {
        // A recording that was cut short still printed what it replayed.
        print!("{summary}");
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(failed(format!(
            "exit status {:?}: {}",
            output.status.code(),
            stderr.trim()
        )));
    }
    Ok(summary)
}
