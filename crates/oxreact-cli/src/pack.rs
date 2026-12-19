// SPDX-License-Identifier: MIT
//! `.oxpak` archive builder, directory packer, and appended-binary assembler
//! (the formats in `oxreact_types::pack`).

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use oxreact_types::pack::v2;
use oxreact_types::pack::{
    BUILTIN_MIMES, DOCUMENT_PATH, ICON_PATH, MANIFEST_PATH, MIME_CUSTOM, PACK_DATA_ALIGN,
    PACK_ENTRY_DATA_ALIGN, PACK_HEADER_SIZE, PackEntry, PackHeader, PackTrailer, TRAILER_ALIGN,
    fnv1a_64, is_valid_pack_path, mime_id_for_extension, mime_id_from_str,
};
use serde::Serialize;
use walkdir::WalkDir;

use crate::error::CliError;
use crate::html::{CompiledDocument, compile_html_to_document_bin};

/// MIME specification for an `.oxpak` entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MimeSpec {
    Builtin(u16),
    Custom(String),
}

impl MimeSpec {
    /// Picks a built-in MIME ID when possible, falling back to a custom string.
    pub fn from_mime(mime: &str) -> Self {
        match mime_id_from_str(mime) {
            Some(id) => Self::Builtin(id),
            None => Self::Custom(mime.to_owned()),
        }
    }

    /// Infers a MIME spec from a filesystem path's extension.
    pub fn from_path(path: &Path) -> Self {
        let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
        if ext.eq_ignore_ascii_case("xml") {
            return Self::Custom("application/xml".to_owned());
        }
        Self::Builtin(mime_id_for_extension(ext))
    }
}

/// Builds a version 1 `.oxpak` binary archive in memory.
#[derive(Debug, Default)]
pub struct PackBuilder {
    entries: BTreeMap<String, (MimeSpec, Vec<u8>)>,
}

impl PackBuilder {
    pub fn new() -> Self {
        Self::default()
    }

    pub(crate) fn contents(&self, path: &str) -> Option<&[u8]> {
        self.entries.get(path).map(|(_, bytes)| bytes.as_slice())
    }

    pub(crate) fn replace_contents(&mut self, path: &str, data: Vec<u8>) -> Result<(), CliError> {
        let (_, bytes) = self
            .entries
            .get_mut(path)
            .ok_or_else(|| CliError::PackValidation(format!("missing compiler input {path}")))?;
        *bytes = data;
        Ok(())
    }

    /// Inserts an entry at a canonical pack path (e.g. `"/assets/app.js"`).
    ///
    /// Rejects invalid paths and duplicates.
    pub fn add_entry(
        &mut self,
        path: impl Into<String>,
        mime: MimeSpec,
        data: Vec<u8>,
    ) -> Result<(), CliError> {
        let path = path.into();
        if !is_valid_pack_path(&path) {
            return Err(CliError::InvalidPackPath { path });
        }
        if self.entries.contains_key(&path) {
            return Err(CliError::DuplicatePackPath { path });
        }
        if let MimeSpec::Builtin(id) = mime
            && usize::from(id) >= BUILTIN_MIMES.len()
        {
            return Err(CliError::PackValidation(format!(
                "built-in mime_id {id} out of range"
            )));
        }
        self.entries.insert(path, (mime, data));
        Ok(())
    }

    /// Serializes the `.oxpak` archive with sorted index, UTF-8 string pool,
    /// 64-byte aligned data section, and 8-byte aligned entry payloads.
    pub fn build(self) -> Result<Vec<u8>, CliError> {
        self.build_version(false)
    }

    pub fn build_v2(self) -> Result<Vec<u8>, CliError> {
        self.build_version(true)
    }

