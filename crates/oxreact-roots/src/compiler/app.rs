// SPDX-License-Identifier: MIT
//! Whole-app eligibility for a VM-free build: reachability after lowering.
//!
//! A project opts in with `oxreact-roots.json` (one [`RootDecl`]). The app
//! qualifies only when the root qualifies *and* nothing else in the
//! document needs JavaScript: `index.html` holds exactly one script, the
//! module script of the declared entry, and no inline handlers; the entry
//! imports only React's mount APIs, the component and stylesheets. Then
//! every use of React, react-dom and the JavaScript DOM has been lowered,
//! and the web directory written here contains no script at all: the
//! document, its stylesheets and `/__oxreact_roots/program.json`.
//!
//! An app that does not qualify gets a report and no output, and its normal
//! build is unchanged: it stays on React.

use std::path::{Path, PathBuf};

use serde::Serialize;

use super::{Reason, Report, RootDecl, compile_root, entry_stylesheets};

pub const DECLARATION: &str = "oxreact-roots.json";
pub const PROGRAM_ENTRY: &str = "__oxreact_roots/program.json";

#[derive(Debug, Serialize)]
pub struct AppReport {
    pub project: PathBuf,
    pub eligible: bool,
    /// Why the app stays on React: document reasons and the root's.
    pub reasons: Vec<Reason>,
    pub root: Option<Report>,
    pub stylesheets: Vec<String>,
    /// Subsystems no longer reachable once the root is lowered.
    pub removed: Vec<&'static str>,
    /// What the VM-free build still needs.
    pub retained: Vec<String>,
}

fn reason(file: &str, code: &str, message: impl Into<String>) -> Reason {
    Reason {
        code: code.into(),
        message: message.into(),
        file: file.into(),
        line: 0,
        column: 0,
    }
}

/// A tag's attributes, from `<name a="b" c>` (no `>` inside values).
fn attributes(tag: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let inner = tag
        .trim_start_matches('<')
        .trim_end_matches('>')
        .trim_end_matches('/');
    let mut rest = inner
        .split_once(|c: char| c.is_whitespace())
        .map_or("", |(_, r)| r);
    loop {
        rest = rest.trim_start();
        if rest.is_empty() {
            break;
        }
        let end = rest
            .find(|c: char| c.is_whitespace() || c == '=')
            .unwrap_or(rest.len());
        let name = rest[..end].to_ascii_lowercase();
        rest = rest[end..].trim_start();
        let value = if let Some(after) = rest.strip_prefix('=') {
            let after = after.trim_start();
            let (value, tail) = match after.chars().next() {
                Some(q @ ('"' | '\'')) => {
                    let close = after[1..].find(q).map_or(after.len(), |i| i + 1);
                    (&after[1..close], after.get(close + 1..).unwrap_or(""))
                }
                _ => {
                    let e = after.find(char::is_whitespace).unwrap_or(after.len());
                    (&after[..e], &after[e..])
                }
            };
            rest = tail;
            value.to_string()
        } else {
            String::new()
        };
        out.push((name, value));
    }
    out
}

struct ScriptTag {
    range: std::ops::Range<usize>,
    attrs: Vec<(String, String)>,
    inline: bool,
}

fn scripts(html: &str) -> Vec<ScriptTag> {
    let lower = html.to_ascii_lowercase();
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(start) = lower[from..].find("<script").map(|i| i + from) {
        let open_end = lower[start..]
            .find('>')
            .map_or(html.len(), |i| start + i + 1);
        let close = lower[open_end..]
            .find("</script")
            .map_or(html.len(), |i| open_end + i);
        let end = lower[close..]
            .find('>')
            .map_or(html.len(), |i| close + i + 1);
        out.push(ScriptTag {
            range: start..end,
            attrs: attributes(&html[start..open_end]),
            inline: !html[open_end..close].trim().is_empty(),
        });
        from = end;
    }
    out
}

// No traversal, absolute names, platform prefixes, URL escapes, HTML
// metacharacters, or symlinks out of the declared source project.
fn asset_path(project: &Path, rel: &str) -> bool {
    rel.split('/').all(|part| {
        !matches!(part, "" | "." | "..")
            && part
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
    }) && std::fs::canonicalize(project)
        .and_then(|base| Ok(base.join(rel).canonicalize()?.starts_with(&base)))
        .unwrap_or(false)
}

