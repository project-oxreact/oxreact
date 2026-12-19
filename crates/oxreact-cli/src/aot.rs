// SPDX-License-Identifier: MIT
//! Host-only analysis and compact runtime negotiation. Neither analysis nor
//! image inspection starts the program being packaged.

use std::{
    env, fs,
    io::Write,
    path::{Path, PathBuf},
    time::Instant,
};

use object::{Architecture, BinaryFormat, Object, ObjectSection, SectionKind};
use oxreact_compiler::runtime::UIIR_RECEIVER;
use ring::digest::{SHA256, digest};
use serde_json::{Value, json};

use crate::{
    aot_catalog::{ImageProfile, Profile, Selection},
    config::RawOxreactConfig,
    error::CliError,
    pack::{MimeSpec, PackBuilder, PackOptions, resolved_output},
};

mod optimize;
pub(crate) mod roots;

const PREFIX: &str = "/__oxreact_aot/";

pub(crate) fn reserved(path: &str) -> bool {
    path == "/__oxreact_aot" || path.starts_with(PREFIX)
}

#[derive(Debug, Clone, Copy, Default)]
pub struct BuildMode {
    compact: bool,
    source: bool,
    strict: bool,
    explain: bool,
    no_precalculation: bool,
    optimize: bool,
    pub(crate) compiled_roots: bool,
}

impl BuildMode {
    pub fn new(
        runtime: Option<&Path>,
        source: bool,
        strict: bool,
        explain: bool,
        no_precalculation: bool,
    ) -> Result<Self, CliError> {
        let compact = runtime.is_some_and(|p| p.as_os_str() == "compact");
        if !compact && (strict || source || no_precalculation) {
            return Err(CliError::Usage(
                "--strict-aot, --compact-source and --no-precalculation require --runtime compact"
                    .into(),
            ));
        }
        if source && strict {
            return Err(CliError::Usage("--strict-aot cannot run source".into()));
        }
        Ok(Self {
            compact,
            source,
            strict,
            explain,
            no_precalculation,
            optimize: false,
            compiled_roots: false,
        })
    }

    /// Enable the experimental pass only for an explicit compact bytecode build.
    pub fn with_precalculation(mut self, enabled: bool) -> Result<Self, CliError> {
        if enabled && (!self.compact || self.strict || self.source || self.no_precalculation) {
            return Err(CliError::Usage(
                "--experimental-precalculation requires a compact bytecode build with precalculation enabled".into(),
            ));
        }
        self.optimize = enabled;
        Ok(self)
    }

    pub fn with_compiled_roots(mut self, enabled: bool) -> Result<Self, CliError> {
        if enabled
            && (!self.compact
                || self.strict
                || self.source
                || self.optimize
                || self.no_precalculation)
        {
            return Err(CliError::Usage("--experimental-compiled-roots requires --runtime compact without other compiler flags".into()));
        }
        self.compiled_roots = enabled;
        Ok(self)
    }

    pub(crate) fn lowered(self) -> Self {
        Self {
            compiled_roots: true,
            explain: self.explain,
            ..Self::default()
        }
    }

    pub fn compact(self) -> bool {
        self.compact
    }

    pub(crate) fn validate_project(self, cfg: &RawOxreactConfig) -> Result<(), CliError> {
        if self.compact {
            let unsupported = if cfg.native.crate_dir.is_none() && !cfg.native.modules.is_empty() {
                Some("native modules without a configured native crate")
            } else if cfg.updater.is_some() {
                Some("the updater")
            } else if cfg.shell.is_some() {
                Some("shell integration")
            } else if cfg.crash_reports == Some(true) {
                Some("crash reporting")
            } else {
                None
            };
            if let Some(feature) = unsupported {
                return Err(CliError::Usage(format!(
                    "the experimental compact runtime does not support {feature}"
                )));
            }
        }
        Ok(())
    }

