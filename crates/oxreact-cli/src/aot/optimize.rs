// SPDX-License-Identifier: MIT
//! Opt-in specialization works on an in-memory pack snapshot. No bundler
//! files change, and the ordinary compiled output remains available until
//! every alias of a replacement has passed bytecode compilation.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

use oxreact_bytecode::{
    Extras,
    transform::{Candidate, specialize},
};
use oxreact_compiler::precalculate::{self, Layout, Options, RewriteMode};
use serde_json::{Value, json};

use super::{CliError, PackBuilder, sha256};

fn candidate(bytes: &[u8]) -> Result<(usize, Vec<u8>), &'static str> {
    let text = std::str::from_utf8(bytes).map_err(|_| "encoding")?;
    let rewritten = precalculate::rewrite(
        text,
        &Options {
            rewrite: RewriteMode::Experimental,
            layout: Layout::Preserve,
            ..Default::default()
        },
    )
    .map_err(|_| "analysis-rejected")?;
    if rewritten.applied == 0 {
        return Err("no-eligible-folds");
    }
    if !rewritten.report.budget_exhausted.is_empty() {
        return Err("budget-exhausted");
    }
    let output = rewritten.source.into_bytes();
    if output == bytes {
        return Err("unchanged");
    }
    Ok((rewritten.applied, output))
}

pub(super) fn apply(
    report: &mut Value,
    builder: &mut PackBuilder,
    extras: &mut Extras,
    cache: &Path,
) -> Result<(), CliError> {
    // Match the planner's large-stack parser even for deeply nested bundles.
    std::thread::scope(|scope| {
        std::thread::Builder::new()
            .name("compact-rewrite".into())
            .stack_size(32 << 20)
            .spawn_scoped(scope, || apply_inner(report, builder, extras, cache))
            .map_err(|e| CliError::Usage(format!("cannot start optimizer: {e}")))?
            .join()
            .map_err(|_| CliError::Usage("optimizer failed".into()))?
    })
}

