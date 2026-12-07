// SPDX-License-Identifier: MIT

use std::{
    collections::BTreeMap,
    fs::File,
    path::Path,
    sync::{Arc, mpsc},
    time::{Duration, Instant},
};

use squark_assets::Pack;
use squark_compositor::{FrameMailbox, Painter};
use squark_layout::StaticDocument;
use squark_paint::Damage;
use squark_types::{
    DocumentId, Size,
    pack::DOCUMENT_PATH,
    render::{FrameTick, ResourceMessage, Viewport, resource_channel},
};

use crate::{
    ScriptSources,
    document::{ChildDocumentServices, DocumentOptions, DocumentRunner},
};

const URL: &str = "http://squark.invalid/index.html";

fn tick(origin: Instant, sequence: u64) -> FrameTick {
    let vsync = origin + Duration::from_millis(16 * sequence);
    FrameTick {
        sequence,
        vsync,
        present_at: vsync + Duration::from_millis(16),
        commit_deadline: vsync + Duration::from_millis(12),
        viewport: Viewport {
            css: Size {
                width: 1600.,
                height: 900.,
            },
            device: [1600, 900],
            scale: 1.,
            epoch: 1,
        },
    }
}

fn pack() -> Pack {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    Pack::open(&File::open(root.join("tests/fixtures/pack/basic.appended.bin")).unwrap()).unwrap()
}

fn runner(
    pack: &Pack,
    origin: Instant,
) -> (
    DocumentRunner<'_>,
    Arc<FrameMailbox>,
    mpsc::Receiver<ResourceMessage>,
) {
    crate::initialize_test_v8();
    let (resources, updates) = resource_channel();
    let mailbox = Arc::<FrameMailbox>::default();
    let sources = ScriptSources::new(
        |path| {
            let script = match path {
                "/assets/main.js" => "",
                "/hold.js" => {
                    "onmessage = e => { if (e.data === 'start') postMessage('ready'); else setTimeout(() => postMessage('late'), 300000); }"
                }
                _ => return None,
            };
            Some(("text/javascript".into(), script.as_bytes().to_vec()))
        },
        |path| {
            let dist = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../packages/@strange-quark/dom/dist");
            std::fs::read_to_string(dist.join(path.strip_prefix('/')?)).ok()
        },
    );
    let runner = DocumentRunner::new_with_frame_factory(
        DocumentOptions {
            url: URL.into(),
            initial_tick: tick(origin, 0),
            time_origin: origin,
            test_control: true,
            frame_demand: Default::default(),
        },
        pack.entry(DOCUMENT_PATH).unwrap().bytes,
        sources,
        Box::new(StaticDocument::from_pack(pack, URL.parse().unwrap(), resources.clone()).unwrap()),
        Box::new(Painter::new(mailbox.clone(), resources.clone())),
        Instant::now,
        Default::default(),
        Some(Box::new(move |root, quirks, base| {
            let resources = resources.child_document().unwrap();
            Ok(ChildDocumentServices {
                canvas: None,
                engine: Box::new(
                    StaticDocument::blank(pack, root, quirks, base.clone(), resources.clone())
                        .unwrap(),
                ),
                painter: Box::new(Painter::new(Arc::default(), resources)),
            })
        })),
    )
    .unwrap();
    (runner, mailbox, updates)
}

fn generations(runner: &DocumentRunner<'_>) -> BTreeMap<DocumentId, u64> {
    runner
        .isolate
        .frames
        .as_ref()
        .unwrap()
        .with_snapshots(|children| {
            children
                .iter()
                .map(|child| (child.id, child.fragments.generation))
                .collect()
        })
}

#[test]
fn one_dirty_child_keeps_idle_layout_generations_and_limits_damage() {
    let pack = pack();
    let origin = Instant::now();
    let (mut runner, mailbox, _updates) = runner(&pack, origin);
    runner.eval(r#"
        document.body.innerHTML = '';
        const blocks = [];
        for (let i = 0; i < 8; ++i) {
            const owner = document.createElement('iframe');
            const x = i === 0 ? 0 : 512 + (i - 1) * 144;
            owner.style.cssText = 'position:absolute;top:0;width:100px;height:100px;border:0;left:'+x+'px';
            const doc = document.body.appendChild(owner).contentDocument;
            const block = doc.body.appendChild(doc.createElement('div'));
            block.style.cssText = 'position:fixed;left:2px;top:2px;width:90px;height:90px;background:red';
            blocks.push(block);
        }
    "#).unwrap();
    runner.frame(tick(origin, 1)).unwrap();
    let mut last = generations(&runner);
    assert_eq!(last.len(), 8);
    let first = mailbox.take_latest().unwrap();
    let dirty = squark_paint::hit_test(
        &squark_paint::HitSnapshot::new(&first),
        squark_types::Point { x: 20., y: 20. },
    )
    .unwrap()
    .document;
    let mut idle_times = Vec::new();
    let mut dirty_times = Vec::new();
    for i in 0..100 {
        let start = Instant::now();
        runner.frame(tick(origin, 2 * i + 2)).unwrap();
        idle_times.push(start.elapsed().as_micros());
        assert_eq!(generations(&runner), last);
        let idle = mailbox.take_latest().unwrap();
        let change = if i % 2 == 0 { "blue" } else { "red" };
        runner
            .eval(&format!("blocks[0].style.backgroundColor='{change}'"))
            .unwrap();
        let start = Instant::now();
        runner.frame(tick(origin, 2 * i + 3)).unwrap();
        dirty_times.push(start.elapsed().as_micros());
        let next = generations(&runner);
        assert!(next[&dirty] > last[&dirty]);
        for (id, generation) in &last {
            if *id != dirty {
                assert_eq!(next[id], *generation);
            }
        }
        let frame = mailbox.take_latest().unwrap();
        assert!(
            matches!(&frame.frame.damage, Damage::Rects {base, rects} if *base == idle.id && !rects.is_empty() && rects.iter().all(|r| r.origin.x >= 0. && r.origin.x + r.size.width <= 100. && r.origin.y >= 0. && r.origin.y + r.size.height <= 100.))
        );
        last = next;
    }
    for (label, mut samples) in [("idle", idle_times), ("dirty", dirty_times)] {
        samples.sort_unstable();
        eprintln!(
            "{label} frame CPU time in microseconds over 100 frames: median={} p95={}",
            samples[49], samples[94]
        );
    }
}

fn resident_kib() -> Option<usize> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    status
        .lines()
        .find_map(|line| line.strip_prefix("VmRSS:"))?
        .split_whitespace()
        .next()?
        .parse()
        .ok()
}