/// What a VM-free build needs, or why the app stays on React.
pub fn plan(project: &Path) -> Result<(AppReport, Option<String>), String> {
    let declaration = project.join(DECLARATION);
    let decl: RootDecl = match std::fs::read(&declaration) {
        Ok(bytes) => {
            serde_json::from_slice(&bytes).map_err(|e| format!("{}: {e}", declaration.display()))?
        }
        Err(_) => {
            return Ok((
                AppReport {
                    project: project.into(),
                    eligible: false,
                    reasons: vec![reason(
                        DECLARATION,
                        "not-declared",
                        "the project has no oxreact-roots.json: nothing is compiled",
                    )],
                    root: None,
                    stylesheets: vec![],
                    removed: vec![],
                    retained: vec![],
                },
                None,
            ));
        }
    };
    let html_path = project.join("index.html");
    let html =
        std::fs::read_to_string(&html_path).map_err(|e| format!("{}: {e}", html_path.display()))?;
    let mut reasons = Vec::new();
    let entry = decl
        .entry
        .as_ref()
        .map(|e| e.to_string_lossy().replace('\\', "/"));
    let found = scripts(&html);
    let mut entry_script = None;
    for script in &found {
        let src = script
            .attrs
            .iter()
            .find(|(k, _)| k == "src")
            .map(|(_, v)| v.as_str());
        let module = script
            .attrs
            .iter()
            .any(|(k, v)| k == "type" && v.eq_ignore_ascii_case("module"));
        match (src, &entry) {
            (Some(src), Some(entry))
                if module
                    && !script.inline
                    && src
                        .strip_prefix("./")
                        .or_else(|| src.strip_prefix('/'))
                        .unwrap_or(src)
                        == entry =>
            {
                entry_script = Some(script.range.clone());
            }
            _ => reasons.push(reason(
                "index.html",
                "document-script",
                format!(
                    "a script other than the entry's module script: {}",
                    html[script.range.clone()]
                        .chars()
                        .take(80)
                        .collect::<String>()
                ),
            )),
        }
    }
    if entry_script.is_none() {
        reasons.push(reason(
            "index.html",
            "entry-not-loaded",
            "index.html does not load the declared entry as its module script",
        ));
    }
    if found.len() != 1 || !super::shell::accepts(&html, &decl.container, entry.as_deref()) {
        reasons.push(reason(
            "index.html",
            "document-shell",
            "expected a static document with one entry module and one empty root container",
        ));
    }
    let module = decl.module.to_string_lossy().replace('\\', "/");
    if !asset_path(project, &module)
        || entry
            .as_deref()
            .is_some_and(|name| !asset_path(project, name))
        || !asset_path(project, "index.html")
        || !asset_path(project, DECLARATION)
    {
        reasons.push(reason(
            DECLARATION,
            "source-path",
            "expected local project source files",
        ));
        return Ok((
            AppReport {
                project: project.into(),
                eligible: false,
                reasons,
                root: None,
                stylesheets: vec![],
                removed: vec![],
                retained: vec![],
            },
            None,
        ));
    }
    let component =
        std::fs::read_to_string(project.join(&decl.module)).map_err(|e| e.to_string())?;
    if !entry_stylesheets(&module, &component).is_empty() {
        reasons.push(reason(
            &module,
            "component-stylesheet",
            "only entry-level stylesheet order is proven",
        ));
    }
    let report = compile_root(&decl, project)?;
    reasons.extend(report.reasons.iter().cloned());
    let mut stylesheets = Vec::new();
    if let Some(entry) = &decl.entry {
        let source = std::fs::read_to_string(project.join(entry)).map_err(|e| e.to_string())?;
        let dir = Path::new(entry).parent().unwrap_or(Path::new(""));
        for css in entry_stylesheets(&entry.to_string_lossy(), &source) {
            let Some(local) = css.strip_prefix("./") else {
                reasons.push(reason(
                    &css,
                    "stylesheet-path",
                    "expected a local relative stylesheet",
                ));
                continue;
            };
            if local.contains('\\') || Path::new(local).is_absolute() {
                reasons.push(reason(
                    &css,
                    "stylesheet-path",
                    "expected a portable stylesheet path",
                ));
                continue;
            }
            let path = dir.join(local);
            let rel = path.to_string_lossy().replace('\\', "/");
            if !asset_path(project, &rel) {
                reasons.push(reason(
                    &rel,
                    "stylesheet-path",
                    "stylesheet is not a local project file",
                ));
                continue;
            }
            match std::fs::read_to_string(project.join(&path)) {
                Ok(text)
                    if text.to_ascii_lowercase().contains("url(")
                        || text.contains(['@', '\\'])
                        || text.to_ascii_lowercase().contains("image-set(") =>
                {
                    reasons.push(reason(
                        &rel,
                        "stylesheet-resource",
                        "the stylesheet loads other resources, which the bundler would rewrite",
                    ));
                }
                Ok(_) => stylesheets.push(rel),
                Err(e) => reasons.push(reason(&rel, "stylesheet-missing", e.to_string())),
            }
        }
    }
    let eligible = reasons.is_empty() && report.eligible;
    let output = eligible.then(|| {
        let range = entry_script.clone().expect("eligible");
        let links: String = stylesheets
            .iter()
            .map(|css| format!("<link rel=\"stylesheet\" href=\"/{css}\" />"))
            .collect();
        format!("{}{links}{}", &html[..range.start], &html[range.end..])
    });
    if output
        .as_deref()
        .is_some_and(|out| !super::shell::accepts(out, &decl.container, None))
    {
        return Err("compiled document failed static shell verification".into());
    }
    let removed = if eligible {
        vec![
            "React and react-dom (every use lowered into the program)",
            "scheduler",
            "@oxreact/dom (the JavaScript DOM; the native input controller replaces its input handling)",
            "the JavaScript engine and its module loader",
            "the application's JavaScript bundle",
        ]
    } else {
        vec![]
    };
    let retained = if eligible {
        let mut r = vec![
            "the document (document.bin) and its parser-free journal".to_string(),
            "style, layout, text, paint, compositor and GPU".to_string(),
            "the compiled program".to_string(),
        ];
        r.extend(stylesheets.iter().map(|s| format!("stylesheet {s}")));
        r
    } else {
        vec![]
    };
    Ok((
        AppReport {
            project: project.into(),
            eligible,
            reasons,
            root: Some(report),
            stylesheets,
            removed,
            retained,
        },
        output,
    ))
}

