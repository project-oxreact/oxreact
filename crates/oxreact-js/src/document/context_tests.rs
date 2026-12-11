// SPDX-License-Identifier: MIT

use std::{cell::RefCell, path::Path, rc::Rc, sync::Arc, time::Instant};

use oxreact_compositor::{FrameMailbox, Painter};
use oxreact_types::{
    NodeId,
    engine::{
        DecodedBatch, DocumentEngine, EngineError, FaceId, FlushReport, FrameInput,
        IntersectionEntry, MeasureText, ParsedNode, Query, QueryValue, ResizeDelivery, TextMetrics,
    },
    fragment::{FragmentTree, MirrorRead},
    journal::Opcode,
    render::{FrameTick, Viewport, resource_channel},
};
use v8::{Global, Local, PinScope};

use super::{
    DocumentOptions,
    context::{DocumentIsolate, RealmInit},
};
use crate::ScriptSources;

#[derive(Default)]
struct Attribute {
    name: String,
    atom: u32,
    node: u32,
    value: String,
}

struct Engine<'a>(&'a RefCell<Attribute>);

impl DocumentEngine for Engine<'_> {
    fn flush(&mut self, batch: DecodedBatch<'_>) -> Result<FlushReport, EngineError> {
        let mut attr = self.0.borrow_mut();
        for record in batch.records {
            match record.op {
                Opcode::DefineAtom => {
                    attr.name = String::from_utf16_lossy(batch.strings[record.b as usize]);
                    attr.atom = record.a;
                }
                Opcode::SetAttr => {
                    assert_eq!(record.b, attr.atom);
                    attr.node = record.a;
                    attr.value = String::from_utf16_lossy(batch.strings[record.c as usize]);
                }
                _ => {}
            }
        }
        Ok(FlushReport {
            applied: batch.records.len() as u32,
            released: vec![],
        })
    }

    fn query(&mut self, _: &FrameInput<'_>, query: Query<'_>) -> Result<QueryValue, EngineError> {
        let Query::Selector { selector, .. } = query else {
            panic!("unexpected query")
        };
        let attr = self.0.borrow();
        let matches = selector == format!("[{}]", attr.name);
        Ok(QueryValue::Node(
            matches.then(|| NodeId::from_raw(attr.node)),
        ))
    }

    fn update_layout(&mut self, _: &FrameInput<'_>) -> Result<(), EngineError> {
        unreachable!()
    }
    fn resize_entries(&mut self, _: u32) -> ResizeDelivery {
        unreachable!()
    }
    fn intersection_entries(&mut self, _: Instant) -> Vec<IntersectionEntry> {
        unreachable!()
    }
    fn snapshot(&self) -> (&FragmentTree, &dyn MirrorRead) {
        unreachable!()
    }
    fn parse_fragment(&self, _: NodeId, _: &[u16]) -> Result<Vec<ParsedNode>, EngineError> {
        unreachable!()
    }
    fn measure_text(&mut self, _: MeasureText<'_>) -> Result<TextMetrics, EngineError> {
        unreachable!()
    }
    fn font_load(&mut self, _: FaceId) -> Result<(), EngineError> {
        unreachable!()
    }
}

fn document(attr: &RefCell<Attribute>, fail: bool) -> RealmInit<'static, '_> {
    let origin = Instant::now();
    const SHARED: &str = "
        globalThis.runs++;
        document.body.setAttribute('data-' + tag, tag);
        export const body = document.body;
    ";
    let sources = ScriptSources::new(
        |path| {
            (path == "/shared.js").then(|| ("text/javascript".into(), SHARED.as_bytes().to_vec()))
        },
        move |path| {
            let dist =
                Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packages/@oxreact/dom/dist");
            if fail && path == "/runtime.js" {
                return Some(
                    "
                    export * from './original.js';
                    export function installDOM() { throw Error('setup failed') }
                "
                    .into(),
                );
            }
            let name = if path == "/original.js" {
                "runtime.js"
            } else {
                path.strip_prefix('/')?
            };
            std::fs::read_to_string(dist.join(name)).ok()
        },
    );
    RealmInit {
        options: DocumentOptions {
            url: "http://oxreact.invalid/index.html".into(),
            initial_tick: FrameTick {
                sequence: 0,
                vsync: origin,
                present_at: origin,
                commit_deadline: origin,
                viewport: Viewport {
                    css: Default::default(),
                    device: [0; 2],
                    scale: 1.,
                    epoch: 0,
                },
            },
            time_origin: origin,
            test_control: false,
            frame_demand: Default::default(),
        },
        packed: include_bytes!("../../../../tests/fixtures/pack/quirks.document.bin"),
        sources,
        engine: Box::new(Engine(attr)),
        painter: Box::new(Painter::new(
            FrameMailbox::default().into(),
            resource_channel().0,
        )),
        clock: Rc::new(Instant::now),
        initial_media: Default::default(),
    }
}

