// SPDX-License-Identifier: MIT
//! Read-only, experimental planning over final web builds. Nothing here
//! executes application code, modifies a pack or authorizes a narrower host.

mod html;
mod javascript;
mod paths;
pub mod precalculate;
mod report;
pub mod runtime;
#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

use percent_encoding::percent_decode_str;
use serde::Serialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use url::Url;
use walkdir::WalkDir;

use runtime::{
    Requirements, RuntimeIdentity, RuntimeImage, Variant, select_runtime, select_verified,
};

const ORIGIN: &str = "http://oxreact.invalid";
const VERSION: &str = env!("CARGO_PKG_VERSION");

fn digest(data: &[u8]) -> String {
    format!("{:x}", Sha256::digest(data))
}

#[derive(Serialize)]
struct File {
    bytes: usize,
    sha256: String,
    #[serde(skip)]
    source: PathBuf,
}

type Files = BTreeMap<String, File>;

fn inventory(root: &Path) -> Result<Files, String> {
    if !root.is_dir() {
        return Err("web directory does not exist".into());
    }
    let mut files = Files::new();
    for item in WalkDir::new(root).follow_links(false).sort_by_file_name() {
        let item = item.map_err(|e| {
            format!(
                "cannot enumerate web build: {}",
                e.io_error().map_or(std::io::ErrorKind::Other, |e| e.kind())
            )
        })?;
        let relative = item
            .path()
            .strip_prefix(root)
            .map_err(|_| "invalid web path")?;
        let name = relative
            .to_str()
            .ok_or("non-UTF-8 web path")?
            .replace(std::path::MAIN_SEPARATOR, "/");
        if item.file_type().is_symlink() {
            return Err(format!("symlink in web build: /{name}"));
        }
        if item.file_type().is_dir() {
            continue;
        }
        if !item.file_type().is_file()
            || name.contains(['\\', '?', '#'])
            || name.chars().any(char::is_control)
        {
            return Err("unsupported web build entry".into());
        }
        let mut hash = Sha256::new();
        let bytes = fs::File::open(item.path())
            .and_then(|mut file| std::io::copy(&mut file, &mut hash))
            .map_err(|e| format!("cannot read /{name}: {e}"))?;
        files.insert(
            format!("/{name}"),
            File {
                bytes: bytes.try_into().map_err(|_| "oversized web asset")?,
                sha256: format!("{:x}", hash.finalize()),
                source: item.into_path(),
            },
        );
    }
    Ok(files)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
enum Kind {
    Frame,
    Classic,
    DynamicScript,
    Module,
    Preload,
    ScriptPreload,
    Prelude,
    Import,
    Reexport,
    Lazy,
    Worker,
    ModuleWorker,
    ImportScripts,
}

enum Action {
    Base(String),
    Inline(Kind, String),
    Srcdoc(String),
    Link(Kind, String),
    /// Explicit new URL(path, import.meta.url), independent of the realm.
    ModuleUrl(Kind, String),
    Issue(&'static str),
    Use(&'static str, &'static str),
}

#[derive(Clone, Serialize)]
struct Location {
    file: String,
    line: usize,
    column: usize,
    byte: usize,
}

impl Location {
    fn start(file: &str) -> Self {
        Self {
            file: file.to_owned(),
            line: 1,
            column: 1,
            byte: 0,
        }
    }

    // One-based lines and UTF-8 byte columns, zero-based absolute offsets.
    fn at(&self, starts: &[usize], byte: usize) -> Self {
        let line = starts.partition_point(|&start| start <= byte) - 1;
        Self {
            file: self.file.clone(),
            line: self.line + line,
            byte: self.byte + byte,
            column: byte - starts[line] + if line == 0 { self.column } else { 1 },
        }
    }
}

struct Input {
    id: String,
    kind: Kind,
    start: Location,
    inline: Option<String>,
    base: Url,
    // Environment base URL (distinct from an importing module's own URL).
    realm: Url,
    realm_id: String,
    chain: Vec<String>,
}

#[derive(Default)]
struct Graph {
    queue: VecDeque<Input>,
    seen: BTreeSet<(String, String, &'static str)>,
    documents: Vec<Value>,
    modules: Vec<Value>,
    edges: Vec<Value>,
    diagnostics: Vec<Value>,
    requirements: Requirements,
    precalculation: report::Precalculation,
    strict: bool,
    prelude: Option<(String, String)>,
}

impl Graph {
    fn schedule(&mut self, input: Input) {
        let mode = match input.kind {
            Kind::Frame => "html",
            Kind::Classic
            | Kind::DynamicScript
            | Kind::ImportScripts
            | Kind::Prelude
            | Kind::ScriptPreload => "classic",
            Kind::Worker | Kind::ModuleWorker => "worker",
            _ => "module",
        };
        if self
            .seen
            .insert((input.id.clone(), input.realm_id.clone(), mode))
        {
            self.queue.push_back(input);
        }
    }

    fn unresolved(&mut self, input: &Input, at: &Location, why: &str) -> Result<(), String> {
        if self.strict {
            return Err(format!(
                "strict AOT: {why} at {}:{}:{} (import chain: {})",
                at.file,
                at.line,
                at.column,
                input.chain.join(" -> ")
            ));
        }
        self.requirements
            .root("web-platform", "unresolved executable input", Some(at));
        self.diagnostics.push(
            json!({"reason":why,"location":at,"realm":input.realm_id,"chain":input.chain,"fallback":"compatibility"}),
        );
        Ok(())
    }

    fn link(
        &mut self,
        files: &Files,
        input: &Input,
        at: Location,
        kind: Kind,
        spec: &str,
    ) -> Result<(), String> {
        if matches!(kind, Kind::Import | Kind::Reexport | Kind::Lazy)
            && !["/", "./", "../", "?", "#"]
                .iter()
                .any(|prefix| spec.starts_with(prefix))
            && Url::parse(spec).is_err()
        {
            return self.unresolved(input, &at, "unresolved bare module specifier");
        }
        if kind == Kind::Frame {
            self.requirements
                .root("frames", "frame navigation", Some(&at));
            if spec.is_empty()
                || spec
                    .split('#')
                    .next()
                    .is_some_and(|s| s.eq_ignore_ascii_case("about:blank"))
            {
                self.edges.push(json!({"from":input.id,"realm":input.realm_id,"to":"about:blank","kind":kind,"location":at}));
                return Ok(());
            }
        }
        let base = if matches!(
            kind,
            Kind::Frame | Kind::DynamicScript | Kind::Worker | Kind::ImportScripts
        ) {
            &input.realm
        } else {
            &input.base
        };
        let Ok(url) = base.join(spec) else {
            return self.unresolved(input, &at, "invalid executable URL");
        };
        if url.origin().ascii_serialization() != ORIGIN
            || !url.username().is_empty()
            || url.password().is_some()
        {
            return self.unresolved(input, &at, "external or generated executable URL");
        }
        // Resolve only against the inventory. A script URL never becomes an
        // operating-system path. Do not expose queries, credentials or data URLs.
        let Ok(path) = percent_decode_str(url.path()).decode_utf8() else {
            return self.unresolved(input, &at, "non-UTF-8 executable URL");
        };
        if url.scheme() != "http"
            || path.matches('/').count() != url.path().matches('/').count()
            || path.contains(['\\', '\0'])
            || path.starts_with("/__oxreact_aot/")
            || path[1..]
                .split('/')
                .any(|segment| matches!(segment, "" | "." | ".."))
        {
            return self.unresolved(input, &at, "invalid or reserved executable path");
        }
        let injected = self
            .prelude
            .as_ref()
            .filter(|(key, _)| key == &path)
            .map(|(_, source)| source.clone());
        if !files.contains_key(path.as_ref()) && injected.is_none() {
            return self.unresolved(
                input,
                &at,
                &format!("missing local executable {}", url.path()),
            );
        }
        if kind != Kind::Frame
            && !path.rsplit_once('.').is_some_and(|(_, ext)| {
                ["js", "mjs", "cjs"]
                    .iter()
                    .any(|js| ext.eq_ignore_ascii_case(js))
            })
        {
            return self.unresolved(input, &at, "unsupported executable MIME type");
        }
        let mut id = url.path().to_owned();
        if url.query().is_some() || url.fragment().is_some() {
            id.push_str(&format!("?sha256={}", digest(url.as_str().as_bytes())));
        }
        let (realm, realm_id) = match kind {
            Kind::Frame | Kind::Worker | Kind::ModuleWorker => (url.clone(), id.clone()),
            _ => (input.realm.clone(), input.realm_id.clone()),
        };
        match kind {
            Kind::Frame => self
                .requirements
                .root("frames", "same-origin frame", Some(&at)),
            Kind::Worker | Kind::ModuleWorker | Kind::ImportScripts => {
                self.requirements
                    .root("workers", "worker dependency", Some(&at))
            }
            Kind::Preload | Kind::ScriptPreload => {
                self.requirements
                    .root("loader", "HTML preload hint", Some(&at))
            }
            _ => self
                .requirements
                .root("loader", "executable URL", Some(&at)),
        }
        self.edges.push(
            json!({"from":input.id,"realm":input.realm_id,"to":id,"kind":kind,"location":at}),
        );
        let mut chain = input.chain.clone();
        chain.push(id.clone());
        self.schedule(Input {
            id,
            start: Location::start(&path),
            kind,
            inline: injected,
            base: url,
            realm,
            realm_id,
            chain,
        });
        Ok(())
    }

    fn visit(&mut self, files: &Files, mut input: Input) -> Result<(), String> {
        let source = match input.inline.take() {
            Some(text) => text,
            None => {
                let file = &files[&input.start.file];
                let bytes = fs::read(&file.source)
                    .map_err(|e| format!("cannot read {}: {e}", input.start.file))?;
                if digest(&bytes) != file.sha256 {
                    return Err(format!(
                        "input changed during analysis: {}",
                        input.start.file
                    ));
                }
                let Ok(text) = String::from_utf8(bytes) else {
                    return self.unresolved(&input, &input.start, "non-UTF-8 executable");
                };
                text
            }
        };
        let facts = if input.kind == Kind::Frame {
            self.documents.push(
                json!({"id":input.id, "bytes":source.len(),"sha256":digest(source.as_bytes())}),
            );
            html::scan(&source)
        } else {
            // Alias escape and dynamic host callbacks are not disproven by an
            // AST walk. Never authorize pruning based on absence of syntax.
            self.requirements.root(
                "web-platform",
                "JS aliases and host callbacks are not proven closed",
                Some(&input.start),
            );
            self.modules.push(
                json!({"id":input.id,"realm":input.realm_id,"location":input.start,"bytes":source.len(),
                "sha256":digest(source.as_bytes()),"kind":input.kind}),
            );
            let facts = javascript::scan(&source, input.kind);
            self.precalculation
                .observe(&input.id, &source, input.kind)?;
            facts
        };
        let mut starts = vec![0];
        starts.extend(source.match_indices('\n').map(|(i, _)| i + 1));
        if input.kind != Kind::Frame && (source.contains('\r') || !source.is_ascii()) {
            for (byte, mark) in source.match_indices(['\r', '\u{2028}', '\u{2029}']) {
                if mark != "\r" || source.as_bytes().get(byte + 1) != Some(&b'\n') {
                    starts.push(byte + mark.len());
                }
            }
            starts.sort_unstable();
        }
        for (offset, action) in facts {
            let at = input.start.at(&starts, offset);
            match action {
                Action::Base(spec) => match input.base.join(&spec) {
                    Ok(url) => {
                        input.base = url.clone();
                        input.realm = url;
                    }
                    Err(_) => self.unresolved(&input, &at, "invalid HTML base")?,
                },
                Action::Use(capability, why) => self.requirements.root(capability, why, Some(&at)),
                Action::Issue(why) => self.unresolved(&input, &at, why)?,
                Action::Link(kind, spec) => self.link(files, &input, at, kind, &spec)?,
                Action::ModuleUrl(kind, spec) => match input.base.join(&spec) {
                    Ok(url) => self.link(files, &input, at, kind, url.as_str())?,
                    Err(_) => self.unresolved(&input, &at, "invalid module-relative URL")?,
                },
                Action::Srcdoc(text) => {
                    // The decoded document has its own source coordinates. Its
                    // URL base is inherited, unless the child declares <base>.
                    self.requirements
                        .root("frames", "inline frame document", Some(&at));
                    // A recursively created srcdoc can add a relative <base>
                    // on every visit, defeating normal URL deduplication.
                    if input
                        .chain
                        .iter()
                        .filter(|id| id.contains("#srcdoc-"))
                        .count()
                        >= 32
                    {
                        self.unresolved(&input, &at, "frame srcdoc nesting limit")?;
                        continue;
                    }
                    // A shared JS module can construct the same document in
                    // several frames with different inherited URL bases.
                    let base_key = digest(input.realm.as_str().as_bytes());
                    let id = format!("{}#srcdoc-{offset}-{base_key}", input.id);
                    self.edges.push(json!({"from":input.id,"realm":input.realm_id,"to":id,"kind":"srcdoc","location":at}));
                    let mut chain = input.chain.clone();
                    chain.push(id.clone());
                    self.schedule(Input {
                        start: Location::start(&id),
                        realm_id: id.clone(),
                        id,
                        kind: Kind::Frame,
                        inline: Some(text),
                        base: input.realm.clone(),
                        realm: input.realm.clone(),
                        chain,
                    });
                    // Preserve the existing strict packaging barrier until
                    // child-realm script execution is verified by the host.
                    self.unresolved(&input, &at, "frame srcdoc requires host execution support")?;
                }
                Action::Inline(kind, text) => {
                    let id = format!("{}#inline-{}", input.id, offset);
                    self.edges
                        .push(json!({"from":input.id,"realm":input.realm_id,"to":id,"kind":kind,"location":at}));
                    let mut chain = input.chain.clone();
                    chain.push(id.clone());
                    self.schedule(Input {
                        id,
                        kind,
                        start: at,
                        inline: Some(text),
                        base: input.base.clone(),
                        realm: input.realm.clone(),
                        realm_id: input.realm_id.clone(),
                        chain,
                    });
                }
            }
        }
        Ok(())
    }
}

/// Analyze a final web directory, with a root-relative HTML entry. Strict
/// mode rejects unresolved syntax. A clean scan is not a parser-free proof.
/// Compare reports without `timingsUs` for reproducibility.
pub fn analyze(web_dir: &Path, entry_html: &str, strict: bool) -> Result<Value, String> {
    analyze_with_catalog(web_dir, entry_html, strict, None)
}

/// Like [`analyze`], with an optional independently audited binary catalog.
/// A supplied catalog must cover the entire computed closure or planning fails.
pub fn analyze_with_catalog(
    web_dir: &Path,
    entry_html: &str,
    strict: bool,
    catalog: Option<(&RuntimeIdentity, &[Variant])>,
) -> Result<Value, String> {
    analyze_with_inputs(web_dir, entry_html, strict, &PlanInputs::default(), catalog)
}

/// Optional pack inputs. Prelude bytes must be the final combined script
/// supplied by the packer. Native names are the app's public allowlist.
#[derive(Clone, Debug, Default)]
pub struct PlanInputs<'a> {
    pub prelude: Option<(&'a str, &'a [u8])>,
    pub native_modules: &'a [String],
    pub developer_hooks: bool,
    pub features: BTreeSet<String>,
}

enum Catalog<'a> {
    Metadata(&'a [Variant]),
    Images(&'a [RuntimeImage<'a>]),
}

/// Plan all entry points, including those supplied outside the web build.
pub fn analyze_with_inputs(
    web_dir: &Path,
    entry_html: &str,
    strict: bool,
    inputs: &PlanInputs<'_>,
    catalog: Option<(&RuntimeIdentity, &[Variant])>,
) -> Result<Value, String> {
    analyze_in_thread(
        web_dir,
        entry_html,
        strict,
        inputs,
        catalog.map(|(identity, variants)| (identity, Catalog::Metadata(variants))),
    )
}

/// Require an independently audited image whose advertised features and
/// exact build identity cover the complete graph. Never runs a template.
pub fn analyze_with_images(
    web_dir: &Path,
    entry_html: &str,
    strict: bool,
    inputs: &PlanInputs<'_>,
    identity: &RuntimeIdentity,
    images: &[RuntimeImage<'_>],
) -> Result<Value, String> {
    analyze_in_thread(
        web_dir,
        entry_html,
        strict,
        inputs,
        Some((identity, Catalog::Images(images))),
    )
}

fn analyze_in_thread(
    web_dir: &Path,
    entry_html: &str,
    strict: bool,
    inputs: &PlanInputs<'_>,
    catalog: Option<(&RuntimeIdentity, Catalog<'_>)>,
) -> Result<Value, String> {
    // Minifiers can generate deeply nested trees. Use a separate stack even
    // when the embedding CLI calls us on a small worker thread.
    std::thread::scope(|scope| {
        std::thread::Builder::new()
            .stack_size(32 * 1024 * 1024)
            .spawn_scoped(scope, || plan(web_dir, entry_html, strict, inputs, catalog))
            .map_err(|e| format!("cannot start analysis: {e}"))?
            .join()
            .map_err(|_| "compiler analysis failed".to_owned())?
    })
}

fn plan(
    root: &Path,
    entry: &str,
    strict: bool,
    inputs: &PlanInputs<'_>,
    catalog: Option<(&RuntimeIdentity, Catalog<'_>)>,
) -> Result<Value, String> {
    let start = Instant::now();
    let files = inventory(root)?;
    let entry = format!(
        "/{}",
        entry
            .strip_prefix('/')
            .or_else(|| entry.strip_prefix("./"))
            .unwrap_or(entry)
    );
    if !files.contains_key(&entry) {
        return Err("entry HTML is not a local web build file".into());
    }
    let base = Url::parse(&format!("{ORIGIN}{entry}")).map_err(|_| "invalid entry URL")?;
    let inventory_us = start.elapsed().as_micros();
    let mut graph = Graph {
        strict,
        ..Graph::default()
    };
    graph
        .requirements
        .root("desktop", "implicit desktop behavior", None);
    graph
        .requirements
        .root("native", "public native exports and callbacks", None);
    graph
        .requirements
        .root("parser", "no verified parser-free backend", None);
    let mut native_modules = BTreeSet::new();
    for name in inputs.native_modules {
        if !runtime::valid_name(name) || !native_modules.insert(name) {
            return Err("invalid or duplicate native module name".into());
        }
        graph
            .requirements
            .root(&format!("native:{name}"), "public native module", None);
    }
    if !native_modules.is_empty() {
        graph.requirements.root(
            "web-platform",
            "native callback effects are not proven closed",
            None,
        );
    }
    if inputs.developer_hooks {
        graph
            .requirements
            .root("developer-tools", "developer hooks requested", None);
        // Test controls can evaluate arbitrary JS or open an alternate pack
        // even when the original web directory has no executable scripts.
        graph.requirements.root(
            "web-platform",
            "developer evaluation and alternate packs",
            None,
        );
    }
    for name in &inputs.features {
        if !runtime::valid_name(name) || name.starts_with("native:") {
            return Err("invalid runtime feature name".into());
        }
        if name == runtime::UIIR_RECEIVER {
            if !inputs.developer_hooks {
                return Err("UIIR receiver requires enabled developer hooks".into());
            }
            graph
                .requirements
                .root(name, "trusted host journal plan requested", None);
        } else {
            graph
                .requirements
                .root(name, "explicit runtime feature", None);
        }
    }
    let mut prelude = Value::Null;
    if let Some((path, bytes)) = inputs.prelude {
        if !path.starts_with('/')
            || path.starts_with("//")
            || path.contains(['?', '#', '%', '\\'])
            || base.join(path).is_err()
            || files.contains_key(path)
            || path.chars().any(char::is_control)
            || path[1..]
                .split('/')
                .any(|segment| matches!(segment, "" | "." | ".."))
            || path.starts_with("/__oxreact_aot/")
        {
            return Err("invalid or colliding prelude path".into());
        }
        let source = std::str::from_utf8(bytes).map_err(|_| "non-UTF-8 prelude")?;
        prelude = json!({"path":path,"bytes":bytes.len(),"sha256":digest(bytes)});
        graph.prelude = Some((path.to_owned(), source.to_owned()));
        graph.requirements.root(
            "preloads",
            "injected classic script",
            Some(&Location::start(path)),
        );
    }
    let entry_input = Input {
        id: entry.clone(),
        kind: Kind::Frame,
        start: Location::start(&entry),
        inline: None,
        base: base.clone(),
        realm: base,
        realm_id: entry.clone(),
        chain: vec![entry.clone()],
    };
    if let Some((path, _)) = inputs.prelude {
        graph.link(
            &files,
            &entry_input,
            Location::start(&entry),
            Kind::Prelude,
            path,
        )?;
    }
    graph.schedule(entry_input);
    while let Some(input) = graph.queue.pop_front() {
        graph.visit(&files, input)?;
    }
    let graph_us = start.elapsed().as_micros() - inventory_us - graph.precalculation.elapsed_us;
    let precalculation = graph.precalculation.finish();
    let precalculation_us = start.elapsed().as_micros() - inventory_us - graph_us;
    let reasons = graph.requirements.close();
    let capabilities: BTreeSet<_> = reasons.keys().cloned().collect();
    let runtime = if let Some((identity, catalog)) = catalog {
        let (variant, verified) = match catalog {
            Catalog::Metadata(variants) => {
                (select_runtime(identity, &capabilities, variants)?, false)
            }
            Catalog::Images(images) => (select_verified(identity, &capabilities, images)?, true),
        };
        json!({"selected":variant.id, "verified":verified, "bytes":variant.bytes,
            "sha256":variant.sha256,"capabilities":variant.capabilities,
            "parserRequired":true, "cacheKey":variant.cache_key()})
    } else {
        json!({"requested":"full-compact","selected":null,"verified":false,
            "reason":"no audited variant catalog supplied","parserRequired":true})
    };
    let pack_inputs = json!({"prelude":prelude,"nativeModules":inputs.native_modules,"developerHooks":inputs.developer_hooks,"features":inputs.features});
    let input_digest = digest(&serde_json::to_vec(&files).map_err(|e| e.to_string())?);
    let compiler = json!({"name":"oxreact-compiler","version":VERSION,"sourceSha256":env!("OXREACT_COMPILER_SHA256"),"semantics":3,"oxc":"0.158.0"});
    let cache_key = digest(
        &serde_json::to_vec(&(
            &compiler,
            &input_digest,
            &pack_inputs,
            &entry,
            strict,
            &capabilities,
            &runtime,
        ))
        .map_err(|e| e.to_string())?,
    );
    let mut sizes = BTreeMap::<&str, usize>::new();
    let mut unlinked = Vec::new();
    let discovered: BTreeSet<_> = graph
        .modules
        .iter()
        .filter_map(|m| m["location"]["file"].as_str())
        .collect();
    for (name, file) in &files {
        let section = match name.rsplit('.').next() {
            Some("html" | "htm") => "html",
            Some("js" | "mjs" | "cjs") => {
                if !discovered.contains(name.as_str()) {
                    unlinked.push(name);
                }
                "javascript"
            }
            Some("css") => "css",
            Some("map") => "sourceMaps",
            _ => "assets",
        };
        *sizes.entry(section).or_default() += file.bytes;
    }
    let total: usize = sizes.values().sum();
    Ok(json!({
        "schema":1, "compiler":compiler, "strict":strict, "entry":entry,
        "packInputs":pack_inputs,"inputSha256":input_digest, "cacheKey":cache_key, "files":files,
        "sizes":{"webBytes":total,"sections":sizes,"emittedBytes":0},
        "documents":graph.documents, "modules":graph.modules, "edges":graph.edges, "diagnostics":graph.diagnostics,
        "unlinkedChunks":{"files":unlinked,"reason":"no static edge found; retain original assets"},
        "capabilities":capabilities, "reasons":reasons,
        "runtime":runtime,
        "precalculation":precalculation,
        "timingsUs":{"inventory":inventory_us,"graph":graph_us,"precalculation":precalculation_us,"total":start.elapsed().as_micros()}
    }))
}
