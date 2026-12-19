// SPDX-License-Identifier: MIT
//! Run one verifier per process so peak RSS and retained memory stay distinct.
//! cargo run --release -p oxreact-bytecode --example verify -- PATH [--profile|--repeat]
//! The optional serial breakdown uses the producer's identical compiler. It
//! measures a second pass, never an alternative route for loading modules.
//! --repeat measures ten complete verification/drop cycles in one process.

#[allow(dead_code)]
#[path = "../../oxreact-compact/src/bytecode.rs"]
mod runtime;

use oxreact_assets::Pack;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    hint::black_box,
    time::{Duration, Instant},
};

fn memory() -> Value {
    let Ok(status) = fs::read_to_string("/proc/self/status") else {
        return Value::Null;
    };
    let kib = |name| {
        status
            .lines()
            .find(|s| s.starts_with(name))
            .and_then(|s| s.split_whitespace().nth(1)?.parse::<usize>().ok())
    };
    json!({"rssKiB":kib("VmRSS:"), "peakKiB":kib("VmHWM:")})
}

fn profile(pack: &Pack) -> Value {
    let get = |path| pack.read_entry(path).unwrap().unwrap().bytes;
    let manifest: Value = serde_json::from_slice(&get("/__oxreact_aot/manifest.json")).unwrap();
    let mut rows = Vec::new();
    let (mut read, mut hash, mut compile) = (Duration::ZERO, Duration::ZERO, Duration::ZERO);
    for item in manifest["modules"].as_array().unwrap() {
        let name = item["url"].as_str().unwrap();
        let start = Instant::now();
        let src = get(item["sourcePath"].as_str().unwrap_or(name));
        let artifact = get(item["artifact"].as_str().unwrap());
        read += start.elapsed();
        let start = Instant::now();
        for bytes in [&src, &artifact] {
            black_box(Sha256::digest(bytes));
        }
        hash += start.elapsed();
        let start = Instant::now();
        let local = oxreact_bytecode::compile_module(name, &src).unwrap();
        assert_eq!(local.as_slice(), artifact.as_ref(), "{name}");
        let elapsed = start.elapsed();
        compile += elapsed;
        rows.push(
            json!({"url": name, "source": src.len(), "artifact": artifact.len(),
                         "compileUs": elapsed.as_micros()}),
        );
    }
    json!({"readUs":read.as_micros(), "hashUs":hash.as_micros(), "compileUs":compile.as_micros(),
           "modules": rows})
}

fn sample(pack: &Pack) -> Value {
    let before = memory();
    let start = Instant::now();
    let code = runtime::Bytecode::from_pack(pack).unwrap();
    let elapsed = start.elapsed();
    assert!(!code.is_empty(), "source-only pack");
    let live = memory();
    drop(code);
    json!({"verifyUs":elapsed.as_micros(), "before":before, "live":live, "afterDrop":memory()})
}

fn main() {
    let mut args = std::env::args_os().skip(1);
    let file = File::open(args.next().expect("expected path to pack")).unwrap();
    let start = Instant::now();
    let pack = Pack::open_file(file).unwrap();
    let open = start.elapsed();
    let mut result = sample(&pack);
    result["openUs"] = json!(open.as_micros());
    if let Some(arg) = args.next() {
        if arg == "--profile" {
            result["serial"] = profile(&pack);
        } else if arg == "--repeat" {
            result["repeats"] = Value::Array((1..10).map(|_| sample(&pack)).collect());
        } else {
            panic!("expected --profile or --repeat");
        }
    }
    println!("{result}");
}
