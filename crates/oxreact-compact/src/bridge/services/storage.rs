// SPDX-License-Identifier: MIT
//! Synchronous checkpoint of localStorage edits. Use a separate directory
//! from V8, with the same on-disk UTF-16 format. No write on a read-only boot.
use super::*;
use oxreact_types::host::StorageEntries;
use std::{
    fs::{self, File, OpenOptions},
    io::{self, BufReader, BufWriter, Write},
    path::{Path, PathBuf},
};

type Change = (Option<Vec<u16>>, Option<Vec<u16>>);

fn base() -> Option<PathBuf> {
    let env = |name: &str| {
        std::env::var_os(name)
            .map(PathBuf::from)
            .filter(|dir| dir.is_absolute())
    };
    env("XDG_DATA_HOME")
        .or_else(|| {
            if cfg!(windows) {
                env("APPDATA")
            } else if cfg!(target_os = "macos") {
                Some(env("HOME")?.join("Library/Application Support"))
            } else {
                Some(env("HOME")?.join(".local/share"))
            }
        })
        .map(|d| d.join("oxreact-compact"))
}

fn read(root: &Path) -> io::Result<StorageEntries> {
    match File::open(root.join("local-storage.json")) {
        Ok(f) => Ok(serde_json::from_reader(BufReader::new(f))?),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(e),
    }
}

fn open_private(path: &Path, exclusive: bool) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.write(true).create(true).create_new(exclusive);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)
}

fn commit(root: &Path, changes: Vec<Change>) -> io::Result<()> {
    let mut dirs = fs::DirBuilder::new();
    dirs.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        dirs.mode(0o700);
    }
    dirs.create(root)?;
    let lock = open_private(&root.join("local-storage.lock"), false)?;
    lock.try_lock()?;
    // Merge against the latest snapshot, including edits from peer launches.
    let mut entries = read(root)?;
    for (key, value) in changes {
        let Some(key) = key else {
            entries.clear();
            continue;
        };
        match value {
            None => entries.retain(|(k, _)| *k != key),
            Some(value) => match entries.iter_mut().find(|(k, _)| *k == key) {
                Some((_, v)) => *v = value,
                None => entries.push((key, value)),
            },
        }
    }
    let mut suffix = [0; 16];
    getrandom::fill(&mut suffix).map_err(|e| io::Error::other(e.to_string()))?;
    let stage = root.join(format!(
        "local-{:032x}.pending",
        u128::from_le_bytes(suffix)
    ));
    let mut out = BufWriter::new(open_private(&stage, true)?);
    serde_json::to_writer(&mut out, &entries)?;
    out.flush()?;
    out.get_ref().sync_all()?;
    drop(out);
    fs::rename(stage, root.join("local-storage.json"))
}

pub(in crate::bridge) fn root(b: &Bridge) -> Option<PathBuf> {
    let s = b.0.borrow();
    let base = s.storage_root.clone().or_else(base);
    s.manifest["app_name"]
        .as_str()
        .zip(base)
        .map(|(name, dir)| {
            let key = ring::digest::digest(&ring::digest::SHA256, name.as_bytes());
            use base64::Engine;
            dir.join(base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(key.as_ref()))
        })
}

pub(super) fn install<'js>(b: &Bridge, ctx: &Ctx<'js>, host: &Object<'js>) -> JsResult<()> {
    let root = root(b);
    let initial = root
        .as_deref()
        .map(read)
        .transpose()
        .map_err(|e| js_error(ctx, e))?
        .unwrap_or_default();
    let persist = root
        .map(|root| {
            Function::new(ctx.clone(), move |ctx: Ctx<'js>, json: String| {
                let changes = serde_json::from_str(&json).map_err(|e| js_error(&ctx, e))?;
                commit(&root, changes).map_err(|e| js_error(&ctx, e))
            })
        })
        .transpose()?;
    let install: Function = ctx.eval(include_str!("storage.js"))?;
    install.call((host.clone(), value(ctx, json!(initial))?, persist))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn merges_edits_and_keeps_utf16() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        commit(
            dir,
            vec![
                (Some(vec![1]), Some(vec![0xd800])),
                (Some(vec![2]), Some(vec![3])),
            ],
        )
        .unwrap();
        commit(dir, vec![(Some(vec![2]), None)]).unwrap();
        assert_eq!(read(dir).unwrap(), vec![(vec![1], vec![0xd800])]);
        commit(dir, vec![(None, None)]).unwrap();
        assert!(read(dir).unwrap().is_empty());
    }
}
