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
            trace.advance()?;
            Ok(json!({"width":width,"height":height}))
        }
        "frame.nextPresented" | "frame.waitIdle" => {
            if method == "frame.nextPresented" {
                trace.frame()?;
            } else {
                let frames = params["frames"].as_u64().unwrap_or(2).clamp(1, 120);
                let mut quiet = 0;
                let deadline = Instant::now() + Duration::from_secs(10);
                while quiet < frames {
                    trace.advance()?;
                    // A scheduled wake is not pending work. In particular a
                    // live worker can have an empty inbox.
                    if trace.scene.animating
                        || trace.document.doc.next_wake().is_some_and(|d| d.is_zero())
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
                trace.present()?;
            }
            let frame = trace.scene.current()?;
            Ok(
                json!({"frameId":frame.id.0,"presentedAtMs":start.elapsed().as_secs_f64()*1000.0,
                    "paintMs":frame.publication.map(|p|(p.committed-p.paint_started).as_secs_f64()*1000.0)}),
            )
        }
        "frame.screenshot" => {
            trace.advance()?;
            let mut bytes = vec![];
            trace.png(&mut bytes)?;
            Ok(json!({"pngBase64":STANDARD.encode(bytes)}))
        }

        "memory.sample" => Ok(control::memory(
            trace.gpu.borrow().as_ref().ok_or("missing GPU")?,
        )),
        _ => {
            let result = control::dispatch(&mut trace.document, services, method, params)?;
            trace.advance()?;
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
    enum Event {
        Call(control::Call),
        Wake,
        Closed,
    }
    let (tx, rx) = mpsc::channel();
    let calls = tx.clone();
    let close = tx.clone();
    let server = Server::start(
        path,
        move |call| calls.send(Event::Call(call)).is_ok(),
        move || {
            let _ = close.send(Event::Closed);
        },
    )?;
    let services = Rc::new(RefCell::new(Services::default()));
    let mut trace = Trace::open_with(pack, size, adapter, true, |b| {
        // Match the V8 headless host's opt-in classic gutter for comparisons.
        #[cfg(target_os = "macos")]
        if std::env::var("OXREACT_TEST_CLASSIC_SCROLLBARS").as_deref() == Ok("1") {
            b.set_initial_scrollbar_theme(oxreact_types::engine::ScrollbarTheme::MacLegacy);
        }
        Services::install(services.clone(), b)
    })
    .inspect_err(|error| server.fail(error))?;
    trace.document.input.menu = Some(services.borrow().menu.clone());
    trace.document.doc.bridge().set_waker(move || {
        let _ = tx.send(Event::Wake);
    });
    let outcome = (|| {
        trace.advance()?;
        loop {
            // Wake on a controller request, asynchronous completion, timer,
            // caret blink or animation. A static page can sleep indefinitely.
            let event = match trace.next_frame() {
                Some(when) => rx.recv_timeout(when.saturating_duration_since(Instant::now())),
                None => rx.recv().map_err(|_| mpsc::RecvTimeoutError::Disconnected),
            };
            let call = match event {
                Ok(Event::Call(call)) => call,
                // Recompute the deadline. The triggering work may already
                // have been consumed by a call or the current commit.
                Ok(Event::Wake) => continue,
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    trace.advance()?;
                    continue;
                }
                Ok(Event::Closed) | Err(mpsc::RecvTimeoutError::Disconnected) => break,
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
