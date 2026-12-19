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
        self.0
            .borrow_mut()
            .flush(journal)
            .map_err(HostError::type_error)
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
    pub(super) bitmaps: BitmapPressure,
    pub(super) buffers: BTreeMap<u32, Vec<u8>>,
}

// QuickJS counts its own allocations, but the expensive part of a canvas
// lives in the renderer. Only account for acknowledged journal changes.
// Never keep JS handles here or infer liveness from document attachment.
#[derive(Default)]
pub(super) struct BitmapPressure {
    sizes: BTreeMap<NodeId, i64>,
    growth: i64,
    baseline: usize,
    last_gc: Option<Instant>,
}

impl BitmapPressure {
    fn committed(&mut self, records: &[Record], released: &[NodeId]) -> i64 {
        let mut delta = 0;
        for r in records.iter().filter(|r| r.op == Opcode::CanvasSize) {
            // Match the V8 host's RGBA estimate and extent limit.
            let id = NodeId::from_raw(r.a);
            let size = if r.b <= 16384 && r.c <= 16384 {
                i64::from(r.b) * i64::from(r.c) * 4
            } else {
                0
            };
            delta += size - self.sizes.insert(id, size).unwrap_or(0);
        }
        for id in released {
            delta -= self.sizes.remove(id).unwrap_or(0);
        }
        self.growth = (self.growth + delta).max(0);
        self.baseline = self.baseline.min(self.sizes.len());
        delta
    }

    pub(super) fn due(&mut self, now: Instant) -> bool {
        // Allow a pair of HD surfaces or a burst of small scratch contexts
        // between collections. Coalesce pressure during animation and resizes.
        const BYTES: i64 = 8 * 1024 * 1024;
        const OWNERS: usize = 64;
        if (self.growth < BYTES && self.sizes.len() - self.baseline < OWNERS)
            || self
                .last_gc
                .is_some_and(|t| now.duration_since(t) < std::time::Duration::from_secs(1))
        {
            return false;
        }
        self.last_gc = Some(now);
        self.baseline = self.sizes.len();
        self.growth = 0;
        true
    }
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
    fn flush(&mut self, bytes: &[u8]) -> Result<Flushed, String> {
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
        let external_bytes = self
            .staging
            .bitmaps
            .committed(&batch.records, &report.released);
        for id in report.released {
            self.offsets.remove(&id);
        }
        Ok(Flushed {
            applied: report.applied,
            external_bytes,
        })
    }
}

pub(super) fn install<'js>(bridge: &Bridge, ctx: &Ctx<'js>, host: &Object<'js>) -> JsResult<()> {
    // QuickJS-ng has a native bulk copy via Uint8Array.toBase64. Binding
    // the intrinsics before scripts start avoids calling an app override
    // while the journal is in flight. This trades a temporary string for
    // one safe boundary call per batch instead of a JS lookup per byte.
    // Decode from the VM string directly, without another full Rust copy.
    let b = bridge.clone();
    let flush = Function::new(
        ctx.clone(),
        move |ctx: Ctx<'js>, encoded: rquickjs::CString| {
            let bytes = STANDARD
                .decode(encoded.as_bytes())
                .map_err(|e| js_error(&ctx, e))?;
            b.clone()
                .flush(&bytes)
                .map(|report| report.applied)
                .map_err(|e| js_error(&ctx, e.message))
        },
    )?;
    let b = bridge.clone();
    let stage = Function::new(
        ctx.clone(),
        move |ctx: Ctx<'js>, encoded: rquickjs::CString| {
            let bytes = STANDARD
                .decode(encoded.as_bytes())
                .map_err(|e| js_error(&ctx, e))?;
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
        },
    )?;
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn resize(id: u32, width: u32, height: u32) -> Record {
        Record {
            op: Opcode::CanvasSize,
            flags: 0,
            a: id,
            b: width,
            c: height,
        }
    }

    #[test]
    fn bitmap_accounting_counts_growth_and_release_once_per_generation() {
        let mut p = BitmapPressure::default();
        let now = Instant::now();
        let size = resize(1, 2048, 1024);
        let large = 8 * 1024 * 1024;
        assert_eq!(p.committed(&[size, size], &[]), large);
        assert!(p.due(now));
        assert_eq!(p.committed(&[size], &[]), 0);
        assert!(!p.due(now + Duration::from_secs(1)));

        let next = 0x0100_0001;
        let old = NodeId::from_raw(1);
        assert_eq!(p.committed(&[resize(next, 8, 8)], &[old]), 256 - large);
        assert_eq!(p.committed(&[resize(3, u32::MAX, u32::MAX)], &[old]), 0);
        assert_eq!(p.committed(&[resize(next, 0, 0)], &[]), -256);
        assert_eq!(p.committed(&[size], &[old]), 0);
        assert!(!p.due(now + Duration::from_secs(2)));
    }

    #[test]
    fn bitmap_pressure_coalesces_bursts_and_cancels_reclaimed_growth() {
        let mut p = BitmapPressure::default();
        let now = Instant::now();
        let small: Vec<_> = (1..=64).map(|id| resize(id, 1, 1)).collect();
        assert_eq!(p.committed(&small, &[]), 256);
        assert!(p.due(now));
        let large = resize(70, 2048, 2048);
        p.committed(&[large], &[]);
        assert!(!p.due(now + Duration::from_millis(200)));
        p.committed(&[], &[NodeId::from_raw(70)]);
        assert!(!p.due(now + Duration::from_secs(1)));
        p.committed(&[large], &[]);
        assert!(p.due(now + Duration::from_secs(1)));
        assert!(!p.due(now + Duration::from_secs(3)));
    }
}
