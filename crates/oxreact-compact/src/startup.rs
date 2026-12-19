// SPDX-License-Identifier: MIT
//! Replay document.bin into the JS DOM, then execute the pack's script table.
use oxreact_assets::{Pack, ScriptKind};
use oxreact_journal::{BatchDecoder, Utf16};
use oxreact_types::pack::MANIFEST_PATH;
use rquickjs::{
    Array, ArrayBuffer, Ctx, Error, Exception, Function, Module, Object, Persistent, Promise,
    Result, TypedArray, loader::Loader,
};
use std::{collections::VecDeque, sync::Arc};

use crate::{
    drain, hook,
    modules::{self, PackLoader, app_url},
};

// Reuse the benchmark's OXREACT_STARTUP_PROFILE protocol. Only fixed
// phase names go to stderr. Never print an app URL or its script source.
pub(super) fn phase(name: &'static str) -> Option<oxreact_gpu::StartupSpan> {
    use oxreact_types::pack::runtime_hooks::RuntimeHooks;
    (cfg!(feature = "developer-tools") && RuntimeHooks::current() != RuntimeHooks::Disabled)
        .then(|| oxreact_gpu::StartupSpan::new(name))
}

#[derive(Debug)]
struct Entry {
    node: u32,
    kind: ScriptKind,
    payload: String,
    base: String,
}

#[derive(Debug)]
pub(super) struct Startup {
    pack: Arc<Pack>,
    scripts: VecDeque<Entry>,
    pending: Option<Persistent<Promise<'static>>>,
    pub(super) complete: bool,
}

fn text(input: Utf16<'_>) -> String {
    String::from_utf16_lossy(&input.units().collect::<Vec<_>>())
}

fn document_url(pack: &Pack) -> Result<String> {
    let invalid = |e| Error::new_loading_message(MANIFEST_PATH, e);
    let Some(asset) = pack
        .read_entry(MANIFEST_PATH)
        .map_err(|e| invalid(e.to_string()))?
    else {
        return Ok(modules::DOCUMENT.to_owned());
    };
    let manifest: serde_json::Value =
        serde_json::from_slice(&asset.bytes).map_err(|e| invalid(e.to_string()))?;
    let mut url = app_url("/")?;
    if let Some(path) = manifest["entry_html"]
        .as_str()
        .filter(|s| *s != "/index.html")
    {
        url.path_segments_mut()
            .unwrap()
            .clear()
            .extend(path.trim_start_matches('/').split('/'));
    }
    Ok(url.into())
}

