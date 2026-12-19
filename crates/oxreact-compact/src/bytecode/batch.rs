// SPDX-License-Identifier: MIT
//! Bounded verification of independent modules. Thread-local compiler
//! scratch is separate from the immutable snapshots retained by the loader.

use super::{
    format::{self, Record, digest},
    verified::{Image, Verified},
};
use oxreact_assets::Pack;
use std::{
    collections::{BTreeMap, VecDeque},
    sync::{Arc, Mutex},
    thread,
};

type Modules = BTreeMap<Arc<str>, Verified>;

// Bound both queued input and concurrent compiler heaps. An individual
// larger record gets the original serial budget, never multiple such heaps.
const BATCH_BYTES: u64 = 8 << 20;
const PARALLEL_MIN: usize = 1 << 20;

struct Job {
    image: Arc<Image>,
    imports: Vec<String>,
    verified: Option<Verified>,
}

impl Job {
    fn read(pack: &Pack, record: Record) -> Result<Self, String> {
        let read = |path: &str| {
            pack.read_entry(path)
                .map_err(|e| format!("{path}: {e}"))?
                .map(|asset| asset.bytes)
                .ok_or_else(|| format!("missing pack entry {path}"))
        };
        let name = &record.url;
        let path = record.source_path.as_deref().unwrap_or(name);
        let source = read(path)?;
        if record.source_bytes != source.len() as u64
            || record.source_sha256 != digest(&source)
            || record.cache_key != format::cache_key(name, &record.source_sha256)
        {
            return Err(format!("stale compact source or cache key for {name}"));
        }
        let bytes = read(&record.artifact)?;
        if record.bytecode_bytes != bytes.len() as u64 || record.bytecode_sha256 != digest(&bytes) {
            return Err(format!(
                "invalid compact bytecode length or digest for {name}"
            ));
        }
        Ok(Self {
            image: Arc::new(Image {
                name: record.url.into(),
                source,
                bytes,
            }),
            imports: record.imports,
            verified: None,
        })
    }

    fn finish(self, modules: &mut Modules) -> Result<(), String> {
        let verified = match self.verified {
            Some(module) => module,
            None => Verified::check(&self.image, Some(&self.imports))?,
        };
        modules.insert(self.image.name.clone(), verified);
        Ok(())
    }
}

// Image size above source size approximates the number of instructions
// and debug records, discounting large embedded strings. This is solely a
// scheduling hint. No size estimate authorizes a module or an allocation.
fn weight(record: &Record) -> u64 {
    record
        .bytecode_bytes
        .saturating_sub(record.source_bytes)
        .max(record.source_bytes / 8)
        .max(1024)
}

fn bytes(record: &Record) -> u64 {
    record.bytecode_bytes + record.source_bytes
}

// A rolling window instead of fixed batches. A large module can occupy
// one compiler for most of startup. Keep filling the remaining space with
// independent records as soon as the other compiler releases its input.
#[derive(Default)]
struct Queue {
    remaining: VecDeque<Record>,
    active: u64,
    paused: bool,
}

impl Queue {
    fn claim(&mut self) -> Option<Record> {
        if self.paused {
            return None;
        }
        let room = BATCH_BYTES - self.active;
        let i = self.remaining.iter().rposition(|r| bytes(r) <= room)?;
        let record = self.remaining.remove(i)?;
        self.active += bytes(&record);
        Some(record)
    }
}

fn drain(pack: &Pack, queue: &Mutex<Queue>, completed: &mut Vec<Job>) -> Result<(), String> {
    let lock = || queue.lock().map_err(|_| "compact verifier failed");
    loop {
        let mut state = lock()?;
        // If nothing fits, the other compiler owns the outstanding work.
        // It can drain the tail alone. Never spin or wait on a failed VM.
        let Some(record) = state.claim() else {
            return Ok(());
        };
        let size = bytes(&record);
        // Keep file reads and size checks serialized. A bogus pack length
        // must not multiply unchecked allocations across threads.
        let mut job = Job::read(pack, record).inspect_err(|_| state.paused = true)?;
        drop(state);

        // Only ordinary Rust snapshots cross threads. Each compile still
        // gets a fresh VM and at most half the serial heap.
        let checked = Verified::check_parallel(&job.image, &job.imports);
        let mut state = lock()?;
        state.active -= size;
        if !matches!(checked, Ok(Some(_))) {
            // Stop taking records on a mismatch or if the full serial
            // budget is needed. Only the latter may be retried.
            state.paused = true;
        }
        job.verified = checked?;
        completed.push(job);
    }
}

pub(super) fn verify(
    pack: &Pack,
    mut records: Vec<Record>,
    total: usize,
) -> Result<Modules, String> {
    let parallel = total >= PARALLEL_MIN
        && records.len() > 1
        && thread::available_parallelism().is_ok_and(|n| n.get() > 1);
    records.sort_by_key(weight);
    let mut queue = Queue::default();
    let mut modules = Modules::new();
    for record in records.into_iter().rev() {
        if !parallel || bytes(&record) >= BATCH_BYTES {
            Job::read(pack, record)?.finish(&mut modules)?;
        } else {
            queue.remaining.push_front(record);
        }
    }
    if queue.remaining.len() > 1 {
        let mut helper = Vec::new();
        let mut main = Vec::new();
        let shared = Mutex::new(queue);
        thread::scope(|scope| {
            let worker = thread::Builder::new()
                .name("oxreact-verify".into())
                .stack_size(4 << 20)
                .spawn_scoped(scope, || drain(pack, &shared, &mut helper));
            // A failed spawn leaves all records for the calling thread.
            let result = drain(pack, &shared, &mut main);
            if let Ok(handle) = worker {
                handle.join().map_err(|_| "compact verifier failed")??;
            }
            result
        })?;
        queue = shared.into_inner().map_err(|_| "compact verifier failed")?;
        // Both compilers have exited. Only now may a pending snapshot
        // receive the full heap budget, with the original exact checks.
        for job in helper.into_iter().chain(main) {
            job.finish(&mut modules)?;
        }
    }
    for record in queue.remaining.into_iter().rev() {
        Job::read(pack, record)?.finish(&mut modules)?;
    }
    Ok(modules)
}