    fn build_version(self, lazy: bool) -> Result<Vec<u8>, CliError> {
        // `BTreeMap<String, _>` iterates in exact lexicographical UTF-8 byte order.
        let entry_count =
            u32::try_from(self.entries.len()).map_err(|_| CliError::SizeOverflow {
                reason: "entry count exceeds u32::MAX",
            })?;
        let index_offset = PACK_HEADER_SIZE as u32;
        let strings_offset_usize = if lazy {
            v2::pool_start(entry_count)
        } else {
            v2::index_end(entry_count)
        }
        .ok_or(CliError::SizeOverflow {
            reason: "string pool offset overflow",
        })?;

        let mut string_pool: Vec<u8> = Vec::new();
        let mut data_section: Vec<u8> = Vec::new();
        let mut index_entries: Vec<PackEntry> = Vec::with_capacity(self.entries.len());

        for (path, (mime, payload)) in &self.entries {
            let path_off =
                u32::try_from(string_pool.len()).map_err(|_| CliError::SizeOverflow {
                    reason: "string pool exceeds u32::MAX",
                })?;
            let path_len = u16::try_from(path.len()).map_err(|_| CliError::SizeOverflow {
                reason: "pack path exceeds u16::MAX bytes",
            })?;
            string_pool.extend_from_slice(path.as_bytes());

            let (mime_id, mime_off, mime_len) = match mime {
                MimeSpec::Builtin(id) => (*id, 0u32, 0u16),
                MimeSpec::Custom(custom) => {
                    let off =
                        u32::try_from(string_pool.len()).map_err(|_| CliError::SizeOverflow {
                            reason: "string pool exceeds u32::MAX",
                        })?;
                    let len = u16::try_from(custom.len()).map_err(|_| CliError::SizeOverflow {
                        reason: "custom MIME exceeds u16::MAX bytes",
                    })?;
                    string_pool.extend_from_slice(custom.as_bytes());
                    (MIME_CUSTOM, off, len)
                }
            };

            let aligned_data_off = align_up(data_section.len(), PACK_ENTRY_DATA_ALIGN).ok_or(
                CliError::SizeOverflow {
                    reason: "data section offset overflow",
                },
            )?;
            data_section.resize(aligned_data_off, 0);
            let data_off =
                u32::try_from(data_section.len()).map_err(|_| CliError::SizeOverflow {
                    reason: "data section exceeds u32::MAX",
                })?;
            let data_len = u32::try_from(payload.len()).map_err(|_| CliError::SizeOverflow {
                reason: "entry payload exceeds u32::MAX",
            })?;
            data_section.extend_from_slice(payload);

            index_entries.push(PackEntry {
                path_hash: fnv1a_64(path.as_bytes()),
                path_off,
                path_len,
                mime_id,
                data_off,
                data_len,
                mime_off,
                mime_len,
                entry_flags: 0,
            });
        }

        let strings_end =
            strings_offset_usize
                .checked_add(string_pool.len())
                .ok_or(CliError::SizeOverflow {
                    reason: "string pool end overflow",
                })?;
        let data_offset_usize =
            align_up(strings_end, PACK_DATA_ALIGN).ok_or(CliError::SizeOverflow {
                reason: "data_offset alignment overflow",
            })?;
        if lazy {
            // Keep the data CRC valid when Authenticode aligns the trailer.
            let end = align_up(data_section.len(), PACK_ENTRY_DATA_ALIGN).ok_or(
                CliError::SizeOverflow {
                    reason: "v2 payload alignment overflow",
                },
            )?;
            data_section.resize(end, 0);
        }
        let total_size =
            data_offset_usize
                .checked_add(data_section.len())
                .ok_or(CliError::SizeOverflow {
                    reason: "pack total size exceeds usize::MAX",
                })?;
        // Ensure total pack size fits in `PackTrailer::pack_len` (u32).
        let _ = u32::try_from(total_size).map_err(|_| CliError::SizeOverflow {
            reason: "pack total size exceeds 4 GiB (u32::MAX)",
        })?;

        let header = PackHeader {
            entry_count,
            index_offset,
            strings_offset: u32::try_from(strings_offset_usize).map_err(|_| {
                CliError::SizeOverflow {
                    reason: "strings_offset exceeds u32::MAX",
                }
            })?,
            strings_len: u32::try_from(string_pool.len()).map_err(|_| CliError::SizeOverflow {
                reason: "strings_len exceeds u32::MAX",
            })?,
            data_offset: u32::try_from(data_offset_usize).map_err(|_| CliError::SizeOverflow {
                reason: "data_offset exceeds u32::MAX",
            })?,
        };

        let mut out = Vec::with_capacity(total_size);
        out.extend_from_slice(&header.encode());
        for entry in &index_entries {
            out.extend_from_slice(&entry.encode());
        }
        let crc_field = out.len();
        if lazy {
            out[..8].copy_from_slice(&v2::MAGIC);
            out.extend_from_slice(&0u32.to_le_bytes());
            out.extend_from_slice(&crc32fast::hash(&data_section).to_le_bytes());
            for (_, payload) in self.entries.values() {
                out.extend_from_slice(
                    ring::digest::digest(&ring::digest::SHA256, payload).as_ref(),
                );
            }
        }
        out.extend_from_slice(&string_pool);
        out.resize(data_offset_usize, 0);
        if lazy {
            let crc = v2::metadata_crc(&out, crc_field);
            out[crc_field..crc_field + 4].copy_from_slice(&crc.to_le_bytes());
        }
        out.extend_from_slice(&data_section);
        Ok(out)
    }
}

/// Appends an `.oxpak` archive and 32-byte `PackTrailer` to a runtime binary buffer.
pub fn append_pack_to_binary(
    runtime_bytes: &[u8],
    oxpak_bytes: &[u8],
) -> Result<Vec<u8>, CliError> {
    let length = appended_payload_len(runtime_bytes, oxpak_bytes.len())?;
    let pack_len = u32::try_from(length).map_err(|_| CliError::SizeOverflow {
        reason: "pack size exceeds u32",
    })?;
    let pack_offset =
        align_up_u64(runtime_bytes.len() as u64, TRAILER_ALIGN).ok_or(CliError::SizeOverflow {
            reason: "runtime binary alignment overflow",
        })?;
    let pack_offset_usize = usize::try_from(pack_offset).map_err(|_| CliError::SizeOverflow {
        reason: "pack_offset exceeds usize::MAX",
    })?;
    let mut out = Vec::with_capacity(pack_offset_usize + oxpak_bytes.len() + 32);
    out.extend_from_slice(runtime_bytes);
    out.resize(pack_offset_usize, 0);
    out.extend_from_slice(oxpak_bytes);
    out.resize(pack_offset_usize + length, 0);
    let trailer = PackTrailer {
        pack_offset,
        pack_len,
        pack_crc32: crc32fast::hash(&out[pack_offset_usize..]),
    };
    out.extend_from_slice(&trailer.encode());
    Ok(out)
}

