// SPDX-License-Identifier: MIT
//! A decoder transaction spans validation, staged resource lookup and full
//! engine acknowledgement. Detached selector queries use their own decoder.

use super::*;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use oxreact_types::engine::Query;
use oxreact_types::realm::{DocumentHost, Flushed, HostError, ThrowAs};
use oxreact_types::{
    engine::{DecodedBatch, QueryValue, SelectMode},
    journal::{Opcode, Record},
    pack::QuirksMode,
};
use rquickjs::ArrayBuffer;

impl DocumentHost for Bridge {
    fn flush(&mut self, journal: &[u8]) -> Result<Flushed, HostError> {
        let applied = self
            .0
            .borrow_mut()
            .flush(journal)
            .map_err(HostError::type_error)?;
        // Compact has no external canvas memory accounting hook.
        Ok(Flushed {
            applied,
            external_bytes: 0,
        })
    }

    fn query(&mut self, query: Query<'_>) -> Result<QueryValue, HostError> {
        self.engine(|e, input| e.query(input, query))
            .map_err(|error| HostError {
                throw_as: if matches!(error, EngineError::InvalidSelector) {
                    ThrowAs::SyntaxError
                } else {
                    ThrowAs::TypeError
                },
                message: message(error),
            })
    }
}

#[derive(Default)]
pub(super) struct Staging {
    last: u32,
    pub(super) buffers: BTreeMap<u32, Vec<u8>>,
}

struct Batch {
    records: Vec<Record>,
    strings: Vec<Vec<u16>>,
}
impl Batch {
    fn read(batch: &oxreact_journal::DecodedBatch<'_, '_>) -> Self {
        let table = batch.strings();
        let strings = (0..table.len())
            .map(|i| {
                table
                    .get(i as u32)
                    .expect("validated string")
                    .units()
                    .collect()
            })
            .collect();
        Self {
            records: batch.records().collect(),
            strings,
        }
    }
    fn slices(&self) -> Vec<&[u16]> {
        self.strings.iter().map(Vec::as_slice).collect()
    }
    fn resources<'a>(&self, staging: &'a Staging) -> Result<Vec<(u32, &'a [u8])>, String> {
        let mut cited = BTreeMap::new();
        for record in &self.records {
            let id = match record.op {
                Opcode::CanvasSubmit => record.b,
                Opcode::FontFace if record.flags == 0 => {
                    let text = self
                        .strings
                        .get(record.c as usize)
                        .ok_or("bad font descriptor")?;
                    let descriptor: Json =
                        serde_json::from_str(&String::from_utf16_lossy(text)).map_err(message)?;
                    let Some(id) = descriptor.pointer("/source/bufferId") else {
                        continue;
                    };
                    id.as_u64()
                        .and_then(|v| v.try_into().ok())
                        .ok_or("bad font buffer id")?
                }
                _ => continue,
            };
            let bytes = staging
                .buffers
                .get(&id)
                .ok_or_else(|| format!("missing staged buffer {id}"))?;
            if record.op == Opcode::CanvasSubmit && bytes.len() != record.c as usize {
                return Err("canvas stream length mismatch".into());
            }
            if cited.insert(id, bytes.as_slice()).is_some() {
                return Err(format!("duplicate staged buffer {id}"));
            }
        }
        Ok(cited.into_iter().collect())
    }
}

impl State {
    fn flush(&mut self, bytes: &[u8]) -> Result<u32, String> {
        let transaction = self.decoder.validate(bytes).map_err(message)?;
        let batch = Batch::read(&transaction);
        let staged = batch.resources(&self.staging)?;
        let report = self
            .engine
            .as_mut()
            .ok_or("document has been removed")?
            .with_dependent_mut(|_, engine| {
                engine.flush(DecodedBatch {
                    records: &batch.records,
                    strings: &batch.slices(),
                    staged_bytes: &staged,
                })
            })
            .map_err(message)?;
        if report.applied as usize != batch.records.len() {
            return Err(format!(
                "engine acknowledged {} of {} records",
                report.applied,
                batch.records.len()
            ));
        }
        transaction.commit();
        #[cfg(all(feature = "uiir", feature = "developer-tools"))]
        if let Some(counters) = &mut self.uiir_report {
            counters.committed(report.applied);
        }
        let used: Vec<_> = staged.into_iter().map(|(id, _)| id).collect();
        for id in used {
            self.staging.buffers.remove(&id);
        }
        for id in report.released {
            self.offsets.remove(&id);
        }
        Ok(report.applied)
    }
}

