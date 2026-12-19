// SPDX-License-Identifier: MIT
//! Opt-in local validation. A trace has the same privileges as --eval.

mod control;

use std::{
    cell::RefCell,
    fs::File,
    io::BufReader,
    path::{Path, PathBuf},
    rc::Rc,
    sync::Arc,
    thread,
    time::{Duration, Instant},
};

use oxreact_assets::Pack;
use oxreact_gpu::{AdapterPreference, StaticRenderer};
use oxreact_types::{Point, host::DeltaMode};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{
    Options, Result, Size, message,
    scene::{Document, PERIOD, Scene},
};

#[derive(Debug, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Step {
    Eval(String),
    Click(Target),
    Drag(Vec<[f32; 2]>),
    Wheel([f64; 4]),
    Resize([u32; 2]),
    Wait(u32),
    Screenshot(PathBuf),
    A11y(bool),
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum Target {
    Selector(String),
    Point([f32; 2]),
}

pub(super) fn run(pack: Arc<Pack>, size: Size, options: Options) -> Result<()> {
    let mut steps: Vec<Step> = match options.trace {
        Some(path) => {
            let file = File::open(&path).map_err(|e| format!("{}: {e}", path.display()))?;
            serde_json::from_reader(BufReader::new(file))
                .map_err(|e| format!("{}: {e}", path.display()))?
        }
        None => vec![],
    };
    if let Some(expr) = options.eval {
        steps.push(Step::Eval(expr));
    }
    let pixels =
        options.screenshot.is_some() || steps.iter().any(|s| matches!(s, Step::Screenshot(_)));
    let compiled = pack
        .paths()
        .any(|path| path == "/__oxreact_aot/manifest.json");
    let stdio = options.control.as_deref() == Some(Path::new("-"));
    let results = thread::Builder::new()
        .name("compact-document".into())
        .stack_size(16 << 20)
        .spawn(move || {
            if let Some(path) = options.control {
                return control::run(&path, pack, size, options.adapter);
            }
            let mut trace = Trace::open(pack, size, options.adapter, pixels)?;
            let result = trace.play(steps, options.screenshot.as_deref());
            trace.document.finish(result)
        })
        .map_err(message)?
        .join()
        .map_err(|_| "document thread panicked")??;
    if stdio {
        // The pipe carries only framed protocol replies.
        return Ok(());
    }
    let descriptor = oxreact_compact::bytecode::descriptor();
    println!(
        "{}",
        json!({
            "engine":descriptor["engine"], "descriptor":descriptor, "bytecodeManifest":compiled,
            "results":results, "shutdown":true
        })
    );
    Ok(())
}

struct Trace {
    document: Document,
    scene: Scene,
    gpu: Rc<RefCell<Option<StaticRenderer>>>,
}

impl Trace {
    fn open(pack: Arc<Pack>, size: Size, adapter: AdapterPreference, pixels: bool) -> Result<Self> {
        Self::open_with(pack, size, adapter, pixels, |_| {})
    }

    fn open_with(
        pack: Arc<Pack>,
        size: Size,
        adapter: AdapterPreference,
        pixels: bool,
        configure: impl FnOnce(&oxreact_compact::bridge::Bridge),
    ) -> Result<Self> {
        let init =
            move || pollster::block_on(StaticRenderer::headless_on(adapter)).map_err(message);
        let gpu = Rc::new(RefCell::new(pixels.then(init).transpose()?));
        let renderer = gpu.clone();
        let (document, scene) = Document::open_with(
            pack,
            size,
            move |read| {
                let mut gpu = renderer.try_borrow_mut().map_err(message)?;
                let active = match gpu.as_mut() {
                    Some(renderer) => renderer,
                    None => gpu.insert(init()?),
                };
                read.execute(active)
            },
            configure,
        )?;
        Ok(Self {
            document,
            scene,
            gpu,
        })
    }