// Authenticode aligns its certificate table to eight bytes. Include that
// padding in the payload length and CRC of newly packed PE executables.
fn appended_payload_len(runtime: &[u8], len: usize) -> Result<usize, CliError> {
    if crate::pe_icon::is_pe(runtime) {
        len.checked_next_multiple_of(8)
            .ok_or(CliError::SizeOverflow {
                reason: "PE pack padding overflow",
            })
    } else {
        Ok(len)
    }
}

/// Window defaults written to `/__oxreact/manifest.json`.
#[derive(Clone, Debug, Serialize)]
pub struct PackWindow {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    pub title: String,
    pub width: u32,
    pub height: u32,
    pub resizable: bool,
}

/// An asset `oxreact.config` adds to the pack at a path the app requests.
#[derive(Clone, Debug)]
pub struct ExtraAsset {
    /// Absolute pack path, e.g. `/assets/Assistant-Bold.woff2`.
    pub path: String,
    /// File to read the bytes from.
    pub source: PathBuf,
}

/// Options for packing a built web directory.
#[derive(Clone, Debug)]
pub struct PackOptions {
    pub web_dir: PathBuf,
    pub html_path: Option<PathBuf>,
    pub out_oxpak: Option<PathBuf>,
    pub out_binary: Option<PathBuf>,
    pub runtime_binary: Option<PathBuf>,
    pub include_sourcemaps: bool,
    pub app_name: Option<String>,
    /// When packing a single `.html` case from a shared suite directory (e.g. R1),
    /// omit sibling `.html` files other than `html_path` to keep the pack small.
    pub skip_other_html: bool,
    /// Window title and size from `oxreact.config`, written to the manifest.
    pub window: Option<PackWindow>,
    /// Allowed network origins/patterns from `oxreact.config` (`network.allow`) written
    /// to `/__oxreact/manifest.json` when non-empty.
    pub network_allow: Vec<String>,
    /// Files `oxreact.config` adds at exact pack paths (see `ExtraAsset`).
    pub extra_assets: Vec<ExtraAsset>,
    /// Native modules `oxreact.config` enables, written to the manifest.
    pub native_modules: Vec<String>,
    /// A classic script run before every script of the entry HTML, such as
    /// a compatibility shim (see `native::preludes`).
    pub prelude: Option<Prelude>,
    /// Validated app and window icons resolved from `oxreact.config`.
    pub icons: Option<crate::icon::ResolvedIcons>,
}

/// A classic script packed at `path` and run first (see `PackOptions::prelude`).
#[derive(Clone, Debug)]
pub struct Prelude {
    pub path: String,
    pub source: Vec<u8>,
}

/// Insert `<script src=path>` as the first child of `<head>`, so it runs
/// before the page's own scripts.
pub fn inject_prelude(html: &str, path: &str) -> String {
    insert_first_script(html, &format!("<script src=\"{path}\"></script>"))
}

/// Insert the prelude's source as an inline script, first in `<head>`, for
/// documents whose scripts come from elsewhere (the `oxreact dev` server).
pub fn inject_inline_prelude(html: &str, source: &[u8]) -> String {
    // `</script` inside a script ends it early; `<\/script` is the same text.
    let source = String::from_utf8_lossy(source).replace("</script", "<\\/script");
    insert_first_script(html, &format!("<script>{source}</script>"))
}

fn insert_first_script(html: &str, tag: &str) -> String {
    let lower = html.to_ascii_lowercase();
    let head = lower
        .match_indices("<head")
        .find(|(index, _)| {
            matches!(
                lower.as_bytes().get(index + 5),
                Some(b'>' | b' ' | b'\t' | b'\n' | b'\r' | b'/')
            )
        })
        .and_then(|(index, _)| lower[index..].find('>').map(|end| index + end + 1));
    let at = head.unwrap_or_else(|| {
        // No <head> tag: the parser implies one before the first element of
        // the body or the first script, so insert before whichever comes first.
        lower
            .find("<script")
            .or_else(|| lower.find("<body"))
            .unwrap_or(html.len())
    });
    let mut out = String::with_capacity(html.len() + tag.len());
    out.push_str(&html[..at]);
    out.push_str(tag);
    out.push_str(&html[at..]);
    out
}

/// Summary of a completed `oxreact pack` run.
#[derive(Clone, Debug)]
pub struct PackSummary {
    pub installer_output: Option<crate::installer::InstallerOutput>,
    /// The runtime output written for `out_binary`, if any.
    pub output: Option<RuntimeOutput>,
    pub entry_count: usize,
    pub oxpak_bytes: usize,
    pub oxpak_crc32: u32,
    pub entry_html: String,
    pub document: CompiledDocument,
}

#[derive(Serialize)]
struct PackNetworkManifest<'a> {
    allow: &'a [String],
}

