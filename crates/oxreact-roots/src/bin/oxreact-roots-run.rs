// SPDX-License-Identifier: MIT
//! Runs a compiled root: the compiled-root runtime alone, built without the
//! analyzer, any JavaScript engine, React or the JavaScript DOM.
//!
//!   oxreact-roots-run <program.json> [--script <script.json>] [--trace <out.json>]
//!
//! It validates the program, mounts it into a minimal host document,
//! performs the script's clicks, and prints each checkpoint's markup. Every
//! batch passes oxreact-journal's validator first.

use std::process::ExitCode;

use oxreact_roots::{Script, Step, from_hex, host_prelude, ir::Program, run_script};

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("oxreact-roots-run: {e}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(program_path) = args.first() else {
        return Err(
            "usage: oxreact-roots-run <program.json> [--script <script.json>] [--trace <out.json>]"
                .into(),
        );
    };
    let flag = |name: &str| {
        args.iter()
            .position(|a| a == name)
            .and_then(|i| args.get(i + 1))
    };
    let text = std::fs::read_to_string(program_path).map_err(|e| format!("{program_path}: {e}"))?;
    let program: Program =
        serde_json::from_str(&text).map_err(|e| format!("{program_path}: {e}"))?;
    program.validate().map_err(|e| e.to_string())?;
    let script = match flag("--script") {
        Some(p) => {
            serde_json::from_str(&std::fs::read_to_string(p).map_err(|e| format!("{p}: {e}"))?)
                .map_err(|e| format!("{p}: {e}"))?
        }
        None => Script {
            steps: vec![Step::Unmount],
        },
    };
    let (prelude, document, container) = host_prelude(&program.source.container);
    let (trace, stats, traffic) = run_script(program, &[prelude], document, container, &script)?;
    for c in &trace.checkpoints {
        let bytes: usize = c
            .batches
            .iter()
            .map(|b| from_hex(b).map(|v| v.len()).unwrap_or(0))
            .sum();
        println!(
            "== {} ({} batches, {} bytes)\n{}",
            c.name,
            c.batches.len(),
            bytes,
            c.html
        );
    }
    println!(
        "{}",
        serde_json::to_string(&serde_json::json!({ "stats": stats, "traffic": traffic }))
            .map_err(|e| e.to_string())?
    );
    if let Some(out) = flag("--trace") {
        std::fs::write(out, serde_json::to_vec(&trace).map_err(|e| e.to_string())?)
            .map_err(|e| format!("{out}: {e}"))?;
    }
    Ok(())
}
