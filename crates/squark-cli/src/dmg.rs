// SPDX-License-Identifier: MIT
//! Assemble and verify the staged app and disk image using Apple's distribution tools.
use std::ffi::OsStr;
use std::fs;
use std::path::Path;
use std::process::Command;

use crate::{distribution::MacSigning, error::CliError};

const DEVELOPER_ID: &str = "=anchor apple generic and certificate 1[field.1.2.840.113635.100.6.2.6] exists and certificate leaf[field.1.2.840.113635.100.6.1.13] exists";
const ENTITLEMENTS: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict><key>com.apple.security.cs.allow-jit</key><true/></dict></plist>
"#;

const INTEL_ENTITLEMENTS: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict><key>com.apple.security.cs.allow-jit</key><true/><key>com.apple.security.cs.allow-unsigned-executable-memory</key><true/></dict></plist>
"#;

fn command(tool: &str, args: &[&str], path: &Path) -> Command {
    let mut cmd = Command::new(tool);
    cmd.args(args).arg(path);
    cmd
}

fn notarize(commands: &mut Vec<Command>, submission: &Path, staple: &Path, profile: &str) {
    let mut submit = Command::new("xcrun");
    submit.args(["notarytool", "submit"]).arg(submission).args([
        "--keychain-profile",
        profile,
        "--wait",
        "--timeout",
        "30m",
        "--output-format",
        "json",
    ]);
    commands.push(submit);
    for action in ["staple", "validate"] {
        commands.push(command("xcrun", &["stapler", action], staple));
    }
}

/// Used by both dry-run and the native build. The source directory contains
/// only the finished bundle and the Applications link.
pub(crate) fn commands(
    signing: &MacSigning,
    id: &str,
    architectures: &[&str],
    bundle: &Path,
    disk: Option<&Path>,
    work: &Path,
) -> Vec<Command> {
    let sign_app = |entitlements: &str| {
        let mut cmd = Command::new("codesign");
        cmd.args([
            "--force",
            "--sign",
            signing.identity.as_deref().unwrap_or("-"),
        ]);
        if signing.identity.is_some() {
            cmd.arg("--timestamp");
        }
        cmd.args(["--options", "runtime", "--entitlements"])
            .arg(work.join(entitlements))
            .arg(bundle);
        cmd
    };
    let mut steps = Vec::new();
    if architectures.len() == 2 {
        // Both signatures seal the same Info.plist and resources. Preserve the
        // signed arm64 slice before replacing the executable with thin Intel.
        let executable = bundle
            .join("Contents/MacOS")
            .join(bundle.file_stem().expect("bundle name"));
        let arm = work.join("signed-arm64");
        steps.push(sign_app("jit.plist"));
        for (arch, output) in [("arm64", &arm), ("x86_64", &executable)] {
            let mut thin = Command::new("lipo");
            thin.arg(&executable)
                .args(["-thin", arch, "-output"])
                .arg(output);
            steps.push(thin);
        }
        steps.push(sign_app("intel.plist"));
        let mut combine = Command::new("lipo");
        combine
            .arg("-create")
            .arg(&arm)
            .arg(&executable)
            .arg("-output")
            .arg(&executable);
        steps.push(combine);
    } else {
        steps.push(sign_app(if architectures == ["x86_64"] {
            "intel.plist"
        } else {
            "jit.plist"
        }));
    }
    let mut verify = Command::new("codesign");
    verify.args(["--verify", "--deep", "--strict", "--all-architectures"]);
    if signing.identity.is_some() {
        verify.args(["-R", DEVELOPER_ID]);
    }
    verify.arg(bundle);
    steps.push(verify);
    if let Some(profile) = &signing.notary_profile {
        let archive = work.join("submission.zip");
        let mut zip = Command::new("ditto");
        zip.args(["-c", "-k", "--keepParent"])
            .arg(bundle)
            .arg(&archive);
        steps.push(zip);
        notarize(&mut steps, &archive, bundle, profile);
    }
    if let Some(disk) = disk {
        let mut create = Command::new("hdiutil");
        create
            .args([
                "create", "-ov", "-format", "UDZO", "-fs", "HFS+", "-volname",
            ])
            .arg(bundle.file_stem().expect("bundle name"))
            .arg("-srcfolder")
            .arg(bundle.parent().expect("staged bundle directory"))
            .arg(disk);
        steps.push(create);
        if let Some(identity) = &signing.identity {
            let mut sign = Command::new("codesign");
            sign.args(["--force", "--sign", identity, "--timestamp", "--identifier"])
                .arg(format!("{id}.dmg"))
                .arg(disk);
            steps.push(sign);
            steps.push(command(
                "codesign",
                &["--verify", "--strict", "-R", DEVELOPER_ID],
                disk,
            ));
        }
        if let Some(profile) = &signing.notary_profile {
            notarize(&mut steps, disk, disk, profile);
        }
        steps.push(command("hdiutil", &["verify"], disk));
    }
    steps
}