#[derive(Serialize)]
struct PackNativeManifest<'a> {
    modules: &'a [String],
}

#[derive(Serialize)]
struct PackUpdaterManifest<'a> {
    endpoint: &'a str,
    public_keys: Vec<String>,
}

#[derive(Serialize)]
struct PackManifest<'a> {
    #[serde(rename = "crashReports", skip_serializing_if = "Option::is_none")]
    crash_reports: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    distribution: Option<&'a crate::distribution::AppIdentity>,
    version: u32,
    app_name: &'a str,
    entry_html: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    window: Option<&'a PackWindow>,
    #[serde(skip_serializing_if = "Option::is_none")]
    shell: Option<&'a crate::config::shell::ShellConfig>,
    #[serde(skip_serializing_if = "Option::is_none")]
    network: Option<PackNetworkManifest<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    native: Option<PackNativeManifest<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    updater: Option<PackUpdaterManifest<'a>>,
}

/// Packs a web directory into an `.oxpak` archive and optionally appends it to a runtime binary.
pub fn pack_directory(options: &PackOptions) -> Result<PackSummary, CliError> {
    pack_directory_with(options, None, None, None, false, None, None, None).map(|(pack, _)| pack)
}

/// Packs with the project's shell settings and, for `oxreact build`, the
/// developer-hook policy sealed into the runtime, distribution identity, and
/// updater configuration.
#[allow(clippy::too_many_arguments)]
pub(crate) fn pack_directory_with(
    options: &PackOptions,
    shell: Option<&crate::config::shell::ShellConfig>,
    developer_hooks: Option<bool>,
    distribution: Option<&crate::distribution::Distribution>,
    installer: bool,
    updater: Option<&crate::config::RawUpdaterConfig>,
    crash_reports: Option<bool>,
    plan: Option<&mut crate::aot::BuildPlan>,
) -> Result<(PackSummary, Vec<crate::installer::FinalArtifact>), CliError> {
    if options.out_binary.is_some() && options.runtime_binary.is_none() {
        return Err(CliError::Usage(
            "--binary requires --runtime <path-to-oxreact-runtime>".to_owned(),
        ));
    }

    let web_dir = fs::canonicalize(&options.web_dir).map_err(|source| CliError::Io {
        path: options.web_dir.clone(),
        source,
    })?;

    let html_fs_path = match &options.html_path {
        Some(path) => fs::canonicalize(path).map_err(|source| CliError::Io {
            path: path.clone(),
            source,
        })?,
        None => web_dir.join("index.html"),
    };
    if !html_fs_path.is_file() {
        return Err(CliError::MissingEntryHtml { path: html_fs_path });
    }

    let entry_html_pack_path = match html_fs_path.strip_prefix(&web_dir) {
        Ok(rel) => relative_to_pack_path(rel)?,
        Err(_) => "/index.html".to_owned(),
    };

    let html_source = fs::read_to_string(&html_fs_path).map_err(|source| CliError::Io {
        path: html_fs_path.clone(),
        source,
    })?;
    let html_source = match &options.prelude {
        Some(prelude) => inject_prelude(&html_source, &prelude.path),
        None => html_source,
    };
    let compiled = compile_html_to_document_bin(&html_source, &entry_html_pack_path)?;

    let app_name = options.app_name.clone().unwrap_or_else(|| {
        web_dir
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("oxreact-app")
            .to_owned()
    });
    let network = (!options.network_allow.is_empty()).then_some(PackNetworkManifest {
        allow: &options.network_allow,
    });
    let updater = match updater {
        Some(cfg) => {
            let checked = cfg.validate()?;
            Some(PackUpdaterManifest {
                endpoint: &cfg.endpoint,
                public_keys: checked.public_keys.encode(),
            })
        }
        None => None,
    };
    let manifest_bytes = serde_json::to_vec_pretty(&PackManifest {
        crash_reports,
        distribution: distribution.map(|d| &d.identity),
        version: 1,
        app_name: &app_name,
        entry_html: &entry_html_pack_path,
        window: options.window.as_ref(),
        shell,
        network,
        native: (!options.native_modules.is_empty()).then_some(PackNativeManifest {
            modules: &options.native_modules,
        }),
        updater,
    })?;

    // Avoid accidentally packing the output file (or Linux desktop icon sidecars)
    // if they live inside `web_dir`.
    let mut skip_candidates: Vec<PathBuf> =
        [options.out_oxpak.as_ref(), options.out_binary.as_ref()]
            .into_iter()
            .flatten()
            .cloned()
            .collect();
    if let Some(out_binary) = &options.out_binary {
        let (png, desktop) = crate::icon::linux_desktop_paths(out_binary);
        skip_candidates.push(png);
        skip_candidates.push(desktop);
    }
    let skip_paths: Vec<PathBuf> = skip_candidates
        .iter()
        .filter_map(|p| normalize_output_path(p).ok())
        .collect();

    let mut builder = PackBuilder::new();
    builder.add_entry(DOCUMENT_PATH, MimeSpec::Builtin(0), compiled.bytes.clone())?;
    builder.add_entry(MANIFEST_PATH, MimeSpec::Builtin(4), manifest_bytes)?;
    if let Some(window_png) = options
        .icons
        .as_ref()
        .and_then(|icons| icons.window_png.as_ref())
    {
        builder.add_entry(ICON_PATH, MimeSpec::Builtin(8), window_png.clone())?;
    }
    if let Some(prelude) = &options.prelude {
        builder.add_entry(
            prelude.path.clone(),
            MimeSpec::Builtin(2),
            prelude.source.clone(),
        )?;
    }
    // Declared assets win over nothing: a file that the app's own CSS or code
    // asks for, which the app build did not emit (a Vite asset outside dist, a
    // public/ path, or a URL assembled at run time).
    for asset in &options.extra_assets {
        if developer_hooks.is_some() && !options.include_sourcemaps && asset.path.ends_with(".map")
        {
            continue;
        }
        let bytes = fs::read(&asset.source).map_err(|source| CliError::Io {
            path: asset.source.clone(),
            source,
        })?;
        builder.add_entry(
            asset.path.clone(),
            MimeSpec::from_path(&asset.source),
            bytes,
        )?;
    }

    let mut files: Vec<PathBuf> = Vec::new();
    // A previous macOS `oxreact build` leaves an app bundle in `dist/`; its pack
    // in Contents/Resources identifies it, so none of it is packed again.
    let installer_dir = options
        .out_binary
        .as_ref()
        .filter(|_| distribution.is_some())
        .and_then(|out| normalize_output_path(&out.with_file_name("installers")).ok());
    let walk = WalkDir::new(&web_dir)
        .follow_links(false)
        .into_iter()
        .filter_entry(|entry| {
            !(entry.file_type().is_dir()
                && (installer_dir.as_deref() == Some(entry.path())
                    || crate::bundle::pack_in_bundle(entry.path()).is_some()))
        });
    for entry in walk {
        let entry = entry.map_err(|err| CliError::Io {
            path: err.path().unwrap_or(&web_dir).to_path_buf(),
            source: err
                .into_io_error()
                .unwrap_or_else(|| std::io::Error::other("walkdir error")),
        })?;
        if !entry.file_type().is_file() {
            continue;
        }
        let path = entry.into_path();
        if !options.include_sourcemaps && path.extension().and_then(|e| e.to_str()) == Some("map") {
            continue;
        }
        if options.skip_other_html
            && path != html_fs_path
            && matches!(
                path.extension().and_then(|e| e.to_str()),
                Some("html" | "htm")
            )
        {
            continue;
        }
        if skip_paths.iter().any(|skip| skip == &path) {
            continue;
        }
        // A previous `oxreact build` output can sit in `dist/` under another name.
        // Its 32-byte OXPACK trailer identifies it, so it is never packed as
        // an asset of the next build.
        if has_pack_trailer(&path)? {
            continue;
        }
        files.push(path);
    }
    files.sort();

    for file_path in files {
        let rel = file_path
            .strip_prefix(&web_dir)
            .expect("walkdir yielded path outside web_dir");
        let pack_path = relative_to_pack_path(rel)?;
        if pack_path == DOCUMENT_PATH || pack_path == MANIFEST_PATH || pack_path == ICON_PATH {
            return Err(CliError::DuplicatePackPath { path: pack_path });
        }
        let bytes = fs::read(&file_path).map_err(|source| CliError::Io {
            path: file_path.clone(),
            source,
        })?;
        builder.add_entry(pack_path, MimeSpec::from_path(&file_path), bytes)?;
    }

    if let Some(path) = builder
        .entries
        .keys()
        .find(|path| crate::aot::reserved(path))
    {
        return Err(CliError::Usage(format!(
            "reserved compiler artifact path {path}"
        )));
    }
    let (runtime, lazy) = match &options.runtime_binary {
        Some(path) => {
            let mut file = fs::File::open(path).map_err(|source| CliError::Io {
                path: path.clone(),
                source,
            })?;
            if options.out_binary.is_some() {
                let mut bytes = Vec::new();
                std::io::Read::read_to_end(&mut file, &mut bytes).map_err(|source| {
                    CliError::Io {
                        path: path.clone(),
                        source,
                    }
                })?;
                let lazy = crate::runtime_hooks::supports_lazy_pack(bytes.as_slice());
                (Some(bytes), lazy)
            } else {
                // A screenshot only needs a standalone pack. Inspect the
                // runtime's read-only sections without loading its debug info.
                let cache = object::read::ReadCache::new(file);
                (None, crate::runtime_hooks::supports_lazy_pack(&cache))
            }
        }
        None => (None, true),
    };
    if let Some(plan) = plan {
        let image = runtime
            .as_deref()
            .ok_or_else(|| CliError::Usage("missing runtime image".into()))?;
        plan.attach(image, &mut builder)?;
        // Validate the actual source bytes in the pack. An app build can
        // race the earlier compiler read or omit a file via pack filtering.
        let reserved = builder
            .entries
            .keys()
            .filter(|p| crate::aot::reserved(p))
            .map(String::as_str)
            .collect::<std::collections::BTreeSet<_>>();
        if !reserved.is_empty() {
            crate::inspect::verify_compact("/__oxreact_aot/manifest.json", reserved, |path| {
                builder
                    .entries
                    .get(path)
                    .map(|(_, bytes)| bytes.as_slice())
                    .ok_or_else(|| {
                        CliError::PackValidation(format!(
                            "missing compact source or artifact {path}"
                        ))
                    })
            })?;
        }
    }
    let entry_count = builder.entries.len();
    let mut oxpak = builder.build_version(lazy)?;

    let mut installer_output = None;
    #[cfg(target_os = "linux")]
    let mut staged_installer = None;
    #[cfg(not(target_os = "linux"))]
    let staged_installer: Option<tempfile::NamedTempFile> = None;
    let mut artifacts = Vec::new();
    let mut output = None;
    if let (Some(out_binary), Some(mut runtime_bytes)) = (&options.out_binary, runtime) {
        oxpak.resize(appended_payload_len(&runtime_bytes, oxpak.len())?, 0);
        if let Some(enabled) = developer_hooks {
            crate::runtime_hooks::seal(&mut runtime_bytes, enabled)?;
        }
        let name = options.app_name.as_deref().unwrap_or("app");
        if let Some(d) = distribution {
            installer_output = Some(crate::installer::InstallerOutput::for_runtime(
                &runtime_bytes,
                out_binary,
                name,
                &d.identity,
            )?);
        }
        let display_name = options
            .window
            .as_ref()
            .map_or(name, |window| window.title.as_str());
        if crate::bundle::is_mach_o(&runtime_bytes) {
            if let Some(auxiliary) = &options.out_oxpak {
                let bundle = crate::bundle::bundle_path(out_binary);
                let disk = installer_output
                    .as_ref()
                    .filter(|_| installer)
                    .map(|plan| plan.path.as_path());
                check_bundle_outputs(auxiliary, &bundle, disk)?;
            }
            let icon_icns = options
                .icons
                .as_ref()
                .and_then(|icons| icons.app_source.as_ref())
                .map(crate::icon::build_icns)
                .transpose()?
                .flatten();
            let icon_icns = if icon_icns.is_none() && installer {
                crate::icon::build_icns(&crate::icon::IconSource::Png(
                    crate::icon::default_icon_png()?,
                ))?
            } else {
                icon_icns
            };
            let (bundle, records) = crate::bundle::write_distribution_bundle(
                out_binary,
                &runtime_bytes,
                &oxpak,
                &crate::bundle::BundleInfo {
                    name,
                    display_name: distribution.map_or(display_name, |d| &d.display_name),
                    distribution,
                    shell,
                    icon_icns: icon_icns.as_deref(),
                },
                if developer_hooks.is_some() {
                    crate::bundle::Signing::Required
                } else {
                    crate::bundle::Signing::AdHocIfAvailable
                },
                installer_output.as_ref().filter(|_| installer),
            )?;
            artifacts = records;
            output = Some(RuntimeOutput {
                path: bundle.bundle,
                executable: bundle.executable,
                bytes: (runtime_bytes.len() + oxpak.len()) as u64,
            });
        } else {
            if crate::pe_icon::is_pe(&runtime_bytes)
                && let Some(app_source) = options
                    .icons
                    .as_ref()
                    .and_then(|icons| icons.app_source.as_ref())
                && let Some(ico) = crate::icon::build_ico(app_source)?
            {
                runtime_bytes = crate::pe_icon::embed_pe_icon(&runtime_bytes, &ico)?;
            }
            let out_binary = windows_executable_path(out_binary, &runtime_bytes);
            let combined = append_pack_to_binary(&runtime_bytes, &oxpak)?;
            if installer
                && let Some(plan) = installer_output.as_ref()
                && plan.kind == crate::installer::InstallerKind::AppImage
            {
                #[cfg(target_os = "linux")]
                {
                    staged_installer = Some(crate::appimage::stage(
                        plan,
                        name,
                        &combined,
                        options.icons.as_ref(),
                        distribution.expect("installer output requires distribution metadata"),
                        shell,
                    )?);
                }
                #[cfg(not(target_os = "linux"))]
                return Err(CliError::Usage("building an AppImage requires Linux; pass --no-installer to cross-pack the runnable".into()));
            }
            let written = if let (Some(plan), Some(dist)) = (&installer_output, distribution)
                && plan.kind == crate::installer::InstallerKind::Nsis
                && (installer
                    || dist.windows_signing.resolved()?.thumbprint.is_some()
                    || cfg!(windows))
            {
                if let Some(aux) = &options.out_oxpak {
                    let aux = resolved_output(aux)?.to_string_lossy().to_lowercase();
                    for target in
                        std::iter::once(&out_binary).chain(installer.then_some(&plan.path))
                    {
                        if resolved_output(target)?.to_string_lossy().to_lowercase() == aux {
                            return Err(CliError::Usage("the standalone oxpak must be separate from the Windows app and installer".into()));
                        }
                    }
                }
                let (runtime, records) = crate::nsis::build(
                    &out_binary,
                    &combined,
                    plan,
                    dist,
                    shell,
                    options.icons.as_ref(),
                    installer,
                )?;
                artifacts = records;
                runtime
            } else {
                write_appended_binary(&out_binary, &combined)?
            };
            if crate::icon::is_elf(&runtime_bytes)
                && let Some(icons) = &options.icons
                && let Some(linux_png) = crate::icon::build_linux_png(icons)?
            {
                crate::icon::write_linux_desktop_files(
                    &written.executable,
                    distribution.map_or(name, |d| &d.identity.identifier),
                    distribution.map_or(display_name, |d| &d.display_name),
                    &linux_png,
                )?;
            }
            output = Some(written);
        }
    }

    if let Some(out_oxpak) = &options.out_oxpak {
        if let Some(parent) = out_oxpak.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent).map_err(|source| CliError::Io {
                path: parent.to_path_buf(),
                source,
            })?;
        }
        fs::write(out_oxpak, &oxpak).map_err(|source| CliError::Io {
            path: out_oxpak.clone(),
            source,
        })?;
    }

    let oxpak_crc32 = crc32fast::hash(&oxpak);
    if let (Some(file), Some(plan)) = (staged_installer, &installer_output) {
        artifacts = plan.publish(file, false)?;
    }
    Ok((
        PackSummary {
            installer_output,
            output,
            entry_count,
            oxpak_bytes: oxpak.len(),
            oxpak_crc32,
            entry_html: entry_html_pack_path,
            document: compiled,
        },
        artifacts,
    ))
}

