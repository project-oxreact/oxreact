// SPDX-License-Identifier: MIT

use std::{cell::RefCell, path::Path, rc::Rc, sync::Arc, time::Instant};

use squark_compositor::{FrameMailbox, Painter};
use squark_types::{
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
            let dist = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../packages/@strange-quark/dom/dist");
            if fail && path == "/index.js" {
                return Some(
                    "
                    export * from './original.js';
                    export function installDOM() { throw Error('setup failed') }
                "
                    .into(),
                );
            }
            let name = if path == "/original.js" {
                "index.js"
            } else {
                path.strip_prefix('/')?
            };
            std::fs::read_to_string(dist.join(name)).ok()
        },
    );
    RealmInit {
        options: DocumentOptions {
            url: "http://squark.invalid/index.html".into(),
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
