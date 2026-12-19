// SPDX-License-Identifier: MIT
//! Select from an independently audited catalog. Metadata alone is only a
//! proposal. Verify the image, build identity and feature surface before use.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use serde::Serialize;
use serde_json::{Value, json};

use crate::{Location, digest};

/// An optional host-side journal validator. Only an explicit host policy
/// can request it. No application script or fallback can install a plan.
pub const UIIR_RECEIVER: &str = "uiir-receiver";

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeIdentity {
    pub target: String,
    pub toolchain: String,
    pub revision: String,
    /// Exact engine build including representation and compile flags.
    pub engine: String,
    pub abi: String,
    /// Content digests of linked native modules, including their build inputs.
    pub native_modules: BTreeMap<String, String>,
}

pub(crate) fn valid_name(s: &str) -> bool {
    !s.is_empty() && s.trim() == s && !s.chars().any(char::is_control)
}

fn valid_digest(hash: &str) -> bool {
    hash.len() == 64
        && hash
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
}

impl RuntimeIdentity {
    fn validate(&self) -> Result<(), String> {
        if [
            &self.target,
            &self.toolchain,
            &self.revision,
            &self.engine,
            &self.abi,
        ]
        .into_iter()
        .any(|s| !valid_name(s))
            || self
                .native_modules
                .iter()
                .any(|(name, sha)| !valid_name(name) || !valid_digest(sha))
        {
            return Err("incomplete runtime build identity".into());
        }
        Ok(())
    }
}

#[derive(Clone, Debug)]
pub struct Variant {
    pub id: String,
    pub identity: RuntimeIdentity,
    pub capabilities: BTreeSet<String>,
    pub bytes: u64,
    pub sha256: String,
    /// Must come from independent binary evidence, never an app or descriptor.
    pub verified_v8_free: bool,
}

/// The actual bytes and independently established descriptor for a catalog row.
/// Verification does not execute the image or authenticate the catalog publisher.
#[derive(Debug)]
pub struct RuntimeImage<'a> {
    pub variant: &'a Variant,
    pub bytes: &'a [u8],
    pub identity: &'a RuntimeIdentity,
    pub advertised: &'a BTreeSet<String>,
}

impl Variant {
    fn validate(&self) -> Result<(), String> {
        self.identity.validate()?;
        if !valid_name(&self.id)
            || self.id.contains(['/', '\\'])
            || matches!(&*self.id, "." | "..")
            || !self.verified_v8_free
            || self.bytes == 0
            || !valid_digest(&self.sha256)
            || self.capabilities.is_empty()
            || self.capabilities.iter().any(|cap| !valid_name(cap))
        {
            return Err("invalid or unaudited runtime record".into());
        }
        Ok(())
    }

    fn validate_features(&self) -> Result<(), String> {
        // Check every claim, including optional families used to prefer a
        // wider image on a size tie. A family requires its dependencies.
        for name in &self.capabilities {
            if let Some(module) = name.strip_prefix("native:")
                && !self.identity.native_modules.contains_key(module)
            {
                return Err(format!("missing native module digest for {module}"));
            }
            for &dep in dependencies(name) {
                if !self.capabilities.contains(dep) {
                    return Err(format!(
                        "incomplete runtime descriptor: {name} requires {dep}"
                    ));
                }
            }
        }
        Ok(())
    }

    /// Recheck the exact image bytes the caller will package.
    pub fn verify_image(
        &self,
        image: &[u8],
        identity: &RuntimeIdentity,
        advertised: &BTreeSet<String>,
    ) -> Result<(), String> {
        self.validate()?;
        self.validate_features()?;
        if identity != &self.identity || advertised != &self.capabilities {
            return Err("runtime descriptor differs from the audited catalog".into());
        }
        if self.bytes != image.len() as u64 || self.sha256 != digest(image) {
            return Err("runtime image differs from the audited catalog".into());
        }
        Ok(())
    }

    pub fn cache_key(&self) -> String {
        digest(
            &serde_json::to_vec(&(
                "oxreact-runtime-v2",
                &self.identity,
                &self.capabilities,
                &self.id,
                self.bytes,
                &self.sha256,
            ))
            .expect("string-keyed runtime descriptor"),
        )
    }
}

/// Select a provisional catalog entry. Call [`Variant::verify_image`] before
/// use, or use [`select_verified`] to perform both checks in one operation.
pub fn select_runtime<'a>(
    identity: &RuntimeIdentity,
    required: &BTreeSet<String>,
    catalog: &'a [Variant],
) -> Result<&'a Variant, String> {
    choose(identity, required, catalog.iter())
}