fn apply_inner(
    report: &mut Value,
    builder: &mut PackBuilder,
    extras: &mut Extras,
    cache: &Path,
) -> Result<(), CliError> {
    let mut candidates = BTreeMap::new();
    let mut counts = BTreeMap::new();
    let mut decisions = BTreeMap::new();
    let mut excluded = BTreeSet::new();
    let modules = report["modules"]
        .as_array()
        .ok_or_else(|| CliError::Usage("missing module analysis".into()))?;
    for m in modules {
        if !matches!(m["kind"].as_str(), Some("module" | "import" | "lazy"))
            && let Some(path) = m["location"]["file"].as_str()
        {
            excluded.insert(path);
        }
    }
    // A hashed script may also be referenced through a preload or a second
    // HTML entry. Preserve the original assets whenever the build uses SRI.
    let integrity = report["files"].as_object().is_none_or(|files| {
        files.keys().any(|p| {
            let ext = Path::new(p)
                .extension()
                .and_then(|v| v.to_str())
                .unwrap_or("");
            (ext.eq_ignore_ascii_case("html") || ext.eq_ignore_ascii_case("htm"))
                && builder.contents(p).is_none_or(|bytes| {
                    bytes
                        .windows(9)
                        .any(|s| s.eq_ignore_ascii_case(b"integrity"))
                })
        })
    });
    for m in modules {
        let Some(path) = m["location"]["file"].as_str() else {
            continue;
        };
        if m["id"] != path || decisions.contains_key(path) || candidates.contains_key(path) {
            continue;
        }
        let reject = if excluded.contains(path) {
            Some("non-module-use")
        } else if integrity {
            Some("integrity-metadata")
        } else {
            None
        };
        if let Some(reason) = reject {
            decisions.insert(path.to_owned(), json!({"kept":reason}));
            continue;
        }
        let Some(bytes) = builder.contents(path) else {
            continue;
        };
        let digest = sha256(bytes);
        if m["sha256"] != digest {
            return Err(CliError::PackValidation(format!(
                "module changed after analysis: {path}"
            )));
        }
        match candidate(bytes) {
            Ok((folds, source)) => {
                candidates.insert(
                    path.to_owned(),
                    Candidate {
                        original_sha256: digest,
                        source,
                    },
                );
                counts.insert(path.to_owned(), folds);
            }
            Err(reason) => {
                decisions.insert(path.to_owned(), json!({"kept":reason}));
            }
        }
    }
    let size = |extras: &Extras| extras.iter().map(|(_, bytes)| bytes.len()).sum::<usize>();
    let generic = size(extras);
    let accepted = specialize(extras, &candidates, cache).map_err(CliError::Usage)?;
    let mut rewrites = 0;
    for (path, c) in candidates {
        if accepted.contains(&path) {
            let folds = counts[&path];
            rewrites += folds;
            decisions.insert(
                path.clone(),
                json!({"applied":folds,"sha256":sha256(&c.source)}),
            );
            builder.replace_contents(&path, c.source)?;
        } else {
            decisions.insert(path, json!({"kept":"bytecode-size-imports-or-no-record"}));
        }
    }
    report["passes"] = json!({"precalculation":rewrites>0,"uiir":false,
        "reason":if rewrites>0 {"experimental"}else{"no-eligible-modules"}});
    report["precalculation"]["mode"] = json!("experimental");
    report["precalculation"]["rewrites"] = json!(rewrites);
    report["precalculation"]["decisions"] = json!(decisions);
    report["precalculation"]["artifactBytes"] = json!({"generic":generic,"emitted":size(extras)});
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pack::MimeSpec;
    use std::fs;

    const MODULE: &str = "export const answer = 6 * 7;\nthrow Error('probe');";

    fn rewrite(html: &str, source: &str) -> (String, Value) {
        let temp = tempfile::tempdir().unwrap();
        let web = temp.path().join("web");
        fs::create_dir(&web).unwrap();
        let mut pack = PackBuilder::new();
        for (name, text) in [("index.html", html), ("entry.js", source)] {
            fs::write(web.join(name), text).unwrap();
            pack.add_entry(
                format!("/{name}"),
                MimeSpec::from_path(Path::new(name)),
                text.as_bytes().to_vec(),
            )
            .unwrap();
        }
        let mut analysis = super::super::analyze(&web, "index.html", false).unwrap();
        let mut extras = oxreact_bytecode::precompile(&web, "index.html").unwrap();
        apply(&mut analysis, &mut pack, &mut extras, temp.path()).unwrap();
        assert_eq!(fs::read_to_string(web.join("entry.js")).unwrap(), source);
        let output = std::str::from_utf8(pack.contents("/entry.js").unwrap()).unwrap();
        fs::write(web.join("entry.js"), output).unwrap();
        assert_eq!(
            extras,
            oxreact_bytecode::precompile(&web, "index.html").unwrap()
        );
        (output.to_owned(), analysis)
    }

    #[test]
    fn folds_keep_stack_positions_and_match_clean_compilation() {
        let (out, report) = rewrite(r#"<script type="module" src="entry.js"></script>"#, MODULE);
        assert!(
            out.contains("42"),
            "{out}: {}",
            report["precalculation"]["decisions"]
        );
        assert_eq!(out.find("throw"), MODULE.find("throw"));
        assert_eq!(out.len(), MODULE.len());
        assert_eq!(report["passes"]["precalculation"], true);
        assert_eq!(report["precalculation"]["rewrites"], 1);
        assert!(!report.to_string().contains("throw Error"));
    }

    #[test]
    fn preserves_integrity_classic_scripts_and_multiline_expressions() {
        for (html, source) in [
            (
                r#"<script type="module" src="entry.js" integrity="sha384-example"></script>"#,
                MODULE,
            ),
            (
                r#"<script src="entry.js"></script>"#,
                "globalThis.value = 6 * 7;",
            ),
            (
                r#"<script type="module" src="entry.js"></script>"#,
                "export const x = 6 *\n 7;",
            ),
            (
                r#"<script type="module" src="entry.js"></script>"#,
                "export function f() { return 1 +\n       10000; }",
            ),
        ] {
            let (out, report) = rewrite(html, source);
            assert_eq!(out, source);
            assert_eq!(report["passes"]["precalculation"], false);
        }
    }
}
