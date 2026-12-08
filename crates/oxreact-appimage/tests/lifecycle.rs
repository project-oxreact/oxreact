// SPDX-License-Identifier: MIT
#![cfg(target_os = "linux")]

use std::{fs, io::Write, os::unix::fs::PermissionsExt, process::Command};

use backhand::{FilesystemCompressor, FilesystemWriter, NodeHeader, compression::Compressor};

#[test]
fn appimage_process_and_filesystem_contract() {
    let tmp = tempfile::tempdir().unwrap();
    let image = tmp.path().join("Test.AppImage");
    let mut template = fs::read(env!("CARGO_BIN_EXE_oxreact-appimage")).unwrap();
    template[8..11].copy_from_slice(b"AI\x02");
    let mut output = fs::File::create(&image).unwrap();
    output.write_all(&template).unwrap();
    let mut fs = FilesystemWriter::default();
    fs.set_root_mode(0o755);
    fs.set_compressor(FilesystemCompressor::new(Compressor::Gzip, None).unwrap());
    let executable = NodeHeader::new(0o755, 0, 0, 0);
    fs.push_dir("bin", executable).unwrap();
    fs.push_file(
        include_bytes!("fixture.sh").as_slice(),
        "bin/probe",
        executable,
    )
    .unwrap();
    fs.push_symlink("bin/probe", "AppRun", executable).unwrap();
    fs.write_with_offset(output, template.len() as u64).unwrap();
    fs::set_permissions(&image, fs::Permissions::from_mode(0o755)).unwrap();
    let status = Command::new("timeout")
        .args(["75", "python3"])
        .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/lifecycle.py"))
        .arg(image)
        .status()
        .unwrap();
    assert!(status.success());
}