/// What `oxreact pack --binary` and `oxreact build` wrote for the runtime.
#[derive(Clone, Debug)]
pub struct RuntimeOutput {
    /// The app as shipped: the binary itself, or the macOS `.app` bundle.
    pub path: PathBuf,
    /// The file to execute (inside the bundle on macOS).
    pub executable: PathBuf,
    /// Total bytes written for the runtime and its pack.
    pub bytes: u64,
}

/// `out` with `.exe` added when the runtime is a Windows PE executable
/// (magic `MZ`) and `out` has no `.exe` yet: Explorer and `cmd` run only
/// files with an executable extension. Judged by the runtime, not the host,
/// so packing for Windows elsewhere names the file the same way.
pub fn windows_executable_path(out: &Path, runtime: &[u8]) -> PathBuf {
    let is_pe = runtime.starts_with(b"MZ");
    let has_exe = out
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"));
    if is_pe && !has_exe {
        let mut name = out.as_os_str().to_owned();
        name.push(".exe");
        PathBuf::from(name)
    } else {
        out.to_path_buf()
    }
}

/// Publish the runnable with its complete payload and executable permissions.
fn write_appended_binary(out_binary: &Path, combined: &[u8]) -> Result<RuntimeOutput, CliError> {
    let parent = out_binary
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let write = || -> std::io::Result<()> {
        use std::io::Write;
        fs::create_dir_all(parent)?;
        let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
        tmp.write_all(combined)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            tmp.as_file()
                .set_permissions(fs::Permissions::from_mode(0o755))?;
        }
        tmp.persist(out_binary)?;
        Ok(())
    };
    write().map_err(|source| CliError::Io {
        path: out_binary.to_owned(),
        source,
    })?;
    Ok(RuntimeOutput {
        path: out_binary.to_owned(),
        executable: out_binary.to_owned(),
        bytes: combined.len() as u64,
    })
}

