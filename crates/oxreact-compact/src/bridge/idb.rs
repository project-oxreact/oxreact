// SPDX-License-Identifier: MIT
//! Single-document IndexedDB backing store. Reuse the DOM's transaction
//! scheduler and worker data codec. Never give storage bytes to a VM loader.
//! A tombstone retains its revision so a stale writer cannot revive a DB.

use super::{Bridge, js_error, services};
use rquickjs::{Ctx, Function, Module, Object, Result as JsResult};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
};

const MAGIC: &[u8; 8] = b"OXIDB001";
const MAX_SNAPSHOT: usize = 64 << 20;
const MAX_REVISION: u64 = (1 << 53) - 1;

fn path(root: &Path, name: &str) -> PathBuf {
    root.join(format!("idb-{:x}", Sha256::digest(name.as_bytes())))
}

fn read(file: &Path) -> io::Result<(u64, Option<String>)> {
    let mut f = match File::open(file) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok((0, None)),
        other => other?,
    };
    let corrupt = || io::Error::new(io::ErrorKind::InvalidData, "invalid IndexedDB snapshot");
    let mut header = [0u8; 48];
    f.read_exact(&mut header)?;
    let rev = u64::from_le_bytes(header[8..16].try_into().unwrap());
    let mut text = String::new();
    f.take((MAX_SNAPSHOT + 1) as u64)
        .read_to_string(&mut text)?;
    let hash = Sha256::new()
        .chain_update(&header[..16])
        .chain_update(text.as_bytes())
        .finalize();
    if &header[..8] != MAGIC
        || !(1..=MAX_REVISION).contains(&rev)
        || text.len() > MAX_SNAPSHOT
        || header[16..] != hash[..]
    {
        return Err(corrupt());
    }
    Ok((rev, (!text.is_empty()).then_some(text)))
}

fn commit(file: &Path, revision: u64, text: Option<&str>) -> io::Result<bool> {
    if revision >= MAX_REVISION || text.is_some_and(|s| s.is_empty() || s.len() > MAX_SNAPSHOT) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid IndexedDB commit",
        ));
    }
    let mut dirs = fs::DirBuilder::new();
    dirs.recursive(true);
    let mut options = OpenOptions::new();
    options.write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
        dirs.mode(0o700);
        options.mode(0o600);
    }
    dirs.create(file.parent().unwrap())?;
    let lock = options
        .create(true)
        .truncate(false)
        .open(file.with_extension("lock"))?;
    lock.try_lock()?;
    if read(file)?.0 != revision {
        return Ok(false);
    }
    let mut suffix = [0; 16];
    getrandom::fill(&mut suffix).map_err(|e| io::Error::other(e.to_string()))?;
    let stage = file.with_extension(format!("{:032x}.pending", u128::from_le_bytes(suffix)));
    let mut f = options.create_new(true).open(&stage)?;
    let publish = move |stage: &Path| -> io::Result<()> {
        let bytes = text.unwrap_or_default().as_bytes();
        let rev = (revision + 1).to_le_bytes();
        let hash = Sha256::new()
            .chain_update(MAGIC)
            .chain_update(rev)
            .chain_update(bytes)
            .finalize();
        f.write_all(MAGIC)?;
        f.write_all(&rev)?;
        f.write_all(&hash)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        drop(f);
        fs::rename(stage, file)
    };
    let result = publish(&stage);
    if result.is_err() {
        let _ = fs::remove_file(stage);
    }
    result.map(|()| true)
}

pub(super) fn install<'js>(b: &Bridge, ctx: &Ctx<'js>, host: &Object<'js>) -> JsResult<()> {
    let base = services::storage_root(b);
    let root = base.clone();
    let load = Function::new(ctx.clone(), move |ctx: Ctx<'js>, name: String| {
        let Some(root) = &root else { return Ok(None) };
        let (revision, data) = read(&path(root, &name)).map_err(|e| js_error(&ctx, e))?;
        let result = rquickjs::Array::new(ctx)?;
        result.set(0, revision)?;
        result.set(1, data)?;
        Ok::<_, rquickjs::Error>(Some(result))
    })?;
    let save = Function::new(
        ctx.clone(),
        move |ctx: Ctx<'js>, name: String, rev: u64, data: Option<String>| {
            let Some(root) = &base else { return Ok(false) };
            commit(&path(root, &name), rev, data.as_deref()).map_err(|e| js_error(&ctx, e))
        },
    )?;
    let (module, promise) = Module::declare(
        ctx.clone(),
        "oxreact-runtime:///idb-host.js",
        include_str!("idb.js"),
    )?
    .eval()?;
    promise.finish::<()>()?;
    // A transparent Proxy cannot be distinguished by JS without running
    // its traps. Keep this brand check private to the trusted clone module.
    let inspect = Function::new(ctx.clone(), |value: rquickjs::Value<'js>| {
        if value.is_proxy() || value.is_promise() {
            "reject"
        } else if value.is_error() {
            "error"
        } else {
            "object"
        }
    })?;
    module
        .get::<_, Function>("connect")?
        .call((host.clone(), load, save, inspect))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshots_survive_reopen_but_reject_lost_updates_and_corruption() {
        let dir = tempfile::tempdir().unwrap();
        let file = path(dir.path(), "../app");
        assert_eq!(file.parent(), Some(dir.path()));
        assert_eq!(read(&file).unwrap(), (0, None));
        assert!(commit(&file, 0, Some("α")).unwrap());
        assert!(!commit(&file, 0, Some("β")).unwrap());
        assert_eq!(read(&file).unwrap(), (1, Some("α".into())));
        assert!(commit(&file, 1, None).unwrap());
        assert_eq!(read(&file).unwrap(), (2, None));
        assert!(!commit(&file, 0, Some("stale")).unwrap());
        let mut bytes = fs::read(&file).unwrap();
        bytes[20] ^= 1;
        fs::write(&file, bytes).unwrap();
        assert!(read(&file).is_err());
        assert!(commit(&file, 2, Some("lost")).is_err());
        fs::write(&file, b"short").unwrap();
        assert!(read(&file).is_err());
    }
}
