// SPDX-License-Identifier: MIT
//! The compiled-root analyzer and its differential check.
//!
//!   oxreact-roots check <roots.json> [--out-dir <dir>]
//!       Analyze every declared root; write `root-<n>.program.json` (n is
//!       the declaration's index) for eligible ones. Undeclared roots are
//!       never compiled.
//!   oxreact-roots compile --module <m> --export <e> --container <c> [--entry <main>] [--out <program.json>]
//!   oxreact-roots differential --module <m> --export <e> --container <c> --entry <main>
//!       --react <react-trace.json> --script <script.json> [--out <report.json>] [--trace <compiled.json>]
//!       Run the compiled root on the React trace's own document prelude
//!       and compare documents and node identity at every checkpoint.
//!   oxreact-roots compare <left.json> <right.json> [--out <report.json>]
//!       Compare two traces (or `oxreact-roots-app` recordings) checkpoint
//!       by checkpoint: documents, node identity, element state and focus.
//!       Exit 0 when equal, 1 when they diverge.
//!   oxreact-roots app <project-dir> [--out <web-dir>]
//!       Whole-app check (reachability after lowering). An opted-in project
//!       (`oxreact-roots.json`) whose document loads only its entry, and
//!       whose root is eligible, gets a script-free web directory for
//!       `oxreact pack --runtime oxreact-roots-app`. Exit 0 when eligible,
//!       3 when the app stays on React (nothing is written).

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use oxreact_roots::compiler::{Declarations, RootDecl, compile_root};
use oxreact_roots::mirror::Mirror;
use oxreact_roots::{Script, Trace, compare, from_hex, run_script};

fn main() -> ExitCode {
    match run() {
        Ok(code) => code,
        Err(e) => {
            eprintln!("oxreact-roots: {e}");
            ExitCode::from(2)
        }
    }
}

fn read(p: &str) -> Result<String, String> {
    std::fs::read_to_string(p).map_err(|e| format!("{p}: {e}"))
}

fn write(p: &str, bytes: &[u8]) -> Result<(), String> {
    std::fs::write(p, bytes).map_err(|e| format!("{p}: {e}"))
}

