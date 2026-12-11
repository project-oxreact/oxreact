// SPDX-License-Identifier: MIT

use super::*;

struct Gate {
    entered: Sender<()>,
    release: Receiver<()>,
}

static GATES: OnceLock<Mutex<HashMap<PathBuf, Gate>>> = OnceLock::new();

pub(super) fn before_sync(path: &Path) {
    let gate = GATES
        .get_or_init(Default::default)
        .lock()
        .unwrap()
        .remove(path);
    if let Some(gate) = gate {
        let _ = gate.entered.send(());
        let _ = gate.release.recv_timeout(Duration::from_secs(20));
    }
}

fn hold_sync(path: PathBuf) -> (Receiver<()>, Sender<()>) {
    let (entered, waiting) = mpsc::channel();
    let (release, proceed) = mpsc::channel();
    let previous = GATES.get_or_init(Default::default).lock().unwrap().insert(
        path,
        Gate {
            entered,
            release: proceed,
        },
    );
    assert!(previous.is_none());
    (waiting, release)
}

#[test]
fn normal_batches_and_idb_commits_outlive_the_lock_budget() {
    let dir = tempfile::tempdir().unwrap();
    let store = Storage::new("slow", Some(dir.path()), "https://example.org").unwrap();
    let root = &store.0.root;
    let (local_sync, resume_local) = hold_sync(root.join("local-storage.json.pending"));
    let key = vec![65];
    let name = vec![66];
    let other = Storage::new("slow", Some(dir.path()), "https://other.org").unwrap();
    let (idb_sync, resume_idb) = hold_sync(
        other
            .0
            .root
            .join(format!("{}.pending", database_name(&name))),
    );
    store.commit(Change::Set(key.clone(), vec![1])).unwrap();
    thread::scope(|scope| {
        let commit = scope
            .spawn(|| other.write_database(&name, 0, Some(vec![2]), &DocumentShutdown::default()));
        local_sync.recv_timeout(Duration::from_secs(10)).unwrap();
        idb_sync.recv_timeout(Duration::from_secs(10)).unwrap();
        // Catch a retry so it cannot make a discarded first batch look successful.
        let (retry, release_retry) = hold_sync(root.join("local-storage.json.pending"));
        thread::sleep(LOCK_WAIT + Duration::from_millis(100));
        resume_local.send(()).unwrap();
        resume_idb.send(()).unwrap();
        assert_eq!(commit.join().unwrap().unwrap(), DatabaseCommit::Published);
        assert!(retry.recv_timeout(Duration::from_millis(150)).is_err());
        drop(release_retry);
        GATES
            .get()
            .unwrap()
            .lock()
            .unwrap()
            .remove(&root.join("local-storage.json.pending"));
    });
    // The background batch must have published before a flush can retry it.
    let end = Instant::now() + Duration::from_secs(5);
    while !root.join("local-storage.json").exists() {
        assert!(Instant::now() < end);
        thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(read_local_storage(root).unwrap(), [(key, vec![1])]);
    assert_eq!(
        other.read_database(&name, None).unwrap(),
        (1, Some(vec![2]))
    );
}

#[test]
fn shutdown_observes_the_atomic_rename_even_if_directory_sync_is_blocked() {
    for renamed in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let storage = Storage::new("slow", Some(dir.path()), "https://example.org").unwrap();
        let shutdown = DocumentShutdown::default();
        let root = &storage.0.root;
        let name = vec![65];
        let path = if renamed {
            root.clone()
        } else {
            root.join(format!("{}.pending", database_name(&name)))
        };
        let (entered, release) = hold_sync(path);
        thread::scope(|scope| {
            let commit = scope.spawn(|| storage.write_database(&name, 0, Some(vec![1]), &shutdown));
            entered.recv_timeout(Duration::from_secs(10)).unwrap();
            shutdown.close_at(Instant::now() + Duration::from_millis(100));
            let result = commit.join().unwrap();
            if renamed {
                assert_eq!(result.unwrap(), DatabaseCommit::Published);
            } else {
                assert_eq!(result.unwrap_err().kind(), io::ErrorKind::TimedOut);
            }
            release.send(()).unwrap();
        });
        let _lock = Storage::lock_at(root, None).unwrap();
        let expected = if renamed {
            (1, Some(vec![1]))
        } else {
            (0, None)
        };
        assert_eq!(storage.read_database(&name, None).unwrap(), expected);
    }
}

#[test]
fn shutdown_waits_for_slow_sync_and_reports_each_origins_unsaved_keys_at_expiry() {
    let dir = tempfile::tempdir().unwrap();
    let origin = "https://documents.example";
    let store = Storage::new("app", Some(dir.path()), origin).unwrap();
    let pending = store.0.root.join("local-storage.json.pending");
    let (entered, release) = hold_sync(pending.clone());
    store.commit(Change::Set(vec![1], vec![10])).unwrap();
    let shutdown = DocumentShutdown::default();
    let start = Instant::now();
    shutdown.close();
    let deadline = shutdown.deadline().unwrap();
    let budget = Duration::from_secs(10);
    assert!((start + budget..=Instant::now() + budget).contains(&deadline));
    thread::scope(|scope| {
        let flush = scope.spawn(|| store.flush_on_close(origin, deadline));
        entered.recv_timeout(Duration::from_secs(5)).unwrap();
        thread::sleep(Duration::from_millis(2100));
        release.send(()).unwrap();
        flush.join().unwrap().unwrap();
    });
    assert_eq!(
        read_local_storage(&store.0.root).unwrap(),
        [(vec![1], vec![10])]
    );

    let other_origin = "https://notes.example";
    let other = Storage::new("app", Some(dir.path()), other_origin).unwrap();
    let (entered, release) = hold_sync(pending);
    let (other_entered, other_release) = hold_sync(other.0.root.join("local-storage.json.pending"));
    store.commit(Change::Clear).unwrap();
    store.commit(Change::Set(vec![2], vec![1])).unwrap();
    other.commit(Change::Set(vec![3], vec![2])).unwrap();
    entered.recv_timeout(Duration::from_secs(5)).unwrap();
    other_entered.recv_timeout(Duration::from_secs(5)).unwrap();
    // A second edit of the same key belongs to the next batch.
    store.commit(Change::Set(vec![2], vec![3])).unwrap();
    let deadline = Instant::now() + Duration::from_millis(100);
    for (storage, origin, count) in [(&store, origin, 2), (&other, other_origin, 1)] {
        let err = storage.flush_on_close(origin, deadline).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::TimedOut);
        assert!(
            err.to_string()
                .contains(&format!("{origin}: {count} unsaved entries")),
            "{err}"
        );
    }
    release.send(()).unwrap();
    other_release.send(()).unwrap();
    let end = Instant::now() + Duration::from_secs(5);
    store.flush_on_close(origin, end).unwrap();
    other.flush_on_close(other_origin, end).unwrap();
    assert_eq!(
        read_local_storage(&store.0.root).unwrap(),
        [(vec![2], vec![3])]
    );
}
