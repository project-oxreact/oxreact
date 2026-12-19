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

// A large scene can be hundreds of thousands of UTF-16 units. Keep normal
// strings as strings across the VM boundary, without a JSON value per unit.
// The array path preserves lone surrogates, including in storage events.
fn text(units: &[u16]) -> Json {
    String::from_utf16(units).map_or_else(|_| json!(units), Json::String)
}

fn decode<'js>(ctx: &Ctx<'js>, data: Value<'js>) -> JsResult<Option<Vec<u16>>> {
    use rquickjs::FromJs;
    if let Some(string) = data.as_string() {
        let utf8 = string.clone().to_cstring()?.validate()?;
        return Ok(Some(utf8.as_str().encode_utf16().collect()));
    }
    Option::<Vec<u16>>::from_js(ctx, data)
}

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

fn commit(root: &Path, changes: &[Change]) -> io::Result<()> {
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
    let mut disk = Area {
        entries: read(root)?,
        ..Default::default()
    };
    for (key, value) in changes {
        disk.edit(key.as_deref(), value.as_deref());
    }
    let mut suffix = [0; 16];
    getrandom::fill(&mut suffix).map_err(|e| io::Error::other(e.to_string()))?;
    let stage = root.join(format!(
        "local-{:032x}.pending",
        u128::from_le_bytes(suffix)
    ));
    let mut out = BufWriter::new(open_private(&stage, true)?);
    serde_json::to_writer(&mut out, &disk.entries)?;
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
        .map(|(name, dir)| app_directory(dir, name))
}

fn app_directory(base: PathBuf, name: &str) -> PathBuf {
    use base64::Engine;
    let key = ring::digest::digest(&ring::digest::SHA256, name.as_bytes());
    base.join(base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(key.as_ref()))
}

#[cfg(feature = "app-runtime")]
pub(crate) fn crash_directory(identifier: &str) -> Option<PathBuf> {
    Some(app_directory(base()?, identifier).join("crashes"))
}

// Share values, never JS functions or realm handles. A reader mirrors the
// latest revision in its own JS array. A write is synchronous and storage events
// reach the other live realms in a later task.
#[derive(Default)]
struct Area {
    revision: u64,
    entries: StorageEntries,
}

impl Area {
    fn edit(&mut self, key: Option<&[u16]>, value: Option<&[u16]>) -> Option<Option<Vec<u16>>> {
        let Some(key) = key else {
            if self.entries.is_empty() {
                return None;
            }
            self.entries.clear();
            self.revision += 1;
            return Some(None);
        };
        let old = match self.entries.iter().position(|(k, _)| k == key) {
            Some(index) => {
                if Some(self.entries[index].1.as_slice()) == value {
                    return None;
                }
                Some(match value {
                    Some(v) => std::mem::replace(&mut self.entries[index].1, v.to_vec()),
                    None => self.entries.remove(index).1,
                })
            }
            None => {
                self.entries.push((key.to_vec(), value?.to_vec()));
                None
            }
        };
        self.revision += 1;
        Some(old)
    }
}

#[derive(Default)]
struct WindowStorage {
    loaded: bool,
    areas: [Area; 2],
    pending: Vec<Change>,
    subscribers: BTreeMap<DocumentId, (FrameDemand, Vec<Json>)>,
}

impl WindowStorage {
    // Only the disk merge is deferred. Keep every notification, but retain
    // at most one pending value per key. A delete before a later insertion
    // must survive to move that key to the end of the latest disk snapshot.
    fn stage(&mut self, key: Option<Vec<u16>>, new: Option<Vec<u16>>) {
        if key.is_none() {
            self.pending.clear();
        } else if new.is_none() {
            self.pending.retain(|(k, _)| k != &key);
        } else if let Some((_, value)) = self
            .pending
            .iter_mut()
            .find(|(k, v)| k == &key && v.is_some())
        {
            *value = new;
            return;
        }
        self.pending.push((key, new));
    }
}

#[derive(Clone, Default)]
pub(in crate::bridge) struct Storage(Rc<RefCell<WindowStorage>>);

impl Storage {
    pub(in crate::bridge) fn detach(&self, id: DocumentId) {
        self.0.borrow_mut().subscribers.remove(&id);
    }
}