fn relative_to_pack_path(rel: &Path) -> Result<String, CliError> {
    let mut parts = Vec::new();
    for comp in rel.components() {
        let std::path::Component::Normal(seg) = comp else {
            return Err(CliError::InvalidPackPath {
                path: rel.display().to_string(),
            });
        };
        let Some(s) = seg.to_str() else {
            return Err(CliError::InvalidPackPath {
                path: rel.display().to_string(),
            });
        };
        parts.push(s);
    }
    let joined = format!("/{}", parts.join("/"));
    if !is_valid_pack_path(&joined) {
        return Err(CliError::InvalidPackPath { path: joined });
    }
    Ok(joined)
}

/// Recognize previously packed runtime binaries, including signed PE files.
fn has_pack_trailer(path: &Path) -> Result<bool, CliError> {
    let check = || {
        let mut file = fs::File::open(path)?;
        let len = file.metadata()?.len();
        oxreact_types::pack::locator::locate(&mut file, len)
    };
    check()
        .map(|trailer| trailer.is_some())
        .map_err(|source| CliError::Io {
            path: path.to_owned(),
            source,
        })
}

// Resolve symlinked parents even when the rest of the output path is new.
pub(crate) fn resolved_output(path: &Path) -> Result<PathBuf, CliError> {
    let absolute = std::path::absolute(path).map_err(|source| CliError::Io {
        path: path.to_owned(),
        source,
    })?;
    let mut resolved = PathBuf::new();
    for component in absolute.components() {
        if component == std::path::Component::ParentDir {
            resolved.pop();
        } else {
            resolved.push(component);
            // A Windows drive or UNC prefix by itself is not a directory.
            // Resolve the root once the separator is present as well.
            if matches!(component, std::path::Component::Prefix(_)) {
                continue;
            }
            match fs::canonicalize(&resolved) {
                Ok(path) => resolved = path,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(source) => {
                    return Err(CliError::Io {
                        path: resolved,
                        source,
                    });
                }
            }
        }
    }
    Ok(resolved)
}

