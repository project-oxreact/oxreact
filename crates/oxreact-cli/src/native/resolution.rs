// SPDX-License-Identifier: MIT
//! Resolve the app against the runtime's tested packages before compiling it.

use std::{
    collections::{HashMap, HashSet, VecDeque},
    fs, io,
    path::{Path, PathBuf},
};

use ring::digest::{Context, SHA256};
use serde::{Deserialize, Serialize};

use super::{Engine, nested_cargo, toolchain_channel, write_if_changed};
use crate::error::CliError;

fn io_error(path: &Path, source: io::Error) -> CliError {
    CliError::Io {
        path: path.to_owned(),
        source,
    }
}

fn read(path: &Path) -> Result<String, CliError> {
    fs::read_to_string(path).map_err(|e| io_error(path, e))
}

fn optional(path: &Path) -> Result<Option<String>, CliError> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(io_error(path, e)),
    }
}

pub(super) fn project_lock(dir: &Path) -> Result<fs::File, CliError> {
    let path = dir.join(".oxreact-build.lock");
    let file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&path)
        .map_err(|e| io_error(&path, e))?;
    file.lock().map_err(|e| io_error(&path, e))?;
    Ok(file)
}

#[derive(Deserialize, Debug)]
struct Package {
    name: String,
    version: String,
    source: Option<String>,
    checksum: Option<String>,
    #[serde(default)]
    dependencies: Vec<String>,
}

#[derive(Deserialize)]
struct CargoLock {
    package: Vec<Package>,
}

impl CargoLock {
    fn parse(text: &str, path: &Path) -> Result<Self, CliError> {
        toml::from_str(text)
            .map_err(|e| CliError::Usage(format!("invalid {}: {e}", path.display())))
    }

    fn local(&self, name: &str) -> Result<&Package, CliError> {
        self.package
            .iter()
            .find(|p| p.name == name && p.source.is_none())
            .ok_or_else(|| CliError::Usage(format!("runtime source lock has no {name}")))
    }
}

// Cargo omits the version and source in a dependency entry when fewer
// fields identify the package unambiguously in this particular lockfile.
fn matches_entry(package: &Package, entry: &str) -> bool {
    let mut fields = entry.splitn(3, ' ');
    fields.next() == Some(package.name.as_str())
        && fields.next().is_none_or(|v| v == package.version)
        && fields.next().is_none_or(|s| {
            s.strip_prefix('(').and_then(|s| s.strip_suffix(')')) == package.source.as_deref()
        })
}

fn by_name(lock: &CargoLock) -> HashMap<&str, Vec<&Package>> {
    let mut names = HashMap::new();
    for p in &lock.package {
        names
            .entry(p.name.as_str())
            .or_insert_with(Vec::new)
            .push(p);
    }
    names
}

fn same_package(a: &Package, b: &Package) -> bool {
    a.name == b.name && a.version == b.version && a.source == b.source && a.checksum == b.checksum
}

fn verify_pins(baseline: &CargoLock, merged: &CargoLock, engine: Engine) -> Result<(), CliError> {
    let baseline_names = by_name(baseline);
    let merged_names = by_name(merged);
    let mut pending = Vec::new();
    for name in [engine.package(), "oxreact-native"] {
        pending.push((baseline.local(name)?, merged.local(name)?));
    }
    let mut seen = HashSet::new();
    while let Some((before, after)) = pending.pop() {
        if !same_package(before, after) {
            return Err(CliError::Usage(format!(
                "runtime pin for {} {} changed to {}",
                before.name, before.version, after.version
            )));
        }
        if !seen.insert((&after.name, &after.version, &after.source)) {
            continue;
        }
        for entry in &after.dependencies {
            let name = entry.split(' ').next().unwrap_or(entry);
            let child = merged_names
                .get(name)
                .into_iter()
                .flatten()
                .find(|p| matches_entry(p, entry))
                .ok_or_else(|| CliError::Usage(format!("unresolved Cargo.lock entry {entry}")))?;
            let mut pins = before
                .dependencies
                .iter()
                .filter(|dep| dep.split(' ').next() == Some(name))
                .peekable();
            if pins.peek().is_none() {
                // App features may enable a dependency absent from the baseline.
                continue;
            }
            let candidates: Vec<_> = baseline_names
                .get(name)
                .into_iter()
                .flatten()
                .filter(|p| pins.clone().any(|pin| matches_entry(p, pin)))
                .collect();
            let Some(pin) = candidates.iter().find(|p| same_package(p, child)) else {
                let expected: Vec<_> = candidates
                    .iter()
                    .map(|p| format!("{} ({})", p.version, p.source.as_deref().unwrap_or("path")))
                    .collect();
                return Err(CliError::Usage(format!(
                    "app dependencies changed the {} {} -> {name} runtime pin: expected {}, resolved {} ({}). Use compatible app dependencies or a matching runtime source",
                    before.name,
                    before.version,
                    expected.join(" or "),
                    child.version,
                    child.source.as_deref().unwrap_or("path")
                )));
            };
            pending.push((pin, child));
        }
    }
    Ok(())
}

