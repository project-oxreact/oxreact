// SPDX-License-Identifier: MIT
//! Compile the same TypeScript entry points as the reference host. Keep all
//! generated files private to this build, including the bytecode sidecars.
use oxreact_bytecode::dom;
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
    let host = env::var("HOST").unwrap();
    let target = env::var("TARGET").unwrap();
    let native = dom::native(&host, &target);
    println!("cargo:rustc-check-cfg=cfg(oxreact_dom_table)");
    println!("cargo:rustc-cfg=oxreact_dom_table");
    println!("cargo:rustc-env=OXREACT_DOM_HOST={host}");
    println!("cargo:rustc-env=OXREACT_DOM_TARGET={target}");
    println!("cargo:rerun-if-changed=../../Cargo.lock");
    if native {
        dom::check_pins(&fs::read_to_string("../../Cargo.lock").expect("workspace lockfile"))
            .expect("native DOM compiler pins");
    }
    let modules = files.iter().map(|path| {
        let js = path.strip_prefix(&src).unwrap().with_extension("js");
        (js.to_str().unwrap().replace('\\', "/"), compiled.join(js))
    });
    let bootstrap = ["compact.js", "decimal.js", "workers/codec.js"]
        .into_iter()
        .map(|name| {
            println!("cargo:rerun-if-changed=src/{name}");
            (
                name.to_owned(),
                fs::canonicalize(Path::new("src").join(name)).unwrap(),
            )
        });
    let mut inputs = modules.chain(bootstrap).collect::<Vec<_>>();
    inputs.sort_by(|a, b| a.0.cmp(&b.0));
    assert!(
        inputs.windows(2).all(|pair| pair[0].0 != pair[1].0),
        "duplicate runtime module"
    );
    let mut table = format!(
        "// SPDX-License-Identifier: MIT\nconst COMPILER: &str = {:?};\nconst DESCRIPTOR: &str = {:?};\nstatic TABLE: &[Entry; {}] = &[\n",
        dom::COMPILER_TARGET,
        oxreact_bytecode::descriptor().to_string(),
        inputs.len()
    );
    for (index, (path, file)) in inputs.into_iter().enumerate() {
        let name = format!("oxreact-runtime:///{path}");
        assert!(dom::canonical(&name), "invalid runtime module {name}");
        // Snapshot once. Compile from this buffer without a cache or pack
        // input, and bind the name and both include_bytes! files to it.
        let source = fs::read(&file).unwrap_or_else(|err| panic!("{}: {err}", file.display()));
        let bytes = if native {
            oxreact_bytecode::compile_module(&name, &source)
                .unwrap_or_else(|err| panic!("compiling {name}: {err}"))
        } else {
            Vec::new()
        };
        let binding = dom::binding(&name, &source, &bytes);
        fs::write(out.join(format!("dom-{index}.js")), source).unwrap();
        fs::write(out.join(format!("dom-{index}.qbc")), bytes).unwrap();
        writeln!(
            table,
            "Entry {{ name: {name:?}, source: include_bytes!(\"dom-{index}.js\"), bytes: include_bytes!(\"dom-{index}.qbc\"), binding: {binding:?} }},"
        )
        .unwrap();
    }
    table.push_str("];\n");
    fs::write(out.join("dom.rs"), table).unwrap();
}