pub(crate) fn describe(steps: Vec<Command>) -> Vec<Vec<String>> {
    steps
        .iter()
        .map(|c| {
            std::iter::once(c.get_program())
                .chain(c.get_args())
                .map(|a| a.to_string_lossy().into_owned())
                .collect()
        })
        .collect()
}

pub(crate) fn finalize(
    signing: &MacSigning,
    id: &str,
    architectures: &[&str],
    bundle: &Path,
    disk: Option<&Path>,
    work: &Path,
) -> Result<(), CliError> {
    for (name, contents) in [
        ("jit.plist", ENTITLEMENTS),
        ("intel.plist", INTEL_ENTITLEMENTS),
    ] {
        let path = work.join(name);
        fs::write(&path, contents).map_err(|source| CliError::Io { path, source })?;
    }
    for mut cmd in commands(signing, id, architectures, bundle, disk, work) {
        let tool = cmd.get_program().to_string_lossy().into_owned();
        let result = cmd.output().map_err(|source| CliError::Io {
            path: tool.clone().into(),
            source,
        })?;
        if cmd
            .get_args()
            .take(2)
            .eq([OsStr::new("notarytool"), OsStr::new("submit")])
        {
            let response: serde_json::Value =
                serde_json::from_slice(&result.stdout).unwrap_or_default();
            let status = response["status"].as_str().unwrap_or("no final status");
            if !result.status.success() || status != "Accepted" {
                let submission = response["id"].as_str().unwrap_or("unknown");
                let mut detail = format!(
                    "submission {submission}: {status} ({}). {}",
                    result.status,
                    String::from_utf8_lossy(&result.stderr)
                );
                if status == "Invalid"
                    && let Some(profile) = &signing.notary_profile
                    && let Ok(log) = Command::new("xcrun")
                        .args([
                            "notarytool",
                            "log",
                            submission,
                            "--keychain-profile",
                            profile,
                        ])
                        .output()
                {
                    detail.push_str(&String::from_utf8_lossy(&log.stdout));
                }
                return Err(CliError::CommandFailed {
                    command: "xcrun notarytool submit".into(),
                    detail,
                });
            }
        } else if !result.status.success() {
            return Err(CliError::CommandFailed {
                command: tool,
                detail: format!(
                    "{}: {}{}",
                    result.status,
                    String::from_utf8_lossy(&result.stderr),
                    String::from_utf8_lossy(&result.stdout)
                ),
            });
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::installer::{InstallerKind, InstallerOutput};

    #[test]
    fn developer_id_plan_staples_the_app_before_creating_the_image() {
        let signing = MacSigning {
            identity: Some("Developer ID Application: Example".into()),
            notary_profile: Some("release".into()),
        };
        let work = Path::new("release staging");
        let bundle = work.join("image/Notes.app");
        let disk = work.join("Notes.dmg");
        let commands = describe(commands(
            &signing,
            "org.example.notes",
            &["aarch64"],
            &bundle,
            Some(&disk),
            work,
        ));
        let steps: Vec<_> = commands.iter().map(|args| args[..2].join(" ")).collect();
        assert_eq!(
            steps,
            [
                "codesign --force",
                "codesign --verify",
                "ditto -c",
                "xcrun notarytool",
                "xcrun stapler",
                "xcrun stapler",
                "hdiutil create",
                "codesign --force",
                "codesign --verify",
                "xcrun notarytool",
                "xcrun stapler",
                "xcrun stapler",
                "hdiutil verify"
            ]
        );
        assert!(commands[0].contains(&"--timestamp".into()));
        assert_eq!(commands[4].last().unwrap(), bundle.to_str().unwrap());
        assert_eq!(commands[11].last().unwrap(), disk.to_str().unwrap());
    }

    #[test]
    fn a_universal_disk_has_one_verified_file_and_two_update_records() {
        let tmp = tempfile::tempdir().unwrap();
        let plan = InstallerOutput {
            os: "darwin",
            architectures: vec!["aarch64", "x86_64"],
            kind: InstallerKind::Dmg,
            identifier: "org.example.notes".into(),
            version: "1.0.0".into(),
            path: tmp.path().join("notes.dmg"),
            bundle_path: Some(tmp.path().join("notes.app")),
            commands: vec![],
        };
        let file = tempfile::NamedTempFile::new_in(tmp.path()).unwrap();
        fs::write(file.path(), b"final stapled bytes").unwrap();
        let records = plan.publish(file, true).unwrap();
        assert_eq!(records.len(), 2);
        for (record, arch) in records.iter().zip(plan.architectures) {
            assert_eq!(record.arch, arch);
            assert_eq!(record.path, plan.path);
            assert_eq!(record.bundle_path, plan.bundle_path);
            assert!(record.signed);
            assert_eq!(record.bytes, 19);
        }
    }
}
