// SPDX-License-Identifier: MIT
//! Reseal a set of rewritten modules, including every URL alias. A source
//! change and its sidecars must be committed as one unit or not at all.

use crate::{
    Extras, cache,
    format::{self, MANIFEST, Manifest},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

#[derive(Debug)]
pub struct Candidate {
    pub original_sha256: String,
    pub source: Vec<u8>,
}

/// Inputs are the ordinary build's compiler output. Reject a changed input
/// or manifest, and leave generic artifacts intact on any compiler error.
/// A profitable module must fit even after accounting for every URL variant.
/// No record gains bytes, so the pack's alignment cannot increase its size.
pub fn specialize(
    extras: &mut Extras,
    candidates: &BTreeMap<String, Candidate>,
    cache_dir: &Path,
) -> Result<BTreeSet<String>, String> {
    let mut accepted = BTreeSet::new();
    if candidates.is_empty() || extras.is_empty() {
        return Ok(accepted);
    }
    let indexes: BTreeMap<_, _> = extras
        .iter()
        .enumerate()
        .map(|(i, (path, _))| (path.as_str(), i))
        .collect();
    let manifest_index = *indexes.get(MANIFEST).ok_or("missing bytecode manifest")?;
    let mut manifest: Manifest =
        serde_json::from_slice(&extras[manifest_index].1).map_err(|err| err.to_string())?;
    let mut groups: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    for (i, record) in manifest.modules.iter().enumerate() {
        if let Some((name, _)) =
            candidates.get_key_value(record.source_path.as_deref().unwrap_or(&record.url))
        {
            groups.entry(name).or_default().push(i);
        }
    }
    let mut updates = Vec::new();
    'source: for (name, ids) in groups {
        let candidate = &candidates[name];
        let sha = format::digest(&candidate.source);
        let mut group = Vec::new();
        for i in ids {
            let record = &manifest.modules[i];
            if candidate.original_sha256 != record.source_sha256 {
                return Err(format!("source changed during compilation: {name}"));
            }
            if candidate.source.len() as u64 > record.source_bytes {
                continue 'source;
            }
            let index = *indexes
                .get(record.artifact.as_str())
                .ok_or("missing module bytecode")?;
            let key = format::cache_key(&record.url, &sha);
            let compiled =
                cache::get_or_compile(Some(cache_dir), &key, &record.url, &candidate.source)?;
            if compiled.imports != record.imports || compiled.bytes.len() > extras[index].1.len() {
                continue 'source;
            }
            group.push((i, index, key, compiled.bytes));
        }
        for (i, index, key, bytes) in group {
            let record = &mut manifest.modules[i];
            record.cache_key = key;
            record.source_sha256.clone_from(&sha);
            record.source_bytes = candidate.source.len() as u64;
            record.bytecode_sha256 = format::digest(&bytes);
            record.bytecode_bytes = bytes.len() as u64;
            updates.push((index, bytes));
        }
        accepted.insert(name.to_owned());
    }
    let encoded = serde_json::to_vec(&manifest).map_err(|e| e.to_string())?;
    if encoded.len() > extras[manifest_index].1.len() {
        return Err("specialized bytecode metadata grew".into());
    }
    extras[manifest_index].1 = encoded;
    for (i, bytes) in updates {
        extras[i].1 = bytes;
    }
    Ok(accepted)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn artifacts() -> (tempfile::TempDir, Extras, BTreeMap<String, Candidate>) {
        let dir = tempfile::tempdir().unwrap();
        let web = dir.path().join("web");
        fs::create_dir(&web).unwrap();
        fs::write(
            web.join("index.html"),
            r#"<script type="module" src="entry.js?v"></script>"#,
        )
        .unwrap();
        let source = b"export const value = 1 + 2 + 3 + 4 + 5;";
        fs::write(web.join("entry.js"), source).unwrap();
        let extras = crate::precompile(&web, "index.html").unwrap();
        let map = BTreeMap::from([(
            "/entry.js".to_owned(),
            Candidate {
                original_sha256: format::digest(source),
                source: b"export const value = 15;".to_vec(),
            },
        )]);
        (dir, extras, map)
    }

    #[test]
    fn alias_records_match_a_fresh_optimized_build() {
        let (dir, mut extras, map) = artifacts();
        let accepted = specialize(&mut extras, &map, dir.path()).unwrap();
        assert!(accepted.contains("/entry.js"));
        fs::write(dir.path().join("web/entry.js"), &map["/entry.js"].source).unwrap();
        assert_eq!(
            extras,
            crate::precompile(&dir.path().join("web"), "index.html").unwrap()
        );
        assert_eq!(extras.len(), 3);
    }

    #[test]
    fn changes_are_atomic_and_fail_closed() {
        let (dir, mut extras, mut map) = artifacts();
        let original = extras.clone();
        let c = map.get_mut("/entry.js").unwrap();
        c.source = b"import 'x';".to_vec();
        assert!(
            specialize(&mut extras, &map, dir.path())
                .unwrap()
                .is_empty()
        );
        assert_eq!(extras, original);
        map.get_mut("/entry.js").unwrap().source = vec![b' '; 1000];
        assert!(
            specialize(&mut extras, &map, dir.path())
                .unwrap()
                .is_empty()
        );
        assert_eq!(extras, original);
        map.get_mut("/entry.js").unwrap().original_sha256.clear();
        assert!(specialize(&mut extras, &map, dir.path()).is_err());
        assert_eq!(extras, original);
    }
}
