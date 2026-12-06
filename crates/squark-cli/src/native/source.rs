// SPDX-License-Identifier: MIT
//! Resolve the exact runtime source distributed with an installed CLI.

use std::{
    env, fs,
    io::{self, Read, Seek, Write},
    path::{Component, Path, PathBuf},
    time::Duration,
};

use flate2::read::GzDecoder;
use reqwest::blocking::Client;
use ring::digest::{Context, SHA256};
use serde::Deserialize;
use url::Url;

use crate::error::CliError;

const VERSION: &str = env!("CARGO_PKG_VERSION");
const MAX_ARCHIVE: u64 = 64 * 1024 * 1024;
const MAX_EXPANDED: u64 = 256 * 1024 * 1024;
const SOURCE_MARKER: &str = "squark-runtime-source.json";
const COMPLETE: &str = ".squark-source-sha256";

#[derive(Deserialize)]
struct Pin {
    format: u32,
    version: String,
    url: String,
    size: u64,
    sha256: String,
}

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}

const REQUIRED_FILES: &[&str] = &[
    "Cargo.toml",
    "Cargo.lock",
    ".cargo/config.toml",
    "rust-toolchain.toml",
    "crates/squark-host/Cargo.toml",
    "crates/squark-native/Cargo.toml",
    "crates/squark-native-macros/Cargo.toml",
    "packages/@strange-quark/dom/dist/index.js",
    "vendor/stylo/properties/pregenerated/properties.rs",
    "vendor/parley_engine/Cargo.toml",
];

