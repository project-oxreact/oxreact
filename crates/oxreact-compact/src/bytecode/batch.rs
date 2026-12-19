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
    sync::Arc,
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

#[derive(Default)]
struct Lane {
    cost: u64,
    jobs: Vec<Job>,
}

impl Lane {
    fn verify(&mut self) -> Result<(), String> {
        for job in &mut self.jobs {
            job.verified = Verified::check_parallel(&job.image, &job.imports)?;
            if job.verified.is_none() {
                break;
            }
        }
        Ok(())
    }
}

fn run([mut helper, mut main]: [Lane; 2], modules: &mut Modules) -> Result<(), String> {
    // Put the largest compiler scratch allocation on the helper. Only
    // preallocated immutable data and the result cross threads.
    thread::scope(|scope| {
        let worker = thread::Builder::new()
            .name("oxreact-verify".into())
            .stack_size(4 << 20)
            .spawn_scoped(scope, || helper.verify());
        let main_result = main.verify();
        if let Ok(handle) = worker {
            handle.join().map_err(|_| "compact verifier failed")??;
        }
        main_result
    })?;
    // Failed spawn or a compiler that needs the full budget? finish()
    // verifies the remaining snapshots serially after the helper exits.
    for job in helper.jobs.into_iter().chain(main.jobs) {
        job.finish(modules)?;
    }
    Ok(())
}

pub(super) fn verify(
    pack: &Pack,
    mut records: Vec<Record>,
    total: usize,
) -> Result<Modules, String> {
    let parallel = total >= PARALLEL_MIN
        && records.len() > 1
        && thread::available_parallelism().is_ok_and(|n| n.get() > 1);
    // Start expensive jobs early, before small snapshots accumulate.
    records.sort_by_key(weight);
    let mut records = VecDeque::from(records);
    let mut modules = Modules::new();
    while let Some(record) = records.pop_back() {
        let mut size = bytes(&record);
        if !parallel || size >= BATCH_BYTES {
            Job::read(pack, record)?.finish(&mut modules)?;
            continue;
        }
        let mut group = vec![record];
        while let Some(next) = records.back() {
            // Fill the tail of a large batch with small independent jobs.
            let next = if size + bytes(next) <= BATCH_BYTES {
                records.pop_back().unwrap()
            } else if records
                .front()
                .is_some_and(|r| size + bytes(r) <= BATCH_BYTES)
            {
                records.pop_front().unwrap()
            } else {
                break;
            };
            size += bytes(&next);
            group.push(next);
        }
        let mut lanes = [Lane::default(), Lane::default()];
        // Read serially. A bogus entry length must not multiply unchecked
        // file allocations by the number of compilers.
        for record in group {
            let lane = lanes.iter_mut().min_by_key(|lane| lane.cost).unwrap();
            lane.cost += weight(&record);
            lane.jobs.push(Job::read(pack, record)?);
        }
        run(lanes, &mut modules)?;
    }
    Ok(modules)
}

#[cfg(test)]
mod tests {
    use super::*;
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
        let mut lane = Lane::default();
        lane.jobs.push(job(b"const invalid = ;", &bytes));
        lane.jobs.push(job(source, &bytes));
        lane.verify().unwrap();
        assert!(lane.jobs.iter().all(|job| job.verified.is_none()));
        assert!(lane.jobs.remove(0).finish(&mut modules).is_err());
        assert!(modules.is_empty());
        lane.jobs.remove(0).finish(&mut modules).unwrap();
        assert!(modules.contains_key("/input.js"));
    }
}
