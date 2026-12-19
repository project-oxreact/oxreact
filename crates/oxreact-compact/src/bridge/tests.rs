// SPDX-License-Identifier: MIT
//! Tests use the packed document, public DOM and JS event loop. No GPU.
use super::*;
use crate::CompactDocument;
use oxreact_cli::{
    html::compile_html_to_document_bin,
    pack::{MimeSpec, PackBuilder},
};
use oxreact_types::{
    ScrollOffset,
    native::{CloseRequest, NativeCall, NativeEvents, NativeHost, NativeReply},
    pack::DOCUMENT_PATH,
};
use std::{
    io::Write,
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

fn fixture(name: Option<&str>) -> Arc<Pack> {
    let html = r#"<!doctype html><style>body{margin:0}button{display:block;width:100px;height:44px}</style><button>Apply</button><div id="scrollbox" style="height:100px;width:200px;overflow:auto"><div style="height:500px"></div></div>"#;
    let initial = compile_html_to_document_bin(html, "/index.html").unwrap();
    let mut builder = PackBuilder::new();
    builder
        .add_entry(
            DOCUMENT_PATH,
            MimeSpec::from_mime("application/octet-stream"),
            initial.bytes,
        )
        .unwrap();
    builder
        .add_entry(
            "/test.txt",
            MimeSpec::from_mime("text/plain"),
            b"fixture".to_vec(),
        )
        .unwrap();
    if let Some(name) = name {
        builder
            .add_entry(
                MANIFEST_PATH,
                MimeSpec::from_mime("application/json"),
                serde_json::to_vec(&json!({"app_name":name,"entry_html":"/index.html"})).unwrap(),
            )
            .unwrap();
    }
    let mut file = tempfile::tempfile().unwrap();
    file.write_all(&builder.build_v2().unwrap()).unwrap();
    let pack = Pack::open_file(file).unwrap();
    Arc::new(pack)
}

pub(super) fn document(dispatcher: Option<Arc<dyn NativeDispatcher>>) -> CompactDocument {
    CompactDocument::open_with_native(fixture(None), 400, 320, 1., dispatcher).unwrap()
}

fn read(d: &CompactDocument, expression: &str) -> Json {
    serde_json::from_str(&d.eval(&format!("JSON.stringify({expression})")).unwrap()).unwrap()
}

#[test]
fn real_dom_queries_focus_and_rejected_batches() {
    let d = document(None);
    let b = d.bridge();
    assert!(d.eval("__oxreact.flush(new ArrayBuffer(4), 5)").is_err());
    assert!(d.eval("__oxreact.flush(new ArrayBuffer(20), 20)").is_err());
    assert!(d.eval("document.querySelector('[')").is_err());
    let initial = b.accessibility().unwrap();
    let id = initial
        .nodes
        .iter()
        .find(|(_, n)| n.role() == accesskit::Role::Button && n.label() == Some("Apply"))
        .unwrap()
        .0;
    let button = b.accessibility_target(id).unwrap();
    assert_eq!(b.hit_test(Point { x: 10., y: 10. }).unwrap(), Some(button));
    d.eval(&format!(
        r#"
        globalThis.btn=document.querySelector('button');
        btn.addEventListener('click', () => btn.style.width='175px');
        __oxreact.performAccessibility({},'focus',performance.now());
        __oxreact.performAccessibility({},'click',performance.now());
    "#,
        button.raw(),
        button.raw()
    ))
    .unwrap();
    assert_eq!(
        read(
            &d,
            "[document.activeElement===btn, btn.offsetWidth, btn.getBoundingClientRect().width, getComputedStyle(btn).width, document.elementFromPoint(150,10)===btn]"
        ),
        json!([true, 175, 175, "175px", true])
    );
    assert_eq!(b.accessibility().unwrap().focus, Some(id));
    d.eval("btn.remove()").unwrap();
    assert_eq!(b.accessibility_target(id), None);
    assert_eq!(d.eval("new DOMParser().parseFromString('<main><b>ok</b></main>', 'text/html').querySelector('main b').textContent").unwrap(),"ok");
    d.shutdown().unwrap();
}

#[test]
fn compositor_scroll_resize_and_observers() {
    let d = document(None);
    d.eval(
        r#"
        globalThis.box=document.querySelector('#scrollbox');
        globalThis.events=[];
        box.addEventListener('scroll',()=>events.push(box.scrollTop));
        globalThis.widths=[];
        new ResizeObserver(entries=>widths.push(entries[0].borderBoxSize[0].inlineSize)).observe(box,{box:'border-box'});
        globalThis.visible=false;
        new IntersectionObserver(entries=>visible=entries[0].isIntersecting).observe(box);
    "#,
    )
    .unwrap();
    d.frame().unwrap();
    let owner = d.bridge().with_snapshot(|tree, _| {
        tree.nodes
            .values()
            .filter_map(|f| f.scroll)
            .find(|s| s.owner != tree.nodes[&tree.root].owner)
            .unwrap()
            .owner
    });
    let sample = ScrollOffset {
        owner: DocumentId::ROOT.node(owner),
        offset: Point { x: 0., y: 81. },
        generation: 40,
    };
    d.bridge().sync_scroll(&[sample]).unwrap();
    d.bridge()
        .sync_scroll(&[ScrollOffset {
            generation: 39,
            offset: Point::default(),
            ..sample
        }])
        .unwrap();
    d.pump().unwrap();
    assert_eq!(
        read(&d, "[box.scrollTop, events, widths, visible]"),
        json!([81, [81], [200], true])
    );
    d.eval("box.style.width='123px';box.scrollTop=900").unwrap();
    d.resize(500, 400, 1.5).unwrap();
    assert_eq!(
        read(
            &d,
            "[widths, box.scrollTop, innerWidth, matchMedia('(min-width: 480px)').matches]"
        ),
        json!([[200, 123], 400, 500, true])
    );
    assert_eq!(d.bridge().tick().viewport.device, [750, 600]);
    d.shutdown().unwrap();
}

#[test]
fn local_resources_decoding_and_storage() {
    let d = document(None);
    d.eval(r#"
        globalThis.result={};
        globalThis.blob=URL.createObjectURL(new Blob(['snow ☃']));
        fetch(blob).then(r=>r.text()).then(x=>result.blob=x);
        fetch('/test.txt').then(r=>r.text()).then(x=>result.pack=x);
        fetch('/absent').then(r=>result.missing=r.status);
        fetch('data:text/plain,a%20b').then(r=>r.text()).then(x=>result.data=x);
        fetch('/test.txt',{method:'POST'}).then(r=>result.post=r.status);
        localStorage.k='local';
        sessionStorage.k='session';
        const decoder=new TextDecoder();
        result.decoded=decoder.decode(new Uint8Array([0xe2]),{stream:true})+decoder.decode(new Uint8Array([0x98,0x83]));
        result.base64=atob(btoa('test'));
    "#).unwrap();
    d.pump().unwrap(); // headers
    d.pump().unwrap(); // body credit
    assert_eq!(
        read(&d, "[result,localStorage.k,sessionStorage.k]"),
        json!([{
        "blob":"snow ☃","pack":"fixture","missing":404,"data":"a b","post":405,"decoded":"☃","base64":"test"
    },"local","session"])
    );
    d.eval("URL.revokeObjectURL(blob);fetch(blob).catch(e=>result.revoked=e.name);localStorage.removeItem('k')").unwrap();
    d.pump().unwrap();
    assert_eq!(
        read(&d, "[result.revoked,localStorage.getItem('k')]"),
        json!(["TypeError", null])
    );
    d.shutdown().unwrap();
}

#[test]
fn web_crypto_roundtrip_and_key_lifetime() {
    let d = document(None);
    d.eval(r#"globalThis.answer=[];
        (async()=>{
            const subtle=crypto.subtle;
            const key=await subtle.generateKey({name:'AES-GCM',length:128},false,['encrypt','decrypt']);
            const opts={name:'AES-GCM',iv:crypto.getRandomValues(new Uint8Array(12))};
            const data=new TextEncoder().encode('test');
            const sealed=await subtle.encrypt(opts,key,data);
            answer.push(new TextDecoder().decode(await subtle.decrypt(opts,key,sealed)));
            answer.push((await subtle.digest('SHA-256',data)).byteLength);
            try{await subtle.exportKey('raw',key)}catch(e){answer.push(e.name)}
        })()"#).unwrap();
    assert_eq!(
        read(&d, "answer"),
        json!(["test", 32, "InvalidAccessError"])
    );
    d.shutdown().unwrap();
}

#[derive(Default)]
struct Echo {
    attached: Mutex<Option<Arc<dyn NativeEvents>>>,
    detached: AtomicBool,
}
impl NativeDispatcher for Echo {
    fn modules(&self) -> Vec<String> {
        vec!["echo".into()]
    }
    fn start(&self, _: Arc<dyn NativeHost>, _: &[String]) {
        unreachable!("already started by host")
    }
    fn attach(&self, events: Arc<dyn NativeEvents>) {
        *self.attached.lock().unwrap() = Some(events);
    }
    fn detach(&self) {
        self.attached.lock().unwrap().take();
        self.detached.store(true, Ordering::Release);
    }
    fn invoke(&self, call: NativeCall, reply: NativeReply) {
        assert_eq!(call.module, "echo");
        let events = self.attached.lock().unwrap().clone().unwrap();
        std::thread::spawn(move || {
            if call.command == "echo" {
                events.emit("received", call.args.clone());
                reply(Ok(call.args));
            } else {
                reply(Err(json!("unknown command").to_string()));
            }
        })
        .join()
        .unwrap();
    }
    fn close_requested(&self) -> CloseRequest {
        CloseRequest::Allow
    }
}

#[test]
fn native_replies_events_and_shutdown() {
    let echo = Arc::new(Echo::default());
    let d = document(Some(echo.clone()));
    d.eval(
        r#"
        const api=globalThis[Symbol.for("oxreact.native")];
        globalThis.received=[];
        api.listen("received",x=>received.push(x.n));
        api.invoke("echo","echo",{n:4}).then(x=>received.push(x.n+1));
        api.invoke("echo","bad").catch(e=>received.push(e));
    "#,
    )
    .unwrap();
    assert!(d.bridge().pending_work());
    d.pump().unwrap();
    assert_eq!(read(&d, "received"), json!([4, 5, "unknown command"]));
    d.shutdown().unwrap();
    assert!(echo.detached.load(Ordering::Acquire));
}

#[test]
fn native_burst_yields_to_child_layout_and_survives_navigation() {
    let echo = Arc::new(Echo::default());
    let d = document(Some(echo.clone()));
    let sender = echo.attached.lock().unwrap().clone().unwrap();
    d.eval(
        r#"
        globalThis.received=[];
        globalThis.widths=[];
        globalThis.order=[];
        globalThis.owner=document.body.appendChild(document.createElement("iframe"));
        const w=owner.contentWindow;
        w.addEventListener("resize",()=>widths.push(w.innerWidth));
        globalThis[Symbol.for("oxreact.native")].listen("tick",n=>{
            received.push(n);
            if(n < 2) {
                order.push(n);
                Promise.resolve().then(()=>order.push(n+0.5));
            }
            if(n===0) owner.style.width="212px";
        });
        "#,
    )
    .unwrap();
    for n in 0..200 {
        sender.emit("tick", n.to_string());
    }
    d.pump().unwrap();
    assert_eq!(read(&d, "order"), json!([0, 0.5, 1, 1.5]));
    assert_eq!(read(&d, "widths.at(-1)"), json!(212));
    let count = read(&d, "received.length").as_u64().unwrap();
    assert!((1..200).contains(&count));
    assert!(d.bridge().pending_work());
    d.eval("owner.srcdoc='<p>replacement</p>'; owner.remove()")
        .unwrap();
    assert!(!echo.detached.load(Ordering::Acquire));
    d.pump().unwrap();
    assert_eq!(read(&d, "received"), json!((0..200).collect::<Vec<_>>()));
    d.shutdown().unwrap();
    assert!(echo.detached.load(Ordering::Acquire));
    sender.emit("tick", "200".into());
}

#[test]
fn storage_survives_restart_without_sharing_session_or_apps() {
    let dir = tempfile::tempdir().unwrap();
    let open = |app: &str| {
        CompactDocument::open_configured(fixture(Some(app)), 400, 320, 1., None, |b| {
            b.set_storage_root(dir.path().to_owned());
            Ok(())
        })
        .unwrap()
    };
    let d = open("one");
    d.eval(r#"localStorage.setItem("key","\ud800");sessionStorage.setItem("key","once")"#)
        .unwrap();
    d.shutdown().unwrap();
    let d = open("one");
    assert_eq!(
        read(
            &d,
            "[localStorage.getItem('key').charCodeAt(0),sessionStorage.getItem('key')]"
        ),
        json!([55296, null])
    );
    d.shutdown().unwrap();
    let d = open("two");
    assert_eq!(read(&d, "localStorage.length"), json!(0));
    d.shutdown().unwrap();
}

#[test]
fn native_listener_checkpoint_and_journal_view() {
    let d = document(None);
    let id = d
        .bridge()
        .hit_test(Point { x: 10., y: 10. })
        .unwrap()
        .unwrap()
        .raw();
    d.eval(r#"
        globalThis.received=[];
        const button=document.querySelector('button');
        button.addEventListener('click',()=>{received.push(1);Promise.resolve().then(()=>received.push(2))});
        button.addEventListener('click',()=>received.push(3));
        const a=new Uint8Array([4,5,6,7]);
        Uint8Array.prototype.toBase64=()=>{throw Error('overridden')};
        globalThis.stage=__oxreact.stageBytes(a.subarray(1,3));
        a.fill(0);
    "#).unwrap();
    d.eval(&format!(
        "__oxreact.performAccessibility({id},'click',performance.now())"
    ))
    .unwrap();
    assert_eq!(read(&d, "received"), json!([1, 2, 3]));
    let i = d.eval("stage").unwrap().parse::<u32>().unwrap();
    assert_eq!(
        d.bridge().0.borrow().staging.buffers.get(&i).unwrap(),
        &[5, 6]
    );
    d.shutdown().unwrap();
}

#[test]
fn platform_routes_only_configured_requests_and_rejects_errors() {
    use oxreact_types::{
        host::{HostError, HostRequest, HostValue},
        native::WindowOp,
    };
    let d = CompactDocument::open_configured(fixture(None), 400, 320, 1., None, |bridge| {
        let clipboard = RefCell::new(Vec::new().into_boxed_slice());
        bridge.set_platform(
            Platform {
                clipboard: true,
                window: true,
                ..Default::default()
            },
            move |request, reply| {
                reply(match request {
                    HostRequest::ClipboardWrite { items, .. } => {
                        clipboard.replace(items);
                        Ok(HostValue::Done)
                    }
                    HostRequest::ClipboardRead { .. } => {
                        Ok(HostValue::Clipboard(clipboard.borrow().clone()))
                    }
                    HostRequest::Window {
                        op: WindowOp::SetTitle(title),
                        ..
                    } if title == "test" => Ok(HostValue::Done),
                    _ => Err(HostError {
                        name: "NotAllowedError".into(),
                        message: "not permitted".into(),
                    }),
                });
            },
        );
        Ok(())
    })
    .unwrap();
    assert_eq!(d.eval("typeof __oxreact.fileOpen").unwrap(), "undefined");
    d.eval(r#"globalThis.result={};
        navigator.clipboard.writeText("hello").then(()=>navigator.clipboard.readText()).then(x=>result.text=x);
        const w=globalThis[Symbol.for("oxreact.native")].window;
        w.setTitle("test").then(()=>result.title=true);
        w.close().catch(err=>result.error=err.name)"#).unwrap();
    d.pump().unwrap();
    d.pump().unwrap();
    assert_eq!(
        read(&d, "result"),
        json!({"title":true,"text":"hello","error":"NotAllowedError"})
    );
    d.shutdown().unwrap();
}

#[test]
fn indexed_db_reopens_graphs_under_the_configured_app_root() {
    let dir = tempfile::tempdir().unwrap();
    let open = |app: &str| {
        CompactDocument::open_configured(fixture(Some(app)), 400, 320, 1., None, |b| {
            b.set_storage_root(dir.path().to_owned());
            Ok(())
        })
        .unwrap()
    };
    let d = open("one");
    d.eval(
        r#"
        globalThis.statusLog=[];
        const request=indexedDB.open('example',1);
        request.onupgradeneeded=()=>request.result.createObjectStore('items');
        request.onsuccess=()=>{
            const db=request.result;
            const tx=db.transaction('items','readwrite');
            const store=tx.objectStore('items');
            const bytes=new Uint8Array([2,4,6]);
            const data={bytes, tail:bytes.subarray(1), lookup:new Map()};
            data.lookup.set(data,42);
            const first=store.put(data,1);
            bytes.fill(0);
            first.onsuccess=()=>Promise.resolve().then(()=>store.put("second",2));
            tx.oncomplete=()=>{statusLog.push("committed");db.close()};
            tx.onabort=()=>statusLog.push("aborted");
        };
    "#,
    )
    .unwrap();
    d.pump().unwrap();
    d.frame().unwrap();
    assert_eq!(read(&d, "statusLog"), json!(["committed"]));
    d.shutdown().unwrap();

    let load = r#"
        globalThis.results=[];
        const request=indexedDB.open('example');
        request.onupgradeneeded=()=>results.push('empty');
        request.onsuccess=()=>{
            const db=request.result;
            if (Array.from(db.objectStoreNames).includes('items')) {
                const store=db.transaction('items').objectStore('items');
                const first=store.get(1);
                first.onsuccess=()=>{
                    const v=first.result;
                    results.push(v.lookup.get(v), v.bytes.buffer===v.tail.buffer, [...v.tail]);
                };
                const second=store.get(2);
                second.onsuccess=()=>results.push(second.result);
            }
            db.close();
        };
    "#;
    let d = open("one");
    d.eval(load).unwrap();
    d.pump().unwrap();
    d.frame().unwrap();
    assert_eq!(read(&d, "results"), json!([42, true, [4, 6], "second"]));
    d.shutdown().unwrap();
    let other = open("two");
    other.eval(load).unwrap();
    other.pump().unwrap();
    assert_eq!(read(&other, "results"), json!(["empty"]));
    other.shutdown().unwrap();
}

#[test]
fn legacy_regexp_properties_follow_successful_matches_in_one_realm() {
    let d = document(None);
    d.eval(r#"const match = "abc".match(/(b)(d)?/); match[1] = "edited"; /no/.exec("mismatch");"#)
        .unwrap();
    assert_eq!(
        read(
            &d,
            "[RegExp.$1, RegExp.$2, RegExp.input, RegExp.lastMatch, RegExp.leftContext, RegExp.rightContext]"
        ),
        json!(["b", "", "abc", "b", "a", "c"])
    );
    assert_eq!(
        read(
            &d,
            r#"["M 15".match(/^([a-zA-Z])/)[1], RegExp.$1, RegExp.lastParen]"#
        ),
        json!(["M", "M", "M"])
    );
    let other = document(None);
    other.eval("/(other)/.exec('other')").unwrap();
    assert_eq!(read(&d, "RegExp.$1"), json!("M"));
}

#[test]
fn bitmap_snapshot_is_readable_after_the_source_changes() {
    let d = CompactDocument::open(fixture(None), 320, 240, 1.0).unwrap();
    d.eval(
        r#"
        globalThis.outcome = null;
        const source = new ImageData(2, 1);
        source.data.set([255,0,0,255,0,255,0,255]);
        createImageBitmap(source, { resizeWidth: 4 }).then(
            bitmap => { outcome = [bitmap.width,bitmap.height]; bitmap.close(); },
            e => {outcome = String(e)}
        );
        source.data.fill(0);
    "#,
    )
    .unwrap();
    let until = std::time::Instant::now() + std::time::Duration::from_secs(3);
    while read(&d, "outcome").is_null() && std::time::Instant::now() < until {
        d.frame().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert_eq!(read(&d, "outcome"), json!([4, 2]));
    d.shutdown().unwrap();
}

#[path = "frame_tests.rs"]
mod frame_tests;

#[cfg(all(feature = "uiir", not(feature = "developer-tools")))]
#[test]
fn uiir_without_developer_tools_keeps_all_decoders_plain() {
    let doc = document(None);
    doc.eval("document.body.appendChild(document.createElement('iframe'))")
        .unwrap();
    doc.frame().unwrap();
    let state = doc.bridge().0.borrow();
    assert!(state.decoder.plan().is_none());
    let child = state.frame.children.values().next().unwrap();
    assert!(child.0.borrow().decoder.plan().is_none());
    drop(state);
    doc.shutdown().unwrap();
}

#[test]
fn bitmap_pressure_preserves_detached_image_events_without_decode() {
    let d = document(None);
    d.eval(
        r#"
        globalThis.events = [];
        (() => {
            const image = new Image();
            image.onload = () => events.push(image.naturalWidth);
            image.onerror = () => events.push("error");
            image.src = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR4nGNg+M/wHwAEAQH/cetH5QAAAABJRU5ErkJggg==";
            const scratch = document.createElement("canvas");
            scratch.width = scratch.height = 2048;
            scratch.getContext("2d").fillRect(0, 0, 1, 1);
            globalThis.surface = new WeakRef(scratch);
        })();
    "#,
    )
    .unwrap();
    d.frame().unwrap();
    d.pump().unwrap();
    assert_eq!(read(&d, "surface.deref() === undefined"), json!(true));
    assert_eq!(read(&d, "events"), json!([1]));
    d.shutdown().unwrap();
}

#[test]
fn invalid_and_removed_image_sources_release_their_event_targets() {
    let d = document(None);
    d.eval(
        r#"
        globalThis.events = [];
        globalThis.refs = ["", "/test.txt", "data:image/png;base64,AA==", null].map((src, index) => {
            const image = new Image();
            image.onerror = () => events.push([index, image.complete]);
            image.src = src ?? "/test.txt";
            if (src === null) image.removeAttribute("src");
            return new WeakRef(image);
        });
    "#,
    )
    .unwrap();
    d.context.runtime().run_gc();
    d.frame().unwrap();
    d.pump().unwrap();
    assert_eq!(
        read(&d, "events.sort()"),
        json!([[0, true], [1, true], [2, true]])
    );
    d.context.runtime().run_gc();
    assert_eq!(
        read(&d, "refs.every(ref => ref.deref() === undefined)"),
        json!(true)
    );
    d.shutdown().unwrap();
}

#[test]
fn bitmap_pressure_retires_only_unreachable_canvases_after_submission() {
    use oxreact_types::render::{ResourceKey, ResourceUpdate};
    use std::collections::BTreeSet;

    let d = document(None);
    let b = d.bridge();
    let rx = b.take_receiver().unwrap();
    d.eval(
        r#"
        function makeBitmap(side) {
            const c = document.createElement("canvas");
            c.width = c.height = side;
            const g = c.getContext("2d");
            g.fillRect(0, 0, 1, 1);
            return g;
        }
        globalThis.kept = makeBitmap(64);
        (() => {
            const source = makeBitmap(2048);
            kept.drawImage(source.canvas, 0, 0);
            for (let i = 0; i < 36; i++) makeBitmap(16);
        })();
    "#,
    )
    .unwrap();
    d.frame().unwrap();
    d.pump().unwrap();
    let mut live = BTreeSet::new();
    let mut submitted = BTreeSet::new();
    let mut destination = None;
    let mut freed = 0;
    for message in rx.try_iter() {
        match message.update {
            ResourceUpdate::ResizeCanvas { id, size } => {
                live.insert(id);
                if size == [64, 64] {
                    destination = Some(id);
                }
            }
            ResourceUpdate::SubmitCanvas { id, .. } => {
                assert!(live.contains(&id));
                submitted.insert(id);
            }
            ResourceUpdate::Free {
                key: ResourceKey::Canvas(id),
            } => {
                assert!(live.remove(&id));
                assert!(submitted.contains(&id));
                assert!(submitted.contains(&destination.unwrap()));
                freed += 1;
            }
            _ => {}
        }
    }
    assert_eq!(submitted.len(), 38);
    assert_eq!(freed, 37);
    assert_eq!(live, BTreeSet::from([destination.unwrap()]));
    assert!(b.0.borrow().staging.buffers.is_empty());
    d.eval("kept.fillRect(1, 1, 2, 2)").unwrap();
    assert!(rx.try_iter().any(
        |m| matches!(m.update, ResourceUpdate::SubmitCanvas {id, ..} if Some(id) == destination)
    ));
    d.shutdown().unwrap();
}

#[test]
fn storage_snapshot_compaction_keeps_each_peer_event_and_utf16() {
    let d = document(None);
    d.eval(
        r#"
        const frame = document.createElement('iframe');
        document.body.append(frame);
        const peer = frame.contentWindow.localStorage;
        const scene = "🌲\0".repeat(120000);
        const key = "\ud800key";
        globalThis.notifications = [];
        onstorage = ({ key, oldValue, newValue }) => notifications.push([
            key.charCodeAt(0), oldValue?.length, newValue?.length,
            newValue?.charCodeAt(0)
        ]);
        peer.setItem(key, scene);
        if (localStorage.getItem(key) !== scene) throw Error('stale large snapshot');
        peer.setItem(key, "\udfff");
        if (localStorage.getItem(key) !== "\udfff") throw Error('lost surrogate');
        peer.removeItem(key);
        if (localStorage.getItem(key) !== null) throw Error('stale removal');
    "#,
    )
    .unwrap();
    d.frame().unwrap();
    d.frame().unwrap();
    assert_eq!(
        read(&d, "notifications"),
        json!([
            [0xd800, null, 360000, 0xd83c],
            [0xd800, 360000, 1, 0xdfff],
            [0xd800, 1, null, null],
        ])
    );
    d.shutdown().unwrap();
}
