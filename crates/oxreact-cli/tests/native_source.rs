// SPDX-License-Identifier: MIT

use std::{
    fs,
    io::{BufRead, BufReader, Write},
    net::TcpListener,
    path::Path,
    process::Command,
    thread,
    time::{Duration, Instant},
};

use serde_json::json;

fn project(dir: &Path, native: serde_json::Value) -> Command {
    fs::create_dir_all(dir.join("module")).unwrap();
    fs::write(
        dir.join("module/Cargo.toml"),
        "[package]\nname = \"example\"\n",
    )
    .unwrap();
    fs::write(dir.join("index.html"), "<title>fixture</title>").unwrap();
    fs::write(
        dir.join("oxreact.config.json"),
        json!({
            "name": "fixture", "build": {"distDir": "."}, "native": native
        })
        .to_string(),
    )
    .unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_oxreact"));
    command
        .current_dir(dir)
        .args(["build", "--no-installer", "--skip-app-build"])
        .env_remove("OXREACT_RUNTIME_BIN")
        .env_remove("OXREACT_SOURCE_DIR")
        .env_remove("OXREACT_SOURCE_ARCHIVE")
        .env_remove("CARGO_NET_OFFLINE")
        .env("OXREACT_RUNTIME_SOURCE_MANIFEST", dir.join("pin.json"))
        .env("HOME", dir)
        .env("XDG_CACHE_HOME", dir)
        .env("LOCALAPPDATA", dir);
    command
}

#[test]
fn explicit_checkout_overrides_precede_the_release_pin() {
    let dir = tempfile::tempdir().unwrap();
    let env_path = dir.path().join("env-checkout");
    let mut configured = project(
        dir.path(),
        json!({"crate":"module", "oxreactSource": "configured-checkout"}),
    );
    let output = configured
        .env("OXREACT_SOURCE_DIR", &env_path)
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("configured-checkout"));
    let mut from_env = project(dir.path(), json!({"crate":"module"}));
    let output = from_env
        .env("OXREACT_SOURCE_DIR", &env_path)
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("env-checkout"));
}

#[test]
fn download_honors_the_build_proxy() {
    let dir = tempfile::tempdir().unwrap();
    let mut command = project(dir.path(), json!({"crate":"module"}));
    fs::write(
        dir.path().join("pin.json"),
        json!({
            "format": 1, "version": env!("CARGO_PKG_VERSION"), "size": 100,
            "sha256": "0".repeat(64), "url": "https://source.invalid/runtime.tar.gz"
        })
        .to_string(),
    )
    .unwrap();
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let proxy = format!("http://{}", listener.local_addr().unwrap());
    listener.set_nonblocking(true).unwrap();
    let server = thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut stream = loop {
            match listener.accept() {
                Ok((stream, _)) => break stream,
                Err(err)
                    if err.kind() == std::io::ErrorKind::WouldBlock
                        && Instant::now() < deadline =>
                {
                    thread::sleep(Duration::from_millis(10));
                }
                Err(err) => panic!("no request to the test proxy: {err}"),
            }
        };
        // On macOS the accepted socket inherits the listener's nonblocking mode.
        stream.set_nonblocking(false).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut request = String::new();
        BufReader::new(&stream).read_line(&mut request).unwrap();
        stream
            .write_all(b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\n\r\n")
            .unwrap();
        request
    });
    let output = command
        .env("HTTPS_PROXY", &proxy)
        .env("https_proxy", &proxy)
        .env_remove("NO_PROXY")
        .env_remove("no_proxy")
        .output()
        .unwrap();
    assert!(
        server
            .join()
            .unwrap()
            .starts_with("CONNECT source.invalid:443 ")
    );
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("could not prepare native runtime source")
    );
}