    pub(crate) fn prepare(
        self,
        options: &PackOptions,
        html: &str,
        project: &Path,
        developer_hooks: bool,
        selection: Option<Selection>,
    ) -> Result<Option<BuildPlan>, CliError> {
        if !self.compact && !self.explain && !self.compiled_roots {
            return Ok(None);
        }
        let web = &options.web_dir;
        let start = Instant::now();
        let mut inputs = oxreact_compiler::PlanInputs {
            prelude: options
                .prelude
                .as_ref()
                .map(|p| (p.path.as_str(), p.source.as_slice())),
            native_modules: &options.native_modules,
            developer_hooks,
            ..Default::default()
        };
        if selection
            .as_ref()
            .is_some_and(|s| s.required.contains(UIIR_RECEIVER))
        {
            if self.no_precalculation {
                return Err(CliError::Usage(
                    "UIIR receiver conflicts with --no-precalculation".into(),
                ));
            }
            inputs.features.insert(UIIR_RECEIVER.into());
        }
        let mut report =
            oxreact_compiler::analyze_with_inputs(web, html, self.strict, &inputs, None)
                .map_err(CliError::Usage)?;
        if self.strict {
            return Err(CliError::Usage("strict AOT requires a verified parser-free runtime. The QuickJS-ng build retains its parser".into()));
        }
        let dir = env::var_os("OXREACT_AOT_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| project.join("target/oxreact"));
        let root = fs::canonicalize(web).map_err(|source| CliError::Io {
            path: web.into(),
            source,
        })?;
        let need_cache = self.compact && !self.source;
        if self.explain || need_cache {
            let actual = resolved_output(&dir)?;
            let cache = resolved_output(&dir.join("bytecode"))?;
            if actual.starts_with(&root) || (need_cache && cache.starts_with(&root)) {
                return Err(CliError::Usage(
                    "OXREACT_AOT_DIR must be outside the web build".into(),
                ));
            }
            let report = actual.join("build-report.json");
            for path in [
                &options.out_oxpak,
                &options.out_binary,
                &options.runtime_binary,
            ]
            .into_iter()
            .flatten()
            {
                let target = resolved_output(path)?;
                if (self.explain && target == report) || (need_cache && target.starts_with(&cache))
                {
                    return Err(CliError::Usage("keep the build report and bytecode cache separate from runtime and package outputs".into()));
                }
            }
            fs::create_dir_all(&dir).map_err(|source| CliError::Io {
                path: dir.clone(),
                source,
            })?;
        }
        let destination = self.explain.then(|| dir.join("build-report.json"));
        let artifacts = if need_cache {
            oxreact_bytecode::precompile_cached(web, html, &dir.join("bytecode"))
                .map_err(CliError::Usage)?
        } else {
            Vec::new()
        };
        report["passes"] = json!({"precalculation":false, "uiir":false,
            "reason": if self.no_precalculation {"disabled-by-request"} else {"report-only"}});
        report["compilerUs"] = json!(start.elapsed().as_micros());
        Ok(Some(BuildPlan {
            roots: false,
            compact: self.compact,
            developer_hooks,
            selection,
            report,
            artifacts,
            destination,
            optimization_cache: self.optimize.then(|| dir.join("bytecode")),
        }))
    }
}

pub fn analyze(web_dir: &Path, html: &str, strict: bool) -> Result<Value, CliError> {
    oxreact_compiler::analyze(web_dir, html, strict).map_err(CliError::Usage)
}

/// Never consult the V8 override or the normal native build path here.
pub fn compact_runtime(developer_hooks: bool) -> Result<PathBuf, CliError> {
    let (path, selection) = resolve_runtime(developer_hooks)?;
    let bytes = fs::read(&path).map_err(|source| CliError::Io {
        path: path.clone(),
        source,
    })?;
    let profile = verify_image(&bytes)?;
    if developer_hooks && !profile.profile().tools {
        return Err(CliError::Usage(
            "compact runtime is missing required developer-tools".into(),
        ));
    }
    if let Some(selection) = selection {
        selection.verify_image(&bytes, profile)?;
    }
    Ok(path)
}

pub(crate) fn resolve_runtime(
    developer_hooks: bool,
) -> Result<(PathBuf, Option<Selection>), CliError> {
    if let Some(path) = env::var_os("OXREACT_COMPACT_CATALOG") {
        if env::var_os("OXREACT_COMPACT_BIN").is_some() {
            return Err(CliError::Usage(
                "set only one of OXREACT_COMPACT_CATALOG or OXREACT_COMPACT_BIN".into(),
            ));
        }
        let (path, selected) = crate::aot_catalog::select(Path::new(&path), developer_hooks)?;
        return Ok((path, Some(selected)));
    }
    let path = match env::var_os("OXREACT_COMPACT_BIN") {
        Some(path) => PathBuf::from(path),
        None => env::current_exe()
            .map_err(|source| CliError::Io {
                path: "oxreact".into(),
                source,
            })?
            .with_file_name(format!("oxreact-compact{}", env::consts::EXE_SUFFIX)),
    };
    if !path.is_file() {
        return Err(CliError::Usage(format!(
            "compact runtime unavailable at {}. Build oxreact-compact and set OXREACT_COMPACT_BIN",
            path.display()
        )));
    }
    Ok((path, None))
}

fn target_image(bytes: &[u8]) -> Result<object::File<'_>, CliError> {
    let invalid =
        |detail: &str| CliError::Usage(format!("incompatible compact runtime ({detail})"));
    let file = object::File::parse(bytes).map_err(|_| invalid("invalid executable"))?;
    let target_ok = matches!(
        (env::consts::OS, file.format()),
        ("linux", BinaryFormat::Elf)
            | ("windows", BinaryFormat::Pe)
            | ("macos", BinaryFormat::MachO)
    ) && matches!(
        (env::consts::ARCH, file.architecture()),
        ("x86_64", Architecture::X86_64) | ("aarch64", Architecture::Aarch64)
    );
    if !target_ok || !file.is_little_endian() || !file.is_64() {
        return Err(invalid("build on the target platform"));
    }
    Ok(file)
}