    fn play(&mut self, steps: Vec<Step>, screenshot: Option<&Path>) -> Result<Vec<Value>> {
        self.advance()?;
        let mut results = Vec::with_capacity(steps.len());
        for (index, step) in steps.into_iter().enumerate() {
            results.push(
                self.step(step)
                    .map_err(|error| format!("trace step {index}: {error}"))?,
            );
        }
        if let Some(path) = screenshot {
            self.screenshot(path)?;
        }
        Ok(results)
    }

    /// Intermediate ticks still commit paint, hit testing, scroll echoes and
    /// ordered canvas updates. No surface consumes their final composite.
    fn advance(&mut self) -> Result<()> {
        let viewport = self.document.commit()?;
        {
            let mut renderer = self.gpu.borrow_mut();
            let before = renderer.as_ref().map(StaticRenderer::applied_resources);
            self.scene.adopt(viewport, renderer.as_mut())?;
            if let Some(gpu) = renderer.as_mut()
                && Some(gpu.applied_resources()) != before
            {
                gpu.checkpoint_resources().map_err(message)?;
            }
        }
        self.document.sync_scroll(&self.scene.presented())
    }

    fn next_frame(&self) -> Option<Instant> {
        let animation = self.scene.animating.then(|| Instant::now() + PERIOD);
        self.document
            .next_frame()
            .into_iter()
            .chain(animation)
            .min()
    }

    fn frame(&mut self) -> Result<()> {
        self.advance()?;
        self.present()
    }

    /// An explicit presentation is a GPU completion barrier. No pixel
    /// transfer is needed until the controller requests a screenshot.
    fn present(&self) -> Result<()> {
        let mut renderer = self.gpu.borrow_mut();
        let gpu = renderer.as_mut().ok_or("missing GPU")?;
        gpu.render_cached(self.scene.current()?).map_err(message)?;
        gpu.wait_for_frame().map_err(message)
    }

    fn eval(&self, expression: &str) -> Result<Value> {
        let js = format!("JSON.stringify((\n{expression}\n) ?? null)");
        let output = self.document.doc.eval(&js)?;
        serde_json::from_str(&output).map_err(|e| format!("expected JSON result: {e}"))
    }

    fn step(&mut self, step: Step) -> Result<Value> {
        let mut result = Value::Null;
        match step {
            Step::Eval(expression) => result = self.eval(&expression)?,
            Step::Click(target) => {
                let [x, y] = match target {
                    Target::Point(point) => point,
                    Target::Selector(selector) => {
                        let center = self.eval(&format!(
                            "(() => {{const el=document.querySelector({}); if(!el) throw Error('missing click target'); const r=el.getBoundingClientRect(); return [r.x+r.width/2,r.y+r.height/2]}})()",
                            json!(selector)
                        ))?;
                        serde_json::from_value(center).map_err(message)?
                    }
                };
                self.document
                    .input
                    .press(&self.document.doc, Point { x, y })?;
                self.document.input.release(&self.document.doc)?;
            }
            Step::Drag(points) => {
                if points.len() < 2 {
                    return Err("a drag needs a start and at least one end point".into());
                }
                let [x, y] = points[0];
                self.document
                    .input
                    .press(&self.document.doc, Point { x, y })?;
                for &[x, y] in &points[1..] {
                    self.document
                        .input
                        .move_to(&self.document.doc, Point { x, y })?;
                    self.advance()?;
                }
                self.document.input.release(&self.document.doc)?;
            }
            Step::Wheel([x, y, dx, dy]) => {
                self.document.input.wheel(
                    &self.document.doc,
                    Point {
                        x: x as f32,
                        y: y as f32,
                    },
                    [dx, dy],
                    DeltaMode::Pixel,
                )?;
                // Deliver the newly presented offsets before the document's
                // next layout. A virtualizer may replace all of its rows.
                self.advance()?;
            }
            Step::Resize([width, height]) => {
                let scale = self.document.doc.bridge().tick().viewport.scale;
                self.document.resize(Size::new(width, height, scale)?)?;
            }
            Step::Wait(ms) => {
                let until = Instant::now() + Duration::from_millis(ms.into());
                while let Some(when) = self.next_frame().filter(|when| *when < until) {
                    thread::sleep(when.saturating_duration_since(Instant::now()));
                    self.advance()?;
                }
                thread::sleep(until.saturating_duration_since(Instant::now()));
            }
            Step::Screenshot(path) => {
                self.screenshot(&path)?;
                return Ok(Value::Null);
            }
            Step::A11y(true) => {
                return Ok(super::accessibility::dump(&self.document)?["nodes"].take());
            }
            Step::A11y(false) => return Err("expected { \"a11y\": true }".into()),
        }
        self.advance()?;
        Ok(result)
    }

