// SPDX-License-Identifier: MIT
//! Headless test control. No window timing is recorded here.
use super::super::control::{self, Server, Services};
use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use std::sync::mpsc;

fn request(
    trace: &mut Trace,
    services: &RefCell<Services>,
    method: &str,
    params: &Value,
    start: Instant,
) -> Result<Value> {
    match method {
        "window.resize" => {
            let width = serde_json::from_value(params["width"].clone()).map_err(message)?;
            let height = serde_json::from_value(params["height"].clone()).map_err(message)?;
            let scale = trace.document.doc.bridge().tick().viewport.scale;
            trace.document.resize(Size::new(width, height, scale)?)?;
            trace.frame()?;
            Ok(json!({"width":width,"height":height}))
        }
        "frame.nextPresented" | "frame.waitIdle" => {
            let idle = method == "frame.waitIdle";
            let frames = if idle {
                params["frames"].as_u64().unwrap_or(2).clamp(1, 120)
            } else {
                1
            };
            let mut quiet = 0;
            let deadline = Instant::now() + Duration::from_secs(10);
            while quiet < frames {
                trace.frame()?;
                // A scheduled wake is not pending work. In particular, a live
                // worker polls every 10 ms even when its inbox is empty.
                if idle
                    && (trace.scene.animating
                        || trace.document.doc.next_wake().is_some_and(|d| d.is_zero()))
                {
                    quiet = 0;
                } else {
                    quiet += 1;
                }
                if Instant::now() >= deadline {
                    return Err("frame.waitIdle timed out".into());
                }
                if quiet < frames {
                    thread::sleep(PERIOD)
                }
            }
            let frame = trace.scene.current()?;
            trace
                .gpu
                .borrow_mut()
                .as_mut()
                .ok_or("missing GPU")?
                .render_rgba(frame)
                .map_err(message)?;
            Ok(
                json!({"frameId":frame.id.0,"presentedAtMs":start.elapsed().as_secs_f64()*1000.0,
                    "paintMs":frame.publication.map(|p|(p.committed-p.paint_started).as_secs_f64()*1000.0)}),
            )
        }
        "frame.screenshot" => {
            trace.frame()?;
            let mut bytes = vec![];
            trace.png(&mut bytes)?;
            Ok(json!({"pngBase64":STANDARD.encode(bytes)}))
        }

        "memory.sample" => Ok(control::memory(
            trace.gpu.borrow().as_ref().ok_or("missing GPU")?,
        )),
        _ => {
            let result = control::dispatch(&mut trace.document, services, method, params)?;
            trace.frame()?;
            Ok(result)
        }
    }
}

pub(super) fn run(
    path: &Path,
    pack: Arc<Pack>,
    size: Size,
    adapter: AdapterPreference,
) -> Result<Vec<Value>> {
    let start = Instant::now();
    let (tx, rx) = mpsc::channel();
    let server = Server::start(path, move |call| tx.send(call).is_ok(), || {})?;
    let services = Rc::new(RefCell::new(Services::default()));
    let mut trace = Trace::open_with(pack, size, adapter, true, |b| {
        Services::install(services.clone(), b)
    })
    .inspect_err(|error| server.fail(error))?;
    trace.document.input.menu = Some(services.borrow().menu.clone());
    let outcome = (|| {
        trace.frame()?;
        loop {
            let call = match rx.recv_timeout(PERIOD) {
                Ok(line) => line,
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    trace.frame()?;
                    continue;
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            };
            let quit = call.method == "app.quit";
            let result = if quit {
                Ok(Value::Null)
            } else {
                request(&mut trace, &services, &call.method, &call.params, start)
            };
            call.respond(result);
            if quit {
                break;
            }
        }
        Ok(vec![])
    })();
    let result = trace
        .document
        .finish(outcome)
        .inspect_err(|error| server.fail(error))?;
    server.finish()?;
    Ok(result)
}
