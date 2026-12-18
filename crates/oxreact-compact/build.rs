// SPDX-License-Identifier: MIT
//! Compile the same TypeScript entry points as the reference host. Keep all
//! generated files private to this build, including the bytecode sidecars.
use std::{
    env,
    fmt::Write,
    fs,
    path::{Path, PathBuf},
    process::Command,
};

fn sources(dir: &Path, files: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).expect("read DOM sources") {
        let path = entry.unwrap().path();
        if path.is_dir() {
            sources(&path, files);
        } else if path.extension().is_some_and(|ext| ext == "ts")
            && !path.ends_with("linux-menu.ts")
            && !path.to_string_lossy().ends_with(".d.ts")
        {
            files.push(path);
        }
    }
}

fn main() {
    let package = Path::new("../../packages/@oxreact/dom");
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let src = package.join("src");
    for path in ["src", "package.json", "tsconfig.json"] {
        println!("cargo:rerun-if-changed={}", package.join(path).display());
    }
    println!("cargo:rerun-if-changed=../../package-lock.json");
    let compiled = if Path::new("../../oxreact-runtime-source.json").is_file() {
        println!("cargo:rerun-if-changed=../../oxreact-runtime-source.json");
        println!("cargo:rerun-if-changed={}", package.join("dist").display());
        fs::canonicalize(package.join("dist")).expect("packaged DOM dist")
    } else {
        let dir = out.join("dom");
        let npm = if cfg!(windows) { "npm.cmd" } else { "npm" };
        let status = Command::new(npm)
            .current_dir(package)
            .args(["run", "build", "--", "--declaration", "false", "--outDir"])
            .arg(&dir)
            .status()
            .expect("npm is required to compile @oxreact/dom");
        assert!(status.success(), "failed to build @oxreact/dom");
        dir
    };
    let mut files = Vec::new();
    sources(&src, &mut files);
    files.sort();
    let mut table = String::from(
        "// SPDX-License-Identifier: MIT\nfn builtin(name: &str) -> Option<(&'static [u8], &'static [u8])> { match name {\n",
    );
    let native = env::var("HOST").unwrap() == env::var("TARGET").unwrap();
    let modules = files.iter().map(|path| {
        let js = path.strip_prefix(&src).unwrap().with_extension("js");
        (js.to_str().unwrap().replace('\\', "/"), compiled.join(js))
    });
    let bootstrap = ["compact.js", "decimal.js"].into_iter().map(|name| {
        println!("cargo:rerun-if-changed=src/{name}");
        (
            name.to_owned(),
            fs::canonicalize(Path::new("src").join(name)).unwrap(),
        )
    });
    for (index, (path, file)) in modules.chain(bootstrap).enumerate() {
        let name = format!("oxreact-runtime:///{path}");
        let data = out.join(format!("dom-{index}.qbc"));
        let bytes = if native {
            let source = fs::read(&file).unwrap_or_else(|err| panic!("{}: {err}", file.display()));
            oxreact_bytecode::compile_module(&name, &source)
                .unwrap_or_else(|err| panic!("compiling {name}: {err}"))
        } else {
            Vec::new()
        };
        fs::write(&data, bytes).unwrap();
        writeln!(
            table,
            "{name:?} => Some((include_bytes!({file:?}), include_bytes!({data:?}))),"
        )
        .unwrap();
    }
    table.push_str("_ => None, } }\n");
    fs::write(out.join("dom.rs"), table).unwrap();
}
