// SPDX-License-Identifier: MIT
//! Integration tests for `oxreact build` orchestration (config loading, app build,
//! `oxreact pack`, and appending to a placeholder runtime binary).

use std::fs;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use oxreact_cli::inspect::{ContainerKind, inspect_path};

fn oxreact_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_oxreact"))
}

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap()
}

fn write_placeholder_runtime(path: &Path) {
    // A compact ELF64 fixture with a read-only data section and a section
    // name table. Its contents fit before the pack's first alignment boundary.
    let mut bytes = vec![0u8; 320];
    bytes[..7].copy_from_slice(b"\x7fELF\x02\x01\x01");
    bytes[16] = 2; // ET_EXEC
    bytes[18] = 62; // EM_X86_64
    bytes[20] = 1;
    bytes[40] = 64; // e_shoff
    bytes[52] = 64;
    bytes[58] = 64;
    bytes[60] = 3;
    bytes[62] = 2; // e_shstrndx
    let rodata = 128;
    bytes[rodata] = 1;
    bytes[rodata + 4] = 1; // SHT_PROGBITS
    bytes[rodata + 8] = 2; // SHF_ALLOC
    bytes[rodata + 24..rodata + 32].copy_from_slice(&256u64.to_le_bytes());
    bytes[rodata + 32] = 32;
    let strings = 192;
    let names = b"\0.rodata\0.shstrtab\0";
    bytes[strings] = 9;
    bytes[strings + 4] = 3; // SHT_STRTAB
    bytes[strings + 24..strings + 32].copy_from_slice(&288u64.to_le_bytes());
    bytes[strings + 32] = names.len() as u8;
    bytes[256..288].copy_from_slice(&oxreact_types::pack::runtime_hooks::RUNTIME_HOOK_TEMPLATE);
    bytes[288..288 + names.len()].copy_from_slice(names);
    fs::write(path, bytes).unwrap();
}