pub(crate) fn verify_image(bytes: &[u8]) -> Result<ImageProfile, CliError> {
    let file = target_image(bytes)?;
    let invalid =
        |detail: &str| CliError::Usage(format!("incompatible compact runtime ({detail})"));
    if !crate::runtime_hooks::supports_lazy_pack(bytes) {
        return Err(invalid("missing runtime hook template or v2 pack reader"));
    }
    let marker = oxreact_bytecode::abi_marker();
    let mut engine = false;
    let mut desktop = false;
    let mut window = false;
    let mut plan = false;
    let mut stats = false;
    let mut record = None;
    for section in file.sections().filter(|s| {
        matches!(
            s.kind(),
            SectionKind::ReadOnlyData | SectionKind::ReadOnlyString
        )
    }) {
        let data = section.data().map_err(|_| invalid("bad section"))?;
        engine |= memchr::memmem::find(data, marker).is_some();
        desktop |= memchr::memmem::find(data, b"OXREACT-COMPACT-QUICKJS-NG-0001!").is_some();
        window |= memchr::memmem::find(data, b"OXREACT-COMPACT-QUICKJS-NG-0001-").is_some();
        ImageProfile::scan(data, &mut record)?;
        // Legacy templates predate explicit evidence. Keep their diagnostics
        // for direct overrides and schema 1 only.
        plan |= memchr::memmem::find(data, b"OXREACT_UIIR_PLAN").is_some();
        stats |= memchr::memmem::find(data, b"OXREACT_UIIR_STATS").is_some();
    }
    if engine && (desktop ^ window) {
        if let Some(record) = record {
            if record.profile().tools != desktop {
                return Err(invalid("capability record conflicts with developer ABI"));
            }
            return Ok(record);
        }
        if plan != stats || (plan && !desktop) {
            return Err(invalid("inconsistent UIIR receiver markers"));
        }
        return Ok(ImageProfile::Legacy(Profile {
            tools: desktop,
            uiir: plan,
        }));
    }
    Err(invalid("missing or mismatched QuickJS-ng ABI"))
}

pub(crate) struct BuildPlan {
    roots: bool,
    compact: bool,
    developer_hooks: bool,
    selection: Option<Selection>,
    report: Value,
    artifacts: Vec<(String, Vec<u8>)>,
    destination: Option<PathBuf>,
    optimization_cache: Option<PathBuf>,
}