fn check_bundle_outputs(
    auxiliary: &Path,
    bundle: &Path,
    disk: Option<&Path>,
) -> Result<(), CliError> {
    let aux = resolved_output(auxiliary)?;
    if aux.starts_with(resolved_output(bundle)?)
        || disk.map(resolved_output).transpose()?.as_ref() == Some(&aux)
    {
        return Err(CliError::Usage("the standalone oxpak output must be outside the signed bundle and separate from the disk image".into()));
    }
    Ok(())
}

fn normalize_output_path(path: &Path) -> Result<PathBuf, std::io::Error> {
    if path.exists() {
        return fs::canonicalize(path);
    }
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()?.join(path)
    };
    if let (Some(parent), Some(file_name)) = (abs.parent(), abs.file_name())
        && parent.exists()
    {
        return Ok(fs::canonicalize(parent)?.join(file_name));
    }
    Ok(abs)
}

fn align_up(value: usize, align: usize) -> Option<usize> {
    debug_assert!(align.is_power_of_two());
    let mask = align - 1;
    value.checked_add(mask).map(|v| v & !mask)
}

fn align_up_u64(value: u64, align: u64) -> Option<u64> {
    debug_assert!(align.is_power_of_two());
    let mask = align - 1;
    value.checked_add(mask).map(|v| v & !mask)
}