pub(super) fn install<'js>(b: &Bridge, ctx: &Ctx<'js>, host: &Object<'js>) -> JsResult<()> {
    let root = root(b);
    let id = b.document_id();
    let state = b.0.borrow();
    let storage = state.storage.0.clone();
    if !state.frame.opaque {
        let mut store = storage.borrow_mut();
        if !store.loaded {
            if let Some(dir) = root.as_deref() {
                store.areas[0].entries = read(dir).map_err(|e| js_error(ctx, e))?;
            }
            store.loaded = true;
        }
        store
            .subscribers
            .insert(id, (state.signal.demand.clone(), Vec::new()));
    }
    drop(state);
    let shared = storage.clone();
    let entries = Function::new(
        ctx.clone(),
        move |ctx: Ctx<'js>, session: bool, known: f64| {
            let store = shared.borrow();
            if !store.subscribers.contains_key(&id) {
                return Ok(Value::new_undefined(ctx));
            }
            let area = &store.areas[usize::from(session)];
            if area.revision as f64 == known {
                return Ok(Value::new_null(ctx));
            }
            let entries = area
                .entries
                .iter()
                .map(|(k, v)| Json::Array(vec![text(k), text(v)]))
                .collect();
            value(
                &ctx,
                Json::Array(vec![area.revision.into(), Json::Array(entries)]),
            )
        },
    )?;
    let shared = storage.clone();
    let persistent = root.is_some();
    let edit = Function::new(
        ctx.clone(),
        move |ctx: Ctx<'js>, session: bool, key: Value<'js>, new: Value<'js>, url: String| {
            let key = decode(&ctx, key)?;
            let new = decode(&ctx, new)?;
            let mut store = shared.borrow_mut();
            if !store.subscribers.contains_key(&id) {
                return Ok::<_, rquickjs::Error>(false);
            }
            let area = &mut store.areas[usize::from(session)];
            if let Some(old) = area.edit(key.as_deref(), new.as_deref()) {
                for (&peer, (demand, events)) in &mut store.subscribers {
                    if peer != id {
                        events.push(json!([
                            session,
                            key.as_deref().map(text),
                            old.as_deref().map(text),
                            new.as_deref().map(text),
                            url
                        ]));
                        demand.request_frame();
                    }
                }
                if persistent && !session {
                    store.stage(key, new);
                }
            }
            Ok(true)
        },
    )?;
    let shared = storage.clone();
    let flush = Function::new(ctx.clone(), move |ctx: Ctx<'js>| {
        let mut store = shared.borrow_mut();
        if let Some(root) = &root
            && !store.pending.is_empty()
            && store.subscribers.contains_key(&id)
        {
            commit(root, &store.pending).map_err(|e| js_error(&ctx, e))?;
            store.pending.clear();
        }
        Ok::<_, rquickjs::Error>(true)
    })?;
    let drain = Function::new(ctx.clone(), move |ctx: Ctx<'js>| {
        let events = storage
            .borrow_mut()
            .subscribers
            .get_mut(&id)
            .map(|(_, events)| std::mem::take(events))
            .unwrap_or_default();
        value(&ctx, Json::Array(events))
    })?;
    let install: Function = ctx.eval(include_str!("storage.js"))?;
    install.call((host.clone(), entries, edit, flush, drain))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn checkpoint_compacts_scene_revisions_without_changing_merge_order() {
        let mut store = WindowStorage::default();
        let scene = Some(vec![1]);
        for i in 0..20 {
            store.stage(scene.clone(), Some(vec![i; 400_000]));
            store.stage(Some(vec![2]), Some(vec![i]));
        }
        assert_eq!(store.pending.len(), 2);
        assert_eq!(store.pending[0].1.as_deref().unwrap(), vec![19; 400_000]);
        store.stage(scene.clone(), None);
        store.stage(scene.clone(), Some(vec![20]));
        store.stage(scene.clone(), Some(vec![21]));
        assert_eq!(store.pending.len(), 3);

        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        // The existing key must move behind both the peer and the new key.
        commit(
            dir,
            &[(scene, Some(vec![0])), (Some(vec![3]), Some(vec![4]))],
        )
        .unwrap();
        commit(dir, &store.pending).unwrap();
        assert_eq!(
            read(dir).unwrap(),
            vec![(vec![3], vec![4]), (vec![2], vec![19]), (vec![1], vec![21])]
        );
        store.stage(None, None);
        assert_eq!(store.pending, [(None, None)]);
    }

    #[test]
    fn merges_edits_and_keeps_utf16() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        commit(
            dir,
            &[
                (Some(vec![1]), Some(vec![0xd800])),
                (Some(vec![2]), Some(vec![3])),
            ],
        )
        .unwrap();
        commit(dir, &[(Some(vec![2]), None)]).unwrap();
        assert_eq!(read(dir).unwrap(), vec![(vec![1], vec![0xd800])]);
        commit(dir, &[(None, None)]).unwrap();
        assert!(read(dir).unwrap().is_empty());
    }
}