pub(super) fn install<'js>(bridge: &Bridge, ctx: &Ctx<'js>, host: &Object<'js>) -> JsResult<()> {
    // QuickJS-ng has a native bulk copy via Uint8Array.toBase64. Binding
    // the intrinsics before scripts start avoids calling an app override
    // while the journal is in flight. This trades a temporary string for
    // one safe boundary call per batch instead of a JS lookup per byte.
    let b = bridge.clone();
    let flush = Function::new(ctx.clone(), move |ctx: Ctx<'js>, encoded: String| {
        let bytes = STANDARD.decode(encoded).map_err(|e| js_error(&ctx, e))?;
        b.clone()
            .flush(&bytes)
            .map(|report| report.applied)
            .map_err(|e| js_error(&ctx, e.message))
    })?;
    let b = bridge.clone();
    let stage = Function::new(ctx.clone(), move |ctx: Ctx<'js>, encoded: String| {
        let bytes = STANDARD.decode(encoded).map_err(|e| js_error(&ctx, e))?;
        let mut state = b.0.borrow_mut();
        if state.engine.is_none() {
            return Err(js_error(&ctx, "document has been removed"));
        }
        let staging = &mut state.staging;
        let id = staging
            .last
            .checked_add(1)
            .ok_or_else(|| js_error(&ctx, "staging id exhausted"))?;
        staging.last = id;
        staging.buffers.insert(id, bytes);
        Ok::<_, rquickjs::Error>(id)
    })?;
    let bind: Function = ctx.eval(r#"((host, flush, stage) => {
        const Bytes = Uint8Array;
        const encode = Function.call.bind(Bytes.prototype.toBase64);
        const size = Function.call.bind(Object.getOwnPropertyDescriptor(ArrayBuffer.prototype, "byteLength").get);
        host.flush = (buffer, length) => {
            if ((length >>> 0) !== length || length > size(buffer)) {
                throw new TypeError("invalid journal buffer or length");
            }
            return flush(encode(new Bytes(buffer, 0, length)));
        };
        host.stageBytes = view => stage(encode(view));
    })"#)?;
    bind.call::<_, ()>((host.clone(), flush, stage))?;
    let b = bridge.clone();
    host.set(
        "selectDetached",
        Function::new(
            ctx.clone(),
            move |buffers: rquickjs::Array<'js>,
                  root: u32,
                  flags: u32,
                  html: bool,
                  scope: u32,
                  selector: String,
                  mode: String| {
                let ctx = buffers.ctx().clone();
                let root = NodeId::from_raw(root);
                let quirks = QuirksMode::from_flags(flags).map_err(|e| js_error(&ctx, e))?;
                let mode: SelectMode = query::mode(&ctx, &mode)?;
                let mut decoder = BatchDecoder::new(root).map_err(|e| js_error(&ctx, e))?;
                let mut owned = Vec::new();
                for buffer in buffers.iter::<ArrayBuffer>() {
                    let bytes = copy_bytes(&TypedArray::from_arraybuffer(buffer?)?)?;
                    let tx = decoder.validate(&bytes).map_err(|e| js_error(&ctx, e))?;
                    owned.push(Batch::read(&tx));
                    tx.commit();
                }
                let strings: Vec<_> = owned.iter().map(Batch::slices).collect();
                let batches: Vec<_> = owned
                    .iter()
                    .zip(&strings)
                    .map(|(batch, strings)| DecodedBatch {
                        records: &batch.records,
                        strings,
                        staged_bytes: &[],
                    })
                    .collect();
                let result: QueryValue = b
                    .engine(|e, _| {
                        e.select_detached(
                            root,
                            quirks,
                            html,
                            &batches,
                            NodeId::from_raw(scope),
                            &selector,
                            mode,
                        )
                    })
                    .map_err(|e| engine_error(&ctx, e))?;
                query::response(&ctx, result)
            },
        )?,
    )
}