/// Writes the VM-free web directory for an eligible app. Returns the
/// report either way; writes nothing unless the app qualifies.
pub fn build(project: &Path, out: &Path) -> Result<AppReport, String> {
    let (report, html) = plan(project)?;
    let Some(html) = html else {
        return Ok(report);
    };
    let program = report
        .root
        .as_ref()
        .and_then(|r| r.program.as_ref())
        .ok_or("eligible without a program")?;
    if out.exists() {
        return Err(format!(
            "{} exists; choose a new output directory",
            out.display()
        ));
    }
    if let Some(parent) = out.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    std::fs::create_dir(out).map_err(|e| e.to_string())?;
    std::fs::create_dir(out.join("__oxreact_roots")).map_err(|e| e.to_string())?;
    std::fs::write(out.join("index.html"), html).map_err(|e| e.to_string())?;
    for css in &report.stylesheets {
        let target = out.join(css);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        std::fs::copy(project.join(css), target).map_err(|e| e.to_string())?;
    }
    std::fs::write(
        out.join(PROGRAM_ENTRY),
        serde_json::to_vec(program).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn script_tags_and_attributes_are_found() {
        let html = r#"<head><script type="module" src="./main.tsx"></script><SCRIPT>alert(1)</SCRIPT></head>"#;
        let found = scripts(html);
        assert_eq!(found.len(), 2);
        assert_eq!(
            found[0].attrs,
            vec![
                ("type".to_string(), "module".to_string()),
                ("src".to_string(), "./main.tsx".to_string())
            ]
        );
        assert!(!found[0].inline);
        assert!(found[1].inline);
    }
}
