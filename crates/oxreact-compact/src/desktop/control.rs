// SPDX-License-Identifier: MIT
//! Controller-only services and RPCs for headless tests and Linux window automation.
pub(super) mod menu;
mod socket;
#[cfg(target_os = "linux")]
pub(super) use socket::Call;
pub(super) use socket::Server;

use base64::{Engine, engine::general_purpose::STANDARD};
use oxreact_compact::bridge::{Bridge, Platform};
use oxreact_gpu::StaticRenderer;
use oxreact_types::host::{ClipboardItem, FileHandle, HostError, HostRequest, HostValue};
use serde_json::{Value, json};
use std::{
    cell::RefCell,
    collections::VecDeque,
    fs::{self, File},
    io::Write,
    path::PathBuf,
    rc::Rc,
};

use super::{Result, message, scene::Document};

#[derive(Default)]
pub(super) struct Services {
    fullscreen: bool,
    files: VecDeque<(String, PathBuf)>,
    clipboard: Box<[ClipboardItem]>,
    pub menu: Rc<RefCell<menu::Commands>>,
}

impl Services {
    pub(super) fn install(state: Rc<RefCell<Self>>, bridge: &Bridge) {
        bridge.set_platform(
            Platform {
                clipboard: true,
                files: true,
                window: true,
                fullscreen: true,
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
            HostRequest::Fullscreen { enter, .. } => {
                self.fullscreen = enter;
                Ok(HostValue::Done)
            }
            HostRequest::Window {
                op: oxreact_types::native::WindowOp::SetMenu(template),
                ..
            } => {
                self.menu.borrow_mut().replace(template);
                Ok(HostValue::Done)
            }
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

pub(super) fn dispatch(
    document: &mut Document,
    services: &RefCell<Services>,
    method: &str,
    params: &Value,
) -> Result<Value> {
    let eval = |js: &str| -> Result<Value> {
        let text = document
            .doc
            .eval(&format!("JSON.stringify((\n{js}\n) ?? null)"))?;
        serde_json::from_str(&text).map_err(message)
    };
    let mut response = Value::Null;
    match method {
        "window.fullscreen" => return Ok(json!({"fullscreen": services.borrow().fullscreen})),
        "window.leaveFullscreen" => {
            if std::mem::take(&mut services.borrow_mut().fullscreen) {
                document.doc.fullscreen_changed(false)?;
            }
            return Ok(json!({"ok": true}));
        }
        "menu.activate" => {
            let id = services
                .borrow()
                .menu
                .borrow()
                .command(string(params, "id")?)?;
            menu::activate(&document.doc, &id)?;
        }
        "a11y.dump" => return super::accessibility::dump(document),
        "dom.eval" => {
            let script = string(params, "script")?;
            let value = eval(&format!("(0,eval)({})", json!(script)))?;
            response = json!({"value":value});
        }
        "dom.queryRect" => {
            let selector = json!(string(params, "selector")?);
            let rect = eval(&format!(
                "(()=>{{const e=document.querySelector({selector}); if(!e)return null; const {{x,y,width,height}}=e.getBoundingClientRect(); return {{x,y,width,height}}}})()"
            ))?;
            return Ok(json!({"rect":rect}));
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
        "input.pointer" | "input.wheel" | "input.key" | "input.ime" => {
            document.input.inject(&document.doc, method, params)?
        }
        _ => return Err(format!("unsupported compact control method {method}")),
    }

    Ok(response)
}

pub(super) fn memory(gpu: &StaticRenderer) -> Value {
    let info = gpu.adapter_info();
    let report = gpu.device().generate_allocator_report();
    let status = fs::read_to_string("/proc/self/status").unwrap_or_default();
    let bytes = |label: &str| {
        status
            .lines()
            .find_map(|line| {
                line.strip_prefix(label)?
                    .split_whitespace()
                    .next()?
                    .parse::<u64>()
                    .ok()
            })
            .map(|kb| kb * 1024)
    };
    let labels = report.as_ref().map(|r| {
        let mut totals = std::collections::BTreeMap::<_, (usize, u64)>::new();
        for a in &r.allocations {
            let group = totals.entry(a.name.as_str()).or_default();
            group.0 += 1;
            group.1 += a.size;
        }
        totals
            .into_iter()
            .map(|(k, (count, bytes))| (k.to_owned(), json!({"count":count,"bytes":bytes})))
            .collect::<serde_json::Map<_, _>>()
    });
    json!({"process":{"vmRssBytes":bytes("VmRSS:"),"vmHwmBytes":bytes("VmHWM:")},"engine":{"kind":"quickjs-ng"},"gpu":{
        "allocationsByLabel":labels,
        "adapter":info.name, "backend":format!("{:?}",info.backend), "deviceType":format!("{:?}",info.device_type),
        "canvasTextureBytes":gpu.canvas_texture_bytes(),
        "allocatedBytes":report.as_ref().map(|r|r.total_allocated_bytes),
        "reservedBytes":report.as_ref().map(|r|r.total_reserved_bytes),
        "unavailableReason":report.is_none().then_some("allocator report unavailable on this backend")
    }})
}

/// Test transport records timing only. Key text, scripts, pointer coordinates,
/// and clipboard data must never be written to the timeline.
#[cfg(target_os = "linux")]
pub(super) struct Sample {
    pub request: u32,
    pub kind: &'static str,
    pub received: std::time::Instant,
    pub dispatched: std::time::Instant,
    pub after_tick: u64,
}

#[cfg(target_os = "linux")]
pub(super) fn validate_input(method: &str, p: &Value) -> Result<()> {
    let kind = p["kind"].as_str().unwrap_or("");
    let valid = match method {
        "input.key" => {
            matches!(kind, "down" | "up") && p["key"].is_string() && p["code"].is_string()
        }
        "input.ime" => {
            let text = string(p, "text")?;
            let cursor: Option<[usize; 2]> =
                serde_json::from_value(p["cursor"].clone()).map_err(message)?;
            matches!(kind, "preedit" | "commit" | "end")
                && cursor.is_none_or(|range| range.into_iter().all(|i| text.is_char_boundary(i)))
        }
        "input.pointer" | "input.wheel" => {
            let position = ["x", "y"]
                .iter()
                .all(|key| p[*key].as_f64().is_some_and(|x| (x as f32).is_finite()));
            if method == "input.wheel" {
                position && p["dx"].is_number() && p["dy"].is_number()
            } else {
                position
                    && matches!(kind, "down" | "up" | "move" | "cancel")
                    && p["button"].as_i64().is_some_and(|v| (-1..=31).contains(&v))
                    && p["buttons"].as_u64().is_some_and(|v| v <= u16::MAX.into())
                    && p.get("pointerId")
                        .is_none_or(|v| v.as_i64().is_some_and(|v| i32::try_from(v).is_ok()))
                    && p.get("clickCount").is_none_or(|v| {
                        matches!(kind, "down" | "up")
                            && v.as_u64().is_some_and(|n| n > 0 && n <= u32::MAX.into())
                    })
            }
        }
        _ => false,
    };
    if valid {
        Ok(())
    } else {
        Err(format!("invalid {method} parameters"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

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