#[derive(Deserialize)]
struct Metadata {
    packages: Vec<ResolvedPackage>,
    resolve: Graph,
}

#[derive(Deserialize)]
struct ResolvedPackage {
    id: String,
    name: String,
    manifest_path: PathBuf,
    dependencies: Vec<Requirement>,
}

#[derive(Deserialize)]
struct Requirement {
    name: String,
    req: String,
    rename: Option<String>,
}

#[derive(Deserialize)]
struct Graph {
    root: String,
    nodes: Vec<Node>,
}

#[derive(Deserialize)]
struct Node {
    id: String,
    deps: Vec<Edge>,
}

#[derive(Deserialize)]
struct Edge {
    name: String,
    pkg: String,
}

impl Metadata {
    fn verify_api(&self, source: &Path, api_version: &str, engine: Engine) -> Result<(), CliError> {
        let packages: HashMap<_, _> = self.packages.iter().map(|p| (p.id.as_str(), p)).collect();
        let nodes: HashMap<_, _> = self
            .resolve
            .nodes
            .iter()
            .map(|n| (n.id.as_str(), n))
            .collect();
        let root = self.resolve.root.as_str();
        let mut pending = VecDeque::from([root]);
        let mut parents = HashMap::from([(root, None)]);
        let mut found = HashSet::new();
        while let Some(id) = pending.pop_front() {
            let package = packages[id];
            if engine == Engine::Compact
                && matches!(
                    package.name.as_str(),
                    "v8" | "rusty_v8" | "oxreact-js" | "oxreact-host"
                )
            {
                return Err(CliError::Usage(format!(
                    "compact native dependency graph includes forbidden reference package {}",
                    package.name
                )));
            }
            if matches!(
                package.name.as_str(),
                "oxreact-native" | "oxreact-native-macros"
            ) {
                let expected = source.join("crates").join(&package.name).join("Cargo.toml");
                let canonical = |p: &Path| fs::canonicalize(p).map_err(|e| io_error(p, e));
                if canonical(&package.manifest_path)? != canonical(&expected)?
                    || !found.insert(&package.name)
                {
                    let mut chain = vec![id.to_owned()];
                    let mut cursor = id;
                    while let Some((parent, edge_name)) = parents[cursor] {
                        let dep = packages[parent].dependencies.iter().find(|d| {
                            d.name == packages[cursor].name
                                && d.rename.as_ref().unwrap_or(&d.name).replace('-', "_")
                                    == edge_name
                        });
                        let req = dep.map_or("*", |d| d.req.as_str());
                        chain.push(format!(
                            "{} (requires {} {req})",
                            packages[parent].name, packages[cursor].name
                        ));
                        cursor = parent;
                    }
                    chain.reverse();
                    return Err(CliError::Usage(format!(
                        "{} resolves a different {}. The selected runtime uses {api_version} at {}. Use a matching CLI/API version or native.oxreactSource",
                        chain.join(" -> "),
                        package.name,
                        expected.display()
                    )));
                }
            }
            for edge in &nodes[id].deps {
                if let std::collections::hash_map::Entry::Vacant(entry) =
                    parents.entry(edge.pkg.as_str())
                {
                    entry.insert(Some((id, edge.name.as_str())));
                    pending.push_back(&edge.pkg);
                }
            }
        }
        if found.len() != 2 {
            return Err(CliError::Usage(
                "app runtime requires the selected oxreact-native and oxreact-native-macros".into(),
            ));
        }
        Ok(())
    }
}

