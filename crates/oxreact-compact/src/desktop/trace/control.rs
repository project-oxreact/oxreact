// SPDX-License-Identifier: MIT
//! Headless Linux test control for the existing OxreactDriver. Only developer
//! builds with enabled hooks and an explicit socket argument enter this path.
use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use oxreact_compact::bridge::{Bridge, Platform};
use oxreact_types::host::{ClipboardItem, FileHandle, HostError, HostRequest, HostValue};
use std::{
    collections::VecDeque,
    fs,
    io::{BufRead, Read, Write},
    os::unix::{fs::PermissionsExt, net::UnixListener},
    sync::mpsc,
};

#[derive(Default)]
struct Services {
    files: VecDeque<(String, PathBuf)>,
    clipboard: Box<[ClipboardItem]>,
}

impl Services {
    fn install(state: Rc<RefCell<Self>>, bridge: &Bridge) {
        bridge.set_platform(
            Platform {
                clipboard: true,
                files: true,
                ..Default::default()
            },
            move |request, reply| {
                let result = state.borrow_mut().dispatch(request);
                reply(result.map_err(|message| HostError {
                    name: "OperationError".into(),
                    message,
                }));
            },
        );
    }

    // File paths come only from the controller. Never use a filename supplied
    // by a page to resolve a read or write on the host.
    fn dispatch(&mut self, request: HostRequest) -> Result<HostValue> {
        match request {
            HostRequest::ClipboardRead { .. } => Ok(HostValue::Clipboard(self.clipboard.clone())),
            HostRequest::ClipboardWrite { items, .. } => {
                self.clipboard = items;
                Ok(HostValue::Done)
            }
            HostRequest::FileOpen { .. } => {
                let Some((kind, path)) = self.files.pop_front() else {
                    return Ok(HostValue::Cancelled);
                };
                if kind != "open" {
                    return Err("expected open dialog".into());
                }
                let mime = match path.extension().and_then(|s| s.to_str()) {
                    Some("png") => "image/png",
                    Some("svg") => "image/svg+xml",
                    Some("jpeg" | "jpg") => "image/jpeg",
                    Some("json" | "excalidraw") => "application/json",
                    _ => "application/octet-stream",
                };
                let metadata = fs::metadata(&path).map_err(message)?;
                if !metadata.is_file() {
                    return Err("expected a regular file".into());
                }
                let file = FileHandle {
                    name: path
                        .file_name()
                        .ok_or("missing filename")?
                        .to_string_lossy()
                        .into_owned(),
                    mime: mime.into(),
                    last_modified_ms: metadata
                        .modified()
                        .ok()
                        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                        .map_or(0, |t| t.as_millis() as u64),
                    bytes: fs::read(path).map_err(message)?.into(),
                };
                Ok(HostValue::Files(Box::new([file])))
            }
            HostRequest::FileSave { bytes, .. } => {
                let Some((kind, path)) = self.files.pop_front() else {
                    return Ok(HostValue::Cancelled);
                };
                if kind != "save" {
                    return Err("expected save dialog".into());
                }
                File::create_new(path)
                    .and_then(|mut f| f.write_all(&bytes))
                    .map_err(message)?;
                Ok(HostValue::Done)
            }
            _ => Err("unsupported platform operation".into()),
        }
    }
}

fn string<'a>(params: &'a Value, key: &str) -> Result<&'a str> {
    params[key]
        .as_str()
        .ok_or_else(|| format!("missing string {key}"))
}

fn request(
    trace: &mut Trace,
    services: &RefCell<Services>,
    method: &str,
    params: &Value,
    start: Instant,
) -> Result<Value> {
    let mut response = Value::Null;
    match method {
        "dom.eval" => {
            let script = string(params, "script")?;
            let value = trace.eval(&format!("(0,eval)({})", json!(script)))?;
            response = json!({"value":value});
        }
        "dom.queryRect" => {
            let selector = json!(string(params, "selector")?);
            let rect=trace.eval(&format!("(()=>{{const e=document.querySelector({selector}); if(!e)return null; const {{x,y,width,height}}=e.getBoundingClientRect(); return {{x,y,width,height}}}})()"))?;
            return Ok(json!({"rect":rect}));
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
            return Ok(
                json!({"frameId":trace.document.doc.bridge().tick().sequence,"presentedAtMs":start.elapsed().as_secs_f64()*1000.0}),
            );
        }
        "frame.screenshot" => {
            trace.frame()?;
            let mut bytes = vec![];
            trace.png(&mut bytes)?;
            return Ok(json!({"pngBase64":STANDARD.encode(bytes)}));
        }
        "fileDialog.queue" => {
            let kind = string(params, "kind")?;
            if !matches!(kind, "open" | "save") {
                return Err("unknown dialog kind".into());
            }
            services
                .borrow_mut()
                .files
                .push_back((kind.into(), string(params, "path")?.into()));
        }
        "clipboard.write" => {
            let items = params["items"]
                .as_array()
                .ok_or("missing clipboard items")?
                .iter()
                .map(|v| {
                    Ok(ClipboardItem {
                        mime: string(v, "mime")?.into(),
                        bytes: STANDARD
                            .decode(string(v, "base64")?)
                            .map_err(message)?
                            .into(),
                    })
                })
                .collect::<Result<Box<[_]>>>()?;
            response = json!({"count":items.len()});
            services.borrow_mut().clipboard = items;
        }
        "clipboard.read" => {
            return Ok(
                json!({"items":services.borrow().clipboard.iter().map(|i|json!({"mime":i.mime,"base64":STANDARD.encode(&i.bytes)})).collect::<Vec<_>>()}),
            );
        }
        "input.pointer" | "input.wheel" | "input.key" | "input.ime" => trace
            .document
            .input
            .inject(&trace.document.doc, method, params)?,
        _ => return Err(format!("unsupported compact control method {method}")),
    }
    trace.frame()?;
    Ok(response)
}