// The standalone reader harness has its own pack fixtures and adversarial
// round trips. Run the internal queue tests once in the compact crate.
#[cfg(all(test, oxreact_dom_table))]
mod tests {
    use super::*;
    use crate::bytecode::test_pack;
    use oxreact_assets::AssetBytes;

    fn job(source: &[u8], bytes: &[u8]) -> Job {
        Job {
            image: Arc::new(Image {
                name: "/input.js".into(),
                source: AssetBytes::copy_from_slice(source),
                bytes: AssetBytes::copy_from_slice(bytes),
            }),
            imports: vec![],
            verified: None,
        }
    }

    fn record(name: &str, source: &[u8], image: &[u8]) -> Record {
        Record {
            id: digest(name.as_bytes()),
            url: name.to_owned(),
            source_path: None,
            imports: vec![],
            artifact: format!("{name}.qbc"),
            source_bytes: source.len() as u64,
            source_sha256: digest(source),
            bytecode_bytes: image.len() as u64,
            bytecode_sha256: digest(image),
            cache_key: format::cache_key(name, &digest(source)),
        }
    }

    #[test]
    fn rolling_window_refills_only_released_capacity() {
        let mut queue = Queue::default();
        for size in [1, 2, 3, 6] {
            let mut module = record("/chunk.js", b"", b"");
            module.bytecode_bytes = size << 20;
            queue.remaining.push_back(module);
        }
        let large = queue.claim().unwrap();
        let small = queue.claim().unwrap();
        assert_eq!(bytes(&large), 6 << 20);
        assert_eq!(bytes(&small), 2 << 20);
        assert_eq!(queue.active, BATCH_BYTES);
        assert!(queue.claim().is_none());
        // Finish the small job while the large one is still compiling.
        queue.active -= bytes(&small);
        assert_eq!(bytes(&queue.claim().unwrap()), 1 << 20);
        assert!(queue.claim().is_none());
        queue.active -= bytes(&large);
        assert_eq!(bytes(&queue.claim().unwrap()), 3 << 20);
        assert!(queue.remaining.is_empty());
    }

    #[test]
    fn a_foreign_module_stops_the_queue_without_a_serial_retry() {
        let source = b"export const value = 1";
        let bytes = format::compile("/other.js", source).unwrap().bytes;
        let pack = test_pack::pack(&test_pack::Files::from([
            ("/lazy.js".into(), source.to_vec()),
            ("/lazy.js.qbc".into(), bytes.clone()),
        ]));
        let queue = Mutex::new(Queue {
            remaining: VecDeque::from([
                record("/tail.js", source, &bytes),
                record("/lazy.js", source, &bytes),
            ]),
            ..Queue::default()
        });
        let mut done = vec![];
        let error = drain(&pack, &queue, &mut done).unwrap_err();
        assert!(
            error.contains("differs from local compilation of /lazy.js"),
            "{error}"
        );
        assert!(done.is_empty());
        let mut queue = queue.into_inner().unwrap();
        assert_eq!(queue.active, 0);
        assert_eq!(queue.remaining.len(), 1);
        assert!(queue.claim().is_none());
    }

    #[test]
    fn unfinished_or_failed_compilation_never_confers_trust() {
        let mut modules = Modules::new();
        let source = b"throw new Error('do not run')";
        let bytes = format::compile("/input.js", source).unwrap().bytes;
        // Simulate no helper being available. The serial finish path
        // must reject a foreign payload, even when the payload is valid.
        let error = job(b"export default 5", &bytes)
            .finish(&mut modules)
            .unwrap_err();
        assert!(error.contains("differs from local compilation"));
        assert!(modules.is_empty());
        // A compiler failure in the first job leaves both jobs pending.
        // The full-budget retry is still a real compile and must fail.
        let invalid = b"const invalid = ;";
        let pack = test_pack::pack(&test_pack::Files::from([
            ("/invalid.js".into(), invalid.to_vec()),
            ("/invalid.js.qbc".into(), bytes.clone()),
            ("/input.js".into(), source.to_vec()),
            ("/input.js.qbc".into(), bytes.clone()),
        ]));
        let queue = Mutex::new(Queue {
            remaining: VecDeque::from([
                record("/input.js", source, &bytes),
                record("/invalid.js", invalid, &bytes),
            ]),
            ..Queue::default()
        });
        let mut done = vec![];
        drain(&pack, &queue, &mut done).unwrap();
        let mut queue = queue.into_inner().unwrap();
        assert!(queue.paused);
        assert_eq!(queue.remaining.len(), 1);
        assert!(queue.claim().is_none());
        assert_eq!(done.len(), 1);
        assert!(done[0].verified.is_none());
        assert!(done.remove(0).finish(&mut modules).is_err());
        assert!(modules.is_empty());
        let tail = Job::read(&pack, queue.remaining.pop_back().unwrap()).unwrap();
        assert!(tail.verified.is_none());
        tail.finish(&mut modules).unwrap();
        assert!(modules.contains_key("/input.js"));
    }
}
