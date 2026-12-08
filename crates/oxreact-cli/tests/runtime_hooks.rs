// SPDX-License-Identifier: MIT
//! The build changes data after the Rust optimizer and linker have finished.
//! Exercise the host's actual reader in a stripped executable on this target.

use oxreact_types::pack::runtime_hooks::{RUNTIME_HOOK_TEMPLATE, RuntimeHooks};
use oxreact_types::pack::v2::CAPABILITY;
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
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/support/hook_probe.rs");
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
    // Exercise the normal build command as well as the reader in isolation.
    let web = dir.path().join("web");
    fs::create_dir(&web).unwrap();
    fs::write(web.join("index.html"), "<html><body>test</body></html>").unwrap();
    let config = dir.path().join("oxreact.config.json");
    for (enabled, expected) in [(false, "Disabled"), (true, "Enabled")] {
        fs::write(
            &config,
            format!(r#"{{"build":{{"developerHooks":{enabled}}}}}"#),
        )
        .unwrap();
        let out = dir.path().join(format!("sealed-{enabled}"));
        checked(
            Command::new(env!("CARGO_BIN_EXE_oxreact"))
                .arg("build")
                .arg("--no-installer")
                .arg(dir.path())
                .args(["--skip-app-build", "--dist"])
                .arg(&web)
                .arg("--runtime")
                .arg(&exe)
                .arg("--out")
                .arg(&out)
                .output()
                .unwrap(),
        );
        let executable = if cfg!(windows) {
            out.with_extension("exe")
        } else if cfg!(target_os = "macos") {
            out.with_extension("app")
                .join("Contents/MacOS")
                .join(out.file_name().unwrap())
        } else {
            out
        };
        let output = checked(Command::new(&executable).output().unwrap());
        assert_eq!(
            std::str::from_utf8(&output.stdout).unwrap().trim(),
            expected
        );
        let rejected = Command::new(env!("CARGO_BIN_EXE_oxreact"))
            .arg("build")
            .arg("--no-installer")
            .arg(dir.path())
            .args(["--skip-app-build", "--dist"])
            .arg(&web)
            .arg("--runtime")
            .arg(&executable)
            .output()
            .unwrap();
        assert!(!rejected.status.success());
        assert!(
            String::from_utf8_lossy(&rejected.stderr).contains("already personalized"),
            "{rejected:?}"
        );
    }
    let template = fs::read(&exe).unwrap();
    let offsets: Vec<_> = template
        .windows(RUNTIME_HOOK_TEMPLATE.len())
        .enumerate()
        .filter_map(|(i, w)| (w == RUNTIME_HOOK_TEMPLATE).then_some(i))
        .collect();
    assert_eq!(offsets.len(), 1, "ambiguous template marker");
    let offset = offsets[0];
    let capability = &template[offset + RUNTIME_HOOK_TEMPLATE.len()..][..CAPABILITY.len()];
    assert_eq!(
        capability, CAPABILITY,
        "the probe must advertise the real v2 capability"
    );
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
