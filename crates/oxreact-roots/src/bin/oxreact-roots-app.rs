// SPDX-License-Identifier: MIT
//! A VM-free app: a compiled React root on Oxreact's own renderer.
//!
//!   oxreact-roots-app [PACK] [--width CSS] [--height CSS] [--scale DPR]
//!       [--gpu-adapter auto|hardware|software] [--exit-after-frames N]
//!   oxreact-roots-app [PACK] --headless --script steps.json [--out rec.json]
//!       [--screenshots DIR]
//!   oxreact-roots-app [PACK] --bench N --target TESTID
//!
//! PACK defaults to the pack `oxreact pack --runtime oxreact-roots-app
//! --binary` appended to this executable. The pack carries the document,
//! its stylesheets and `/__oxreact_roots/program.json`; it has no scripts.

use std::fs::File;
use std::path::PathBuf;
use std::time::Instant;

use oxreact_assets::Pack;
use oxreact_gpu::AdapterPreference;
use oxreact_roots::Script;
use oxreact_roots::native::headless::Session;
use oxreact_roots::native::{pack_program, window};
use oxreact_types::pack::BUNDLE_PACK_NAME;

const USAGE: &str = "usage: oxreact-roots-app [PACK] [--width CSS] [--height CSS] [--scale DPR] \
[--gpu-adapter auto|hardware|software] [--exit-after-frames N] [--headless --script FILE \
[--out FILE] [--screenshots DIR]] [--bench N --target TESTID]";

#[derive(Default)]
struct Options {
    pack: Option<PathBuf>,
    width: Option<u32>,
    height: Option<u32>,
    scale: Option<f64>,
    adapter: AdapterPreference,
    frames: Option<u32>,
    headless: bool,
    script: Option<PathBuf>,
    out: Option<PathBuf>,
    screenshots: Option<PathBuf>,
    bench: Option<u32>,
    target: Option<String>,
}

fn parse() -> Result<Options, String> {
    let mut o = Options::default();
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        let mut value = || {
            args.next()
                .ok_or_else(|| format!("missing value for {arg}"))
        };
        let number = |v: String| v.parse().map_err(|_| format!("invalid number {v:?}"));
        match arg.as_str() {
            "--width" => o.width = Some(number(value()?)?),
            "--height" => o.height = Some(number(value()?)?),
            "--scale" | "--dpr" => {
                o.scale = Some(value()?.parse().map_err(|_| "invalid scale".to_string())?)
            }
            "--gpu-adapter" => o.adapter = value()?.parse()?,
            "--exit-after-frames" => o.frames = Some(number(value()?)?),
            "--headless" => o.headless = true,
            "--script" => o.script = Some(value()?.into()),
            "--out" => o.out = Some(value()?.into()),
            "--screenshots" => o.screenshots = Some(value()?.into()),
            "--bench" => o.bench = Some(number(value()?)?),
            "--target" => o.target = Some(value()?),
            "-h" | "--help" => return Err(USAGE.into()),
            a if !a.starts_with('-') && o.pack.is_none() => o.pack = Some(a.into()),
            a => return Err(format!("unexpected argument {a:?}\n{USAGE}")),
        }
    }
    Ok(o)
}

fn open_pack(path: Option<&PathBuf>) -> Result<Pack, String> {
    let path = match path {
        Some(p) => p.clone(),
        None => std::env::current_exe().map_err(|e| e.to_string())?,
    };
    let path = if path.is_dir() {
        path.join("Contents/Resources").join(BUNDLE_PACK_NAME)
    } else if cfg!(target_os = "macos")
        && let Some(parent) = path.parent()
        && parent.ends_with("Contents/MacOS")
        && let Some(contents) = parent.parent()
    {
        contents.join("Resources").join(BUNDLE_PACK_NAME)
    } else {
        path
    };
    let file = File::open(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    Pack::open_file(file).map_err(|e| format!("{}: {e}", path.display()))
}

fn run() -> Result<(), String> {
    std::hint::black_box(oxreact_roots::ir::APP_ABI);
    let o = parse()?;
    let pack = open_pack(o.pack.as_ref())?;
    let program = pack_program(&pack)?;
    let size = (
        o.width.unwrap_or(800),
        o.height.unwrap_or(600),
        o.scale.unwrap_or(1.0),
    );
    if let Some(clicks) = o.bench {
        let target = o.target.as_deref().ok_or("--bench needs --target")?;
        let mut session = Session::open(&pack, program, size, None)?;
        let setup = session.host.timing.clone();
        let started = Instant::now();
        for _ in 0..clicks {
            let point = session.point_of(target)?;
            session.click_at(point)?;
        }
        let elapsed = started.elapsed();
        let t = &session.host.timing;
        let per = |d: std::time::Duration| d.as_secs_f64() * 1e6 / f64::from(clicks.max(1));
        println!(
            "{}",
            serde_json::json!({
                "clicks": clicks, "target": target,
                "totalMs": elapsed.as_secs_f64() * 1e3,
                "perClickUs": per(elapsed),
                "runtimeUsPerClick": per(t.runtime.saturating_sub(setup.runtime)),
                "applyUsPerClick": per(t.apply.saturating_sub(setup.apply)),
                "layoutUsPerClick": per(t.layout.saturating_sub(setup.layout)),
                "paintUsPerClick": per(session.paint),
                "recordsPerClick": (t.records - setup.records) as f64 / f64::from(clicks.max(1)),
                "stats": session.host.runtime().stats,
            })
        );
        return Ok(());
    }
    if o.headless || o.script.is_some() {
        let script: Script = match &o.script {
            Some(path) => serde_json::from_slice(
                &std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?,
            )
            .map_err(|e| format!("{}: {e}", path.display()))?,
            None => Script { steps: vec![] },
        };
        if let Some(dir) = &o.screenshots {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        let pixels = o.screenshots.as_ref().map(|_| o.adapter);
        let session = Session::open(&pack, program, size, pixels)?;
        let recording = session.play(&pack, &script, o.screenshots.as_deref())?;
        let json = serde_json::to_string_pretty(&recording).map_err(|e| e.to_string())?;
        match &o.out {
            Some(path) => std::fs::write(path, json).map_err(|e| e.to_string())?,
            None => println!("{json}"),
        }
        return Ok(());
    }
    window::run(
        &pack,
        program,
        window::Options {
            width: size.0,
            height: size.1,
            title: "oxreact-roots-app".into(),
            frames: o.frames,
            adapter: o.adapter,
        },
    )
}

fn main() {
    if let Err(e) = run() {
        eprintln!("oxreact-roots-app: {e}");
        std::process::exit(1);
    }
}
