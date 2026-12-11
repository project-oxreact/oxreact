// SPDX-License-Identifier: MIT

use oxreact_journal::{JournalTap, TapFrame};
use oxreact_types::DocumentId;
use std::sync::Mutex;

use super::*;

#[derive(Default)]
struct Sink {
    batches: Mutex<Vec<(u64, Vec<u8>, usize)>>,
    frames: Mutex<Vec<TapFrame>>,
    notes: Mutex<u32>,
}

impl JournalTap for Sink {
    fn batch(&self, document: DocumentId, bytes: &[u8], staged: &[(u32, &[u8])]) {
        self.batches
            .lock()
            .unwrap()
            .push((document.0, bytes.to_vec(), staged.len()));
    }
    fn frame(&self, frame: TapFrame) {
        self.frames.lock().unwrap().push(frame);
    }
    fn note(&self, flags: u32) {
        *self.notes.lock().unwrap() |= flags;
    }
}

fn runner(origin: Instant, sink: Option<Arc<Sink>>) -> DocumentRunner<'static> {
    let sources = sources(|_| None);
    let sources = match sink {
        Some(sink) => sources.with_journal_tap(sink),
        None => sources,
    };
    DocumentRunner::new(
        options(origin, true),
        &fixture(&[]),
        sources,
        Box::new(Engine::new(Trace::default())),
        Box::new(Paint(Trace::default())),
        move || origin,
    )
    .unwrap()
}

#[test]
fn a_tap_sees_the_documents_batches_and_each_committed_frame_in_order() {
    support::initialize_v8();
    let origin = Instant::now();
    let sink = Arc::new(Sink::default());
    let mut runner = runner(origin, Some(sink.clone()));
    runner
        .eval("document.body.setAttribute('data-a', 'one')")
        .unwrap();
    runner.frame(tick(origin, 1, 16)).unwrap();
    runner
        .eval("document.body.setAttribute('data-b', 'two')")
        .unwrap();
    runner.frame(tick(origin, 2, 32)).unwrap();

    let batches = sink.batches.lock().unwrap();
    assert!(batches.len() >= 2, "one batch per flushed change");
    let utf16 =
        |text: &str| -> Vec<u8> { text.encode_utf16().flat_map(u16::to_le_bytes).collect() };
    let holds = |text: &str| {
        let needle = utf16(text);
        batches.iter().any(|(document, bytes, _)| {
            assert_eq!(*document, 0, "only the top-level document is tapped");
            let header = oxreact_types::journal::BatchHeader::decode(
                bytes[..oxreact_types::journal::BATCH_HEADER_SIZE]
                    .try_into()
                    .expect("a wire header"),
            );
            assert_eq!(header.version, oxreact_types::journal::BATCH_VERSION);
            bytes.windows(needle.len()).any(|window| window == needle)
        })
    };
    assert!(holds("one") && holds("two"), "the tap holds the wire bytes");

    let frames = sink.frames.lock().unwrap();
    assert_eq!(
        frames.iter().map(|f| f.sequence).collect::<Vec<_>>(),
        [1, 2]
    );
    // Times count from the first recorded frame.
    assert_eq!(frames[0].vsync_ns, 0);
    assert_eq!(frames[1].vsync_ns, 16_000_000);
    assert_eq!(frames[1].present_ns - frames[1].vsync_ns, 16_000_000);
    assert_eq!(frames[0].css, [320., 240.]);
    assert_eq!(frames[0].device, [320, 240]);
    assert!(frames[0].window_active);
    assert_eq!(*sink.notes.lock().unwrap(), 0);
}

#[test]
fn a_tap_changes_nothing_the_engine_or_painter_sees() {
    support::initialize_v8();
    let origin = Instant::now();
    let run = |sink: Option<Arc<Sink>>| {
        let trace = Trace::default();
        let paint = Trace::default();
        let sources = sources(|_| None);
        let sources = match sink {
            Some(sink) => sources.with_journal_tap(sink),
            None => sources,
        };
        let mut runner = DocumentRunner::new(
            options(origin, true),
            &fixture(&[]),
            sources,
            Box::new(Engine::new(trace.clone())),
            Box::new(Paint(paint.clone())),
            move || origin,
        )
        .unwrap();
        runner
            .eval("document.body.setAttribute('data-a', 'one'); document.body.textContent = 'hi'")
            .unwrap();
        runner.frame(tick(origin, 1, 16)).unwrap();
        let result = (trace.borrow().clone(), paint.borrow().clone());
        result
    };
    assert_eq!(run(None), run(Some(Arc::new(Sink::default()))));
}

#[test]
fn without_a_tap_no_frame_state_is_recorded() {
    support::initialize_v8();
    let origin = Instant::now();
    let mut runner = runner(origin, None);
    runner.frame(tick(origin, 1, 16)).unwrap();
}

#[test]
fn a_child_document_is_noted_not_tapped() {
    support::initialize_v8();
    let origin = Instant::now();
    let sink = Arc::new(Sink::default());
    let mut runner = runner(origin, Some(sink.clone()));
    runner
        .add_child_document(
            URL.into(),
            &fixture(&[]),
            sources(|_| None),
            Box::new(Engine::new(Trace::default())),
            Box::new(Paint(Trace::default())),
            tick(origin, 0, 0).into(),
        )
        .unwrap();
    runner.frame(tick(origin, 1, 16)).unwrap();
    assert_ne!(
        *sink.notes.lock().unwrap() & oxreact_journal::tap_flags::EMBEDDED_DOCUMENTS,
        0
    );
    assert!(sink.batches.lock().unwrap().iter().all(|(id, ..)| *id == 0));
}