#[test]
fn oxreact_build_runs_app_build_with_oxreact_config_ts_and_assembles_binary() {
    let tmp = std::env::temp_dir().join(format!("oxreact-build-cfg-{}", std::process::id()));
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).unwrap();

    let runtime = tmp.join("placeholder-runtime");
    write_placeholder_runtime(&runtime);

    // Mini project whose `oxreact.config.ts` runs a custom build command emitting into `build/`
    // (mirroring Excalidraw's `build/` outDir) and passing an env flag. The command is a
    // Node script so it runs the same under `sh -c` and Windows' `cmd /C`.
    let app_dir = tmp.join("sample-app");
    fs::create_dir_all(&app_dir).unwrap();
    fs::write(
        app_dir.join("build.mjs"),
        r#"import fs from "node:fs";
fs.mkdirSync("build/assets", { recursive: true });
fs.writeFileSync(
  "build/index.html",
  `<!DOCTYPE html><html><head><link rel="stylesheet" href="/assets/app.css"></head><body><div id="root">${process.env.OXREACT_BUILD_BANNER}</div><script type="module" src="/assets/main.js"></script></body></html>`,
);
fs.writeFileSync("build/assets/app.css", "body{margin:0}\n");
fs.writeFileSync("build/assets/main.js", "export const ok = true;\n");
fs.writeFileSync("build/assets/main.js.map", "{}");
"#,
    )
    .unwrap();
    fs::write(
        app_dir.join("oxreact.config.ts"),
        r#"export default {
  name: "sample-native",
  distribution: { identifier: "org.example.Sample", version: "2.5.1-rc.2+ci.19" },
  window: { resizable: false },
  build: {
    command: "node build.mjs",
    includeSourcemaps: true,
    env: { OXREACT_BUILD_BANNER: "from-config-env" },
    distDir: "build",
  },
};
"#,
    )
    .unwrap();

    let out = Command::new(oxreact_bin())
        .args([
            "build",
            "--no-installer",
            app_dir.to_str().unwrap(),
            "--runtime",
            runtime.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "oxreact build failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );

    assert!(
        fs::read_to_string(app_dir.join("build/index.html"))
            .unwrap()
            .contains("from-config-env"),
        "the config's build env must reach the build command"
    );

    let out_exe = app_dir.join("dist/sample-native");
    assert!(
        out_exe.is_file(),
        "expected output binary at {}",
        out_exe.display()
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(&out_exe).unwrap().permissions().mode();
        assert_eq!(mode & 0o111, 0o111, "built binary must be executable");
    }

    let info = inspect_path(&out_exe).unwrap();
    assert_eq!(info.container, ContainerKind::AppendedBinary);
    let trailer = info.trailer.unwrap();
    assert_eq!(trailer.pack_offset, 4096);
    assert!(trailer.crc_valid);
    let pack = info.pack.unwrap();
    let paths: Vec<&str> = pack.entries.iter().map(|e| e.path.as_str()).collect();
    assert!(paths.contains(&"/__oxreact/document.bin"));
    assert!(paths.contains(&"/__oxreact/manifest.json"));
    assert!(paths.contains(&"/assets/app.css"));
    assert!(paths.contains(&"/assets/main.js"));
    assert!(!paths.contains(&"/assets/main.js.map"));
    let manifest = read_manifest_from_binary(&out_exe);
    assert_eq!(manifest["window"]["resizable"], false);
    assert_eq!(manifest["version"], 1);
    assert_eq!(manifest["distribution"]["identifier"], "org.example.Sample");
    assert_eq!(manifest["distribution"]["version"], "2.5.1-rc.2+ci.19");
    let doc = info.document.unwrap();
    assert_eq!(doc.scripts.len(), 2);

    // Also verify `--skip-app-build --out <custom>` works without re-running build command.
    let custom_out = tmp.join("custom-out-bin");
    let skip_out = Command::new(oxreact_bin())
        .args([
            "build",
            "--no-installer",
            app_dir.to_str().unwrap(),
            "--skip-app-build",
            "--runtime",
            runtime.to_str().unwrap(),
            "--out",
            custom_out.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        skip_out.status.success(),
        "oxreact build --skip-app-build failed: {}",
        String::from_utf8_lossy(&skip_out.stderr)
    );
    assert_eq!(
        inspect_path(&custom_out).unwrap().container,
        ContainerKind::AppendedBinary
    );

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn oxreact_build_streams_both_app_build_outputs_before_reporting_failure() {
    let app = tempfile::tempdir().unwrap();
    fs::write(
        app.path().join("oxreact.config.json"),
        r#"{"name":"build-output","build":{"command":"node wait.mjs"}}"#,
    )
    .unwrap();
    // Stay alive until the parent has read both streams. A deadline also
    // bounds the test when the CLI accidentally buffers the app's output.
    fs::write(
        app.path().join("wait.mjs"),
        r#"import fs from "node:fs";
console.log("building on stdout");
console.error("building on stderr");
const deadline = Date.now() + 10_000;
const timer = setInterval(() => {
  const acknowledged = fs.existsSync("ack");
  if (acknowledged || Date.now() >= deadline) {
    clearInterval(timer);
    process.exitCode = acknowledged ? 17 : 18;
  }
}, 20);
"#,
    )
    .unwrap();

    let mut cli = Command::new(oxreact_bin())
        .arg("build")
        .arg("--no-installer")
        .arg(app.path())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdout = BufReader::new(cli.stdout.take().unwrap());
    let mut stderr = BufReader::new(cli.stderr.take().unwrap());
    let mut out_line = String::new();
    let mut err_line = String::new();
    stdout.read_line(&mut out_line).unwrap();
    stderr.read_line(&mut err_line).unwrap();
    fs::write(app.path().join("ack"), b"").unwrap();

    let mut diagnostic = String::new();
    stderr.read_to_string(&mut diagnostic).unwrap();
    assert_eq!(cli.wait().unwrap().code(), Some(1));
    assert_eq!(out_line.trim_end(), "building on stdout");
    assert_eq!(err_line.trim_end(), "building on stderr");
    assert!(
        diagnostic.contains("command \"node wait.mjs\" failed"),
        "{diagnostic}"
    );
    assert!(
        diagnostic.contains("17") || diagnostic.contains("0x11"),
        "{diagnostic}"
    );
}

#[test]
fn oxreact_build_runs_a_configured_command_that_starts_and_ends_with_quotes() {
    let tmp = std::env::temp_dir().join(format!("oxreact-build-quoted-{}", std::process::id()));
    let _ = fs::remove_dir_all(&tmp);
    let app_dir = tmp.join("quoted app");
    fs::create_dir_all(&app_dir).unwrap();
    let runtime = tmp.join("placeholder-runtime");
    write_placeholder_runtime(&runtime);
    fs::write(
        app_dir.join("build.mjs"),
        r#"import fs from "node:fs";
fs.mkdirSync("build", { recursive: true });
fs.writeFileSync("build/index.html", `<!DOCTYPE html><p>${process.argv[2]}</p>`);
"#,
    )
    .unwrap();
    // A quoted program and a quoted argument: cmd keeps this line intact only
    // when it is run as `cmd /S /C "<line>"`.
    fs::write(
        app_dir.join("oxreact.config.ts"),
        r#"export default {
  name: "quoted",
  build: { command: '"node" "build.mjs" "quoted arg"', distDir: "build" },
};
"#,
    )
    .unwrap();

    let out = Command::new(oxreact_bin())
        .args([
            "build",
            "--no-installer",
            app_dir.to_str().unwrap(),
            "--runtime",
            runtime.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "oxreact build with a quoted command failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        fs::read_to_string(app_dir.join("build/index.html"))
            .unwrap()
            .contains("quoted arg")
    );
    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn oxreact_build_packages_real_vite_counter_app_with_placeholder_runtime() {
    let tmp = std::env::temp_dir().join(format!("oxreact-build-counter-{}", std::process::id()));
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).unwrap();

    let runtime = tmp.join("placeholder-runtime");
    write_placeholder_runtime(&runtime);
    let out_exe = tmp.join("counter-native");
    let counter_dir = repo_root().join("apps/counter");

    let out = Command::new(oxreact_bin())
        .args([
            "build",
            "--no-installer",
            counter_dir.to_str().unwrap(),
            "--runtime",
            runtime.to_str().unwrap(),
            "--out",
            out_exe.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "oxreact build apps/counter failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );

    let info = inspect_path(&out_exe).unwrap();
    assert_eq!(info.container, ContainerKind::AppendedBinary);
    assert!(info.trailer.unwrap().crc_valid);
    let pack = info.pack.unwrap();
    assert!(
        pack.entries
            .iter()
            .any(|e| e.path == "/__oxreact/document.bin")
    );
    assert!(
        pack.entries
            .iter()
            .any(|e| e.path.starts_with("/assets/") && e.path.ends_with(".js"))
    );
    assert!(
        pack.entries
            .iter()
            .any(|e| e.path.starts_with("/assets/") && e.path.ends_with(".css"))
    );

    // No `oxreact.config` window block: the app name and the documented 1280x800
    // defaults still reach the manifest, instead of the runtime's own title.
    let manifest = read_manifest_from_binary(&out_exe);
    assert_eq!(manifest["window"]["title"], "app-counter");
    assert_eq!(manifest["window"]["width"], 1280);
    assert_eq!(manifest["window"]["height"], 800);

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn oxreact_build_resolves_cli_path_flags_against_cwd_and_writes_network_allow_manifest() {
    let tmp = std::env::temp_dir().join(format!("oxreact-build-cwd-{}", std::process::id()));
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(tmp.join("bin")).unwrap();
    fs::create_dir_all(tmp.join("cfg")).unwrap();
    fs::create_dir_all(tmp.join("prebuilt-dist")).unwrap();
    fs::create_dir_all(tmp.join("apps/nested")).unwrap();

    write_placeholder_runtime(&tmp.join("bin/oxreact-runtime"));
    fs::write(
        tmp.join("prebuilt-dist/index.html"),
        "<!DOCTYPE html><html><body><p>cwd</p></body></html>",
    )
    .unwrap();
    fs::write(
        tmp.join("cfg/oxreact.config.json"),
        r#"{
  "name": "cwd-app",
  "shell": {"fileAssociations": [{"name": "Notes", "extensions": ["NOTE"], "mimeType": "text/plain"}]},
  "network": {
    "allow": ["https://api.example.test", "wss://live.example.test:8443"]
  }
}"#,
    )
    .unwrap();

    // Every path flag is relative to `tmp` (CWD), NOT to `apps/nested`.
    let out = Command::new(oxreact_bin())
        .current_dir(&tmp)
        .args([
            "build",
            "--no-installer",
            "apps/nested",
            "--skip-app-build",
            "--config",
            "cfg/oxreact.config.json",
            "--dist",
            "prebuilt-dist",
            "--runtime",
            "bin/oxreact-runtime",
            "--out",
            "out/cwd-app",
            "--oxpak-out",
            "out/cwd-app.oxpak",
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "oxreact build with CWD-relative flags failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );

    let out_exe = tmp.join("out/cwd-app");
    let out_oxpak = tmp.join("out/cwd-app.oxpak");
    assert!(
        out_exe.is_file(),
        "expected binary at CWD-relative out/cwd-app"
    );
    assert!(
        out_oxpak.is_file(),
        "expected oxpak at CWD-relative out/cwd-app.oxpak"
    );

    let info = inspect_path(&out_exe).unwrap();
    assert_eq!(info.container, ContainerKind::AppendedBinary);
    let pack = info.pack.unwrap();
    let manifest_entry = pack
        .entries
        .iter()
        .find(|e| e.path == "/__oxreact/manifest.json")
        .expect("manifest entry");
    let oxpak_bytes = fs::read(&out_oxpak).unwrap();
    let start = pack.data_offset as usize + manifest_entry.data_off as usize;
    let end = start + manifest_entry.data_len as usize;
    let manifest: serde_json::Value = serde_json::from_slice(&oxpak_bytes[start..end]).unwrap();
    assert_eq!(manifest["app_name"], "cwd-app");
    assert_eq!(manifest["shell"]["singleInstance"], true);
    assert_eq!(
        manifest["shell"]["fileAssociations"][0]["extensions"],
        serde_json::json!(["note"])
    );
    assert!(manifest.get("dev").is_none());
    assert_eq!(
        manifest["network"]["allow"],
        serde_json::json!(["https://api.example.test", "wss://live.example.test:8443"])
    );

    let _ = fs::remove_dir_all(&tmp);
}

/// Reads `/__oxreact/manifest.json` out of an appended runtime binary.
fn read_manifest_from_binary(path: &Path) -> serde_json::Value {
    let info = inspect_path(path).unwrap();
    let trailer = info.trailer.unwrap();
    let pack = info.pack.unwrap();
    let entry = pack
        .entries
        .iter()
        .find(|entry| entry.path == "/__oxreact/manifest.json")
        .expect("manifest entry");
    let bytes = fs::read(path).unwrap();
    let start = trailer.pack_offset as usize + pack.data_offset as usize + entry.data_off as usize;
    let end = start + entry.data_len as usize;
    serde_json::from_slice(&bytes[start..end]).unwrap()
}

#[test]
fn oxreact_build_writes_the_window_block_from_oxreact_config() {
    let tmp = std::env::temp_dir().join(format!("oxreact-build-window-{}", std::process::id()));
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(tmp.join("app/dist")).unwrap();
    write_placeholder_runtime(&tmp.join("runtime"));

    fs::write(
        tmp.join("app/dist/index.html"),
        "<!DOCTYPE html><html><body><p>window</p></body></html>",
    )
    .unwrap();
    fs::write(
        tmp.join("app/oxreact.config.json"),
        r#"{
  "name": "window-app",
  "window": { "title": "Acme Console", "width": 1024, "height": 768 }
}"#,
    )
    .unwrap();

    let out = Command::new(oxreact_bin())
        .current_dir(&tmp)
        .args([
            "build",
            "--no-installer",
            "app",
            "--skip-app-build",
            "--runtime",
            "runtime",
            "--out",
            "out/window-app",
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "oxreact build failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );

    let manifest = read_manifest_from_binary(&tmp.join("out/window-app"));
    assert_eq!(manifest["app_name"], "window-app");
    assert_eq!(manifest["window"]["title"], "Acme Console");
    assert_eq!(manifest["window"]["width"], 1024);
    assert_eq!(manifest["window"]["height"], 768);
    assert_eq!(manifest["window"]["resizable"], true);
    // The reported build size is part of the CLI output.
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("MiB"),
        "oxreact build must report the binary size: {stdout}"
    );

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn oxreact_build_skip_app_build_never_packs_a_previous_appended_runtime() {
    let tmp = std::env::temp_dir().join(format!("oxreact-build-repack-{}", std::process::id()));
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(tmp.join("app/dist")).unwrap();
    write_placeholder_runtime(&tmp.join("runtime"));
    fs::write(
        tmp.join("app/dist/index.html"),
        "<!DOCTYPE html><html><body><div id=\"root\"></div></body></html>",
    )
    .unwrap();
    fs::write(tmp.join("app/dist/main.js"), "export const ok = true;\n").unwrap();

    // First build puts an appended runtime inside the web directory.
    let first = Command::new(oxreact_bin())
        .args([
            "build",
            "--no-installer",
            tmp.join("app").to_str().unwrap(),
            "--skip-app-build",
            "--dist",
            tmp.join("app/dist").to_str().unwrap(),
            "--runtime",
            tmp.join("runtime").to_str().unwrap(),
            "--out",
            tmp.join("app/dist/app-v1").to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        first.status.success(),
        "first build failed: {}",
        String::from_utf8_lossy(&first.stderr)
    );

    fs::create_dir(tmp.join("app/dist/installers")).unwrap();
    fs::write(
        tmp.join("app/dist/installers/previous.AppImage"),
        b"older release",
    )
    .unwrap();
    fs::create_dir_all(tmp.join("app/dist/assets/installers")).unwrap();
    fs::write(tmp.join("app/dist/assets/installers/help.txt"), b"help").unwrap();
    // The second build must not pack `app-v1` (a 229 MB runtime would triple the output).
    let second = Command::new(oxreact_bin())
        .args([
            "build",
            "--no-installer",
            tmp.join("app").to_str().unwrap(),
            "--skip-app-build",
            "--dist",
            tmp.join("app/dist").to_str().unwrap(),
            "--runtime",
            tmp.join("runtime").to_str().unwrap(),
            "--out",
            tmp.join("app/dist/app-v2").to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        second.status.success(),
        "second build failed: {}",
        String::from_utf8_lossy(&second.stderr)
    );

    let info = inspect_path(&tmp.join("app/dist/app-v2")).unwrap();
    let paths: Vec<String> = info
        .pack
        .unwrap()
        .entries
        .iter()
        .map(|entry| entry.path.clone())
        .collect();
    assert!(
        !paths.iter().any(|path| path == "/app-v1"),
        "previous build output was packed: {paths:?}"
    );
    assert!(
        !paths
            .iter()
            .any(|path| path == "/installers/previous.AppImage")
    );
    assert!(
        paths
            .iter()
            .any(|path| path == "/assets/installers/help.txt")
    );
    assert!(paths.iter().any(|path| path == "/main.js"));
    assert!(paths.iter().any(|path| path == "/index.html"));

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn oxreact_build_packs_declared_assets_at_their_exact_paths() {
    let tmp = std::env::temp_dir().join(format!("oxreact-build-assets-{}", std::process::id()));
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(tmp.join("app/dist")).unwrap();
    fs::create_dir_all(tmp.join("cfg")).unwrap();
    write_placeholder_runtime(&tmp.join("runtime"));
    fs::write(
        tmp.join("app/dist/index.html"),
        "<!DOCTYPE html><html><body><p>assets</p></body></html>",
    )
    .unwrap();
    fs::write(tmp.join("cfg/extra.woff2"), b"font-bytes").unwrap();
    // `assets[].file` resolves against the config file's directory.
    fs::write(
        tmp.join("cfg/oxreact.config.json"),
        r#"{
  "name": "asset-app",
  "assets": [
    { "path": "/assets/Assistant-Bold.woff2", "file": "extra.woff2" }
  ]
}"#,
    )
    .unwrap();

    let out = Command::new(oxreact_bin())
        .current_dir(&tmp)
        .args([
            "build",
            "--no-installer",
            "app",
            "--skip-app-build",
            "--dist",
            "app/dist",
            "--config",
            "cfg/oxreact.config.json",
            "--runtime",
            "runtime",
            "--out",
            "out/asset-app",
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "oxreact build failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );

    let info = inspect_path(&tmp.join("out/asset-app")).unwrap();
    let trailer = info.trailer.clone().unwrap();
    let pack = info.pack.clone().unwrap();
    let entry = pack
        .entries
        .iter()
        .find(|entry| entry.path == "/assets/Assistant-Bold.woff2")
        .expect("declared asset must be packed at its path")
        .clone();
    assert_eq!(entry.mime, "font/woff2");
    let bytes = fs::read(tmp.join("out/asset-app")).unwrap();
    let start = trailer.pack_offset as usize + pack.data_offset as usize + entry.data_off as usize;
    assert_eq!(
        &bytes[start..start + entry.data_len as usize],
        b"font-bytes"
    );

    let _ = fs::remove_dir_all(&tmp);
}

fn minimal_pe32_plus_runtime() -> Vec<u8> {
    let mut pe = vec![0u8; 0x400];
    pe[0..2].copy_from_slice(b"MZ");
    pe[60..64].copy_from_slice(&0x80u32.to_le_bytes());
    let off = 0x80usize;
    pe[off..off + 4].copy_from_slice(b"PE\0\0");
    let coff = off + 4;
    pe[coff..coff + 2].copy_from_slice(&0x8664u16.to_le_bytes());
    pe[coff + 2..coff + 4].copy_from_slice(&1u16.to_le_bytes());
    pe[coff + 16..coff + 18].copy_from_slice(&240u16.to_le_bytes());
    pe[coff + 18..coff + 20].copy_from_slice(&0x0022u16.to_le_bytes());
    let opt = coff + 20;
    pe[opt..opt + 2].copy_from_slice(&0x020bu16.to_le_bytes());
    pe[opt + 4..opt + 8].copy_from_slice(&0x200u32.to_le_bytes());
    pe[opt + 16..opt + 20].copy_from_slice(&0x1000u32.to_le_bytes());
    pe[opt + 20..opt + 24].copy_from_slice(&0x1000u32.to_le_bytes());
    pe[opt + 24..opt + 32].copy_from_slice(&0x1_4000_0000u64.to_le_bytes());
    pe[opt + 32..opt + 36].copy_from_slice(&0x1000u32.to_le_bytes());
    pe[opt + 36..opt + 40].copy_from_slice(&0x200u32.to_le_bytes());
    pe[opt + 40..opt + 42].copy_from_slice(&6u16.to_le_bytes());
    pe[opt + 48..opt + 50].copy_from_slice(&6u16.to_le_bytes());
    pe[opt + 56..opt + 60].copy_from_slice(&0x2000u32.to_le_bytes());
    pe[opt + 60..opt + 64].copy_from_slice(&0x200u32.to_le_bytes());
    pe[opt + 68..opt + 70].copy_from_slice(&2u16.to_le_bytes());
    pe[opt + 108..opt + 112].copy_from_slice(&16u32.to_le_bytes());
    let sec = opt + 240;
    pe[sec..sec + 6].copy_from_slice(b".rdata");
    pe[sec + 8..sec + 12].copy_from_slice(&0x100u32.to_le_bytes());
    pe[sec + 12..sec + 16].copy_from_slice(&0x1000u32.to_le_bytes());
    pe[sec + 16..sec + 20].copy_from_slice(&0x200u32.to_le_bytes());
    pe[sec + 20..sec + 24].copy_from_slice(&0x200u32.to_le_bytes());
    pe[sec + 36..sec + 40].copy_from_slice(&0x4000_0040u32.to_le_bytes());
    pe[0x200..0x220].copy_from_slice(&oxreact_types::pack::runtime_hooks::RUNTIME_HOOK_TEMPLATE);
    pe
}

fn make_test_png(size: u32, rgba: [u8; 4]) -> Vec<u8> {
    let mut out = Vec::new();
    let img = image::RgbaImage::from_pixel(size, size, image::Rgba(rgba));
    image::DynamicImage::ImageRgba8(img)
        .write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)
        .unwrap();
    out
}

#[test]
fn oxreact_build_embeds_icons_for_macos_windows_and_linux() {
    let tmp = tempfile::tempdir().unwrap();
    let app = tmp.path().join("app");
    fs::create_dir_all(app.join("dist")).unwrap();
    fs::write(
        app.join("dist/index.html"),
        "<!DOCTYPE html><html><body>icon test</body></html>",
    )
    .unwrap();
    fs::write(
        app.join("app-icon.png"),
        make_test_png(128, [0x22, 0x66, 0xcc, 0xff]),
    )
    .unwrap();
    fs::write(
        app.join("win-icon.png"),
        make_test_png(64, [0xee, 0x44, 0x22, 0xff]),
    )
    .unwrap();
    fs::write(
        app.join("oxreact.config.json"),
        r#"{
  "name": "icon-app",
  "icon": "./app-icon.png",
  "window": {
    "title": "Icon App",
    "icon": "./win-icon.png"
  }
}"#,
    )
    .unwrap();

    // 1. Linux ELF runtime: writes <out>.png and <out>.desktop, packs /__oxreact/icon.png,
    //    and rebuilding inside dist/ never packs the generated sidecars.
    let elf_rt = tmp.path().join("elf-runtime");
    write_placeholder_runtime(&elf_rt);
    for _ in 0..2 {
        let out = Command::new(oxreact_bin())
            .args([
                "build",
                "--no-installer",
                app.to_str().unwrap(),
                "--skip-app-build",
                "--runtime",
                elf_rt.to_str().unwrap(),
            ])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "Linux ELF oxreact build failed:\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    let elf_out = app.join("dist/icon-app");
    let linux_png = app.join("dist/icon-app.png");
    let linux_desktop = app.join("dist/icon-app.desktop");
    assert!(elf_out.is_file());
    assert!(linux_png.is_file());
    assert!(linux_desktop.is_file());
    let desktop_text = fs::read_to_string(&linux_desktop).unwrap();
    assert!(desktop_text.contains("Name=Icon App\n"));
    assert!(desktop_text.contains("StartupWMClass=app.oxreact.icon-app\n"));
    assert!(desktop_text.contains("icon-app.png\n"));
    let elf_info = inspect_path(&elf_out).unwrap();
    let elf_pack = elf_info.pack.unwrap();
    let elf_paths: Vec<&str> = elf_pack.entries.iter().map(|e| e.path.as_str()).collect();
    assert!(elf_paths.contains(&oxreact_types::pack::ICON_PATH));
    assert!(!elf_paths.contains(&"/icon-app.png"));
    assert!(!elf_paths.contains(&"/icon-app.desktop"));

    // 2. macOS Mach-O runtime: writes AppIcon.icns and CFBundleIconFile into .app bundle.
    #[cfg(target_os = "macos")]
    {
        let macho_rt = tmp.path().join("macho-runtime");
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/support/hook_probe.rs");
        assert!(
            Command::new("rustc")
                .arg(source)
                .args(["--edition=2024", "-O", "-o"])
                .arg(&macho_rt)
                .status()
                .unwrap()
                .success()
        );
        let mac_out = tmp.path().join("out/icon-app");
        let out = Command::new(oxreact_bin())
            .args([
                "build",
                "--no-installer",
                app.to_str().unwrap(),
                "--skip-app-build",
                "--runtime",
                macho_rt.to_str().unwrap(),
                "--out",
                mac_out.to_str().unwrap(),
            ])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "macOS oxreact build failed:\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let bundle = tmp.path().join("out/icon-app.app");
        let icns = fs::read(bundle.join("Contents/Resources/AppIcon.icns")).unwrap();
        assert!(icns.starts_with(b"icns"));
        let plist = fs::read_to_string(bundle.join("Contents/Info.plist")).unwrap();
        assert!(plist.contains("<key>CFBundleIconFile</key>\n\t<string>AppIcon</string>"));
        let mac_pack_info = inspect_path(&bundle.join("Contents/Resources/app.oxpak")).unwrap();
        assert!(
            mac_pack_info
                .pack
                .unwrap()
                .entries
                .iter()
                .any(|e| e.path == oxreact_types::pack::ICON_PATH)
        );
    }

    // 3. Windows PE32+ runtime: embeds RT_ICON/RT_GROUP_ICON before appending .oxpak.
    let pe_rt = tmp.path().join("win-runtime.exe");
    fs::write(&pe_rt, minimal_pe32_plus_runtime()).unwrap();
    let win_out_base = tmp.path().join("out/icon-win");
    let out = Command::new(oxreact_bin())
        .args([
            "build",
            "--no-installer",
            app.to_str().unwrap(),
            "--skip-app-build",
            "--runtime",
            pe_rt.to_str().unwrap(),
            "--out",
            win_out_base.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "Windows PE oxreact build failed:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let win_exe = tmp.path().join("out/icon-win.exe");
    let win_info = inspect_path(&win_exe).unwrap();
    assert_eq!(win_info.container, ContainerKind::AppendedBinary);
    let win_trailer = win_info.trailer.unwrap();
    assert!(win_trailer.crc_valid);
    assert!(
        win_info
            .pack
            .unwrap()
            .entries
            .iter()
            .any(|e| e.path == oxreact_types::pack::ICON_PATH)
    );
    let win_bytes = fs::read(&win_exe).unwrap();
    let parsed_pe = editpe::Image::parse(&win_bytes[..win_trailer.pack_offset as usize]).unwrap();
    let rsrc = parsed_pe
        .resource_directory()
        .expect("embedded PE .rsrc section");
    assert!(
        rsrc.get_main_icon().unwrap().is_some(),
        "PE binary must contain embedded RT_GROUP_ICON/RT_ICON"
    );
}

#[test]
fn dry_run_resolves_installer_from_the_runtime_without_writing_output() {
    let tmp = tempfile::tempdir().unwrap();
    let app = tmp.path();
    let rt = app.join("windows-template");
    fs::write(&rt, minimal_pe32_plus_runtime()).unwrap();
    fs::write(app.join("oxreact.config.json"),r#"{"name":"notes","build":{"command":"does-not-exist"},"distribution":{"identifier":"org.example.Notes","version":"1.2.3-rc.4+main"}}"#).unwrap();
    let out = Command::new(oxreact_bin())
        .arg("build")
        .arg(app)
        .arg("--runtime")
        .arg(&rt)
        .arg("--dry-run")
        .env_remove("OXREACT_WINDOWS_SIGN_THUMBPRINT")
        .env_remove("OXREACT_WINDOWS_TIMESTAMP_URL")
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let plan: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(plan["os"], "windows");
    assert_eq!(plan["architectures"], serde_json::json!(["x86_64"]));
    assert_eq!(plan["kind"], "Nsis");
    assert_eq!(
        plan["commands"],
        serde_json::json!([["makensis", "/NOCONFIG", "installer.nsi"]])
    );
    let signed = Command::new(oxreact_bin())
        .args(["build", "--dry-run", "--runtime"])
        .arg(&rt)
        .arg(app)
        .env("OXREACT_WINDOWS_SIGN_THUMBPRINT", "ab".repeat(20))
        .env(
            "OXREACT_WINDOWS_TIMESTAMP_URL",
            "https://tsa.example/rfc3161",
        )
        .output()
        .unwrap();
    assert!(signed.status.success(), "{signed:?}");
    let signed: serde_json::Value = serde_json::from_slice(&signed.stdout).unwrap();
    let commands = signed["commands"].as_array().unwrap();
    let targets: Vec<_> = commands
        .iter()
        .filter(|args| args[1] == "sign")
        .map(|a| a[10].as_str().unwrap())
        .collect();
    assert_eq!(targets, ["app.exe", "uninstall.exe", "package.exe"]);

    assert_eq!(plan["version"], "1.2.3-rc.4+main");
    assert!(!app.join("dist").exists());
}