fn eval<'s>(scope: &mut PinScope<'s, '_>, source: &str) -> Local<'s, v8::Value> {
    let code = v8::String::new(scope, source).unwrap();
    v8::Script::compile(scope, code, None)
        .unwrap()
        .run(scope)
        .unwrap()
}

#[test]
fn documents_on_one_isolate_have_separate_constructors_journals_and_selectors() {
    crate::initialize_test_v8();
    let first_log = RefCell::default();
    let second_log = RefCell::default();
    let mut isolate = DocumentIsolate::new();
    let mut first = isolate.bootstrap(document(&first_log, false)).unwrap();
    let mut failing = document(&second_log, true);
    let mailbox = Arc::new(FrameMailbox::default());
    failing.painter = Box::new(Painter::new(Arc::clone(&mailbox), resource_channel().0));
    let error = isolate.bootstrap(failing).err().unwrap();
    assert_eq!(
        Arc::strong_count(&mailbox),
        1,
        "failed engine bridge retained its painter"
    );
    assert!(error.to_string().contains("setup failed"), "{error}");
    let mut second = isolate.bootstrap(document(&second_log, false)).unwrap();

    let constructors = [(&mut first, "first"), (&mut second, "second")].map(|(realm, tag)| {
        isolate.enter(realm, |scope, realm| {
            realm.advance_startup(scope).unwrap();
            eval(
                scope,
                &format!(
                    "
                globalThis.tag = '{tag}';
                globalThis.runs = 0;
                import('/shared.js').then(m => globalThis.body = m.body);
            "
                ),
            );
            let ctor = eval(scope, "HTMLElement");
            Global::new(scope, ctor)
        })
    });
    assert_ne!(constructors[0], constructors[1]);
    for (realm, other) in [(&mut first, "second"), (&mut second, "first")] {
        isolate.enter(realm, |scope, realm| {
            scope.perform_microtask_checkpoint();
            realm.flush(scope).unwrap();
            let check = format!(
                "
                runs === 1 && body === document.body && body instanceof HTMLElement &&
                document.querySelector('[data-' + tag + ']') === body &&
                document.querySelector('[data-{other}]') === null
            "
            );
            assert!(eval(scope, &check).is_true(), "{check}");
        });
    }
    let (first, second) = (first_log.borrow(), second_log.borrow());
    assert_ne!(first.node, 0);
    assert_eq!((first.node, first.atom), (second.node, second.atom));
    assert_eq!((&*first.name, &*first.value), ("data-first", "first"));
    assert_eq!((&*second.name, &*second.value), ("data-second", "second"));
}