impl BuildPlan {
    // Validate exactly the image the packer will personalize. Never re-open
    // the runtime by path between ABI negotiation and sealing.
    pub(crate) fn attach(
        &mut self,
        image: &[u8],
        builder: &mut PackBuilder,
    ) -> Result<(), CliError> {
        let mut capabilities = None;
        if self.roots {
            roots::verify(image)?;
            self.report["runtime"] = json!({"requested":"compiled-roots","selected":"oxreact-roots-app",
                "parserRequired":false,"verified":false,"reason":"whole document eligible, local preview only"});
            self.report["runtimeSelection"] =
                json!({"variant":"oxreact-roots-app","catalogVerified":false});
        } else if self.compact {
            let inspected = verify_image(image)?;
            let profile = inspected.profile();
            capabilities = inspected.descriptor();
            if !profile.tools && self.developer_hooks {
                return Err(CliError::Usage(
                    "compact runtime is missing required developer-tools".into(),
                ));
            }
            if let Some(selected) = &self.selection {
                selected.verify(image, inspected, &self.report)?;
            }
            let receiver = self
                .selection
                .as_ref()
                .is_some_and(|s| s.required.contains(UIIR_RECEIVER));
            self.report["runtimeSelection"] = json!({
                "variant": profile.id(),
                "developerTools": profile.tools,
                "uiirReceiver": profile.uiir,
                "uiirReceiverRequired":receiver,
                "requiredProfileFeatures": self.selection.as_ref().map(|s| &s.required),
                "reason": if receiver {"trusted host journal plan requested"} else if self.selection.is_some() {"smallest audited superset"} else if self.developer_hooks {"developer hooks requested"} else {"explicit template"},
                "cacheKey":self.selection.as_ref().map(|s| s.variant.cache_key()),
                "catalogVerified":self.selection.is_some(),
                "catalogSchema":self.selection.as_ref().map(|s| s.schema),
                "capabilities":capabilities,
                "verificationScope":"template profile only",
                "applicationProfile":"full-compact",
            });
            // Analysis runs before the template is read. Replace the planner's
            // provisional choice with the identity of the image we actually seal.
            let choice = &self.report["runtimeSelection"];
            self.report["runtime"] = json!({
                "requested":"full-compact", "parserRequired":true,
                "selected":choice["variant"], "verified":choice["catalogVerified"],
                "reason":choice["reason"], "cacheKey":choice["cacheKey"],
            });
        }
        if let Some(cache) = &self.optimization_cache {
            let start = Instant::now();
            optimize::apply(&mut self.report, builder, &mut self.artifacts, cache)?;
            let elapsed = start.elapsed().as_micros();
            self.report["timingsUs"]["rewrite"] = json!(elapsed);
            self.report["compilerUs"] =
                json!(u128::from(self.report["compilerUs"].as_u64().unwrap_or(0)) + elapsed);
        }
        let mut sections = serde_json::Map::new();
        for (path, data) in self.artifacts.drain(..) {
            if !path.starts_with(PREFIX) {
                return Err(CliError::PackValidation(
                    "compiler returned an unreserved path".into(),
                ));
            }
            sections.insert(path.clone(), json!(data.len()));
            let mime = if path.ends_with(".json") {
                "application/json"
            } else {
                "application/octet-stream"
            };
            builder.add_entry(path, MimeSpec::from_mime(mime), data)?;
        }
        let sha = sha256(image);
        let mut descriptor = if self.roots {
            json!({"runtime":"oxreact-roots-app","schema":oxreact_roots::ir::SCHEMA})
        } else if self.compact {
            oxreact_bytecode::descriptor()
        } else {
            json!({"runtime":"reference-or-custom"})
        };
        if let Some(capabilities) = capabilities {
            descriptor["capabilities"] = capabilities;
        }
        self.report["selectedRuntime"] = json!({"descriptor":descriptor,"templateSha256":sha,"bytes":image.len(),
            "execution":if self.roots {"compiled-root"} else if sections.is_empty() {"source"} else {"bytecode-with-source-validation"}});
        if self.compact {
            // The analysis key predates template verification. Include the
            // exact selected image and the host policy in the final build key.
            self.report["analysisCacheKey"] = self.report["cacheKey"].take();
            self.report["cacheKey"] = json!(sha256(&serde_json::to_vec(&(
                "compact-packaging-v1",
                &self.report["analysisCacheKey"],
                &self.report["selectedRuntime"],
                &self.report["runtimeSelection"],
                &self.report["passes"],
            ))?));
        }
        self.report["artifactBytes"] = Value::Object(sections);
        Ok(())
    }

    pub(crate) fn finish(mut self, pack: usize, output: u64) -> Result<(), CliError> {
        let Some(path) = self.destination else {
            return Ok(());
        };
        self.report["packBytes"] = json!(pack);
        self.report["outputBytes"] = json!(output);
        let contents = serde_json::to_vec_pretty(&self.report)?;
        let save = || -> std::io::Result<()> {
            let mut file = tempfile::NamedTempFile::new_in(path.parent().unwrap())?;
            file.write_all(&contents)?;
            file.write_all(b"\n")?;
            file.persist(&path)?;
            Ok(())
        };
        save().map_err(|source| CliError::Io { path, source })
    }
}

pub(crate) fn sha256(data: &[u8]) -> String {
    use std::fmt::Write;
    let mut result = String::with_capacity(64);
    for b in digest(&SHA256, data).as_ref() {
        write!(&mut result, "{b:02x}").unwrap();
    }
    result
}
