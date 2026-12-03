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
        |path| (path == "/assets/main.js").then(|| ("text/javascript".into(), vec![])),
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