#[test]
fn window_turns_drive_live_children_and_discard_retired_work() {
    use super::{DocumentRunner, InitialViewport};
    use oxreact_types::render::{FrameDemand, FrameRequest};
    use std::{cell::Cell, sync::Mutex, time::Duration};

    crate::initialize_test_v8();
    let logs = [RefCell::default(), RefCell::default(), RefCell::default()];
    let mut init = document(&logs[0], false);
    let tick = init.options.initial_tick;
    let now = Rc::new(Cell::new(tick.vsync));
    let redraws = Arc::new(Mutex::new(Vec::new()));
    init.options.frame_demand = FrameDemand::with_reason({
        let redraws = redraws.clone();
        move |reason| redraws.lock().unwrap().push(reason)
    });
    let mut runner = DocumentRunner::new(
        init.options,
        init.packed,
        init.sources,
        init.engine,
        init.painter,
        {
            let now = now.clone();
            move || now.get()
        },
    )
    .unwrap();
    let mut attach = |log| {
        let child = document(log, false);
        runner
            .add_child_document(
                child.options.url,
                child.packed,
                child.sources,
                child.engine,
                child.painter,
                InitialViewport::from(tick),
            )
            .unwrap()
    };
    let removed = attach(&logs[1]);
    let survivor = attach(&logs[2]);
    // Each realm allocates its own first timer ID. Each posted-message
    // callback completes its promise reaction before the next task.
    for child in &mut runner.children {
        runner.isolate.enter(child, |scope, _| {
            assert!(eval(scope, "
                globalThis.events = [];
                const timer = setTimeout(() => events.push('timer'), 5);
                const ports = new MessageChannel();
                ports.port1.onmessage = e => {
                    events.push(e.data);
                    Promise.resolve().then(() => events.push('micro'));
                };
                ports.port2.postMessage('one');
                ports.port2.postMessage('two');
                requestAnimationFrame(t => { events.push('raf' + t); requestAnimationFrame(() => {}); });
                fetch('/shared.js').then(r => r.text()).then(() => events.push('fetch'));
                timer === 1
            ").is_true());
        });
    }
    assert_eq!(runner.next_wakeup(), Some(Duration::ZERO));
    runner.run_ready().unwrap();
    assert_eq!(redraws.lock().unwrap().len(), 1);
    for child in &mut runner.children {
        runner.isolate.enter(child, |scope, _| {
            assert!(eval(scope, "events.includes('fetch') && events.filter(x => x !== 'fetch').join() === 'one,micro,two,micro'").is_true());
        });
    }
    assert_eq!(runner.next_wakeup(), Some(Duration::from_millis(5)));
    let (old_events, old_now) = runner.isolate.enter(&mut runner.children[0], |scope, _| {
        eval(
            scope,
            "
            queueMicrotask(() => events.push('stale microtask'));
            ports.port2.postMessage('stale message');
            fetch('/shared.js').then(() => events.push('stale fetch'));
        ",
        );
        let events = Local::<v8::Array>::try_from(eval(scope, "events")).unwrap();
        let now = Local::<v8::Function>::try_from(eval(scope, "__oxreact.now")).unwrap();
        (Global::new(scope, events), Global::new(scope, now))
    });
    assert!(runner.remove_child_document(removed));
    assert!(!runner.remove_child_document(removed));
    now.set(tick.vsync + Duration::from_millis(5));
    runner.pump_idle_v8().unwrap();
    runner.isolate.enter(&mut runner.children[0], |scope, _| {
        assert!(
            eval(
                scope,
                "!events.includes('timer') && !events.includes('raf5')"
            )
            .is_true()
        );
    });
    runner.run_ready().unwrap();
    runner.realm.demand.begin_tick();
    runner
        .animation_callbacks(FrameTick {
            vsync: now.get(),
            ..tick
        })
        .unwrap();
    runner.run_ready().unwrap();
    assert_eq!(
        redraws.lock().unwrap().len(),
        2,
        "child requested another frame"
    );
    runner.isolate.enter(&mut runner.children[0], |scope, _| {
        assert!(eval(scope, "events.slice(-2).join() === 'timer,raf5'").is_true());
        assert_eq!(Local::new(scope, old_events).length(), 5);
        let saved = Local::new(scope, old_now);
        let receiver = v8::undefined(scope);
        v8::tc_scope!(let scope, scope);
        assert!(saved.call(scope, receiver.into(), &[]).is_none());
        assert!(
            scope.has_caught(),
            "saved host call after document retirement"
        );
    });
    assert!(runner.remove_child_document(survivor));
    assert!(runner.next_wakeup().is_none());

    runner.realm.demand.begin_tick();
    runner.next_caret_blink = Some(now.get() + Duration::from_millis(500));
    assert_eq!(runner.next_wakeup(), Some(Duration::from_millis(500)));
    now.set(now.get() + Duration::from_millis(500));
    runner.run_ready().unwrap();
    assert_eq!(
        *redraws.lock().unwrap(),
        [
            FrameRequest::AnimationFrame,
            FrameRequest::AnimationFrame,
            FrameRequest::CaretBlink
        ]
    );
    assert!(
        runner.next_wakeup().is_none(),
        "wait for the requested frame"
    );
    runner.run_ready().unwrap();
    assert_eq!(redraws.lock().unwrap().len(), 3);
}

#[test]
fn heap_observations_only_return_real_work_or_the_original_timeout() {
    use super::{DocumentTask, receive_work};
    use std::{sync::mpsc, time::Duration};
    let (tx, rx) = mpsc::channel();
    let (samples, replies) = mpsc::channel();
    for _ in 0..2 {
        tx.send(DocumentTask::HeapSample(samples.clone())).unwrap();
    }
    tx.send(DocumentTask::WorkerReady).unwrap();
    let work = receive_work(&rx, None, || serde_json::json!(17)).unwrap();
    assert!(matches!(work, DocumentTask::WorkerReady));
    assert_eq!(replies.try_iter().collect::<Vec<_>>(), [17, 17]);

    tx.send(DocumentTask::HeapSample(samples)).unwrap();
    tx.send(DocumentTask::WorkerReady).unwrap();
    assert!(matches!(
        receive_work(&rx, Some(Duration::ZERO), || serde_json::json!(18)),
        Err(mpsc::RecvTimeoutError::Timeout)
    ));
    assert_eq!(replies.try_recv().unwrap(), 18);
    assert!(matches!(rx.try_recv().unwrap(), DocumentTask::WorkerReady));
}

#[test]
fn only_inspected_windows_create_an_inspector() {
    use super::DocumentRunner;
    use crate::inspector::{InspectorServer, InspectorSession, TargetKind};
    crate::initialize_test_v8();
    let server = InspectorServer::bind("127.0.0.1:0".parse().unwrap()).unwrap();
    let baseline = InspectorSession::installation_count();
    for enabled in [false, true] {
        let log = RefCell::default();
        let mut init = document(&log, false);
        init.options.test_control = true;
        let sources = if enabled {
            let target = server
                .registry()
                .register(
                    TargetKind::Window,
                    "demo".into(),
                    init.options.url.clone(),
                    || {},
                )
                .unwrap();
            init.sources.with_inspector(target, false)
        } else {
            init.sources
        };
        let mut runner = DocumentRunner::new(
            init.options,
            init.packed,
            sources,
            init.engine,
            init.painter,
            Instant::now,
        )
        .unwrap();
        runner.eval("1+1").unwrap();
        assert_eq!(
            InspectorSession::installation_count(),
            baseline + usize::from(enabled)
        );
    }
}