pub(super) fn run(
    path: &Path,
    pack: Arc<Pack>,
    size: Size,
    adapter: AdapterPreference,
) -> Result<Vec<Value>> {
    let start = Instant::now();
    let listener = UnixListener::bind(path).map_err(message)?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o600)).map_err(message)?;
    let (mut socket, _) = listener.accept().map_err(message)?;
    drop(listener);
    let peer = rustix::net::sockopt::socket_peercred(&socket).map_err(message)?;
    if peer.uid != rustix::process::geteuid() {
        return Err("test controller must run as the runtime user".into());
    }
    let reader = socket.try_clone().map_err(message)?;
    let (tx, rx) = mpsc::sync_channel(4);
    thread::spawn(move || {
        let mut reader = BufReader::new(reader);
        loop {
            let mut line = String::new();
            let Ok(1..) = reader.by_ref().take(16 << 20).read_line(&mut line) else {
                break;
            };
            if !line.ends_with('\n') || tx.send(line).is_err() {
                break;
            }
        }
    });
    let services = Rc::new(RefCell::new(Services::default()));
    let mut trace = Trace::open_with(pack, size, adapter, true, |b| {
        Services::install(services.clone(), b)
    })?;
    let outcome = (|| {
        trace.frame()?;
        loop {
            let line = match rx.recv_timeout(PERIOD) {
                Ok(line) => line,
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    trace.frame()?;
                    continue;
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            };
            let rpc: Value = serde_json::from_str(&line).map_err(message)?;
            let method = string(&rpc, "method")?;
            let quit = method == "app.quit";
            let result = if quit {
                Ok(Value::Null)
            } else {
                request(&mut trace, &services, method, &rpc["params"], start)
            };
            let mut reply = json!({"jsonrpc":"2.0","id":rpc["id"]});
            match result {
                Ok(data) => reply["result"] = data,
                Err(err) => reply["error"] = json!({"code":-32000,"message":err}),
            }
            writeln!(socket, "{reply}").map_err(message)?;
            if quit {
                break;
            }
        }
        Ok(vec![])
    })();
    trace.document.finish(outcome)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dialogs_only_use_one_shot_controller_paths_and_never_replace_files() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("existing.png");
        let other = temp.path().join("suggested.png");
        let mut services = Services::default();
        let save = || HostRequest::FileSave {
            id: 1,
            bytes: Arc::from([1u8, 2, 3]),
            suggested_name: other.display().to_string(),
            mime: "image/png".into(),
        };
        assert_eq!(services.dispatch(save()).unwrap(), HostValue::Cancelled);
        services.files.push_back(("save".into(), path.clone()));
        assert_eq!(services.dispatch(save()).unwrap(), HostValue::Done);
        assert!(!other.exists());
        fs::write(&path, b"keep").unwrap();
        services.files.push_back(("save".into(), path.clone()));
        assert!(services.dispatch(save()).is_err());
        assert_eq!(fs::read(&path).unwrap(), b"keep");
        services.files.push_back(("open".into(), path));
        let HostValue::Files(files) = services
            .dispatch(HostRequest::FileOpen {
                id: 2,
                accept: Box::new([]),
                multiple: false,
            })
            .unwrap()
        else {
            panic!("missing opened file")
        };
        assert_eq!(files[0].mime, "image/png");
        assert_eq!(&*files[0].bytes, b"keep");
        assert_eq!(services.dispatch(save()).unwrap(), HostValue::Cancelled);
    }
}