#[derive(Deserialize, Serialize)]
struct SavedLock {
    source_digest: String,
    lock: String,
}

pub(super) struct Settings {
    lock: String,
    baseline: CargoLock,
    toolchain: String,
    config: Option<String>,
    digest: String,
}

impl Settings {
    pub(super) fn load(source: &Path) -> Result<Self, CliError> {
        let path = source.join("Cargo.lock");
        let lock = read(&path)?;
        let baseline = CargoLock::parse(&lock, &path)?;
        let toolchain = read(&source.join("rust-toolchain.toml"))?;
        let config = optional(&source.join(".cargo/config.toml"))?;
        let marker = optional(&source.join("oxreact-runtime-source.json"))?.unwrap_or_default();
        let mut digest = Context::new(&SHA256);
        for part in [
            source.as_os_str().as_encoded_bytes(),
            lock.as_bytes(),
            toolchain.as_bytes(),
            marker.as_bytes(),
        ] {
            digest.update(&(part.len() as u64).to_le_bytes());
            digest.update(part);
        }
        let digest = digest
            .finish()
            .as_ref()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        Ok(Self {
            lock,
            baseline,
            toolchain,
            config,
            digest,
        })
    }

    pub(super) fn api_version(&self) -> Result<&str, CliError> {
        Ok(&self.baseline.local("oxreact-native")?.version)
    }

    pub(super) fn channel(&self) -> Option<String> {
        toolchain_channel(&self.toolchain)
    }

    pub(super) fn resolve(
        &self,
        source: &Path,
        dir: &Path,
        app: &str,
        engine: Engine,
    ) -> Result<(), CliError> {
        write_if_changed(&dir.join("rust-toolchain.toml"), self.toolchain.as_bytes())?;
        let config_path = dir.join(".cargo/config.toml");
        if let Some(config) = &self.config {
            fs::create_dir_all(dir.join(".cargo")).map_err(|e| io_error(&config_path, e))?;
            write_if_changed(&config_path, config.as_bytes())?;
        } else if config_path.exists() {
            fs::remove_file(&config_path).map_err(|e| io_error(&config_path, e))?;
        }
        // Cargo may rewrite Cargo.lock even when the resulting graph fails
        // validation. Only a verified lock can seed a later resolution.
        let saved_path = dir.join(".oxreact-resolved.json");
        let previous =
            optional(&saved_path)?.and_then(|text| serde_json::from_str::<SavedLock>(&text).ok());
        let seed = previous
            .as_ref()
            .filter(|saved| saved.source_digest == self.digest)
            .map_or(self.lock.as_str(), |saved| &saved.lock);
        let path = dir.join("Cargo.lock");
        write_if_changed(&path, seed.as_bytes())?;
        let channel = self.channel();
        let output = nested_cargo(channel.as_deref())
            .current_dir(dir)
            .args([
                "metadata",
                "--format-version=1",
                "--filter-platform",
                "host-tuple",
            ])
            .output()
            .map_err(|e| io_error(dir, e))?;
        let version = self.api_version()?;
        if !output.status.success() {
            return Err(CliError::Usage(format!(
                "cannot resolve {app} against oxreact-native {version} at {}. Check app requirements and path or Git dependencies, or select a matching CLI/API or native.oxreactSource.\n{}",
                source.display(),
                String::from_utf8_lossy(&output.stderr)
            )));
        }
        let metadata: Metadata = serde_json::from_slice(&output.stdout)?;
        metadata.verify_api(source, version, engine)?;
        let lock = read(&path)?;
        verify_pins(&self.baseline, &CargoLock::parse(&lock, &path)?, engine)?;
        let saved = SavedLock {
            source_digest: self.digest.clone(),
            lock,
        };
        write_if_changed(&saved_path, &serde_json::to_vec(&saved)?)
    }
}

#[cfg(test)]
mod tests;