/// Return a sufficient image only when the selected record, image bytes and
/// descriptor agree. A corrupt selection fails the build instead of silently
/// falling back to another profile.
pub fn select_verified<'a>(
    identity: &RuntimeIdentity,
    required: &BTreeSet<String>,
    images: &[RuntimeImage<'a>],
) -> Result<&'a Variant, String> {
    let selected = choose(identity, required, images.iter().map(|i| i.variant))?;
    let image = images
        .iter()
        .find(|i| std::ptr::eq(selected, i.variant))
        .ok_or("selected runtime has no image")?;
    selected.verify_image(image.bytes, image.identity, image.advertised)?;
    Ok(selected)
}

fn choose<'a>(
    identity: &RuntimeIdentity,
    required: &BTreeSet<String>,
    catalog: impl Iterator<Item = &'a Variant>,
) -> Result<&'a Variant, String> {
    identity.validate()?;
    let mut requirements = Requirements::default();
    for name in required {
        if !valid_name(name) {
            return Err("invalid required capability".into());
        }
        if let Some(module) = name.strip_prefix("native:")
            && !identity.native_modules.contains_key(module)
        {
            return Err(format!("missing native module digest for {module}"));
        }
        requirements.root(name, "requested feature", None);
    }
    let closure = requirements.close();
    let mut ids = BTreeSet::new();
    let mut digests = BTreeMap::new();
    let mut sufficient = Vec::new();
    let mut nearest = None::<Vec<&str>>;
    for v in catalog.filter(|v| v.verified_v8_free && &v.identity == identity) {
        v.validate()?;
        if !ids.insert(&v.id) {
            return Err(format!("duplicate runtime id {}", v.id));
        }
        let claims = (v.bytes, &v.capabilities);
        if digests
            .insert(&v.sha256, claims)
            .is_some_and(|previous| previous != claims)
        {
            return Err("conflicting catalog claims for the same runtime digest".into());
        }
        let missing: Vec<_> = closure
            .keys()
            .map(String::as_str)
            .filter(|key| !v.capabilities.contains(*key))
            .collect();
        if missing.is_empty() {
            v.validate_features()?;
            sufficient.push(v);
        } else if nearest
            .as_ref()
            .is_none_or(|old| (missing.len(), &missing) < (old.len(), old))
        {
            nearest = Some(missing);
        }
    }
    sufficient
        .into_iter()
        .min_by_key(|v| (v.bytes, std::cmp::Reverse(v.capabilities.len()), &v.id))
        .ok_or_else(|| match nearest {
            Some(names) => format!(
                "no verified V8-free runtime covers the required capabilities (missing: {})",
                names.join(", ")
            ),
            None => "no verified V8-free runtime matches this build identity".to_owned(),
        })
}

// A family is indivisible until the host can attest to finer-grained cuts.
// In particular, feature detection can observe an API without calling it.
fn dependencies(capability: &str) -> &'static [&'static str] {
    match capability {
        UIIR_RECEIVER => &["developer-tools"],
        "desktop" => &["input", "accessibility", "compositor", "dom"],
        "dom" => &["events", "journal", "layout", "javascript"],
        "layout" => &["style", "text", "assets"],
        "compositor" => &["paint", "gpu"],
        "accessibility" => &["layout", "events"],
        "paint" => &["layout", "assets"],
        "canvas" => &["paint", "text", "codecs"],
        "assets" => &["codecs", "network"],
        "frames" => &["dom", "loader", "messaging"],
        "service-workers" | "shared-workers" => &["workers"],
        "workers" => &["loader", "messaging", "timers"],
        "loader" => &["javascript", "assets"],
        "parser" => &["javascript"],
        "events" => &["javascript", "timers"],
        "preloads" => &["loader", "parser", "dom"],
        name if name.starts_with("native:") => &["native"],
        "native" => &["events", "javascript"],
        "clipboard" => &["files"],
        "web-platform" => &[
            "dom",
            "workers",
            "shared-workers",
            "service-workers",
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
    reasons: BTreeMap<String, Vec<Value>>,
    examples: BTreeSet<(String, &'static str)>,
}

impl Requirements {
    pub fn root(&mut self, name: &str, why: &'static str, at: Option<&Location>) {
        // One witness per reason keeps minified vendor bundles manageable.
        if self.examples.insert((name.to_owned(), why)) {
            self.reasons
                .entry(name.to_owned())
                .or_default()
                .push(json!({"reason":why,"location":at}));
        }
    }

    pub fn close(mut self) -> BTreeMap<String, Vec<Value>> {
        let mut queue: VecDeque<_> = self.reasons.keys().cloned().collect();
        while let Some(name) = queue.pop_front() {
            for &dependency in dependencies(&name) {
                if !self.reasons.contains_key(dependency) {
                    queue.push_back(dependency.to_owned());
                }
                self.reasons
                    .entry(dependency.to_owned())
                    .or_default()
                    .push(json!({"requiredBy":name}));
            }
        }
        self.reasons
    }
}