    fn screenshot(&mut self, path: &Path) -> Result<()> {
        let file = File::create(path).map_err(|e| format!("{}: {e}", path.display()))?;
        self.png(file)
    }

    fn png(&mut self, file: impl std::io::Write) -> Result<()> {
        let frame = self.scene.current()?;
        let mut renderer = self.gpu.borrow_mut();
        let gpu = renderer.as_mut().ok_or("missing readback renderer")?;
        // Preserve the full-scene screenshot path. Isolated effects always
        // use a full target, which can be shared with the last presentation.
        let pixels = if frame.frame.property_trees.effects.len() == 1 {
            gpu.render_rgba(frame)
        } else {
            gpu.render_cached_rgba(frame)
        }
        .map_err(message)?;
        let [width, height] = frame.viewport.device;
        let mut encoder = png::Encoder::new(file, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().map_err(message)?;
        writer.write_image_data(&pixels).map_err(message)?;
        writer.finish().map_err(message)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxreact_cli::{
        html::compile_html_to_document_bin,
        pack::{MimeSpec, PackBuilder, append_pack_to_binary},
    };
    use std::io::Write;

    fn trace_pack(pack: Pack, steps: Vec<Step>) -> Result<Vec<Value>> {
        trace_pack_with(pack, steps, |_| {})
    }

    fn trace_pack_with(
        pack: Pack,
        steps: Vec<Step>,
        configure: impl FnOnce(&oxreact_compact::bridge::Bridge) + Send + 'static,
    ) -> Result<Vec<Value>> {
        thread::Builder::new()
            .stack_size(16 << 20)
            .spawn(move || {
                let pixels = steps.iter().any(|step| matches!(step, Step::Screenshot(_)));
                let mut trace = Trace::open_with(
                    Arc::new(pack),
                    Size::new(800, 600, 1.)?,
                    AdapterPreference::Auto,
                    pixels,
                    configure,
                )?;
                let outcome = trace.play(steps, None);
                trace.document.finish(outcome)
            })
            .unwrap()
            .join()
            .unwrap()
    }

    fn appended(html: &str) -> Pack {
        let document = compile_html_to_document_bin(html, "/index.html").unwrap();
        let mut builder = PackBuilder::new();
        builder
            .add_entry(
                oxreact_types::pack::DOCUMENT_PATH,
                MimeSpec::from_mime("application/octet-stream"),
                document.bytes,
            )
            .unwrap();
        let bytes = append_pack_to_binary(b"runtime", &builder.build().unwrap()).unwrap();
        let mut file = tempfile::tempfile().unwrap();
        file.write_all(&bytes).unwrap();
        Pack::open_file(file).unwrap()
    }

    #[test]
    fn mac_scrollbar_geometry_is_set_before_script_and_survives_resize() {
        use oxreact_types::engine::ScrollbarTheme::{MacLegacy, MacOverlay};

        let html = r#"<!doctype html>
            <div id="port" style="width:100px;height:80px;overflow:scroll"></div>
            <script>
            const port = document.getElementById('port');
            globalThis.measure = () => [port.clientWidth, port.clientHeight];
            globalThis.initial = measure();
            </script>"#;
        for (theme, size) in [(MacOverlay, [100, 80]), (MacLegacy, [85, 65])] {
            let steps = vec![
                Step::Resize([640, 480]),
                Step::Eval("[initial, measure()]".into()),
            ];
            let values = trace_pack_with(appended(html), steps, move |bridge| {
                bridge.set_initial_scrollbar_theme(theme)
            })
            .unwrap();
            assert_eq!(values[1], json!([size, size]));
        }
    }

    #[test]
    #[ignore = "requires a GPU or software adapter"]
    fn screenshot_uses_the_resized_viewport_and_can_restore_it() {
        let dir = tempfile::tempdir().unwrap();
        let small = dir.path().join("small.png");
        let restored = dir.path().join("restored.png");
        let steps = vec![
            Step::Resize([640, 580]),
            Step::Screenshot(small.clone()),
            Step::Eval("[innerWidth, innerHeight]".into()),
            Step::Resize([800, 600]),
            Step::Screenshot(restored.clone()),
        ];
        let values = trace_pack(appended("<!doctype html><p>resize</p>"), steps).unwrap();
        assert_eq!(values[2], json!([640, 580]));
        for (path, size) in [(small, (640, 580)), (restored, (800, 600))] {
            let reader = png::Decoder::new(BufReader::new(File::open(path).unwrap()))
                .read_info()
                .unwrap();
            assert_eq!(reader.info().size(), size);
        }
    }

    #[test]
    #[ignore = "requires a GPU or software adapter"]
    fn gpu_frames_rasterize_and_reuse_tiles_between_screenshots() {
        thread::Builder::new()
            .stack_size(16 << 20)
            .spawn(|| {
                let mut trace = Trace::open(
                    Arc::new(appended("<!doctype html><body style='background:red'>")),
                    Size::new(320, 240, 1.)?,
                    AdapterPreference::Auto,
                    true,
                )?;
                trace.frame()?;
                let rasterized = trace.gpu.borrow().as_ref().unwrap().tile_stats().rasterized;
                assert!(
                    rasterized > 0,
                    "a GPU-backed frame must submit before a pixel read"
                );
                trace.frame()?;
                assert_eq!(
                    trace.gpu.borrow().as_ref().unwrap().tile_stats().reused,
                    rasterized
                );
                trace.document.finish(Ok(()))
            })
            .unwrap()
            .join()
            .unwrap()
            .unwrap();
    }

    #[test]
    #[ignore = "requires a GPU or software adapter"]
    fn intermediate_drag_and_animation_ticks_do_not_submit_unobserved_effect_scenes() {
        thread::Builder::new()
            .stack_size(16 << 20)
            .spawn(|| {
                let mut trace = Trace::open(
                    Arc::new(appended(
                        r#"<!doctype html>
              <style>body{margin:0}div{background:red;width:100px;height:80px;opacity:.7}</style>
              <div></div><script>
              const box = document.querySelector("div");
              let moves = 0, frames = 0;
              box.onpointerdown = event => box.setPointerCapture(event.pointerId);
              box.onpointermove = e => {
                if (e.buttons) {
                  ++moves;
                  requestAnimationFrame(() => {
                    ++frames;
                    box.style.background = "blue";
                  });
                }
              };
              </script>"#,
                    )),
                    Size::new(160, 120, 1.)?,
                    AdapterPreference::Auto,
                    true,
                )?;
                trace.advance()?;
                assert!(trace.scene.current()?.frame.property_trees.effects.len() > 1);
                let uploads = oxreact_gpu::UploadScope::begin();
                trace.step(Step::Drag(vec![
                    [10., 10.],
                    [50., 10.],
                    [120., 20.],
                    [140., 80.],
                ]))?;
                assert_eq!(trace.eval("[moves,frames]")?, json!([3, 3]));
                assert_eq!(
                    uploads.finish().count,
                    0,
                    "intermediate composites issued GPU draws"
                );
                let uploads = oxreact_gpu::UploadScope::begin();
                trace.present()?;
                assert!(
                    uploads.finish().count > 0,
                    "explicit presentation did not render"
                );
                let uploads = oxreact_gpu::UploadScope::begin();
                let mut png = vec![];
                trace.png(&mut png)?;
                assert_eq!(
                    uploads.finish().count,
                    0,
                    "screenshot redrew the same effect frame"
                );
                let mut reader = png::Decoder::new(std::io::Cursor::new(png))
                    .read_info()
                    .unwrap();
                let mut pixels = vec![0; reader.output_buffer_size().unwrap()];
                reader.next_frame(&mut pixels).unwrap();
                let offset = (160 * 5 + 5) * 4;
                assert!(pixels[offset + 2] > pixels[offset]);
                trace.document.finish(Ok(()))
            })
            .unwrap()
            .join()
            .unwrap()
            .unwrap();
    }

    #[test]
    #[ignore = "requires a GPU or software adapter"]
    fn canvas_history_expires_only_after_the_replacement_frame_is_adopted() {
        thread::Builder::new()
            .stack_size(16 << 20)
            .spawn(|| {
                let mut trace = Trace::open(
                    Arc::new(appended(
                        r#"<!doctype html><canvas width="4" height="4"></canvas>
                    <script>
                    const c = document.querySelector("canvas").getContext("2d");
                    c.fillRect(0,0,4,4);
                    </script>"#,
                    )),
                    Size::new(320, 240, 1.)?,
                    AdapterPreference::Auto,
                    true,
                )?;
                trace.frame()?;
                let old = trace.scene.current()?.frame.resource_updates;
                // Force a synchronous GPU read ahead of the next commit.
                let sample = "Array.from(c.getImageData(0,0,1,1).data)";
                trace
                    .document
                    .doc
                    .eval("c.fillStyle='blue'; c.fillRect(0,0,4,4)")?;
                assert_eq!(trace.eval(sample)?, json!([0, 0, 255, 255]));
                {
                    let mut gpu = trace.gpu.borrow_mut();
                    let gpu = gpu.as_mut().unwrap();
                    assert!(gpu.applied_resources() > old);
                    gpu.render_cached(trace.scene.current()?).map_err(message)?;
                }
                trace.frame()?;
                assert!(trace.scene.current()?.frame.resource_updates > old);
                let error = trace
                    .gpu
                    .borrow_mut()
                    .as_mut()
                    .unwrap()
                    .retire_resources(old)
                    .unwrap_err();
                assert!(error.to_string().contains("outside"), "{error}");
                assert_eq!(trace.eval(sample)?, json!([0, 0, 255, 255]));
                trace.document.finish(Ok(()))
            })
            .unwrap()
            .join()
            .unwrap()
            .unwrap();
    }

    #[test]
    #[ignore = "requires a GPU or software adapter"]
    fn canvas_reads_before_and_after_frame_adoption_share_the_resource_stream() {
        let html = r#"<!doctype html><canvas width="4" height="3"></canvas>
            <script>
            const ctx = document.querySelector("canvas").getContext("2d");
            ctx.fillStyle = "red";
            ctx.fillRect(0,0,4,3);
            globalThis.read = () => Array.from(ctx.getImageData(-1,0,2,1).data);
            globalThis.paint = () => { ctx.fillStyle = "blue"; ctx.fillRect(0,0,4,3); };
            </script>"#;
        for startup in [false, true] {
            let mut html = html.to_string();
            if startup {
                html.push_str("<script>globalThis.initial = read()</script>");
            }
            let steps = vec![
                Step::Eval(if startup { "initial" } else { "read()" }.into()),
                Step::Eval("(paint(), read())".into()),
                Step::Eval("read()".into()),
            ];
            let result = trace_pack(appended(&html), steps).unwrap();
            assert_eq!(result[0], json!([0, 0, 0, 0, 255, 0, 0, 255]));
            assert_eq!(result[1], json!([0, 0, 0, 0, 0, 0, 255, 255]));
            assert_eq!(result[2], result[1]);
        }
    }

    #[test]
    fn appended_pack_dispatches_trusted_input_and_reflows_before_the_next_hit() {
        let html = r#"<!doctype html><button>Move</button>
            <script>
            const button = document.querySelector('button');
            globalThis.clicks = [];
            button.onclick = event => {
              button.style.marginLeft = (100 + 100 * clicks.length) + 'px';
              clicks.push([event.isTrusted, document.activeElement === button,
                button.getBoundingClientRect().x]);
            };
            </script>"#;
        let pack = appended(html);
        let steps = serde_json::from_str(
            r#"[
            {"click":"button"}, {"click":"button"}, {"eval":"clicks"}
        ]"#,
        )
        .unwrap();
        let result = trace_pack(pack, steps).unwrap();
        assert_eq!(result[2], json!([[true, true, 108], [true, true, 208]]));
    }

    #[test]
    fn drag_tracks_buttons_and_capture_across_frames() {
        let pack = appended(
            r#"<!doctype html><button>Drag me</button>
            <script>
            globalThis.moves = [];
            const button = document.querySelector('button');
            button.addEventListener('pointerdown', e => button.setPointerCapture(e.pointerId));
            button.addEventListener('pointermove', e => {
              if (e.buttons) moves.push([e.clientX, e.clientY, e.buttons]);
            });
            button.addEventListener('pointerup', e => moves.push([e.clientX, e.clientY, e.buttons]));
            </script>"#,
        );
        let steps =
            serde_json::from_str(r#"[{"drag":[[16,16],[220,180],[360,280]]},{"eval":"moves"}]"#)
                .unwrap();
        assert_eq!(
            trace_pack(pack, steps).unwrap()[1],
            json!([[220, 180, 1], [360, 280, 1], [360, 280, 0]])
        );
    }

    #[test]
    fn trace_preserves_order_and_rejects_ambiguous_steps() {
        let steps: Vec<Step> = serde_json::from_str(
            r#"[{"click":"button"},{"click":[3,4]},{"eval":"1"},{"a11y":true}]"#,
        )
        .unwrap();
        assert!(matches!(
            steps.as_slice(),
            [
                Step::Click(Target::Selector(_)),
                Step::Click(Target::Point(_)),
                Step::Eval(_),
                Step::A11y(true)
            ]
        ));
        for invalid in [
            r#"{"click":[1]}"#,
            r#"{"wait":-2}"#,
            r#"{"wait":0,"eval":"1"}"#,
            r#"{"unknown":true}"#,
        ] {
            assert!(serde_json::from_str::<Step>(invalid).is_err());
        }
    }

    #[test]
    #[ignore = "set OXREACT_COUNTER_PACK to a built apps/counter pack or executable"]
    fn counter_through_paint_hits_and_accesskit() {
        let file = File::open(std::env::var_os("OXREACT_COUNTER_PACK").unwrap()).unwrap();
        let pack = Pack::open_file(file).unwrap();
        let steps = serde_json::from_str(r#"[
            {"eval":"document.querySelector('[data-testid=count]').textContent"},
            {"click":"[data-testid=inc]"},{"click":"[data-testid=inc]"},
            {"eval":"[document.querySelector('[data-testid=count]').textContent, document.querySelectorAll('[data-testid=history-item]').length, document.activeElement.textContent]"},
            {"a11y":true},{"resize":[640,480]},
            {"eval":"[innerWidth,innerHeight]"},
            {"click":"[data-testid=reset]"},
            {"eval":"document.querySelectorAll('[data-testid=history-item]').length"}
        ]"#).unwrap();
        let values = trace_pack(pack, steps).unwrap();
        assert_eq!(values[0], "0");
        assert_eq!(values[3], json!(["2", 2, "+1"]));
        assert!(
            values[4]
                .as_array()
                .unwrap()
                .iter()
                .any(|node| node["role"] == "Button"
                    && node["name"] == "+1"
                    && node["focused"] == true)
        );
        assert_eq!(values[6], json!([640, 480]));
        assert_eq!(values[8], 0);
    }
}