fn run() -> Result<ExitCode, String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let flag = |name: &str| {
        args.iter()
            .position(|a| a == name)
            .and_then(|i| args.get(i + 1))
            .cloned()
    };
    let need = |name: &str| flag(name).ok_or_else(|| format!("{name} is required"));
    match args.first().map(String::as_str) {
        Some("compare") => {
            let load = |p: &String| -> Result<Trace, String> {
                let value: serde_json::Value =
                    serde_json::from_str(&read(p)?).map_err(|e| format!("{p}: {e}"))?;
                let value = match value.get("trace") {
                    Some(trace) => trace.clone(),
                    None => value,
                };
                serde_json::from_value(value).map_err(|e| format!("{p}: {e}"))
            };
            let left = load(args.get(1).ok_or("compare <left> <right>")?)?;
            let right = load(args.get(2).ok_or("compare <left> <right>")?)?;
            let report = compare(&left, &right)?;
            let json = serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?;
            match flag("--out") {
                Some(out) => write(&out, json.as_bytes())?,
                None => println!("{json}"),
            }
            for c in &report.checkpoints {
                eprintln!(
                    "{:<24} {} {}",
                    c.name,
                    if c.equal { "equal" } else { "DIVERGED" },
                    c.divergence
                        .as_ref()
                        .map(|d| format!("{d:?}"))
                        .unwrap_or_default()
                );
            }
            Ok(if report.equal {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            })
        }
        Some("app") => {
            let project = Path::new(args.get(1).ok_or("app <project-dir>")?);
            let report = match flag("--out") {
                Some(out) => oxreact_roots::compiler::app::build(project, Path::new(&out))?,
                None => oxreact_roots::compiler::app::plan(project)?.0,
            };
            println!(
                "{}",
                serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?
            );
            Ok(if report.eligible {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(3)
            })
        }
        Some("check") => {
            let path = args.get(1).ok_or("check <roots.json>")?;
            let decls: Declarations =
                serde_json::from_str(&read(path)?).map_err(|e| format!("{path}: {e}"))?;
            let base = Path::new(path).parent().unwrap_or(Path::new("."));
            let mut reports = Vec::new();
            for (index, decl) in decls.roots.iter().enumerate() {
                let report = compile_root(decl, base)?;
                if let (Some(dir), Some(program)) = (flag("--out-dir"), &report.program) {
                    let out = PathBuf::from(dir).join(format!("root-{index}.program.json"));
                    write(
                        &out.display().to_string(),
                        &serde_json::to_vec_pretty(program).map_err(|e| e.to_string())?,
                    )?;
                }
                reports.push(report);
            }
            println!(
                "{}",
                serde_json::to_string_pretty(&reports).map_err(|e| e.to_string())?
            );
            Ok(ExitCode::SUCCESS)
        }
        Some("compile") => {
            let decl = decl_from_flags(&flag, &need)?;
            let report = compile_root(&decl, Path::new("."))?;
            if let (Some(out), Some(program)) = (flag("--out"), &report.program) {
                write(
                    &out,
                    &serde_json::to_vec_pretty(program).map_err(|e| e.to_string())?,
                )?;
            }
            println!(
                "{}",
                serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?
            );
            Ok(if report.eligible {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            })
        }
        Some("differential") => {
            let decl = decl_from_flags(&flag, &need)?;
            let report = compile_root(&decl, Path::new("."))?;
            let Some(program) = report.program else {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?
                );
                return Err("the root is not eligible; it stays on React".into());
            };
            let react_path = need("--react")?;
            let mut react: Trace = serde_json::from_str(&read(&react_path)?)
                .map_err(|e| format!("{react_path}: {e}"))?;
            let script_path = need("--script")?;
            let script: Script = serde_json::from_str(&read(&script_path)?)
                .map_err(|e| format!("{script_path}: {e}"))?;
            let prelude: Vec<Vec<u8>> = react
                .prelude
                .iter()
                .map(|b| from_hex(b))
                .collect::<Result<_, _>>()?;
            let mut mirror = Mirror::new(react.document)?;
            for b in &prelude {
                mirror.apply(b)?;
            }
            let container = mirror
                .find_attr("id", &decl.container)
                .ok_or("container not in the React prelude")?;
            react.container = container;
            let program_bytes = serde_json::to_vec(&program)
                .map_err(|e| e.to_string())?
                .len();
            let (compiled, stats, traffic) =
                run_script(program, &prelude, react.document, container, &script)?;
            let comparison = compare(&react, &compiled)?;
            // The mirror model must also agree with the JavaScript DOM's
            // own serialization of the React side.
            let serializer = react
                .checkpoints
                .iter()
                .zip(&comparison.checkpoints)
                .all(|(r, c)| r.html == c.html);
            let out = serde_json::json!({
                "equal": comparison.equal && serializer,
                "mirrorMatchesReactInnerHTML": serializer,
                "programBytes": program_bytes,
                "compiledStats": stats,
                "compiledTraffic": traffic,
                "comparison": comparison,
            });
            let text = serde_json::to_string_pretty(&out).map_err(|e| e.to_string())?;
            if let Some(p) = flag("--out") {
                write(&p, text.as_bytes())?;
            }
            if let Some(p) = flag("--trace") {
                write(
                    &p,
                    &serde_json::to_vec(&compiled).map_err(|e| e.to_string())?,
                )?;
            }
            for c in &comparison.checkpoints {
                println!(
                    "{:<24} {}  react {:>4} records {:>6} bytes | compiled {:>4} records {:>6} bytes",
                    c.name,
                    if c.equal { "equal   " } else { "DIVERGED" },
                    c.left_records,
                    c.left_bytes,
                    c.right_records,
                    c.right_bytes
                );
                if let Some(d) = &c.divergence {
                    println!("  first divergence at {}: {}", d.path, d.detail);
                }
            }
            println!("mirror serialization matches React's innerHTML: {serializer}");
            Ok(if comparison.equal && serializer {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            })
        }
        _ => Err("usage: oxreact-roots check|compile|differential (see the source header)".into()),
    }
}

fn decl_from_flags(
    flag: &dyn Fn(&str) -> Option<String>,
    need: &dyn Fn(&str) -> Result<String, String>,
) -> Result<RootDecl, String> {
    Ok(RootDecl {
        entry: flag("--entry").map(PathBuf::from),
        module: PathBuf::from(need("--module")?),
        export: need("--export")?,
        container: need("--container")?,
    })
}
