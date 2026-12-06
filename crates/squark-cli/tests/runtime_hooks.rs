// SPDX-License-Identifier: MIT
//! The build changes data after the Rust optimizer and linker have finished.
//! Exercise the host's actual reader in a stripped executable on this target.

use squark_types::pack::runtime_hooks::{RUNTIME_HOOK_TEMPLATE, RuntimeHooks};
use std::fs;
use std::path::Path;
use std::process::{Command, Output};

fn checked(output: Output) -> Output {
    assert!(output.status.success(), "{output:?}");
    output
}

#[test]
fn a_stripped_executable_reads_the_personalized_policy() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("probe.rs");
    let module = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../squark-types/src/pack/runtime_hooks.rs")
        .canonicalize()
        .unwrap();
    fs::write(
        &source,
        format!(
            "#![forbid(unsafe_code)]\n#[path = {module:?}] mod runtime_hooks;\n\
         fn main() {{ println!(\"{{:?}}\", runtime_hooks::RuntimeHooks::current()); }}"
        ),
    )
    .unwrap();
    let exe = dir
        .path()
        .join(format!("probe{}", std::env::consts::EXE_SUFFIX));
    checked(
        Command::new("rustc")
            .args([
                "--edition=2024",
                "-Copt-level=3",
                "-Clto=thin",
                "-Ccodegen-units=1",
                "-Cstrip=symbols",
            ])
            .arg(source)
            .arg("-o")
            .arg(&exe)
            .output()
            .unwrap(),
    );
    let template = fs::read(&exe).unwrap();
    let offsets: Vec<_> = template
        .windows(RUNTIME_HOOK_TEMPLATE.len())
        .enumerate()
        .filter_map(|(i, w)| (w == RUNTIME_HOOK_TEMPLATE).then_some(i))
        .collect();
    assert_eq!(offsets.len(), 1, "ambiguous template marker");
    let offset = offsets[0];
    let mut unknown_version = RUNTIME_HOOK_TEMPLATE;
    unknown_version[29] = b'2';
    let mut unknown_policy = RUNTIME_HOOK_TEMPLATE;
    unknown_policy[31] = b'?';
    for (i, (record, expected)) in [
        (RUNTIME_HOOK_TEMPLATE, "Template"),
        (RuntimeHooks::Disabled.record(), "Disabled"),
        (RuntimeHooks::Enabled.record(), "Enabled"),
        (unknown_version, "Disabled"),
        (unknown_policy, "Disabled"),
    ]
    .into_iter()
    .enumerate()
    {
        let path = dir
            .path()
            .join(format!("app-{i}{}", std::env::consts::EXE_SUFFIX));
        let mut bytes = template.clone();
        bytes[offset..offset + record.len()].copy_from_slice(&record);
        fs::write(&path, bytes).unwrap();
        fs::set_permissions(&path, fs::metadata(&exe).unwrap().permissions()).unwrap();
        #[cfg(target_os = "macos")]
        checked(
            Command::new("codesign")
                .args(["--force", "--sign", "-"])
                .arg(&path)
                .output()
                .unwrap(),
        );
        let output = checked(Command::new(path).output().unwrap());
        assert_eq!(
            std::str::from_utf8(&output.stdout).unwrap().trim(),
            expected
        );
    }
}
