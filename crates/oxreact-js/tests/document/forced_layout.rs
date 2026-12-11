// SPDX-License-Identifier: MIT

use super::*;

/// A real pack with the real engine, so the engine's layout generation moves
/// the way it does in a run. `detect` switches the detector on.
type Resources = std::sync::mpsc::Receiver<oxreact_types::render::ResourceMessage>;

fn page(detect: bool) -> (DocumentRunner<'static>, Instant, Resources) {
    support::initialize_v8();
    let origin = Instant::now();
    // The engine borrows the pack for the life of the runner; a test leaks it.
    let pack: &'static Arc<Pack> = Box::leak(Box::new(Arc::new(
        Pack::open(&File::open(key("tests/fixtures/pack/basic.appended.bin")).unwrap()).unwrap(),
    )));
    let bytes = pack.document_bytes().unwrap().to_vec();
    let (resources, receiver) = resource_channel();
    let mailbox = Arc::new(FrameMailbox::default());
    let engine = StaticDocument::from_pack(pack, URL.parse().unwrap(), resources.clone()).unwrap();
    let painter = Painter::new(mailbox, resources);
    let sources = sources({
        let pack = Arc::clone(pack);
        move |path| {
            let asset = pack.entry(path)?;
            Some((asset.mime.into(), asset.bytes.to_vec()))
        }
    });
    let sources = if detect {
        sources.with_forced_layout_detection()
    } else {
        sources
    };
    let runner = DocumentRunner::new(
        options(origin, true),
        &bytes,
        sources,
        Box::new(engine),
        Box::new(painter),
        Instant::now,
    )
    .unwrap();
    (runner, origin, receiver)
}

const CAPTURE: &str = r#"
    globalThis.warnings = [];
    console.warn = text => warnings.push(String(text));
    globalThis.app = document.getElementById("app");
    app.getBoundingClientRect();
"#;

#[test]
fn a_read_after_a_write_warns_with_both_sites_and_a_clean_read_does_not() {
    let (mut runner, origin, _resources) = page(true);
    runner.eval(CAPTURE).unwrap();
    runner.frame(tick(origin, 1, 16)).unwrap();
    assert_eq!(
        runner
            .eval(r#"app.getBoundingClientRect(); app.getBoundingClientRect(); warnings.length"#)
            .unwrap(),
        "0",
        "reads with nothing changed are not forced"
    );
    let warning = runner
        .eval(
            r#"function resize() { app.style.width = "55px"; return app.getBoundingClientRect(); }
               resize();
               warnings.join("\n---\n")"#,
        )
        .unwrap();
    assert!(warning.contains("Forced synchronous layout"), "{warning}");
    assert!(
        warning.contains("read:") && warning.contains("after this change:"),
        "{warning}"
    );
    assert!(
        !warning.contains("oxreact-runtime:"),
        "runtime frames are hidden: {warning}"
    );
    assert_eq!(runner.eval("warnings.length").unwrap(), "1");
}

#[test]
fn a_write_the_frame_already_laid_out_is_not_blamed_on_a_later_read() {
    let (mut runner, origin, _resources) = page(true);
    runner.eval(CAPTURE).unwrap();
    runner.eval(r#"app.style.width = "60px";"#).unwrap();
    runner.frame(tick(origin, 1, 16)).unwrap();
    runner.eval(r#"app.getBoundingClientRect();"#).unwrap();
    assert_eq!(runner.eval("warnings.length").unwrap(), "0");
}

#[test]
fn without_detection_the_same_page_warns_nothing() {
    let (mut runner, _, _resources) = page(false);
    runner.eval(CAPTURE).unwrap();
    runner
        .eval(r#"app.style.width = "55px"; app.getBoundingClientRect();"#)
        .unwrap();
    assert_eq!(runner.eval("warnings.length").unwrap(), "0");
    assert_eq!(
        runner.eval("typeof globalThis.layoutGeneration").unwrap(),
        "\"undefined\""
    );
}
