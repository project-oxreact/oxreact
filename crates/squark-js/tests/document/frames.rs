// SPDX-License-Identifier: MIT

use super::*;
use squark_js::document::ChildDocumentServices;

#[test]
fn packed_and_nested_blank_frames_have_live_related_windows() {
    support::initialize_v8();
    let origin = Instant::now();
    let packed = fixture_with_elements(
        &[(
            ScriptKind::InlineClassic,
            "globalThis.atStartup = frames[0]?.document.body.localName",
            URL,
        )],
        None,
        &["iframe"],
    );
    let builds = Cell::new(0);
    let trace = Trace::default();
    let mut runner = DocumentRunner::new_with_frame_factory(
        options(origin, true),
        &packed,
        sources(|_| None),
        Box::new(Engine::new(trace.clone())),
        Box::new(Paint(trace.clone())),
        Instant::now,
        Default::default(),
        Some(Box::new(|root, quirks, base| {
            assert_eq!(
                (root, quirks, base.as_str()),
                (ROOT, QuirksMode::Quirks, URL)
            );
            builds.set(builds.get() + 1);
            Ok(ChildDocumentServices {
                engine: Box::new(Engine::new(trace.clone())),
                painter: Box::new(Paint(trace.clone())),
            })
        })),
    )
    .unwrap();
    assert_eq!(runner.eval("atStartup").unwrap(), r#""body""#);
    assert_eq!(
        runner
            .eval(
                r#"
        const owner = document.createElement('iframe');
        owner.name = 'preview';
        let loads = 0;
        owner.onload = () => { loads += owner.contentDocument.readyState === 'complete' };
        document.body.appendChild(owner);
        const win = owner.contentWindow, doc = owner.contentDocument;
        const nested = doc.body.appendChild(doc.createElement('iframe'));
        win.setTimeout(() => parent.leaked = true, 0);
        [loads, length, frames === window, frames[1] === preview, doc === win.document,
         win.parent === window, win.top === top, win.frameElement === owner,
         doc.defaultView === win, win.Document !== Document, doc instanceof win.Document,
         nested.contentWindow.parent === win, nested.contentWindow.top === window,
         doc.URL, win.location.href, doc.baseURI, doc.doctype, doc.compatMode]
    "#
            )
            .unwrap(),
        r#"[1,2,true,true,true,true,true,true,true,true,true,true,true,"about:blank","about:blank","http://squark.invalid/index.html",null,"BackCompat"]"#
    );
    assert_eq!(
        runner
            .eval("win.eval('const notify = () => parent.leaked = true; Promise.resolve().then(notify)'); owner.remove(); [length,owner.contentWindow,typeof preview]")
            .unwrap(),
        r#"[1,null,"undefined"]"#
    );
    assert_eq!(
        runner
            .eval("document.body.appendChild(owner); [loads,preview !== win,length]")
            .unwrap(),
        "[2,true,2]"
    );
    runner.frame(tick(origin, 1, 16)).unwrap();
    assert_eq!(runner.eval("!!window.leaked").unwrap(), "false");
    assert_eq!(builds.get(), 4);
}
