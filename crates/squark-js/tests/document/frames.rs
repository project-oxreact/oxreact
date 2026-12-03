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
        r#"[1,2,true,true,true,true,true,true,true,true,true,true,true,"about:blank","about:blank","http://squark.invalid/index.html",null,"BackCompat"]"#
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
    let root = pack.entry(DOCUMENT_PATH).unwrap().bytes;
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
        r#"[true,"http://squark.invalid/preview/a.js","visible","child","element","parent"]"#
    );
    assert_eq!(
        network_tests::await_result(&mut runner, "globalThis.parserSource ?? null"),
        "true"
    );
    assert_eq!(runner.eval("[f.contentWindow === proxy, proxy.Array === array,proxy.marker, initial !== proxy.document, initial.defaultView,proxy.location.href,proxy.document.baseURI]").unwrap(),
        r#"[true,true,12,true,null,"about:srcdoc","http://squark.invalid/preview/"]"#);
    assert_eq!(
        runner.eval("let reported; proxy.onerror = message => { reported = message; return true }; proxy.reportError(new Error('after navigation')); reported").unwrap(),
        r#""after navigation""#
    );
    runner.eval("f.src = '/served/page.html'; f.removeAttribute('srcdoc'); f.srcdoc = 'superseded'; f.removeAttribute('srcdoc')").unwrap();
    network_tests::await_result(&mut runner, "events.length > 6 ? true : null");
    assert_eq!(runner.eval("[f.contentWindow === proxy,proxy.Array !== array,typeof proxy.marker,proxy.document.body.textContent,proxy.location.href,events.slice(6)]").unwrap(),
        r#"[true,true,"undefined","served","http://squark.invalid/served/page.html",["element"]]"#);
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
        pack.entry(DOCUMENT_PATH).unwrap().bytes,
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
    mpsc::Receiver<squark_types::render::ResourceMessage>,
) {
    let (resources, updates) = resource_channel();
    let (runner, mailbox) = frame_runner_on_stream(pack, origin, resources);
    (runner, mailbox, updates)
}

fn frame_runner_on_stream(
    pack: &Pack,
    origin: Instant,
    resources: squark_types::render::ResourceSender,
) -> (DocumentRunner<'_>, Arc<FrameMailbox>) {
    support::initialize_v8();
    let mailbox = Arc::<FrameMailbox>::default();
    let runner = DocumentRunner::new_with_frame_factory(
        options(origin, true),
        pack.entry(DOCUMENT_PATH).unwrap().bytes,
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
    use squark_types::DocumentId;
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
    use squark_paint::{Damage, HitSnapshot, hit_test};
    use squark_types::DocumentId;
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
    use squark_paint::{HitSnapshot, hit_test};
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
    assert_eq!(hit(100.), Some(squark_types::DocumentId(1)));
    assert_eq!(hit(200.), Some(squark_types::DocumentId(3)));
    assert_ne!(hit(155.), Some(squark_types::DocumentId(2)));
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
            .all(|item| item.document != squark_types::DocumentId(1))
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
    use squark_types::{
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
    let snapshot = squark_paint::HitSnapshot::new(&mailbox.take_latest().unwrap());
    let task = |x| {
        let css = Point { x, y: 20. };
        let hit = squark_paint::hit_test(&snapshot, css).unwrap();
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
    use squark_types::host::{Input, InputTask, PointerKind, PointerType};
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
    let snapshot = Arc::new(squark_paint::HitSnapshot::new(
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
        let hit = squark_paint::hit_test(&snapshot, css);
        let address = hit.map_or(squark_types::DocumentId::ROOT.node(NodeId::NONE), |h| {
            h.document.node(h.target)
        });
        if i == 0 {
            assert_eq!(address.document, squark_types::DocumentId(2));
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
    assert_ne!(document, squark_types::DocumentId::ROOT);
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
        matches!(&off.frame.damage, squark_paint::Damage::Rects { rects, .. } if !rects.is_empty())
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
    use squark_types::{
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
    use squark_types::host::PointerKind;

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
    assert_ne!(app_focus.active_document, squark_types::DocumentId::ROOT);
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
    let snapshot = squark_paint::HitSnapshot::new(&mailbox.take_latest().unwrap());
    let hit = squark_paint::hit_test(&snapshot, Point { x: 10., y: 42. }).unwrap();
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
                matches!(&item.primitive, squark_paint::Primitive::RoundedRect { color, .. }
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
