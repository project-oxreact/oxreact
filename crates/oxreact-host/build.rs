// SPDX-License-Identifier: MIT

use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};

fn main() {
    let package = Path::new("../../packages/@oxreact/dom");
    let out = env::var_os("OUT_DIR").expect("Cargo sets OUT_DIR");
    let out = Path::new(&out);
    let sources = package.join("src");
    println!("cargo:rerun-if-changed={}", sources.display());

    let manifest = Path::new("../../oxreact-runtime-source.json");
    let modules = if manifest.is_file() {
        println!("cargo:rerun-if-changed={}", manifest.display());
        let dist = package.join("dist");
        println!("cargo:rerun-if-changed={}", dist.display());
        fs::canonicalize(dist).expect("release sources must include the compiled oxreact-dom dist")
    } else {
        compile_dom(package, out)
    };

    let menu_script = modules.join("linux-menu.js");
    assert!(menu_script.is_file(), "missing {}", menu_script.display());
    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("linux") {
        let menu = package.join("linux-menu");
        println!("cargo:rerun-if-changed={}", menu.display());
        oxreact_cli::pack::pack_directory(&oxreact_cli::pack::PackOptions {
            web_dir: menu,
            extra_assets: vec![oxreact_cli::pack::ExtraAsset {
                path: "/linux-menu.js".into(),
                source: menu_script,
            }],
            out_oxpak: Some(out.join("linux-menu.oxpak")),
            app_name: Some("Window menu".into()),
            html_path: None,
            out_binary: None,
            runtime_binary: None,
            include_sourcemaps: false,
            skip_other_html: false,
            window: None,
            network_allow: vec![],
            native_modules: vec![],
            prelude: None,
            icons: None,
        })
        .expect("pack the private Linux menu document");
    }
    let mut lookup =
        String::from("fn dom_module(path: &str) -> Option<&'static str> {\n    match path {\n");
    write_modules(&sources, &sources, &modules, &mut lookup);
    lookup.push_str("        _ => None,\n    }\n}\n");
    fs::write(out.join("oxreact-dom.rs"), lookup)
        .expect("write embedded oxreact-dom module lookup");
}

fn compile_dom(package: &Path, out: &Path) -> PathBuf {
    for input in ["tsconfig.json", "package.json"] {
        println!("cargo:rerun-if-changed={}", package.join(input).display());
    }
    println!("cargo:rerun-if-changed=../../package-lock.json");

    let modules = out.join("oxreact-dom");
    if modules.exists() {
        fs::remove_dir_all(&modules).expect("clear the compiled module output");
    }
    // On Windows npm is the `npm.cmd` shim, which `Command` does not find
    // under the bare name.
    let npm = if cfg!(windows) { "npm.cmd" } else { "npm" };
    let status = Command::new(npm)
        .current_dir(package)
        .args(["run", "build", "--", "--declaration", "false", "--outDir"])
        .arg(&modules)
        .status()
        .expect("npm is required to compile oxreact-dom");
    assert!(
        status.success(),
        "oxreact-dom compilation failed; run npm install at the workspace root"
    );
    modules
}

// Use the source tree for module names so that a partial release dist fails
// the build even if the missing module would only be loaded on demand.
fn write_modules(root: &Path, dir: &Path, compiled: &Path, lookup: &mut String) {
    use std::fmt::Write as _;

    let mut paths: Vec<_> = fs::read_dir(dir)
        .expect("read oxreact-dom sources")
        .map(|entry| entry.expect("module source path").path())
        .collect();
    paths.sort_unstable();
    for path in paths {
        if path.is_dir() {
            write_modules(root, &path, compiled, lookup);
        } else if path.extension().is_some_and(|ext| ext == "ts")
            && !path.to_string_lossy().ends_with(".d.ts")
        {
            let relative = path
                .strip_prefix(root)
                .expect("module is within the source tree")
                .with_extension("js");
            // The menu script is served only from its private pack.
            if relative == Path::new("linux-menu.js") {
                continue;
            }
            let path = compiled.join(&relative);
            assert!(
                path.is_file(),
                "missing compiled oxreact-dom module {}",
                path.display()
            );
            // Module specifiers use `/` whatever the host's separator is.
            let key: String = relative
                .components()
                .map(|part| format!("/{}", part.as_os_str().to_string_lossy()))
                .collect();
            writeln!(lookup, "        {key:?} => Some(include_str!({path:?})),").unwrap();
        }
    }
}