pub(super) fn bootstrap<'js>(
    ctx: &Ctx<'js>,
    loader: &mut PackLoader,
) -> Result<(Persistent<Object<'static>>, Startup)> {
    let decode_document = phase("compact-document-decode");
    let pack = loader.pack.clone();
    let initial = pack
        .document()
        .map_err(|e| Exception::throw_type(ctx, &e.to_string()))?;
    let batches = Array::new(ctx.clone())?;
    let mut decoder =
        BatchDecoder::new(initial.id).map_err(|e| Exception::throw_type(ctx, &e.to_string()))?;
    // Keep unpaired UTF-16 surrogates intact, even for long text nodes.
    let decode: Function = ctx.eval(
        r#"(units) => {
        let s = "";
        for (let i = 0; i < units.length; i += 4096)
            s += String.fromCharCode(...units.subarray(i, i + 4096));
        return s;
    }"#,
    )?;
    for (i, bytes) in initial.batches().enumerate() {
        let batch = decoder
            .validate(bytes)
            .map_err(|e| Exception::throw_type(ctx, &e.to_string()))?;
        let table = batch.strings();
        let strings = Array::new(ctx.clone())?;
        for j in 0..table.len() {
            let units: Vec<u16> = table
                .get(j as u32)
                .expect("validated string index")
                .units()
                .collect();
            let value: rquickjs::String = decode.call((TypedArray::new(ctx.clone(), units)?,))?;
            strings.set(j, value)?;
        }
        let pair = Array::new(ctx.clone())?;
        pair.set(0, ArrayBuffer::new_copy(ctx.clone(), batch.record_bytes())?)?;
        pair.set(1, strings)?;
        batches.set(i, pair)?;
        batch.commit();
    }
    let mut scripts = VecDeque::new();
    let links = Array::new(ctx.clone())?;
    for script in initial.scripts() {
        let payload = text(script.payload);
        if script.kind == ScriptKind::ExternalStylesheet {
            if let Ok(url) = app_url(&payload)
                && pack.entry_mime(url.path()).is_some_and(|mime| {
                    mime.split(';')
                        .next()
                        .unwrap_or("")
                        .trim()
                        .eq_ignore_ascii_case("text/css")
                })
            {
                let pair = Array::new(ctx.clone())?;
                pair.set(0, script.node.raw())?;
                pair.set(1, url.as_str())?;
                links.set(links.len(), pair)?;
            }
        } else {
            scripts.push_back(Entry {
                node: script.node.raw(),
                kind: script.kind,
                payload,
                base: text(script.base_url),
            });
        }
    }
    drop(decode_document);
    let dom = phase("compact-dom-modules");
    let (module, ready) = loader.load(ctx, modules::BOOT, None)?.eval()?;
    ready.finish::<()>()?;
    drop(dom);
    let _start_dom = phase("compact-dom-start");
    let start: Function = module.get("start")?;
    let hooks: Object = start.call((
        initial.id.raw(),
        initial.quirks.to_flags(),
        batches,
        document_url(&pack)?,
        links,
    ))?;
    Ok((
        Persistent::save(ctx, hooks),
        Startup {
            pack: pack.clone(),
            scripts,
            pending: None,
            complete: false,
        },
    ))
}

impl Startup {
    // Leave unsettled module evaluation rooted across host turns. The next
    // script must not run until the previous one's top-level await resolves.
    pub(super) fn advance<'js>(&mut self, ctx: &Ctx<'js>, hooks: &Object<'js>) -> Result<()> {
        if self.complete {
            return Ok(());
        }
        // On re-entry we always have a pending promise. Never relabel a
        // later turn as startup, or let it overwrite the first sample.
        let _first_scripts = self
            .pending
            .is_none()
            .then(|| phase("compact-initial-scripts"));
        while self.pending.is_some() || !self.scripts.is_empty() {
            if let Some(root) = &self.pending {
                let promise = root.clone().restore(ctx)?;
                let Some(outcome) = promise.result::<()>() else {
                    return Ok(());
                };
                self.pending = None;
                outcome?;
                continue;
            }
            let script = self.scripts.pop_front().unwrap();
            match script.kind {
                ScriptKind::InlineClassic => {
                    modules::classic(ctx.clone(), script.payload, script.base)?
                }
                ScriptKind::ExternalClassic => {
                    let url = app_url(&script.payload)?;
                    let bytes = modules::source(&self.pack, &url)?;
                    modules::classic(
                        ctx.clone(),
                        String::from_utf8_lossy(&bytes).into_owned(),
                        url.into(),
                    )?;
                }
                ScriptKind::ExternalModule | ScriptKind::InlineModule => {
                    let promise = if script.kind == ScriptKind::ExternalModule {
                        Module::import(ctx, app_url(&script.payload)?.as_str())?
                    } else {
                        modules::frame_module(
                            ctx.clone(),
                            script.node,
                            None,
                            script.payload,
                            script.base,
                        )?
                    };
                    self.pending = Some(Persistent::save(ctx, promise));
                }
                ScriptKind::ExternalStylesheet => unreachable!(),
            }
            drain(ctx)?;
        }
        self.complete = true;
        hook(hooks, "finish")?.call::<_, ()>(())?;
        drain(ctx)
    }
}
