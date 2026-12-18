// SPDX-License-Identifier: MIT
//! Experimental selection over a caller's audited catalog. No binary is
//! trusted on the strength of a self-reported descriptor alone.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use serde::Serialize;
use serde_json::{Value, json};

use crate::{Location, digest};

/// All inputs that can change a cached runtime. Use exact build IDs, including
/// engine options, and content digests for native modules.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeIdentity {
    pub target: String,
    pub toolchain: String,
    pub revision: String,
    pub engine: String,
    pub abi: String,
    pub native_modules: BTreeMap<String, String>,
}

#[derive(Clone, Debug)]
pub struct Variant {
    pub id: String,
    pub identity: RuntimeIdentity,
    pub capabilities: BTreeSet<String>,
    pub bytes: u64,
    pub sha256: String,
    /// Must be supplied from independent binary evidence by the catalog owner.
    pub verified_v8_free: bool,
}

impl Variant {
    /// Recheck the selected image immediately before packaging. Pass the
    /// build identity and exact capabilities advertised by that image.
    /// This does not authenticate an untrusted catalog or run the image.
    pub fn verify_image(
        &self,
        image: &[u8],
        identity: &RuntimeIdentity,
        advertised: &BTreeSet<String>,
    ) -> Result<(), String> {
        if !self.verified_v8_free
            || image.is_empty()
            || self.bytes != image.len() as u64
            || self.sha256 != digest(image)
        {
            return Err("runtime image differs from the audited catalog".into());
        }
        if identity != &self.identity || advertised != &self.capabilities {
            return Err("runtime descriptor differs from the audited catalog".into());
        }
        Ok(())
    }

    pub fn cache_key(&self) -> String {
        digest(
            &serde_json::to_vec(&(
                "oxreact-runtime-v1",
                &self.identity,
                &self.capabilities,
                &self.id,
                &self.sha256,
            ))
            .expect("string-keyed runtime descriptor"),
        )
    }
}

/// Choose only among attested binaries for exactly this configuration.
/// A tie favors the wider variant, then stable catalog identifiers.
pub fn select_runtime<'a>(
    identity: &RuntimeIdentity,
    required: &BTreeSet<String>,
    catalog: &'a [Variant],
) -> Result<&'a Variant, String> {
    let valid_digest = |hash: &str| {
        hash.len() == 64
            && hash
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    };
    if [
        &identity.target,
        &identity.toolchain,
        &identity.revision,
        &identity.engine,
        &identity.abi,
    ]
    .iter()
    .any(|field| field.trim().is_empty())
        || identity
            .native_modules
            .iter()
            .any(|(module, hash)| module.is_empty() || !valid_digest(hash))
    {
        return Err("incomplete runtime build identity".into());
    }
    let eligible = |candidate: &&Variant| {
        candidate.verified_v8_free
            && &candidate.identity == identity
            && candidate.bytes > 0
            && !candidate.id.trim().is_empty()
            && valid_digest(&candidate.sha256)
    };
    let eligible = catalog.iter().filter(eligible);
    let selected = eligible
        .clone()
        .filter(|v| v.capabilities.is_superset(required))
        .min_by_key(|v| {
            (
                v.bytes,
                std::cmp::Reverse(v.capabilities.len()),
                &v.id,
                &v.sha256,
                &v.capabilities,
            )
        });
    selected.ok_or_else(|| {
        let missing = eligible
            .map(|v| {
                required
                    .difference(&v.capabilities)
                    .cloned()
                    .collect::<Vec<_>>()
            })
            .min_by(|a, b| a.len().cmp(&b.len()).then_with(|| a.cmp(b)));
        match missing {
            Some(names) => format!(
                "no verified V8-free runtime covers the required capabilities (missing: {})",
                names.join(", ")
            ),
            None => "no verified V8-free runtime matches this build identity".to_owned(),
        }
    })
}

// A family is indivisible until the host can attest to finer-grained cuts.
// In particular, feature detection can observe an API without calling it.
fn dependencies(capability: &str) -> &'static [&'static str] {
    match capability {
        "desktop" => &["input", "accessibility", "compositor", "dom"],
        "dom" => &["events", "journal", "layout", "javascript"],
        "layout" => &["style", "text", "assets"],
        "compositor" => &["paint", "gpu"],
        "accessibility" => &["layout", "events"],
        "paint" => &["layout", "assets"],
        "canvas" => &["paint", "text", "codecs"],
        "assets" => &["codecs", "network"],
        "frames" => &["dom", "loader", "messaging"],
        "workers" => &["loader", "messaging", "timers"],
        "loader" => &["javascript", "assets"],
        "parser" => &["javascript"],
        "events" => &["javascript", "timers"],
        "native" => &["events", "javascript"],
        "clipboard" => &["files"],
        "web-platform" => &[
            "dom",
            "workers",
            "frames",
            "canvas",
            "network",
            "storage",
            "files",
            "clipboard",
            "crypto",
            "wasm",
            "intl",
            "native",
            "parser",
            "loader",
            "dialogs",
            "history",
            "observers",
            "media",
        ],
        _ => &[],
    }
}

#[derive(Default)]
pub(crate) struct Requirements {
    reasons: BTreeMap<&'static str, Vec<Value>>,
    examples: BTreeSet<(&'static str, &'static str)>,
}

impl Requirements {
    pub fn root(&mut self, name: &'static str, why: &'static str, at: Option<&Location>) {
        // One witness per reason keeps minified vendor bundles manageable.
        if self.examples.insert((name, why)) {
            self.reasons
                .entry(name)
                .or_default()
                .push(json!({"reason":why,"location":at}));
        }
    }

    pub fn close(mut self) -> BTreeMap<&'static str, Vec<Value>> {
        let mut queue: VecDeque<_> = self.reasons.keys().copied().collect();
        while let Some(name) = queue.pop_front() {
            for &dependency in dependencies(name) {
                if !self.reasons.contains_key(dependency) {
                    queue.push_back(dependency);
                }
                self.reasons
                    .entry(dependency)
                    .or_default()
                    .push(json!({"requiredBy":name}));
            }
        }
        self.reasons
    }
}