#[cfg(test)]
mod updater_tests {
    use super::*;
    use crate::config::RawUpdaterConfig;
    use oxreact_updater::SecretKey;

    fn key(seed: u8) -> String {
        SecretKey::from_seed([seed; 32]).public_key().encode()
    }

    fn pack_with(updater: &RawUpdaterConfig) -> Result<Vec<u8>, CliError> {
        let dir = tempfile::tempdir().unwrap();
        let web = dir.path().join("web");
        fs::create_dir(&web).unwrap();
        fs::write(web.join("index.html"), "<!doctype html><p>updater</p>").unwrap();
        let out = dir.path().join("app.oxpak");
        pack_directory_with(
            &PackOptions {
                web_dir: web,
                html_path: None,
                out_oxpak: Some(out.clone()),
                out_binary: None,
                runtime_binary: None,
                include_sourcemaps: false,
                app_name: Some("updater-demo".to_owned()),
                skip_other_html: false,
                window: None,
                network_allow: Vec::new(),
                extra_assets: Vec::new(),
                native_modules: Vec::new(),
                prelude: None,
                icons: None,
            },
            None,
            None,
            None,
            false,
            Some(updater),
            None,
            None,
        )?;
        Ok(fs::read(out).unwrap())
    }

    fn contains(haystack: &[u8], needle: &str) -> bool {
        haystack
            .windows(needle.len())
            .any(|window| window == needle.as_bytes())
    }

    #[test]
    fn the_pack_embeds_the_key_list_in_order_for_either_config_spelling() {
        let (primary, backup) = (key(1), key(2));
        let endpoint = "https://updates.example.com/latest.json".to_owned();

        let list = pack_with(&RawUpdaterConfig {
            endpoint: endpoint.clone(),
            public_key: None,
            public_keys: Some(vec![primary.clone(), format!(" {backup} ")]),
        })
        .unwrap();
        assert!(contains(&list, &endpoint));
        assert!(contains(&list, &primary));
        assert!(contains(&list, &backup));
        assert!(contains(&list, "\"public_keys\""));
        let position = |needle: &str| {
            list.windows(needle.len())
                .position(|window| window == needle.as_bytes())
                .unwrap()
        };
        assert!(
            position(&primary) < position(&backup),
            "keys keep their order"
        );

        // A single `publicKey` is embedded as a list of one.
        let single = pack_with(&RawUpdaterConfig {
            endpoint,
            public_key: Some(primary.clone()),
            public_keys: None,
        })
        .unwrap();
        assert!(contains(&single, &primary));
        assert!(contains(&single, "\"public_keys\""));
        assert!(!contains(&single, "\"public_key\""));
        assert!(!contains(&single, &backup));
    }

    #[test]
    fn the_pack_refuses_a_bad_key_list() {
        let endpoint = "https://updates.example.com/latest.json".to_owned();
        let k = key(1);
        for (public_key, public_keys) in [
            (Some(k.clone()), Some(vec![k.clone()])),
            (None, None),
            (None, Some(Vec::new())),
            (None, Some(vec![k.clone(), k.clone()])),
            (None, Some((1..=5).map(key).collect())),
            (None, Some(vec![k.clone(), "ml-dsa-65:AAAA".to_owned()])),
        ] {
            let result = pack_with(&RawUpdaterConfig {
                endpoint: endpoint.clone(),
                public_key,
                public_keys,
            });
            assert!(matches!(result, Err(CliError::Usage(_))));
        }
    }
}

#[cfg(all(test, windows))]
#[test]
fn resolves_verbatim_drive_with_missing_output() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let output = root.join("new").join("counter.exe");
    assert_eq!(resolved_output(&output).unwrap(), output);
}