impl Pin {
    fn read(path: &Path) -> io::Result<Self> {
        let file = fs::File::open(path).map_err(|err| io::Error::new(err.kind(), format!(
            "cannot open the runtime source pin at {} ({err}). Install the matching strange-quark npm package or set native.squarkSource or SQUARK_SOURCE_DIR", path.display()
        )))?;
        let pin: Self = serde_json::from_reader(file.take(16 * 1024))?;
        if pin.format != 1 || pin.version != VERSION {
            return Err(invalid(format!(
                "source pin for {} (format {}) does not match CLI {VERSION} (format 1)",
                pin.version, pin.format
            )));
        }
        if !(1..=MAX_ARCHIVE).contains(&pin.size)
            || pin.sha256.len() != 64
            || !pin
                .sha256
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err(invalid("invalid runtime source size or SHA-256 pin"));
        }
        let url = Url::parse(&pin.url).map_err(io::Error::other)?;
        if url.scheme() != "https" || !url.has_host() {
            return Err(invalid("runtime source URL must use HTTPS"));
        }
        Ok(pin)
    }

    fn extract(&self, reader: impl Read, directory: &Path) -> io::Result<PathBuf> {
        // Hash exactly the compressed bytes that will be passed to the decoder.
        let mut file = tempfile::tempfile_in(directory)?;
        self.verify(reader, &mut file)?;
        file.rewind()?;
        let root = format!("squark-runtime-source-{}", self.version);
        let mut archive = tar::Archive::new(GzDecoder::new(file).take(MAX_EXPANDED + 1));
        let mut expanded = 0u64;
        for (count, entry) in archive.entries()?.raw(true).enumerate() {
            let mut entry = entry?;
            let path = entry.path()?;
            let kind = entry.header().entry_type();
            if !path.starts_with(&root)
                || !path
                    .components()
                    .all(|part| matches!(part, Component::Normal(_)))
                || entry.path_bytes().iter().any(|b| matches!(b, b'\\' | b':'))
                || !(kind.is_file() || kind.is_dir())
            {
                return Err(invalid(format!(
                    "invalid runtime source entry {}",
                    path.display()
                )));
            }
            expanded = expanded.saturating_add(entry.size());
            if count >= 8192 || expanded > MAX_EXPANDED {
                return Err(invalid("runtime source exceeds extraction limits"));
            }
            if !entry.unpack_in(directory)? {
                return Err(invalid("entry outside runtime source"));
            }
        }
        let source = directory.join(root);
        self.check_layout(&source)?;
        fs::write(source.join(COMPLETE), &self.sha256)?;
        Ok(source)
    }

    fn verify(&self, reader: impl Read, mut writer: impl Write) -> io::Result<()> {
        let mut reader = reader.take(self.size + 1);
        let mut context = Context::new(&SHA256);
        let mut size = 0u64;
        let mut buffer = [0; 32 * 1024];
        loop {
            let n = reader.read(&mut buffer)?;
            if n == 0 {
                break;
            }
            context.update(&buffer[..n]);
            writer.write_all(&buffer[..n])?;
            size += n as u64;
        }
        let sha256: String = context
            .finish()
            .as_ref()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        if size != self.size || sha256 != self.sha256 {
            return Err(invalid(format!(
                "runtime source verification failed: expected {} bytes and SHA-256 {}, received {size} bytes and {sha256}",
                self.size, self.sha256
            )));
        }
        Ok(())
    }

    fn check_layout(&self, source: &Path) -> io::Result<()> {
        #[derive(Deserialize)]
        struct Manifest {
            format: u32,
            version: String,
        }
        let data: Manifest = serde_json::from_reader(fs::File::open(source.join(SOURCE_MARKER))?)?;
        if data.format != self.format || data.version != self.version {
            return Err(invalid(
                "extracted runtime source version or format mismatch",
            ));
        }
        for file in REQUIRED_FILES {
            if !source.join(file).is_file() {
                return Err(invalid(format!("runtime source is missing {file}")));
            }
        }
        Ok(())
    }

    fn cached(&self, cache: &Path, archive: Option<&Path>, offline: bool) -> io::Result<PathBuf> {
        let version_dir = cache.join(&self.version);
        fs::create_dir_all(&version_dir)?;
        let lock = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(version_dir.join(format!("{}.lock", self.sha256)))?;
        lock.lock()?;
        let dest = version_dir.join(&self.sha256);
        let local = archive
            .map(|path| {
                fs::File::open(path).map_err(|err| {
                    io::Error::new(
                        err.kind(),
                        format!("source archive {}: {err}", path.display()),
                    )
                })
            })
            .transpose()?;
        if fs::read_to_string(dest.join(COMPLETE)).ok().as_deref() == Some(&self.sha256)
            && self.check_layout(&dest).is_ok()
        {
            if let Some(file) = local {
                self.verify(file, io::sink())?;
            }
            return Ok(dest);
        }
        let stage = tempfile::tempdir_in(&version_dir)?;
        let prepared = match local {
            Some(file) => self.extract(file, stage.path())?,
            None if offline => {
                return Err(invalid(
                    "no verified cached runtime source in offline mode; set SQUARK_SOURCE_ARCHIVE or SQUARK_SOURCE_DIR",
                ));
            }
            None => {
                eprintln!("squark: downloading runtime source {}", self.version);
                let client = Client::builder()
                    .https_only(true)
                    .connect_timeout(Duration::from_secs(15))
                    .timeout(Duration::from_secs(180))
                    .redirect(reqwest::redirect::Policy::limited(5))
                    .build()
                    .map_err(io::Error::other)?;
                let response = client
                    .get(&self.url)
                    .send()
                    .and_then(|r| r.error_for_status())
                    .map_err(io::Error::other)?;
                self.extract(response, stage.path())?
            }
        };
        match fs::symlink_metadata(&dest) {
            Ok(meta) if meta.is_dir() => fs::remove_dir_all(&dest)?,
            Ok(_) => fs::remove_file(&dest)?,
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => return Err(err),
        }
        fs::rename(prepared, &dest)?;
        Ok(dest)
    }
}

