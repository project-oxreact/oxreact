// SPDX-License-Identifier: MIT

use super::*;
use oxreact_js::document::ChildDocumentServices;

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
                canvas: None,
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
        r#"[1,2,true,true,true,true,true,true,true,true,true,true,true,"about:blank","about:blank","http://oxreact.invalid/index.html",null,"BackCompat"]"#
    );
    assert_eq!(
        runner.eval("win.name = '3'; const named = frames[3]; win.name = '0'; const indexed = frames[0]; win.name = 'preview'; [named === win, indexed !== win, frames[3] === undefined]").unwrap(),
        "[true,true,true]"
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

#[test]
fn navigate_frame_documents_in_parser_order_and_cancel_replaced_loads() {
    support::initialize_v8();
    let pack = domparser_tests::open_basic_pack();
    let origin = Instant::now();
    let (resources, _updates) = resource_channel();
    let painter = || Box::new(Paint(Trace::default()));
    let script = r#"
        globalThis.events = [];
        onmessage = e => globalThis.parserSource = e.source === f.contentWindow;
        globalThis.f = document.createElement('iframe');
        f.src = '/unused';
        f.srcdoc = '<!doctype html><base href="/preview/"><body><script>parent.postMessage("parser", "*"); parent.events.push(document.getElementById("later") === null); onload = () => parent.events.push("child")</script><p id=later>visible</p><script type=module src="a.js"></script>';
        f.onload = () => events.push('element');
        onload = () => events.push('parent');
        document.body.append(f);
        globalThis.proxy = f.contentWindow; globalThis.initial = proxy.document; globalThis.array = proxy.Array;
        proxy.marker = 12;
    "#;
    let assets = pack.clone();
    let root = pack.document_bytes().unwrap();
    let mut runner = DocumentRunner::new_with_frame_factory(options(origin, true), root, sources(move |path| {
        let (mime, data) = match path {
            "/assets/main.js" => ("text/javascript", script),
            "/preview/a.js" => ("text/javascript", "parent.events.push(import.meta.url,document.getElementById('later').textContent)"),
            "/served/page.html" => ("text/html", "<!doctype html><p>served</p>"),
            _ => { let asset = assets.entry(path)?; return Some((asset.mime.into(), asset.bytes.to_vec())); }
        }; Some((mime.into(), data.as_bytes().to_vec()))
    }), Box::new(StaticDocument::from_pack(&pack, URL.parse().unwrap(), resources.clone()).unwrap()),
        painter(), Instant::now, Default::default(), Some(Box::new(|root, quirks, base| Ok(ChildDocumentServices {
                canvas: None,
            engine: Box::new(StaticDocument::blank(&pack, root, quirks, base.clone(), resources.clone()).unwrap()), painter: painter(),
        })))).unwrap();
    assert_eq!(
        network_tests::await_result(&mut runner, "events.includes('parent') ? events : null"),
        r#"[true,"http://oxreact.invalid/preview/a.js","visible","child","element","parent"]"#
    );
    assert_eq!(
        network_tests::await_result(&mut runner, "globalThis.parserSource ?? null"),
        "true"
    );
    assert_eq!(runner.eval("[f.contentWindow === proxy, proxy.Array === array,proxy.marker, initial !== proxy.document, initial.defaultView,proxy.location.href,proxy.document.baseURI]").unwrap(),
        r#"[true,true,12,true,null,"about:srcdoc","http://oxreact.invalid/preview/"]"#);
    assert_eq!(
        runner.eval("let reported; proxy.onerror = message => { reported = message; return true }; proxy.reportError(new Error('after navigation')); reported").unwrap(),
        r#""Uncaught Error: after navigation""#
    );
    runner.eval("f.src = '/served/page.html'; f.removeAttribute('srcdoc'); f.srcdoc = 'superseded'; f.removeAttribute('srcdoc')").unwrap();
    network_tests::await_result(&mut runner, "events.length > 6 ? true : null");
    assert_eq!(runner.eval("[f.contentWindow === proxy,proxy.Array !== array,typeof proxy.marker,proxy.document.body.textContent,proxy.location.href,events.slice(6)]").unwrap(),
        r#"[true,true,"undefined","served","http://oxreact.invalid/served/page.html",["element"]]"#);
    runner
        .eval("f.setAttribute('sandbox',''); f.srcdoc = '<script>parent.leak = true</script>'")
        .unwrap();
    runner.frame(tick(origin, 15, 240)).unwrap();
    assert_eq!(
        runner
            .eval("[f.contentDocument, !!window.leak, f.contentWindow === proxy]")
            .unwrap(),
        "[null,false,true]"
    );
    runner
        .eval(
            "f.removeAttribute('sandbox'); f.removeAttribute('srcdoc'); f.removeAttribute('src');",
        )
        .unwrap();
    assert_eq!(
        network_tests::await_result(&mut runner, "f.contentDocument?.URL"),
        r#""about:blank""#
    );
}

#[test]
fn dev_frame_redirects_stay_on_the_app_origin_and_removal_cancels_load() {
    support::initialize_v8();
    let vite = network_tests::Vite::start();
    let server = vite.origin();
    let pack = domparser_tests::open_basic_pack();
    let (resources, _updates) = resource_channel();
    let mut options = options(Instant::now(), true);
    options.url = format!("{server}/");
    let engine =
        StaticDocument::from_pack(&pack, options.url.parse().unwrap(), resources.clone()).unwrap();
    let painter = || Box::new(Paint(Trace::default()));
    let mut runner = DocumentRunner::new_with_frame_factory(
        options,
        pack.document_bytes().unwrap(),
        sources(|path| (path == "/assets/main.js").then(|| ("text/javascript".into(), vec![])))
            .with_dev_server(),
        Box::new(engine),
        painter(),
        Instant::now,
        Default::default(),
        Some(Box::new(|root, quirks, base| {
            Ok(ChildDocumentServices {
                canvas: None,
                engine: Box::new(
                    StaticDocument::blank(&pack, root, quirks, base.clone(), resources.clone())
                        .unwrap(),
                ),
                painter: painter(),
            })
        })),
    )
    .unwrap();
    runner.eval("var frame = document.createElement('iframe'), n = 0; frame.onload = () => n++; frame.src='/frame-redirect'; document.body.append(frame); void 0").unwrap();
    assert_eq!(
        network_tests::await_result(
            &mut runner,
            "n ? [frame.contentDocument.URL,frame.contentWindow.loadedModule] : null"
        ),
        format!(r#"["{server}/frames/preview.html","{server}/frames/module.js"]"#)
    );
    for src in ["/redirect-blocked", "/echo", "https://external.invalid/"] {
        runner.eval(&format!("n=0;frame.src='{src}'")).unwrap();
        assert_eq!(
            network_tests::await_result(
                &mut runner,
                "n ? [n,frame.contentDocument,(() => { try { frame.contentWindow.document; return false; } catch { return true; } })()] : null"
            ),
            "[1,null,true]"
        );
    }
    runner.eval("globalThis.attempts=null;fetch('/attempts').then(r=>r.text()).then(v=>attempts=v); frame.onload=()=>{n++;frame.remove()}; frame.srcdoc='<p>done</p>'; void 0").unwrap();
    assert_eq!(
        network_tests::await_result(
            &mut runner,
            "n === 2 && !frame.isConnected ? attempts : null"
        ),
        r#""0""#
    );
}

fn real_frame_runner(
    pack: &Pack,
    origin: Instant,
) -> (
    DocumentRunner<'_>,
    Arc<FrameMailbox>,
    mpsc::Receiver<oxreact_types::render::ResourceMessage>,
) {
    let (resources, updates) = resource_channel();
    let (runner, mailbox) = frame_runner_on_stream(pack, origin, resources);
    (runner, mailbox, updates)
}

fn frame_runner_on_stream(
    pack: &Pack,
    origin: Instant,
    resources: oxreact_types::render::ResourceSender,
) -> (DocumentRunner<'_>, Arc<FrameMailbox>) {
    support::initialize_v8();
    let mailbox = Arc::<FrameMailbox>::default();
    let runner = DocumentRunner::new_with_frame_factory(
        options(origin, true),
        pack.document_bytes().unwrap(),
        sources(|path| (path == "/assets/main.js").then(|| ("text/javascript".into(), vec![]))),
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
    (runner, mailbox)
}

#[test]
fn same_origin_adoption_preserves_wrappers_reactions_and_engine_ownership() {
    let pack = domparser_tests::open_basic_pack();
    let origin = Instant::now();
    let (mut runner, _mailbox, _updates) = real_frame_runner(&pack, origin);
    assert_eq!(runner.eval(r#"
        const childWindow = document.body.appendChild(document.createElement('iframe')).contentWindow;
        const child = childWindow.document, reactions = [];
        class Preview extends HTMLElement {
          connectedCallback() { reactions.push('connected'); }
          disconnectedCallback() { reactions.push('disconnected'); }
          adoptedCallback(from, to) { reactions.push(from === document && to === child ? 'out' : 'back'); }
        }
        customElements.define('x-preview', Preview);
        const preview = document.createElement('x-preview');
        preview.id = 'preview-node';
        const input = preview.appendChild(document.createElement('input'));
        input.value = 'updated';
        document.body.append(preview);
        const original = document.querySelector('#preview-node');
        const copy = child.importNode(preview, true);
        let eventCheck = false;
        preview.addEventListener('ping', e => { eventCheck = e instanceof childWindow.Event && e.target === preview; });
        const adopted = child.adoptNode(preview);
        child.body.append(adopted);
        adopted.dispatchEvent(new childWindow.Event('ping', {bubbles:true}));
        [original === adopted, adopted instanceof Preview, !(adopted instanceof childWindow.HTMLElement),
         child.querySelector('#preview-node') === preview, document.querySelector('#preview-node') === null,
         input.ownerDocument === child, input.isConnected, copy instanceof childWindow.HTMLElement,
         copy.firstChild.value, eventCheck, reactions]
    "#).unwrap(), r#"[true,true,true,true,true,true,true,true,"updated",true,["connected","disconnected","out","connected"]]"#);
    assert_eq!(runner.eval("document.body.appendChild(preview); [child.querySelector('#preview-node') === null,document.querySelector('#preview-node') === preview,input.value,reactions.slice(4)]").unwrap(),
        r#"[true,true,"updated",["disconnected","back","connected"]]"#);
    runner.frame(tick(origin, 1, 16)).unwrap();
}

#[test]
fn child_layout_reads_flush_resized_ancestors_in_the_same_task() {
    let pack = domparser_tests::open_basic_pack();
    let origin = Instant::now();
    let (mut runner, _mailbox, _updates) = real_frame_runner(&pack, origin);
    assert_eq!(
        runner
            .eval(
                r#"
        const owner = document.createElement('iframe');
        owner.style.cssText = 'width:200px;height:90px;border:4px solid;padding:6px';
        const child = document.body.appendChild(owner).contentWindow;
        const box = child.document.createElement('div');
        box.style.cssText = 'position:fixed;right:0;bottom:0;width:25%;height:20px';
        child.document.body.append(box);
        const list = child.matchMedia('(min-width: 150px)');
        const measure = () => {
          const r = box.getBoundingClientRect();
          return [child.innerWidth, child.innerHeight, list.matches,r.x,r.y,r.width,r.height];
        };
        const before = measure();
        owner.style.width = '100px';
        [before, measure()]
    "#
            )
            .unwrap(),
        "[[200,90,true,150,70,50,20],[100,90,false,75,70,25,20]]"
    );
    assert_eq!(
        runner
            .eval(
                r#"
        const nested = child.document.createElement('iframe');
        nested.style.cssText = 'position:fixed;top:0;width:50%;height:20px;border:0';
        child.document.body.append(nested);
        owner.style.width = '180px';
        const sized = nested.contentWindow.innerWidth;
        owner.style.display = 'none';
        [sized,child.innerWidth,child.innerHeight,list.matches]
    "#
            )
            .unwrap(),
        "[90,0,0,false]"
    );
    runner.frame(tick(origin, 1, 16)).unwrap();
}

#[test]
fn related_realms_clone_into_the_receiver_and_reject_foreign_dom_objects() {
    let pack = domparser_tests::open_basic_pack();
    let (mut runner, _mailbox, _updates) = real_frame_runner(&pack, Instant::now());
    assert_eq!(runner.eval(r#"
        const owner = document.body.appendChild(document.createElement('iframe'));
        const child = owner.contentWindow, foreign = child.document.body;
        const source = new Uint8Array([4,6]);
        const received = child.structuredClone({source}, {transfer: [source.buffer]});
        const cloneError = () => { try { structuredClone(foreign); } catch (e) { return e.name; } };
        const live = cloneError();
        const correct = received instanceof child.Object && received.source instanceof child.Uint8Array;
        owner.remove();
        [correct,received.source[1],source.byteLength,live,cloneError()]
    "#).unwrap(), r#"[true,6,0,"DataCloneError","DataCloneError"]"#);
}

#[test]
fn attached_and_navigated_frames_share_the_window_session() {
    let pack = domparser_tests::open_basic_pack();
    let (mut runner, _mailbox, _updates) = real_frame_runner(&pack, Instant::now());
    assert_eq!(
        runner
            .eval(
                r#"
        const first = document.body.appendChild(document.createElement('iframe'));
        const second = document.body.appendChild(document.createElement('iframe'));
        const observed = [];
        onstorage = e => observed.push([e.key, e.newValue, e.storageArea === sessionStorage]);
        sessionStorage.setItem('preview', 'root');
        const initial = first.contentWindow.sessionStorage.preview;
        second.contentWindow.sessionStorage.setItem('preview', 'sibling');
        first.srcdoc = '<script>window.seen=sessionStorage.preview</script>';
        [initial, sessionStorage.preview]
    "#
            )
            .unwrap(),
        r#"["root","sibling"]"#
    );
    assert_eq!(
        network_tests::await_result(
            &mut runner,
            "first.contentWindow.seen && observed.length ? [first.contentWindow.seen,observed] : null"
        ),
        r#"["sibling",[["preview","sibling",true]]]"#
    );
}

#[test]
fn scroll_echo_reaches_only_the_addressed_frame_generation() {
    use oxreact_types::DocumentId;
    let pack = domparser_tests::open_basic_pack();
    let (mut runner, _mailbox, _updates) = real_frame_runner(&pack, Instant::now());
    runner
        .eval(
            r#"
        const make = () => {
            const frame = document.body.appendChild(document.createElement('iframe'));
            frame.contentDocument.body.style.height = '2000px';
            return frame;
        };
        const left = make(), right = make();
        [left.contentDocument.body.offsetHeight, right.contentDocument.body.offsetHeight];
    "#,
        )
        .unwrap();
    let sample = |doc, y| ScrollOffset {
        owner: DocumentId(doc).node(NodeId::from_raw(1)),
        generation: 1,
        offset: Point { x: 0., y },
    };
    runner
        .scroll_sync(FrameId(1), 1, &[sample(1, 20.), sample(2, 45.)])
        .unwrap();
    assert_eq!(
        runner
            .eval("[scrollY, left.contentWindow.scrollY, right.contentWindow.scrollY]")
            .unwrap(),
        "[0,20,45]"
    );
    runner
        .eval("left.remove(); globalThis.replacement = make()")
        .unwrap();
    runner
        .scroll_sync(FrameId(2), 2, &[sample(1, 88.)])
        .unwrap();
    assert_eq!(
        runner
            .eval("[scrollY, replacement.contentWindow.scrollY, right.contentWindow.scrollY]")
            .unwrap(),
        "[0,0,45]"
    );
}

#[test]
fn a_child_only_change_and_removal_reach_one_window_mailbox() {
    use oxreact_paint::{Damage, HitSnapshot, hit_test};
    use oxreact_types::DocumentId;
    let pack = domparser_tests::open_basic_pack();
    let origin = Instant::now();
    let (mut runner, mailbox, _updates) = real_frame_runner(&pack, origin);
    runner.eval(r#"
        document.body.innerHTML = '';
        const f = document.body.appendChild(document.createElement('iframe'));
        f.style.cssText = 'position:absolute;left:20px;top:30px;width:100px;height:80px;border:0';
        const d = f.contentDocument;
        const block = d.body.appendChild(d.createElement('div'));
        block.style.cssText = 'position:fixed;left:5px;top:5px;width:40px;height:30px;background:red';
    "#).unwrap();
    runner.frame(tick(origin, 1, 16)).unwrap();
    let first = mailbox.take_latest().unwrap();
    assert_eq!(first.id, FrameId(1));
    let point = Point { x: 40., y: 50. };
    let hit = hit_test(&HitSnapshot::new(&first), point).unwrap();
    assert_ne!(hit.document, DocumentId::ROOT);
    assert_eq!(hit.local, Point { x: 20., y: 20. });
    assert_eq!(
        runner
            .eval("[document.elementFromPoint(40,50)===f, d.elementFromPoint(20,20)===block]")
            .unwrap(),
        "[true,true]"
    );
    runner.eval("block.style.backgroundColor='blue'").unwrap();
    runner.frame(tick(origin, 2, 32)).unwrap();
    let changed = mailbox.take_latest().unwrap();
    assert_eq!(changed.id, FrameId(2));
    assert!(
        matches!(&changed.frame.damage, Damage::Rects {base,rects} if *base == first.id && !rects.is_empty() && rects.iter().all(|rect| rect.contains(point)))
    );
    runner.frame(tick(origin, 3, 48)).unwrap();
    let same = mailbox.take_latest().unwrap();
    assert!(Arc::ptr_eq(
        &same.frame.display_list,
        &changed.frame.display_list
    ));
    runner.eval("f.remove()").unwrap();
    runner.frame(tick(origin, 4, 64)).unwrap();
    let removed = mailbox.take_latest().unwrap();
    assert_eq!(removed.id, FrameId(4));
    assert!(
        removed
            .frame
            .display_list
            .iter()
            .all(|i| i.document == DocumentId::ROOT)
    );
    assert!(
        hit_test(&HitSnapshot::new(&removed), point)
            .is_none_or(|item| item.document == DocumentId::ROOT)
    );
}

#[test]
fn a_child_observer_can_resize_a_sibling_and_replace_its_own_frame_before_commit() {
    use oxreact_paint::{HitSnapshot, hit_test};
    let pack = domparser_tests::open_basic_pack();
    let origin = Instant::now();
    let (mut runner, mailbox, _updates) = real_frame_runner(&pack, origin);
    runner.eval(r#"
        document.body.innerHTML = '';
        const make = (left) => {
            const f = document.body.appendChild(document.createElement('iframe'));
            f.style.cssText = 'border:0;position:absolute;top:0;left:'+left+'px;width:40px;height:60px';
            const b = f.contentDocument.body;
            b.style.cssText = 'margin:0;height:60px;background:red';
            return f;
        };
        const earlier = make(0), later = make(150);
        const first = earlier.contentWindow, second = later.contentWindow;
        const events = [];
        new second.ResizeObserver(() => {
            events.push('resize');
            earlier.style.width = '110px';
            later.remove();
            globalThis.replacement = make(190);
        }).observe(second.document.body);
        first.requestAnimationFrame(() => events.push('raf'));
    "#).unwrap();
    runner.frame(tick(origin, 1, 16)).unwrap();
    let presented = mailbox.take_latest().unwrap();
    let snapshot = HitSnapshot::new(&presented);
    let hit = |x| hit_test(&snapshot, Point { x, y: 20. }).map(|hit| hit.document);
    assert_eq!(hit(100.), Some(oxreact_types::DocumentId(1)));
    assert_eq!(hit(200.), Some(oxreact_types::DocumentId(3)));
    assert_ne!(hit(155.), Some(oxreact_types::DocumentId(2)));
    assert_eq!(
        runner
            .eval("[events,first.innerWidth,replacement.contentWindow.innerWidth]")
            .unwrap(),
        r#"[["raf","resize"],110,40]"#
    );
    runner.eval("earlier.style.display = 'none'").unwrap();
    runner.frame(tick(origin, 2, 32)).unwrap();
    assert_eq!(runner.eval("first.innerWidth").unwrap(), "0");
    let hidden = mailbox.take_latest().unwrap();
    assert!(
        hidden
            .frame
            .display_list
            .iter()
            .all(|item| item.document != oxreact_types::DocumentId(1))
    );
}

#[test]
fn child_intersection_observers_use_outer_clips_only_for_an_implicit_root() {
    let pack = domparser_tests::open_basic_pack();
    let origin = Instant::now();
    let (mut runner, _mailbox, _updates) = real_frame_runner(&pack, origin);
    runner.eval(r#"
        document.body.innerHTML = '';
        document.documentElement.style.overflow = 'hidden';
        const clip = document.body.appendChild(document.createElement('div'));
        clip.style.cssText = 'position:absolute;left:40px;top:20px;width:70px;height:90px;overflow:hidden';
        const f = clip.appendChild(document.createElement('iframe'));
        f.style.cssText = 'border:0;width:100px;height:80px;transform-origin:0 0;transform:scale(2);display:block';
        const w = f.contentWindow,d = w.document;
        d.documentElement.style.overflow = 'hidden';
        const t = d.body.appendChild(d.createElement('div'));
        t.style.cssText = 'position:absolute;left:0;top:0;width:100px;height:80px';
        function create(root) {
            const observer = new w.IntersectionObserver(() => {}, {root});
            observer.observe(t);
            return observer;
        }
        const implicit = create(null), explicit = create(d);
        const read = o => o.takeRecords().map(e => [e.isIntersecting,
            e.intersectionRect.width, e.intersectionRect.height, e.rootBounds.width, e.rootBounds.height]);
    "#).unwrap();
    runner.frame(tick(origin, 1, 16)).unwrap();
    assert_eq!(
        runner.eval("[read(implicit),read(explicit)]").unwrap(),
        "[[[true,35,45,320,240]],[[true,100,80,100,80]]]"
    );
    runner.eval("clip.style.left='400px'").unwrap();
    runner.frame(tick(origin, 2, 32)).unwrap();
    assert_eq!(
        runner.eval("[read(implicit),read(explicit)]").unwrap(),
        "[[[false,0,0,320,240]],[]]"
    );
    runner.eval(r#"
        clip.style.cssText = 'position:absolute;left:130px;top:20px;width:60px;height:60px;overflow:hidden;transform-origin:0 0;transform:rotate(45deg)';
        f.style.transform = 'none';
    "#).unwrap();
    runner.frame(tick(origin, 3, 48)).unwrap();
    assert_eq!(runner.eval("implicit.takeRecords().map(e => [e.intersectionRect.x,e.intersectionRect.y,e.intersectionRect.width,e.intersectionRect.height,e.intersectionRatio].map(Math.round))").unwrap(),"[[-30,-30,120,120,1]]");
}

#[test]
fn posted_messages_use_the_entered_window_and_the_receivers_realm() {
    let pack = domparser_tests::open_basic_pack();
    let (mut runner, _, _) = real_frame_runner(&pack, Instant::now());
    assert_eq!(runner.eval(r#"
        const make = () => document.body.appendChild(document.createElement('iframe'));
        const a = make().contentWindow, b = make().contentWindow;
        const events = [];
        a.Function("onmessage = e => parent.eventsFromA.push([e.data,e.source===parent.frames[1]])")();
        globalThis.eventsFromA = events;
        b.Function(`onmessage = e => {
          parent.eventsFromA.push([e.data.tag,e.source===parent.frames[0],e.source===parent,
              e.origin===origin,e.isTrusted,e.data instanceof Object,e.data.bytes[0]]);
          if(e.data.tag==='own') e.source.postMessage('reply');
        }`)();
        a.Function(`globalThis.send = tag => {
          const bytes = new Uint8Array([17]);
          parent.frames[1].postMessage({tag, bytes}, {transfer:[bytes.buffer]});
          if (bytes.byteLength) throw Error('transfer did not detach');
        }; setTimeout(()=>send('own'),0)`)();
        a.send('nested');
        const bytes = new ArrayBuffer(4);
        b.postMessage('skip','https://elsewhere.test',[bytes]);
        function error(fn) { try { fn(); } catch(e) { return e.name; } }
        [events.length, bytes.byteLength, error(()=>b.postMessage(0,'bad url')),
         error(()=>b.postMessage(()=>0)), error(()=>b.postMessage.call({},0))]
    "#).unwrap(), r#"[0,0,"SyntaxError","DataCloneError","TypeError"]"#);
    let result = network_tests::await_result(
        &mut runner,
        "events.length >= 3 ? events.slice().sort((a,b)=>a[0].localeCompare(b[0])) : null",
    );
    assert_eq!(
        result,
        r#"[["nested",false,true,true,true,true,17],["own",true,false,true,true,true,17],["reply",true]]"#
    );
}

#[test]
fn retired_receivers_drop_messages_already_queued_or_being_cloned() {
    let pack = domparser_tests::open_basic_pack();
    let (mut runner, _, _) = real_frame_runner(&pack, Instant::now());
    runner
        .eval(
            r#"
        globalThis.seen = [];
        const make = () => {
          const f = document.body.appendChild(document.createElement('iframe'));
          f.contentWindow.onmessage = e => seen.push(e.data);
          return f;
        };
        const first = make(), second = make();
        first.contentWindow.postMessage('queued'); first.remove();
        second.contentWindow.postMessage({get x(){ second.remove(); return 1; }});
        const live = make();
        queueMicrotask(() => seen.push('microtask'));
        live.contentWindow.postMessage('live');
    "#,
        )
        .unwrap();
    assert_eq!(
        network_tests::await_result(&mut runner, "seen.includes('live') ? seen : null"),
        r#"["microtask","live"]"#
    );
}

#[test]
fn addressed_wheels_use_the_presented_document_generation() {
    use oxreact_types::{
        DocumentId,
        host::{DeltaMode, Input, InputTask},
    };
    let pack = domparser_tests::open_basic_pack();
    let now = Instant::now();
    let (mut runner, mailbox, _updates) = real_frame_runner(&pack, now);
    runner.eval(r#"
        const make = left => {
          const f = document.body.appendChild(document.createElement('iframe'));
          f.style.cssText = 'position:absolute;top:0;border:0;width:50px;height:60px;left:'+left+'px';
          f.contentDocument.body.style.cssText = 'margin:0;height:60px;background:red';
          return f;
        };
        const a = make(0), b = make(100);
        const log = [];
        for (const [name,w] of [['root',window],['a',a.contentWindow],['b',b.contentWindow]])
          w.addEventListener('wheel', e=>{ log.push(name); if(name==='a') e.preventDefault(); }, {passive:false});
    "#).unwrap();
    runner.frame(tick(now, 1, 16)).unwrap();
    let snapshot = oxreact_paint::HitSnapshot::new(&mailbox.take_latest().unwrap());
    let task = |x| {
        let css = Point { x, y: 20. };
        let hit = oxreact_paint::hit_test(&snapshot, css).unwrap();
        InputTask {
            document: hit.document,
            target: hit.target,
            request: 2,
            related: NodeId::NONE,
            time: now,
            modifiers: Default::default(),
            input: Input::Wheel {
                css: hit.local,
                delta: [0., 1., 0.],
                mode: DeltaMode::Pixel,
            },
        }
    };
    let a = task(20.);
    let b = task(120.);
    assert_ne!(a.document, DocumentId::ROOT);
    assert_ne!(a.document, b.document);
    assert_eq!(a.target, b.target);
    assert!(runner.input(&a).unwrap().default_prevented);
    assert!(!runner.input(&b).unwrap().default_prevented);
    runner.eval("b.contentWindow.addEventListener('wheel', () => b.remove(), {once:true}); a.remove(); make(0)").unwrap();
    assert!(runner.input(&a).unwrap().default_prevented);
    assert!(runner.input(&b).unwrap().default_prevented);
    assert_eq!(runner.eval("log").unwrap(), r#"["a","b","b"]"#);
}

#[test]
fn presented_pointer_capture_and_samples_follow_a_scaled_scrolled_nested_frame() {
    use oxreact_types::host::{Input, InputTask, PointerKind, PointerType};
    let now = Instant::now();
    let pack = domparser_tests::open_basic_pack();
    let (mut runner, mailbox, _updates) = real_frame_runner(&pack, now);
    runner.eval(r#"
        const frame = (doc,style) => {
          const f = doc.body.appendChild(doc.createElement('iframe'));
          f.style.cssText = 'border:0;position:absolute;'+style;
          return f;
        };
        const outer = frame(document,'left:20px;top:10px;width:60px;height:50px;transform:scale(2);transform-origin:0 0');
        const d = outer.contentDocument;
        d.body.style.cssText = 'margin:0;height:200px';
        const inner = frame(d,'left:5px;top:50px;width:40px;height:40px');
        outer.contentWindow.scrollTo(0,40);
        const target = inner.contentDocument.body;
        target.style.cssText = 'margin:0;height:40px;background:red;white-space:pre;font:16px/24px monospace';
        target.append('abcdefghijklmnopqr');
        // Derive the expected offsets from this machine's glyph advances.
        const offsetAt = x => {
          const r = inner.contentDocument.createRange();
          for (let i=0;i<target.firstChild.length;i++) {
            r.setStart(target.firstChild,i); r.setEnd(target.firstChild,i+1);
            const bounds = r.getBoundingClientRect();
            if (x < bounds.left + bounds.width/2) return i;
          }
          return target.firstChild.length;
        };
        globalThis.trace = [];
        target.onpointerdown = e => { target.setPointerCapture(e.pointerId); trace.push(['down',e.clientX,e.screenX]); };
        target.onpointermove = e => trace.push(['move',e.clientX,e.screenX,e.getCoalescedEvents().map(s=>[s.clientX,s.screenX])]);
        target.onpointerup = e => {
          const s = inner.contentDocument.getSelection();
          trace.push(['up',e.clientX,e.screenX,s.anchorNode===target.firstChild && s.anchorOffset===offsetAt(5),
            s.focusNode===target.firstChild && s.focusOffset===offsetAt(84)]);
        };
        target.addEventListener('lostpointercapture',()=>trace.push(['lost']));
    "#).unwrap();
    runner.frame(tick(now, 1, 16)).unwrap();
    let snapshot = Arc::new(oxreact_paint::HitSnapshot::new(
        &mailbox.take_latest().unwrap(),
    ));
    let (send, receive) = mpsc::channel();
    for (i, (kind, x)) in [
        (PointerKind::Down, 40.),
        (PointerKind::Move, 190.),
        (PointerKind::Move, 198.),
        (PointerKind::Up, 200.),
    ]
    .into_iter()
    .enumerate()
    {
        let css = Point { x, y: 40. };
        let hit = oxreact_paint::hit_test(&snapshot, css);
        let address = hit.map_or(oxreact_types::DocumentId::ROOT.node(NodeId::NONE), |h| {
            h.document.node(h.target)
        });
        if i == 0 {
            assert_eq!(address.document, oxreact_types::DocumentId(2));
        }
        send.send(DocumentTask::Input {
            coordinates: Some(snapshot.clone()),
            reply: None,
            task: InputTask {
                document: address.document,
                target: address.node,
                related: NodeId::NONE,
                request: i as u32 + 1,
                time: now + Duration::from_millis(i as u64),
                modifiers: Default::default(),
                input: Input::Pointer {
                    kind,
                    boundary_update: false,
                    scrollbar: false,
                    click_count: None,
                    id: 1,
                    device: PointerType::Mouse,
                    primary: true,
                    css,
                    pressure: 0.5,
                    button: if kind == PointerKind::Move { -1 } else { 0 },
                    buttons: u16::from(kind != PointerKind::Up),
                    samples: Box::default(),
                },
            },
        })
        .unwrap();
    }
    let (reply, result) = mpsc::channel();
    send.send(DocumentTask::Eval {
        script: "trace".into(),
        reply,
    })
    .unwrap();
    drop(send);
    runner.run(receive, |_| {}).unwrap();
    assert_eq!(
        result.try_recv().unwrap().unwrap(),
        r#"[["down",5,40],["move",84,198,[[80,190]]],["up",85,200,true,true],["lost"]]"#
    );
}

#[test]
fn frame_ime_area_projects_to_window_css_before_device_scaling() {
    let now = Instant::now();
    let pack = domparser_tests::open_basic_pack();
    let (mut runner, mailbox, _updates) = real_frame_runner(&pack, now);
    runner.eval(r#"
        const f = document.body.appendChild(document.createElement('iframe'));
        f.style.cssText = 'border:0;position:absolute;left:25px;top:20px;width:100px;height:50px;transform-origin:0 0;transform:scale(1.5)';
        const field = f.contentDocument.body.appendChild(f.contentDocument.createElement('input'));
        field.style.cssText = 'width:60px';
        field.value = 'abc'; field.focus(); field.setSelectionRange(2,2);
    "#).unwrap();
    let mut t = tick(now, 1, 16);
    t.viewport.scale = 2.;
    t.viewport.device = [640, 480];
    runner.frame(t).unwrap();
    let first = mailbox.take_latest().unwrap();
    let (document, target) = first.frame.ime_area.unwrap();
    let local = target.rect();
    assert_ne!(document, oxreact_types::DocumentId::ROOT);
    let rect = first.frame.window_ime_area().unwrap();
    assert_eq!(rect.origin.x, 25. + 1.5 * local.origin.x);
    assert_eq!(rect.origin.y, 20. + 1.5 * local.origin.y);
    assert!((rect.size.height - local.size.height * 1.5).abs() < 0.01);
    // Clock transitions change just the child caret. Its candidate window
    // stays at the same transformed point, including during the off phase.
    t.sequence += 1;
    t.vsync += Duration::from_millis(500);
    runner.frame(t).unwrap();
    let off = mailbox.take_latest().unwrap();
    assert_eq!(off.frame.window_ime_area(), Some(rect));
    assert_eq!(
        off.frame.display_list.len() + 1,
        first.frame.display_list.len()
    );
    assert!(
        matches!(&off.frame.damage, oxreact_paint::Damage::Rects { rects, .. } if !rects.is_empty())
    );
    runner.window_state(false, true).unwrap();
    t.sequence += 1;
    runner.frame(t).unwrap();
    let inactive = mailbox.take_latest().unwrap();
    assert!(inactive.frame.ime_area.is_none());
    assert_eq!(inactive.frame.display_list, off.frame.display_list);
    runner.window_state(true, true).unwrap();
    t.sequence += 1;
    runner.frame(t).unwrap();
    let active = mailbox.take_latest().unwrap();
    assert_eq!(active.frame.window_ime_area(), Some(rect));
    assert_eq!(active.frame.display_list, first.frame.display_list);
    runner.eval("f.style.display='none'").unwrap();
    t.sequence += 1;
    runner.frame(t).unwrap();
    assert!(
        mailbox
            .take_latest()
            .unwrap()
            .frame
            .window_ime_area()
            .is_none()
    );
}

#[test]
fn tab_key_and_composition_follow_the_deepest_focused_document() {
    use oxreact_types::{
        DocumentId,
        host::{ImeKind, Input, InputTask, KeyKind, Modifiers},
    };
    let now = Instant::now();
    let pack = domparser_tests::open_basic_pack();
    let (mut runner, _mailbox, _updates) = real_frame_runner(&pack, now);
    runner.eval(r#"
        document.body.innerHTML='<input id="before"><iframe></iframe><input id="after">';
        const frame=document.querySelector('iframe'), a=frame.contentDocument;
        a.body.innerHTML='<iframe></iframe>';
        const inner=a.querySelector('iframe'), b=inner.contentDocument;
        b.body.innerHTML='<input id="field">';
        const field=b.querySelector('input');
        globalThis.trace=[];
        b.defaultView.addEventListener('blur',()=>trace.push('blur'));
        b.defaultView.addEventListener('focus',()=>trace.push('focus'));
        b.addEventListener('keydown',e=>{ if(e.ctrlKey && e.key==='s') { trace.push('save'); e.preventDefault() } });
        field.addEventListener('compositionend',e=>trace.push(e.data));
        globalThis.where=()=>[document.activeElement.id || document.activeElement.localName,
            a.activeElement?.localName,b.activeElement?.id,a.hasFocus(),b.hasFocus()];
        document.querySelector('#before').focus();
    "#).unwrap();
    let task = |input, modifiers| InputTask {
        document: DocumentId::ROOT,
        request: 1,
        target: NodeId::NONE,
        related: NodeId::NONE,
        time: now,
        modifiers,
        input,
    };
    let key = |key: &str, code: &str, shift, ctrl| {
        task(
            Input::Key {
                kind: KeyKind::Down,
                key: key.into(),
                code: code.into(),
                location: 0,
                repeat: false,
                composing: false,
            },
            Modifiers {
                shift,
                ctrl,
                ..Default::default()
            },
        )
    };
    let tab = key("Tab", "Tab", false, false);
    runner.input(&tab).unwrap();
    assert_eq!(
        runner.eval("where()").unwrap(),
        r#"["iframe","iframe","field",true,true]"#
    );
    assert!(
        runner
            .input(&key("s", "KeyS", false, true))
            .unwrap()
            .default_prevented
    );
    for (kind, text) in [
        (ImeKind::Start, ""),
        (ImeKind::Update, "日"),
        (ImeKind::Commit, "日本"),
    ] {
        runner
            .input(&task(
                Input::Ime {
                    kind,
                    text: text.into(),
                    selection_utf16: None,
                },
                Default::default(),
            ))
            .unwrap();
    }
    assert_eq!(runner.eval("field.value").unwrap(), r#""日本""#);
    runner.window_state(false, false).unwrap();
    assert_eq!(
        runner.eval("[where(),b.hidden,trace.slice(-1)]").unwrap(),
        r#"[["iframe","iframe","field",false,false],true,["blur"]]"#
    );
    runner.window_state(true, true).unwrap();
    runner.input(&tab).unwrap();
    assert_eq!(
        runner.eval("where()").unwrap(),
        r#"["after","body","",false,false]"#
    );
    runner.input(&key("Tab", "Tab", true, false)).unwrap();
    assert_eq!(
        runner.eval("where()").unwrap(),
        r#"["iframe","iframe","field",true,true]"#
    );
    runner
        .eval("document.querySelector('#before').focus(); document.querySelector('#before').addEventListener('blur', () => frame.remove(), {once:true}); field.focus()")
        .unwrap();
    assert_eq!(runner.eval("frame.isConnected").unwrap(), "false");
    runner
        .eval("document.querySelector('#before').focus()")
        .unwrap();
    runner.input(&key("x", "KeyX", false, false)).unwrap();
    assert_eq!(
        runner.eval("document.activeElement.value").unwrap(),
        r#""x""#
    );
}

#[test]
fn private_child_keys_preserve_app_focus_and_retired_input_is_consumed() {
    use super::input_tests::{key_task, pointer};
    use oxreact_types::host::PointerKind;

    let pack = domparser_tests::open_basic_pack();
    let now = Instant::now();
    let (resources, _updates) = resource_channel();
    let (mut runner, mailbox) = frame_runner_on_stream(&pack, now, resources.clone());
    runner
        .eval(
            r#"
        const frame = document.body.appendChild(document.createElement('iframe'));
        frame.style.cssText = 'position:absolute;left:0;top:0;width:90px;height:90px;border:0';
        const doc = frame.contentDocument;
        doc.body.style.cssText = 'margin:0;height:90px;background:red';
        const field = doc.body.appendChild(doc.createElement('input'));
        field.focus();
        let keys = [], blurs = 0, ups = 0;
        field.onblur = () => ++blurs;
        field.onkeydown = e => keys.push(e.key);
        doc.body.onpointerdown = e => doc.body.setPointerCapture(e.pointerId);
        doc.body.onpointerup = () => ++ups;
        const focusState = () => [frames.length, document.activeElement === frame,
            doc.activeElement === field, blurs, keys];
    "#,
        )
        .unwrap();
    runner.frame(tick(now, 1, 16)).unwrap();
    let app_focus = mailbox.take_latest().unwrap().frame.focus;
    assert_ne!(app_focus.active_document, oxreact_types::DocumentId::ROOT);
    let menu_page = fixture(&[(
        ScriptKind::InlineClassic,
        r#"
        document.body.appendChild(document.createElement('button')).focus();
        document.addEventListener('keydown', event => {
            sessionStorage.setItem('menu-key', event.key);
            event.preventDefault();
        });
    "#,
        URL,
    )]);
    let add_menu = |runner: &mut DocumentRunner<'_>| {
        let menu_resources = resources.child_document().unwrap();
        runner
            .add_child_document(
                URL.into(),
                &menu_page,
                sources(|_| None),
                Box::new(Engine::new(Trace::default())),
                Box::new(Painter::new(Arc::default(), menu_resources)),
                tick(now, 1, 16).into(),
            )
            .unwrap()
    };
    let menu = add_menu(&mut runner);
    let address = runner.child_document_id(menu).unwrap();
    let mut key = key_task(now, "j", "KeyJ", 1);
    key.document = address;
    key.target = NodeId::NONE;
    assert!(runner.input(&key).unwrap().default_prevented);
    assert_eq!(
        runner.eval("sessionStorage.getItem('menu-key')").unwrap(),
        r#""j""#
    );
    runner.frame(tick(now, 2, 32)).unwrap();
    assert_eq!(mailbox.take_latest().unwrap().frame.focus, app_focus);
    assert_eq!(
        runner.eval("focusState()").unwrap(),
        r#"[1,true,true,0,[]]"#
    );

    assert!(runner.remove_child_document(menu));
    let replacement = add_menu(&mut runner);
    assert_ne!(menu, replacement);
    assert_eq!(runner.child_document_id(menu), None);
    assert_ne!(runner.child_document_id(replacement).unwrap(), address);
    assert!(!runner.remove_child_document(menu));
    let mut stale_key = key_task(now, "z", "KeyZ", 2);
    stale_key.document = address;
    assert!(runner.input(&stale_key).unwrap().default_prevented);
    runner.input(&key_task(now, "k", "KeyK", 3)).unwrap();
    assert_eq!(
        runner
            .eval("[focusState(),sessionStorage.getItem('menu-key')]")
            .unwrap(),
        r#"[[1,true,true,0,["k"]],"j"]"#
    );

    runner.frame(tick(now, 3, 48)).unwrap();
    let snapshot = oxreact_paint::HitSnapshot::new(&mailbox.take_latest().unwrap());
    let hit = oxreact_paint::hit_test(&snapshot, Point { x: 10., y: 42. }).unwrap();
    assert_eq!(hit.document, app_focus.active_document);
    let mut down = pointer(now, hit.target, PointerKind::Down, 4);
    down.document = hit.document;
    runner.input(&down).unwrap();
    assert_eq!(
        runner.eval("doc.body.hasPointerCapture(1)").unwrap(),
        "true"
    );
    let mut up = pointer(now, hit.target, PointerKind::Up, 5);
    up.document = address;
    assert!(runner.input(&up).unwrap().default_prevented);
    assert_eq!(
        runner.eval("[ups,doc.body.hasPointerCapture(1)]").unwrap(),
        "[0,true]"
    );
    up.document = hit.document;
    runner.input(&up).unwrap();
    assert_eq!(runner.eval("ups").unwrap(), "1");
}

#[test]
fn an_adopted_editing_host_updates_only_the_live_child_selection() {
    let pack = domparser_tests::open_basic_pack();
    let origin = Instant::now();
    let (mut runner, _mailbox, _updates) = real_frame_runner(&pack, origin);
    assert_eq!(
        runner
            .eval(
                r#"
        const owner = document.body.appendChild(document.createElement('iframe'));
        const child = owner.contentDocument;
        const host = document.createElement('div');
        host.contentEditable = 'true';
        host.append('abc');
        child.body.appendChild(host);
        const sel = child.getSelection();
        sel.collapse(child.body, 0);
        host.focus();
        sel.collapse(host.firstChild, 2);
        host.firstChild.deleteData(0, 1);
        child.body.getBoundingClientRect();
        [sel.focusNode === host.firstChild, sel.focusOffset, getSelection().rangeCount]
    "#
            )
            .unwrap(),
        "[true,1,0]"
    );
    assert_eq!(runner.eval(r#"
        owner.remove();
        document.body.append(owner);
        [child.getSelection(), owner.contentDocument.getSelection().rangeCount, getSelection().rangeCount]
    "#).unwrap(), "[null,0,0]");
}

#[test]
fn only_the_active_sibling_document_paints_its_insertion_caret() {
    let now = Instant::now();
    let pack = domparser_tests::open_basic_pack();
    let (mut runner, mailbox, _updates) = real_frame_runner(&pack, now);
    runner
        .eval(
            r#"
        const hosts = [0,1].map(() => {
            const f = document.body.appendChild(document.createElement('iframe'));
            const d = f.contentDocument;
            const host = d.body.appendChild(d.createElement('div'));
            host.contentEditable = 'true';
            host.textContent = 'abc';
            host.style.caretColor = '#ff00ff';
            return host;
        });
        function selectHost(i) {
            const h = hosts[i]; h.focus();
            h.ownerDocument.getSelection().collapse(h.firstChild, 1);
        }
        selectHost(0);
    "#,
        )
        .unwrap();
    let sample = |runner: &mut DocumentRunner<'_>, seq, ms| {
        runner.frame(tick(now, seq, ms)).unwrap();
        let frame = mailbox.take_latest().unwrap();
        let carets = frame
            .frame
            .display_list
            .iter()
            .filter_map(|item| {
                matches!(&item.primitive, oxreact_paint::Primitive::RoundedRect { color, .. }
                if color.rgba == [1.,0.,1.,1.])
                .then_some(item.document)
            })
            .collect::<Vec<_>>();
        (frame.frame.focus.active_document, carets)
    };
    let (first, carets) = sample(&mut runner, 1, 0);
    assert_eq!(carets, [first]);
    assert!(sample(&mut runner, 2, 500).1.is_empty());
    runner.eval("const h = hosts[0], s = h.ownerDocument.getSelection(); s.collapse(h.firstChild, 2); s.collapse(h.firstChild, 1);").unwrap();
    assert_eq!(sample(&mut runner, 3, 501).1, [first]);
    runner.eval("selectHost(1)").unwrap();
    let (second, carets) = sample(&mut runner, 4, 502);
    assert_ne!(first, second);
    assert_eq!(carets, [second]);

    runner.window_state(true, false).unwrap();
    assert!(sample(&mut runner, 5, 503).1.is_empty());
    runner.window_state(true, true).unwrap();
    assert_eq!(sample(&mut runner, 6, 504).1, [second]);
    runner
        .eval("hosts[1].ownerDocument.getSelection().extend(hosts[1].firstChild, 2)")
        .unwrap();
    assert!(sample(&mut runner, 7, 505).1.is_empty());
    runner
        .eval("hosts[1].ownerDocument.defaultView.frameElement.remove()")
        .unwrap();
    assert!(sample(&mut runner, 8, 506).1.is_empty());
}

#[test]
fn iframe_drag_image_follows_offset_clip_and_scroll_and_external_drop_routes_to_child() {
    use oxreact_compositor::{Compositor, DragOverlaySlot, HitSnapshots};
    use oxreact_types::{
        DocumentId,
        host::{DropInput, FileHandle, Input, InputTask, PointerKind, PointerType},
        render::ResourceSeq,
    };

    support::initialize_v8();
    let now = Instant::now();
    let owned_pack = domparser_tests::open_basic_pack();
    let pack = &owned_pack;
    let (resources, _updates) = resource_channel();
    let mailbox = Arc::<FrameMailbox>::default();
    let hits = Arc::<HitSnapshots>::default();
    let slot = Arc::<DragOverlaySlot>::default();
    let root_painter = Painter::new(mailbox.clone(), resources.clone())
        .with_hit_snapshots(hits.clone())
        .with_drag_overlay(slot.clone());
    let child_painters = root_painter.child_painters();
    let mut compositor =
        Compositor::new(mailbox.clone(), hits.clone()).with_drag_overlay(slot.clone());
    let mut runner = DocumentRunner::new_with_frame_factory(
        options(now, true),
        pack.document_bytes().unwrap(),
        sources(|path| (path == "/assets/main.js").then(|| ("text/javascript".into(), vec![]))),
        Box::new(StaticDocument::from_pack(pack, URL.parse().unwrap(), resources.clone()).unwrap()),
        Box::new(root_painter),
        Instant::now,
        Default::default(),
        Some(Box::new(move |root, quirks, base| {
            let child_resources = resources.child_document().unwrap();
            Ok(ChildDocumentServices {
                canvas: None,
                engine: Box::new(
                    StaticDocument::blank(
                        pack,
                        root,
                        quirks,
                        base.clone(),
                        child_resources.clone(),
                    )
                    .unwrap(),
                ),
                painter: Box::new(child_painters(child_resources)),
            })
        })),
    )
    .unwrap();

    runner
        .eval(
            r#"
        document.body.innerHTML = '';
        document.body.style.cssText = 'margin:0;width:320px;height:240px';
        const parentZone = document.body.appendChild(document.createElement('div'));
        parentZone.style.cssText = 'position:absolute;left:10px;top:10px;width:50px;height:50px';
        const frame = document.body.appendChild(document.createElement('iframe'));
        frame.style.cssText = 'position:absolute;left:70px;top:40px;border:5px solid #000;padding:5px;width:160px;height:100px';
        frame.srcdoc = `<!doctype html><style>
            html, body { margin:0; padding:0; height:300px; }
            #card { position:absolute; left:10px; top:30px; width:60px; height:50px; background:#0000ff; }
            #drop { position:absolute; left:80px; top:40px; width:70px; height:60px; background:#00aa00; }
        </style>
        <div id="card" draggable="true"></div>
        <div id="drop"></div>`;
        globalThis.__frame = frame;
        globalThis.__parentDrops = [];
        globalThis.__childDrops = [];
        parentZone.addEventListener('dragenter', e => { e.preventDefault(); __parentDrops.push(['enter', Math.round(e.clientX), Math.round(e.clientY)]); });
        parentZone.addEventListener('dragover', e => { e.preventDefault(); __parentDrops.push(['over', Math.round(e.clientX), Math.round(e.clientY)]); });
        parentZone.addEventListener('drop', e => { e.preventDefault(); __parentDrops.push(['drop', Math.round(e.clientX), Math.round(e.clientY), e.dataTransfer.files[0]?.name]); });
    "#,
        )
        .unwrap();
    network_tests::await_result(
        &mut runner,
        "__frame.contentDocument?.getElementById('card') ? true : null",
    );
    runner
        .eval(
            r#"
        const w = __frame.contentWindow;
        const d = __frame.contentDocument;
        // Scroll child down by 40px: #card (layout y=30..80) becomes viewport y=-10..40 (top 10px clipped),
        // #drop (layout y=40..100) becomes viewport y=0..60.
        w.scrollTo(0, 40);
        const drop = d.getElementById('drop');
        drop.addEventListener('dragenter', e => { e.preventDefault(); parent.__childDrops.push(['enter', Math.round(e.clientX), Math.round(e.clientY)]); });
        drop.addEventListener('dragover', e => { e.preventDefault(); parent.__childDrops.push(['over', Math.round(e.clientX), Math.round(e.clientY)]); });
        drop.addEventListener('drop', e => { e.preventDefault(); parent.__childDrops.push(['drop', Math.round(e.clientX), Math.round(e.clientY), e.dataTransfer.files[0]?.name]); });
    "#,
        )
        .unwrap();

    let t = tick(now, 1, 16);
    runner.frame(t).unwrap();
    compositor
        .adopt_latest(t.viewport, ResourceSeq(u64::MAX))
        .unwrap();
    assert!(compositor.mark_presented());
    let snapshot = hits.latest().unwrap();

    // Iframe content origin in window space is (70+5+5, 40+5+5) = (80, 50).
    // #card visible rect in window space is (90..150, 50..90).
    // Press at window (105, 65) -> child viewport (25, 15).
    // Card unclipped viewport rect is (10, -10, 60, 50) -> unclipped hotspot = (15, 25);
    // top 10px clipped -> clipped drag image size 60x40, adjusted hotspot = (15, 15).
    // Drag to window (140, 85) -> drag image origin = (125, 70).
    let pointer_at = {
        let snapshot = snapshot.clone();
        move |req: u32, kind: PointerKind, x: f32, y: f32, buttons: u16| {
            let css = Point { x, y };
            let hit = oxreact_paint::hit_test(&snapshot, css).unwrap();
            DocumentTask::Input {
                coordinates: Some(snapshot.clone()),
                reply: None,
                task: InputTask {
                    document: hit.document,
                    target: hit.target,
                    related: NodeId::NONE,
                    request: req,
                    time: now + Duration::from_millis(u64::from(req)),
                    modifiers: Default::default(),
                    input: Input::Pointer {
                        kind,
                        boundary_update: false,
                        scrollbar: false,
                        click_count: None,
                        id: 1,
                        device: PointerType::Mouse,
                        primary: true,
                        css,
                        pressure: 0.5,
                        button: if kind == PointerKind::Move { -1 } else { 0 },
                        buttons,
                        samples: Box::default(),
                    },
                },
            }
        }
    };
    let drop_at = {
        let snapshot = snapshot.clone();
        move |req: u32, x: f32, y: f32, drop: DropInput| {
            let hit = oxreact_paint::hit_test(&snapshot, Point { x, y }).unwrap();
            DocumentTask::Input {
                coordinates: Some(snapshot.clone()),
                reply: None,
                task: InputTask {
                    document: hit.document,
                    target: hit.target,
                    related: NodeId::NONE,
                    request: req,
                    time: now + Duration::from_millis(u64::from(req)),
                    modifiers: Default::default(),
                    input: Input::Drop(drop),
                },
            }
        }
    };
    let sample_file = |name: &str| FileHandle {
        name: name.into(),
        mime: "text/plain".into(),
        last_modified_ms: 1000,
        bytes: Arc::from(&b"hi"[..]),
    };

    let child_hit = oxreact_paint::hit_test(&snapshot, Point { x: 185.0, y: 75.0 }).unwrap();
    assert_ne!(child_hit.document, DocumentId::ROOT);
    let parent_hit = oxreact_paint::hit_test(&snapshot, Point { x: 30.0, y: 35.0 }).unwrap();
    assert_eq!(parent_hit.document, DocumentId::ROOT);

    let slot_check = slot.clone();
    let (tx, rx) = mpsc::channel();
    tx.send(pointer_at(1, PointerKind::Down, 105.0, 65.0, 1))
        .unwrap();
    tx.send(pointer_at(2, PointerKind::Move, 140.0, 85.0, 1))
        .unwrap();
    let (mid_reply, mid_wait) = mpsc::channel();
    tx.send(DocumentTask::Eval {
        script: "true".into(),
        reply: mid_reply,
    })
    .unwrap();

    let driver = std::thread::spawn(move || {
        mid_wait.recv().unwrap().unwrap();
        let (_, overlay) = slot_check.snapshot();
        let overlay = overlay.expect("iframe drag must publish DragOverlay");
        assert_eq!(overlay.document, child_hit.document);
        assert_eq!(
            overlay.image.size,
            oxreact_types::Size {
                width: 60.0,
                height: 40.0
            }
        );
        assert_eq!(overlay.hotspot, Point { x: 15.0, y: 15.0 });
        assert_eq!(overlay.origin(), Point { x: 125.0, y: 70.0 });

        // Move drag image inside iframe.
        tx.send(pointer_at(3, PointerKind::Move, 160.0, 95.0, 1))
            .unwrap();
        let (move_reply, move_wait) = mpsc::channel();
        tx.send(DocumentTask::Eval {
            script: "true".into(),
            reply: move_reply,
        })
        .unwrap();
        move_wait.recv().unwrap().unwrap();
        let (_, moved) = slot_check.snapshot();
        assert_eq!(moved.unwrap().origin(), Point { x: 145.0, y: 80.0 });

        // Release -> overlay clears.
        tx.send(pointer_at(4, PointerKind::Up, 160.0, 95.0, 0))
            .unwrap();
        let (up_reply, up_wait) = mpsc::channel();
        tx.send(DocumentTask::Eval {
            script: "true".into(),
            reply: up_reply,
        })
        .unwrap();
        up_wait.recv().unwrap().unwrap();
        assert!(slot_check.snapshot().1.is_none());

        // External file drop over iframe (window 185,75 -> child-local 105,25).
        tx.send(drop_at(
            5,
            185.0,
            75.0,
            DropInput::Hover {
                css: Point { x: 185.0, y: 75.0 },
                mimes: Box::new(["text/plain".into()]),
            },
        ))
        .unwrap();
        tx.send(drop_at(
            6,
            185.0,
            75.0,
            DropInput::Drop {
                css: Point { x: 185.0, y: 75.0 },
                files: Box::new([sample_file("child.txt")]),
            },
        ))
        .unwrap();

        // External file drop over parent outside iframe (window 30,35 -> parent 30,35).
        tx.send(drop_at(
            7,
            30.0,
            35.0,
            DropInput::Hover {
                css: Point { x: 30.0, y: 35.0 },
                mimes: Box::new(["text/plain".into()]),
            },
        ))
        .unwrap();
        tx.send(drop_at(
            8,
            30.0,
            35.0,
            DropInput::Drop {
                css: Point { x: 30.0, y: 35.0 },
                files: Box::new([sample_file("parent.txt")]),
            },
        ))
        .unwrap();

        let (done_reply, done_wait) = mpsc::channel();
        tx.send(DocumentTask::Eval {
            script: "[__childDrops, __parentDrops]".into(),
            reply: done_reply,
        })
        .unwrap();
        let summary = done_wait.recv().unwrap().unwrap();
        tx.send(DocumentTask::Shutdown).unwrap();
        summary
    });

    runner.run(rx, |_| {}).unwrap();
    let summary = driver.join().unwrap();
    assert_eq!(
        summary,
        r#"[[["enter",80,45],["over",80,45],["drop",80,45,null],["enter",105,25],["over",105,25],["drop",105,25,"child.txt"]],[["enter",30,35],["over",30,35],["drop",30,35,"parent.txt"]]]"#
    );
}

#[test]
fn invalid_src_loads_a_readable_blank_document() {
    let pack = domparser_tests::open_basic_pack();
    let (mut runner, _mailbox, _updates) = real_frame_runner(&pack, Instant::now());
    assert_eq!(
        runner
            .eval(
                r#"
        const f = document.createElement('iframe'), invalid = 'http://:80/invalid-url';
        let loads = 0;
        f.onload = () => loads++;
        f.src = invalid;
        document.body.append(f);
        const win = f.contentWindow;
        win.marker = 42;
        [win.location.href, win.document.baseURI, loads]
    "#
            )
            .unwrap(),
        r#"["about:blank","http://oxreact.invalid/index.html",0]"#
    );
    assert_eq!(
        network_tests::await_result(
            &mut runner,
            r#"
        loads === 1 ? [win === f.contentWindow, win.marker, win.location.href, win.origin,
        win.document.baseURI, win.document.body.localName, win.document.readyState] : null
    "#
        ),
        r#"[true,42,"about:blank#blocked","http://oxreact.invalid","about:blank#blocked","body","complete"]"#
    );
    assert_eq!(runner.eval("win.document.body.appendChild(win.document.createElement('iframe')).contentDocument.baseURI").unwrap(), r#""about:blank#blocked""#);
    runner.eval("f.srcdoc = '<p>replacement</p>'").unwrap();
    network_tests::await_result(&mut runner, "loads === 2 ? true : null");
    runner.eval("f.removeAttribute('srcdoc')").unwrap();
    assert_eq!(
        network_tests::await_result(
            &mut runner,
            "loads === 3 ? [win.location.href,win.document.body.textContent] : null"
        ),
        r#"["about:blank#blocked",""]"#
    );
}

#[test]
fn parent_observer_collects_entries_from_distinct_child_engines() {
    let pack = domparser_tests::open_basic_pack();
    let origin = Instant::now();
    let (mut runner, _mailbox, _updates) = real_frame_runner(&pack, origin);
    runner.eval(r#"
        document.body.innerHTML = '';
        const targets = [0, 1].map(i => {
            const f = document.body.appendChild(document.createElement('iframe'));
            f.style.cssText = 'position:fixed;top:0;width:60px;height:60px;border:0;left:' + (i * 80) + 'px';
            const d = f.contentDocument, el = d.body.appendChild(d.createElement('div'));
            el.style.cssText = 'position:fixed;left:0;top:0;width:80px;height:20px';
            return el;
        });
        let batches = [];
        const values = entries => entries.map(e => [targets.indexOf(e.target), e.intersectionRatio,
            e.boundingClientRect.x, e.rootBounds.width, e instanceof IntersectionObserverEntry, e.time]);
        const observer = new IntersectionObserver(entries => batches.push(values(entries)), {threshold:[0,1]});
        for (const target of targets) { observer.observe(target); observer.observe(target); }
    "#).unwrap();
    runner.frame(tick(origin, 1, 16)).unwrap();
    assert_eq!(
        runner.eval("values(observer.takeRecords())").unwrap(),
        "[[0,0.75,0,320,true,16],[1,0.75,0,320,true,16]]"
    );
    runner.eval("observer.unobserve(targets[0]); for (const target of targets) target.style.width = '40px'").unwrap();
    runner.frame(tick(origin, 2, 32)).unwrap();
    runner.run_ready().unwrap();
    assert_eq!(runner.eval("batches").unwrap(), "[[[1,1,0,320,true,32]]]");
    runner
        .eval("targets[1].ownerDocument.defaultView.frameElement.remove(); observer.disconnect()")
        .unwrap();
    runner.frame(tick(origin, 3, 48)).unwrap();
    assert_eq!(runner.eval("batches.length").unwrap(), "1");
}

#[test]
fn external_drop_tracks_cross_frame_transitions_window_leave_and_mid_drag_removal() {
    use oxreact_types::{
        DocumentId,
        host::{DropInput, Input, InputTask},
    };

    let now = Instant::now();
    let pack = domparser_tests::open_basic_pack();
    let (mut runner, mailbox, _updates) = real_frame_runner(&pack, now);
    runner
        .eval(
            r#"
        document.body.innerHTML = '';
        document.body.style.cssText = 'margin:0;width:320px;height:200px';
        const parentZone = document.body.appendChild(document.createElement('div'));
        parentZone.style.cssText = 'position:absolute;left:10px;top:10px;width:80px;height:80px';
        const makeFrame = (id, left) => {
            const f = document.body.appendChild(document.createElement('iframe'));
            f.id = id;
            f.style.cssText = 'position:absolute;top:10px;border:0;width:90px;height:80px;left:' + left + 'px';
            f.srcdoc = '<!doctype html><style>html,body{margin:0;width:90px;height:80px}#z{width:90px;height:80px}</style><div id=z></div>';
            return f;
        };
        globalThis.__f1 = makeFrame('f1', 110);
        globalThis.__f2 = makeFrame('f2', 220);
        globalThis.__log = [];
        globalThis.__wire = (name, el) => {
            for (const type of ['dragenter', 'dragover', 'dragleave', 'drop']) {
                el.addEventListener(type, e => {
                    if (type === 'dragenter' || type === 'dragover') e.preventDefault();
                    window.__log.push(name + ':' + type);
                });
            }
        };
        __wire('parent', parentZone);
    "#,
        )
        .unwrap();
    network_tests::await_result(
        &mut runner,
        "(__f1.contentDocument?.getElementById('z') && __f2.contentDocument?.getElementById('z')) ? true : null",
    );
    runner
        .eval(
            r#"
        __wire('f1', __f1.contentDocument.getElementById('z'));
        __wire('f2', __f2.contentDocument.getElementById('z'));
    "#,
        )
        .unwrap();

    runner.frame(tick(now, 1, 16)).unwrap();
    let snapshot = Arc::new(oxreact_paint::HitSnapshot::new(
        &mailbox.take_latest().unwrap(),
    ));
    let parent_pt = Point { x: 50.0, y: 50.0 };
    let f1_pt = Point { x: 150.0, y: 50.0 };
    let f2_pt = Point { x: 260.0, y: 50.0 };
    assert_eq!(
        oxreact_paint::hit_test(&snapshot, parent_pt)
            .unwrap()
            .document,
        DocumentId::ROOT
    );
    let f1_doc = oxreact_paint::hit_test(&snapshot, f1_pt).unwrap().document;
    let f2_doc = oxreact_paint::hit_test(&snapshot, f2_pt).unwrap().document;
    assert_ne!(f1_doc, DocumentId::ROOT);
    assert_ne!(f2_doc, DocumentId::ROOT);
    assert_ne!(f1_doc, f2_doc);

    let hover = move |req: u32, snap: &Arc<oxreact_paint::HitSnapshot>, pt: Point| {
        let hit = oxreact_paint::hit_test(snap, pt).unwrap();
        DocumentTask::Input {
            coordinates: Some(snap.clone()),
            reply: None,
            task: InputTask {
                document: hit.document,
                target: hit.target,
                related: NodeId::NONE,
                request: req,
                time: now + Duration::from_millis(u64::from(req)),
                modifiers: Default::default(),
                input: Input::Drop(DropInput::Hover {
                    css: pt,
                    mimes: Box::new(["text/plain".into()]),
                }),
            },
        }
    };
    let drop_at = move |req: u32, snap: &Arc<oxreact_paint::HitSnapshot>, pt: Point| {
        let hit = oxreact_paint::hit_test(snap, pt).unwrap();
        DocumentTask::Input {
            coordinates: Some(snap.clone()),
            reply: None,
            task: InputTask {
                document: hit.document,
                target: hit.target,
                related: NodeId::NONE,
                request: req,
                time: now + Duration::from_millis(u64::from(req)),
                modifiers: Default::default(),
                input: Input::Drop(DropInput::Drop {
                    css: pt,
                    files: Box::new([]),
                }),
            },
        }
    };
    let leave = move |req: u32, snap: &Arc<oxreact_paint::HitSnapshot>, doc: DocumentId| {
        DocumentTask::Input {
            coordinates: Some(snap.clone()),
            reply: None,
            task: InputTask {
                document: doc,
                target: NodeId::NONE,
                related: NodeId::NONE,
                request: req,
                time: now + Duration::from_millis(u64::from(req)),
                modifiers: Default::default(),
                input: Input::Drop(DropInput::Leave {
                    css: Point { x: 0.0, y: 0.0 },
                }),
            },
        }
    };

    let (committed_tx, committed_rx) = mpsc::channel();
    let (tx, rx) = mpsc::channel();
    let driver = std::thread::spawn(move || {
        let eval = |tx: &mpsc::Sender<DocumentTask>, script: &str| {
            let (reply, wait) = mpsc::channel();
            tx.send(DocumentTask::Eval {
                script: script.into(),
                reply,
            })
            .unwrap();
            wait.recv().unwrap().unwrap()
        };

        // 1. Parent -> child iframe f1: Chromium / HTML DnD order is
        //    dragenter new -> dragleave old -> dragover new.
        tx.send(hover(1, &snapshot, parent_pt)).unwrap();
        assert_eq!(
            eval(&tx, "__log.splice(0)"),
            r#"["parent:dragenter","parent:dragover"]"#
        );
        tx.send(hover(2, &snapshot, f1_pt)).unwrap();
        assert_eq!(
            eval(&tx, "__log.splice(0)"),
            r#"["f1:dragenter","parent:dragleave","f1:dragover"]"#
        );

        // 2. Child iframe f1 -> sibling iframe f2: f2:dragenter -> f1:dragleave -> f2:dragover.
        tx.send(hover(3, &snapshot, f2_pt)).unwrap();
        assert_eq!(
            eval(&tx, "__log.splice(0)"),
            r#"["f2:dragenter","f1:dragleave","f2:dragover"]"#
        );

        // 3. Sibling iframe f2 -> parent: parent:dragenter -> f2:dragleave -> parent:dragover.
        tx.send(hover(4, &snapshot, parent_pt)).unwrap();
        assert_eq!(
            eval(&tx, "__log.splice(0)"),
            r#"["parent:dragenter","f2:dragleave","parent:dragover"]"#
        );

        // 4. Child iframe f1 -> out of window (Leave): even if Leave arrives with ROOT,
        //    DocumentRunner delivers dragleave to the tracked child f1 and nothing to parent.
        tx.send(hover(5, &snapshot, f1_pt)).unwrap();
        let _ = eval(&tx, "__log.splice(0)");
        tx.send(leave(6, &snapshot, DocumentId::ROOT)).unwrap();
        assert_eq!(eval(&tx, "__log.splice(0)"), r#"["f1:dragleave"]"#);

        // 5. Re-entrant removal in dragenter: f2's dragenter removes old iframe f1.
        //    f1 gets no dragleave; f2 still gets dragover.
        tx.send(hover(7, &snapshot, f1_pt)).unwrap();
        let _ = eval(
            &tx,
            "__log.splice(0); __f2.contentDocument.getElementById('z').addEventListener('dragenter', () => __f1.remove(), { once: true }); true",
        );
        tx.send(hover(8, &snapshot, f2_pt)).unwrap();
        assert_eq!(
            eval(&tx, "__log.splice(0)"),
            r#"["f2:dragenter","f2:dragover"]"#
        );

        // 6. Stale Hover and stale Drop targeting already-removed f1 while parent is hovered
        //    must be discarded before touching drop_document (no spurious dragleave on parent),
        //    and window exit still delivers exactly one dragleave to parent.
        tx.send(hover(9, &snapshot, parent_pt)).unwrap();
        assert_eq!(
            eval(&tx, "__log.splice(0)"),
            r#"["parent:dragenter","f2:dragleave","parent:dragover"]"#
        );
        tx.send(hover(10, &snapshot, f1_pt)).unwrap();
        tx.send(drop_at(11, &snapshot, f1_pt)).unwrap();
        assert_eq!(eval(&tx, "__log.splice(0)"), "[]");
        tx.send(leave(12, &snapshot, DocumentId::ROOT)).unwrap();
        assert_eq!(eval(&tx, "__log.splice(0)"), r#"["parent:dragleave"]"#);
        tx.send(leave(13, &snapshot, DocumentId::ROOT)).unwrap();
        assert_eq!(eval(&tx, "__log.splice(0)"), "[]");

        // 7. Re-entrant removal of the destination iframe itself in dragenter:
        //    f2 removes itself during dragenter; parent still gets dragleave and f2 gets no dragover.
        tx.send(hover(14, &snapshot, parent_pt)).unwrap();
        let _ = eval(
            &tx,
            "__log.splice(0); __f2.contentDocument.getElementById('z').addEventListener('dragenter', () => __f2.remove(), { once: true }); true",
        );
        tx.send(hover(15, &snapshot, f2_pt)).unwrap();
        assert_eq!(
            eval(&tx, "__log.splice(0)"),
            r#"["f2:dragenter","parent:dragleave"]"#
        );

        // Subsequent hover on parent gets clean dragenter/dragover with no events to removed f2.
        tx.send(hover(16, &snapshot, parent_pt)).unwrap();
        assert_eq!(
            eval(&tx, "__log.splice(0)"),
            r#"["parent:dragenter","parent:dragover"]"#
        );
        tx.send(leave(17, &snapshot, DocumentId::ROOT)).unwrap();
        assert_eq!(eval(&tx, "__log.splice(0)"), r#"["parent:dragleave"]"#);

        // 8. Child removed mid-drag before hovering parent: no events to removed child,
        //    parent receives dragenter/dragover.
        let _ = eval(
            &tx,
            r#"
            globalThis.__f3 = document.body.appendChild(document.createElement('iframe'));
            __f3.style.cssText = 'position:absolute;top:10px;border:0;width:90px;height:80px;left:110px';
            __f3.contentDocument.body.style.cssText = 'margin:0;width:90px;height:80px';
            __wire('f3', __f3.contentDocument.body);
            true
            "#,
        );
        tx.send(DocumentTask::Frame(tick(now, 2, 32))).unwrap();
        committed_rx.recv().unwrap();
        let snap2 = Arc::new(oxreact_paint::HitSnapshot::new(
            &mailbox.take_latest().unwrap(),
        ));
        tx.send(hover(18, &snap2, f1_pt)).unwrap();
        let _ = eval(&tx, "__log.splice(0); __f3.remove(); true");
        tx.send(hover(19, &snap2, parent_pt)).unwrap();
        assert_eq!(
            eval(&tx, "__log.splice(0)"),
            r#"["parent:dragenter","parent:dragover"]"#
        );
        tx.send(leave(20, &snap2, DocumentId::ROOT)).unwrap();
        assert_eq!(eval(&tx, "__log.splice(0)"), r#"["parent:dragleave"]"#);

        // 9. First hover directly in a child (no previous hovered document) where
        //    the child removes itself in dragenter -> only dragenter, no dragover.
        let _ = eval(
            &tx,
            r#"
            globalThis.__f4 = document.body.appendChild(document.createElement('iframe'));
            __f4.style.cssText = 'position:absolute;top:10px;border:0;width:90px;height:80px;left:110px';
            __f4.contentDocument.body.style.cssText = 'margin:0;width:90px;height:80px';
            __wire('f4', __f4.contentDocument.body);
            __f4.contentDocument.body.addEventListener('dragenter', () => __f4.remove(), { once: true });
            __log.splice(0);
            true
            "#,
        );
        tx.send(DocumentTask::Frame(tick(now, 3, 48))).unwrap();
        committed_rx.recv().unwrap();
        let snap3 = Arc::new(oxreact_paint::HitSnapshot::new(
            &mailbox.take_latest().unwrap(),
        ));
        tx.send(hover(21, &snap3, f1_pt)).unwrap();
        assert_eq!(eval(&tx, "__log.splice(0)"), r#"["f4:dragenter"]"#);

        // 10. Direct drop in a child (no preceding hover) where the child removes
        //     itself in dragenter -> only dragenter, no dragover or drop.
        let _ = eval(
            &tx,
            r#"
            globalThis.__f5 = document.body.appendChild(document.createElement('iframe'));
            __f5.style.cssText = 'position:absolute;top:10px;border:0;width:90px;height:80px;left:110px';
            __f5.contentDocument.body.style.cssText = 'margin:0;width:90px;height:80px';
            __wire('f5', __f5.contentDocument.body);
            __f5.contentDocument.body.addEventListener('dragenter', () => __f5.remove(), { once: true });
            __log.splice(0);
            true
            "#,
        );
        tx.send(DocumentTask::Frame(tick(now, 4, 64))).unwrap();
        committed_rx.recv().unwrap();
        let snap4 = Arc::new(oxreact_paint::HitSnapshot::new(
            &mailbox.take_latest().unwrap(),
        ));
        tx.send(drop_at(22, &snap4, f1_pt)).unwrap();
        assert_eq!(eval(&tx, "__log.splice(0)"), r#"["f5:dragenter"]"#);

        // 11. Direct drop in a child (no preceding hover) where the child removes
        //     itself in dragover -> dragenter + dragover, no drop.
        let _ = eval(
            &tx,
            r#"
            globalThis.__f6 = document.body.appendChild(document.createElement('iframe'));
            __f6.style.cssText = 'position:absolute;top:10px;border:0;width:90px;height:80px;left:110px';
            __f6.contentDocument.body.style.cssText = 'margin:0;width:90px;height:80px';
            __wire('f6', __f6.contentDocument.body);
            __f6.contentDocument.body.addEventListener('dragover', () => __f6.remove(), { once: true });
            __log.splice(0);
            true
            "#,
        );
        tx.send(DocumentTask::Frame(tick(now, 5, 80))).unwrap();
        committed_rx.recv().unwrap();
        let snap5 = Arc::new(oxreact_paint::HitSnapshot::new(
            &mailbox.take_latest().unwrap(),
        ));
        tx.send(drop_at(23, &snap5, f1_pt)).unwrap();
        assert_eq!(
            eval(&tx, "__log.splice(0)"),
            r#"["f6:dragenter","f6:dragover"]"#
        );

        tx.send(DocumentTask::Shutdown).unwrap();
    });

    runner
        .run(rx, |_| {
            let _ = committed_tx.send(());
        })
        .unwrap();
    driver.join().unwrap();
}

#[test]
fn assistive_activation_uses_the_addressed_realm_and_drops_retired_targets() {
    use oxreact_paint::{HitSnapshot, hit_test};
    use oxreact_types::a11y::{
        A11yNode,
        accesskit::{Action, ActionRequest, NodeId as AxId, TreeId},
    };
    let pack = domparser_tests::open_basic_pack();
    let now = Instant::now();
    let (mut runner, mailbox, _updates) = real_frame_runner(&pack, now);
    runner
        .eval(
            r#"
        document.body.innerHTML = '';
        const f = document.body.appendChild(document.createElement('iframe'));
        f.style.cssText = 'position:absolute;left:20px;top:30px;width:100px;height:80px;border:0';
        const d = f.contentDocument;
        const button = d.body.appendChild(d.createElement('button'));
        button.style.cssText = 'position:fixed;left:5px;top:5px;width:60px;height:40px';
        let activations = 0;
        button.addEventListener('click', e => { if (e.isTrusted) ++activations });
    "#,
        )
        .unwrap();
    runner.frame(tick(now, 1, 16)).unwrap();
    let frame = mailbox.take_latest().unwrap();
    let hit = hit_test(&HitSnapshot::new(&frame), Point { x: 40., y: 50. }).unwrap();
    assert_ne!(hit.document, oxreact_types::DocumentId::ROOT);
    let target = A11yNode::Dom(hit.document.node(hit.target));
    let request = ActionRequest {
        action: Action::Click,
        target_tree: TreeId::ROOT,
        target_node: AxId(2),
        data: None,
    };
    runner
        .dispatch_accessibility_action(target, &request)
        .unwrap();
    assert_eq!(
        runner
            .eval("[activations, d.activeElement === button, document.activeElement === f]")
            .unwrap(),
        "[1,true,true]"
    );
    runner
        .eval(
            "
        document.body.style.height = '1200px';
        f.style.top = '600px';
        d.body.style.height = '600px';
        button.style.position = 'absolute';
        button.style.top = '320px';
    ",
        )
        .unwrap();
    runner.frame(tick(now, 2, 32)).unwrap();
    runner
        .dispatch_accessibility_action(
            target,
            &ActionRequest {
                action: Action::ScrollIntoView,
                ..request.clone()
            },
        )
        .unwrap();
    assert_eq!(runner.eval("[window.scrollY > 0, f.contentWindow.scrollY > 0, button.getBoundingClientRect().bottom <= 80, f.getBoundingClientRect().bottom <= 240]").unwrap(), "[true,true,true,true]");
    runner.eval("f.remove()").unwrap();
    runner
        .dispatch_accessibility_action(target, &request)
        .unwrap();
    assert_eq!(runner.eval("activations").unwrap(), "1");
}