fn wait_for(
    runner: &mut DocumentRunner<'_>,
    wake: &mpsc::Receiver<crate::document::DocumentTask>,
    condition: &str,
) {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        runner.run_ready().unwrap();
        if runner.eval(condition).unwrap() == "true" {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for {condition}"
        );
        let _ = wake.recv_timeout(Duration::from_millis(1));
    }
}

#[test]
fn retired_children_release_contexts_with_pending_work() {
    let pack = pack();
    let origin = Instant::now();
    let (mut runner, _mailbox, updates) = runner(&pack, origin);
    let (send, wake) = mpsc::channel();
    runner.set_network_wakeup(send);
    runner.eval(r#"
        document.body.innerHTML = '';
        let owner, pending;
        function startWorker() {
            owner.contentWindow.eval(`
                globalThis.workerReady = false;
                globalThis.worker = new Worker("http://squark.invalid/hold.js");
                worker.onmessage = () => { workerReady = true; };
                worker.postMessage("start");
            `);
        }
        function arm() {
            return owner.contentWindow.eval(`
                setTimeout(() => {}, 300000);
                worker.postMessage("pending");
                const img = document.body.appendChild(document.createElement("img"));
                img.src = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGP4z8AAAAMBAQDJ/pLvAAAAAElFTkSuQmCC";
                img.getBoundingClientRect();
                !img.complete
            `);
        }
    "#).unwrap();
    let cycles: usize =
        std::env::var("SQUARK_IFRAME_STRESS_CYCLES").map_or(12, |n| n.parse().unwrap());
    let mut baseline = None;
    for cycle in 0..=cycles {
        if cycle > 0 {
            runner
                .eval("owner = document.body.appendChild(document.createElement('iframe')); void 0")
                .unwrap();
            for generation in 0..2 {
                runner.eval("startWorker()").unwrap();
                wait_for(&mut runner, &wake, "owner.contentWindow.workerReady");
                if generation == 0 {
                    assert_eq!(
                        runner
                            .eval(
                                "pending = arm(); owner.srcdoc = '<p>new generation</p>'; pending"
                            )
                            .unwrap(),
                        "true"
                    );
                    wait_for(
                        &mut runner,
                        &wake,
                        "owner.contentDocument.URL === 'about:srcdoc'",
                    );
                } else {
                    assert_eq!(
                        runner
                            .eval("pending = arm(); owner.remove(); owner = null; pending")
                            .unwrap(),
                        "true"
                    );
                }
            }
            runner.run_ready().unwrap();
            runner.frame(tick(origin, cycle as u64)).unwrap();
            while updates.try_recv().is_ok() {}
            while wake.try_recv().is_ok() {}
            assert!(runner.children.is_empty());
        }
        if cycle % (cycles / 6).max(1) == 0 || cycle == cycles {
            runner.isolate.v8.low_memory_notification();
            let heap = runner.isolate.v8.get_heap_statistics();
            let contexts = (
                heap.number_of_native_contexts(),
                heap.number_of_detached_contexts(),
            );
            eprintln!(
                "cycles={cycle} elapsed={:.1}s RSS_KiB={:?} V8_live_KiB={} native={} detached={}",
                origin.elapsed().as_secs_f64(),
                resident_kib(),
                heap.used_heap_size() / 1024,
                contexts.0,
                contexts.1
            );
            let baseline = *baseline.get_or_insert(contexts);
            assert_eq!(contexts, baseline);
        }
    }
}

#[test]
fn native_visibility_reaches_the_runner_without_changing_page_visibility() {
    use crate::document::DocumentTask;
    use squark_types::host::{WindowVisibility, WindowVisibilityUpdate};

    let pack = pack();
    let origin = Instant::now();
    let (mut runner, mailbox, _updates) = runner(&pack, origin);
    runner.frame(tick(origin, 1)).unwrap();
    mailbox.take_latest().unwrap();
    runner.eval("globalThis.changes = 0; document.addEventListener('visibilitychange', () => changes++)").unwrap();
    let (tx, rx) = mpsc::channel();
    let update = WindowVisibilityUpdate {
        revision: 1,
        visibility: WindowVisibility::Hidden,
    };
    tx.send(DocumentTask::WindowVisibility(update)).unwrap();
    drop(tx);
    runner
        .run_queue(&rx, &mut Default::default(), &mut |_| {
            panic!("unexpected frame")
        })
        .unwrap();
    assert_eq!(runner.memory_visibility, update);
    assert!(mailbox.take_latest().is_none());
    assert_eq!(
        runner.eval("[document.visibilityState, changes]").unwrap(),
        r#"["visible",0]"#
    );
}