fn cache_dir() -> io::Result<PathBuf> {
    #[cfg(target_os = "linux")]
    let base = env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| env::home_dir().map(|p| p.join(".cache")));
    #[cfg(target_os = "macos")]
    let base = env::home_dir().map(|p| p.join("Library/Caches"));
    #[cfg(windows)]
    let base = env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .map(|p| p.join("strange-quark/Cache"));
    let base = base.ok_or_else(|| invalid("cannot locate the user's runtime source cache"))?;
    #[cfg(not(windows))]
    let base = base.join("strange-quark");
    Ok(base.join("runtime-source"))
}

pub(super) fn release_source() -> Result<PathBuf, CliError> {
    fn resolve() -> io::Result<PathBuf> {
        let descriptor = match env::var_os("SQUARK_RUNTIME_SOURCE_MANIFEST") {
            Some(path) => PathBuf::from(path),
            None => env::current_exe()?.with_file_name("runtime-source.json"),
        };
        let pin = Pin::read(&descriptor)?;
        let archive = env::var_os("SQUARK_SOURCE_ARCHIVE").map(PathBuf::from);
        pin.cached(
            &cache_dir()?,
            archive.as_deref(),
            env::var("CARGO_NET_OFFLINE").as_deref() == Ok("true"),
        )
    }
    resolve()
        .map_err(|err| CliError::Usage(format!("could not prepare native runtime source: {err}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::{Compression, write::GzEncoder};

    fn fixture(manifest_version: &str) -> Vec<u8> {
        let mut tar = tar::Builder::new(GzEncoder::new(Vec::new(), Compression::fast()));
        let manifest = serde_json::json!({"format": 1, "version": manifest_version}).to_string();
        for name in REQUIRED_FILES.iter().copied().chain([SOURCE_MARKER]) {
            let bytes = if name == SOURCE_MARKER {
                manifest.as_bytes()
            } else {
                b"fixture"
            };
            let mut header = tar::Header::new_ustar();
            header.set_mode(0o644);
            header.set_size(bytes.len() as u64);
            tar.append_data(
                &mut header,
                format!("squark-runtime-source-{VERSION}/{name}"),
                bytes,
            )
            .unwrap();
        }
        tar.into_inner().unwrap().finish().unwrap()
    }

    fn pin(bytes: &[u8]) -> Pin {
        let sha256 = ring::digest::digest(&SHA256, bytes);
        Pin {
            format: 1,
            version: VERSION.into(),
            size: bytes.len() as u64,
            sha256: sha256.as_ref().iter().map(|b| format!("{b:02x}")).collect(),
            url: "https://example.invalid/source.tar.gz".into(),
        }
    }

    #[test]
    fn pins_require_the_exact_cli_version_https_size_and_digest() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("runtime-source.json");
        let valid = serde_json::json!({
            "format": 1, "version": VERSION, "size": 89, "sha256": "a".repeat(64),
            "url": "https://example.invalid/source.tar.gz"
        });
        fs::write(&file, valid.to_string()).unwrap();
        assert_eq!(Pin::read(&file).unwrap().version, VERSION);
        for (key, value) in [
            ("format", 2.into()),
            ("version", "0.0.0-older".into()),
            ("size", 0.into()),
            ("size", (MAX_ARCHIVE + 1).into()),
            ("sha256", "xxx".into()),
            ("url", "http://example.invalid/source".into()),
        ] {
            let mut bad = valid.clone();
            bad[key] = value;
            fs::write(&file, bad.to_string()).unwrap();
            assert!(Pin::read(&file).is_err(), "{key}");
        }
    }

    #[test]
    fn concurrent_cache_fills_converge_and_an_offline_build_reuses_the_source() {
        let bytes = fixture(VERSION);
        let pin = pin(&bytes);
        let dir = tempfile::tempdir().unwrap();
        let cache = dir.path().join("cache");
        let archive = dir.path().join("source.tar.gz");
        fs::write(&archive, bytes).unwrap();
        std::thread::scope(|scope| {
            let first = scope.spawn(|| pin.cached(&cache, Some(&archive), true).unwrap());
            let second = pin.cached(&cache, Some(&archive), true).unwrap();
            assert_eq!(first.join().unwrap(), second);
            assert_eq!(pin.cached(&cache, None, true).unwrap(), second);
            fs::remove_file(second.join("Cargo.lock")).unwrap();
            assert!(pin.cached(&cache, None, true).is_err());
            assert_eq!(pin.cached(&cache, Some(&archive), true).unwrap(), second);
        });
        fs::write(&archive, b"bad").unwrap();
        assert!(pin.cached(&cache, Some(&archive), true).is_err());
        assert!(pin.cached(&cache, None, true).is_ok());
    }

    #[test]
    fn only_directories_and_files_under_the_release_root_are_extracted() {
        for (entry_type, name) in [
            (tar::EntryType::Directory, "another-root".to_owned()),
            (
                tar::EntryType::Symlink,
                format!("squark-runtime-source-{VERSION}/alias"),
            ),
        ] {
            let mut builder = tar::Builder::new(GzEncoder::new(Vec::new(), Compression::fast()));
            let mut header = tar::Header::new_ustar();
            header.set_entry_type(entry_type);
            header.set_mode(0o755);
            header.set_size(0);
            builder.append_data(&mut header, name, io::empty()).unwrap();
            let archive = builder.into_inner().unwrap().finish().unwrap();
            let temp = tempfile::tempdir().unwrap();
            let err = pin(&archive)
                .extract(archive.as_slice(), temp.path())
                .unwrap_err();
            assert!(err.to_string().contains("invalid runtime source entry"));
        }
    }

    #[test]
    fn invalid_archives_leave_no_usable_cache_entry() {
        let valid = fixture(VERSION);
        let dir = tempfile::tempdir().unwrap();
        let cache = dir.path().join("cache");
        let archive = dir.path().join("source.tar.gz");
        let mut same_length = valid.clone();
        same_length[0] ^= 1;
        let cases = [
            (pin(&valid), valid[..valid.len() / 2].to_vec()),
            (pin(&valid), same_length),
            (pin(b"not an archive"), b"not an archive".to_vec()),
            (pin(&fixture("0.0.0-other")), fixture("0.0.0-other")),
        ];
        for (pin, bytes) in cases {
            fs::write(&archive, bytes).unwrap();
            assert!(pin.cached(&cache, Some(&archive), true).is_err());
            assert!(!cache.join(VERSION).join(&pin.sha256).exists());
        }
    }
    /// The runtime's link flags live in the one `.cargo/config.toml` that
    /// `squark build` copies into generated runtimes. Identical-function
    /// folding is lld-only: Linux arm64 links with the system GNU ld, which
    /// rejects `--icf`, so it must stay scoped to the x86_64 Linux target.
    #[test]
    fn icf_is_scoped_to_the_linux_target_whose_default_linker_is_lld() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.cargo/config.toml");
        let config: toml::Table = fs::read_to_string(path).unwrap().parse().unwrap();
        let targets = config["target"].as_table().unwrap();
        let mut folded = Vec::new();
        for (target, settings) in targets {
            let flags = settings.get("rustflags").and_then(toml::Value::as_array);
            if flags.is_some_and(|flags| {
                flags
                    .iter()
                    .any(|flag| flag.as_str().is_some_and(|flag| flag.contains("--icf")))
            }) {
                folded.push(target.as_str());
            }
        }
        assert_eq!(folded, ["x86_64-unknown-linux-gnu"]);
        let flags = targets["x86_64-unknown-linux-gnu"]["rustflags"]
            .as_array()
            .unwrap();
        assert!(
            flags
                .iter()
                .any(|flag| flag.as_str() == Some("link-arg=-Wl,--icf=safe")),
            "only `safe` folding keeps address-significant functions distinct"
        );
        assert!(
            !flags
                .iter()
                .any(|flag| flag.as_str().is_some_and(|f| f.contains("icf=all")))
        );
    }
}
