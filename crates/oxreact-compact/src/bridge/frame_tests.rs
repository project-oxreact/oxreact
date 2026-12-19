// SPDX-License-Identifier: MIT
//! Exercise live DOM frames through the same journal, layout, renderer input
//! and accessibility routes used by the window, without a display server.
use super::*;
use oxreact_paint::{CommittedFrame, HitSnapshot, SelectionPaint};
use oxreact_types::render::{FrameFocus, FrameId, ResourceUpdate};

fn snapshot(d: &CompactDocument) -> HitSnapshot {
    let b = d.bridge();
    b.layout().unwrap();
    let viewport = b.tick().viewport;
    let focus = FrameFocus {
        active_document: d.focused_document().unwrap(),
        window_active: true,
    };
    let prefix = b.resources().watermark();
    let frame = b.with_documents(|root, mirror, documents| {
        oxreact_paint::build_window_frame(
            DocumentId::ROOT,
            root,
            mirror,
            prefix,
            viewport.scale,
            documents,
            SelectionPaint {
                focus,
                caret_visible: true,
            },
        )
        .unwrap()
    });
    HitSnapshot::new(&CommittedFrame {
        id: FrameId(1),
        viewport,
        frame,
        publication: None,
        drag_overlay: None,
        debug: None,
    })
}

fn children(b: &Bridge) -> Vec<DocumentId> {
    b.layout().unwrap();
    b.with_documents(|_, _, docs| docs.children.iter().map(|d| d.id).collect())
}

#[test]
fn same_task_nested_viewports_local_queries_and_window_hits() {
    let d = document(None);
    let result = read(
        &d,
        r#"(()=>{
        document.body.replaceChildren();
        const outer = document.createElement('iframe');
        outer.style.cssText='display:block;border:4px solid;margin:0;width:200px;height:180px;transform:translate(30px,20px)';
        document.body.append(outer);
        const first=outer.contentDocument;
        first.body.style.margin='0';
        const inner=first.createElement('iframe');
        inner.style.cssText='display:block;border:0;width:50%;height:80px';
        first.body.append(inner);
        const second=inner.contentDocument;
        second.body.style.margin='0';
        second.body.innerHTML='<button style="display:block;height:40px;width:100%">Nested</button>';
        const btn=second.querySelector('button');
        const before=[outer.contentWindow.innerWidth,inner.contentWindow.innerWidth,btn.offsetWidth];
        outer.style.width='320px';
        const after=[btn.getBoundingClientRect().width,inner.contentWindow.innerWidth,outer.contentWindow.innerWidth,
            inner.contentWindow.matchMedia('(min-width:150px)').matches];
        btn.focus();
        globalThis.outerFrame=outer;
        return [before,after,document.elementFromPoint(50,40)===outer,
                first.elementFromPoint(16,16)===inner,second.elementFromPoint(16,16)===btn,
                document.activeElement===outer,first.activeElement===inner,second.activeElement===btn];
    })()"#,
    );
    assert_eq!(
        result,
        json!([
            [200, 100, 100],
            [160, 160, 320, true],
            true,
            true,
            true,
            true,
            true,
            true
        ])
    );
    d.frame().unwrap();
    let b = d.bridge();
    let [outer, inner]: [DocumentId; 2] = children(b).try_into().unwrap();
    let hit = oxreact_paint::hit_test(&snapshot(&d), Point { x: 50., y: 40. }).unwrap();
    assert_eq!(hit.document, inner);
    assert_eq!(hit.local, Point { x: 16., y: 16. });
    assert_eq!(d.focused_document().unwrap(), inner);
    b.with_documents(|_, _, docs| {
        assert_eq!(docs.children[0].owner.document, DocumentId::ROOT);
        assert_eq!(docs.children[1].owner.document, outer);
    });
    let ax = b.accessibility().unwrap();
    let button = ax
        .nodes
        .iter()
        .find(|(_, n)| n.label() == Some("Nested") && n.role() == accesskit::Role::Button)
        .unwrap()
        .0;
    assert_eq!(ax.focus, Some(button));
    assert_eq!(b.accessibility_node(button), Some(inner.node(hit.target)));
    assert_eq!(b.accessibility_target(button), None);
    let old = b.document(inner).unwrap();
    d.resize(460, 320, 1.5).unwrap();
    assert_eq!(old.tick().viewport.device, [240, 120]);
    d.eval("outerFrame.style.display='none'").unwrap();
    assert_eq!(b.accessibility_node(button), None);
    assert_eq!(d.eval("outerFrame.contentWindow.innerWidth").unwrap(), "0");
    d.eval("outerFrame.remove()").unwrap();
    assert_eq!(d.focused_document().unwrap(), DocumentId::ROOT);
    assert!(!old.is_live());
    assert!(old.layout().is_err());
    assert!(children(b).is_empty());
    d.shutdown().unwrap();
}

#[test]
fn navigation_retires_journal_and_gpu_owners_and_ignores_old_input() {
    let d = document(None);
    let b = d.bridge();
    let receiver = b.take_receiver().unwrap();
    d.eval(
        r#"
        globalThis.owner=document.body.appendChild(document.createElement('iframe'));
        const old=owner.contentDocument;
        const canvas=old.createElement('canvas');
        old.body.append(canvas);
        const pen=canvas.getContext('2d');
        pen.fillStyle='red'; pen.fillRect(0,0,5,5);
        globalThis.oldRead=owner.contentWindow.__oxreact.frameDimension;
        globalThis.oldStage=owner.contentWindow.__oxreact.stageBytes;
        globalThis.oldFlush=owner.contentWindow.__oxreact.flush;
        old.body.offsetWidth;
    "#,
    )
    .unwrap();
    d.frame().unwrap();
    let id = children(b)[0];
    let generation = b.document(id).unwrap();
    let watermark = b.resources().watermark();
    let messages: Vec<_> = receiver.try_iter().collect();
    assert!(
        messages
            .iter()
            .any(|m| m.document == id && matches!(m.update, ResourceUpdate::SubmitCanvas { .. }))
    );
    d.eval("owner.srcdoc='<body style=margin:0><input value=before>'")
        .unwrap();
    d.frame().unwrap();
    d.pump().unwrap();
    let next = children(b)[0];
    assert_ne!(id, next);
    assert!(b.document(id).is_none());
    assert!(!generation.is_live());
    assert!(d.eval_in(id, "document.body.remove()").is_err());
    assert!(d.eval("oldStage(new Uint8Array([3]))").is_err());
    assert!(d.eval("oldRead(true)").is_err());
    assert!(d.eval("oldFlush(new ArrayBuffer(1),1)").is_err());
    let retired: Vec<_> = receiver
        .try_iter()
        .filter(|m| matches!(m.update, ResourceUpdate::RetireDocument) && m.document == id)
        .collect();
    assert_eq!(retired.len(), 1);
    assert!(retired[0].seq.0 > watermark.0);
    assert_eq!(
        d.eval_in(next, "document.querySelector('input').value")
            .unwrap(),
        "before"
    );
    d.shutdown().unwrap();
}

#[test]
fn window_teardown_retires_retained_descendants() {
    let d = document(None);
    d.eval(
        r#"
        const outer = document.body.appendChild(document.createElement("iframe"));
        const doc = outer.contentDocument;
        doc.body.appendChild(doc.createElement("iframe"));
    "#,
    )
    .unwrap();
    d.frame().unwrap();
    let frames: Vec<_> = children(d.bridge())
        .into_iter()
        .map(|id| d.bridge().document(id).unwrap())
        .collect();
    assert_eq!(frames.len(), 2);
    assert!(frames.iter().all(Bridge::is_live));
    d.shutdown().unwrap();
    for frame in frames {
        assert!(!frame.is_live());
        assert!(frame.layout().is_err());
        assert!(frame.hit_test(Point::default()).is_err());
    }
}

#[test]
fn same_origin_storage_is_synchronous_but_events_are_posted_to_peers() {
    let d = document(None);
    d.eval(
        r#"
        globalThis.events=[];
        globalThis.el=document.body.appendChild(document.createElement('iframe'));
        const w=el.contentWindow;
        w.onstorage=e=>events.push([e.storageArea===w.sessionStorage,e.key,e.oldValue,e.newValue]);
        onstorage=e=>events.push(['parent',e.key,e.newValue]);
        localStorage.a='A'; localStorage.a='A'; localStorage.a='B';
        sessionStorage.b='C';
        w.localStorage.setItem('c','D');
    "#,
    )
    .unwrap();
    assert_eq!(
        read(
            &d,
            "[events,w.localStorage.a,w.sessionStorage.b,localStorage.c]"
        ),
        json!([[], "B", "C", "D"])
    );
    d.pump().unwrap();
    d.pump().unwrap();
    assert_eq!(
        read(&d, "events.filter(e=>e[0]!== 'parent')"),
        json!([
            [false, "a", null, "A"],
            [false, "a", "A", "B"],
            [true, "b", null, "C"]
        ])
    );
    assert_eq!(
        read(&d, "events.filter(e=>e[0]==='parent')"),
        json!([["parent", "c", "D"]])
    );
    d.eval(r#"el.remove();localStorage.a="new";sessionStorage.clear();"#)
        .unwrap();
    d.frame().unwrap();
    assert_eq!(read(&d, "events.length"), json!(4));
    d.shutdown().unwrap();
}

#[test]
fn sibling_scroll_echoes_use_document_ids_and_reject_retired_generations() {
    let d = document(None);
    d.eval(r#"
        document.body.replaceChildren();
        const make=()=>{
            const frame=document.createElement('iframe');
            frame.style.cssText='display:block;border:0;width:170px;height:95px';
            document.body.append(frame);
            frame.contentDocument.body.innerHTML='<div style="width:110px;height:60px;overflow:auto"><div style="height:450px"></div></div>';
            return frame;
        };
        const first=make(),second=make();
        const topOf=frame=>frame.contentDocument.querySelector('div').scrollTop;
    "#).unwrap();
    let b = d.bridge();
    let [left, right]: [DocumentId; 2] = children(b).try_into().unwrap();
    let scroller = |id| {
        b.document(id).unwrap().with_snapshot(|tree, _| {
            tree.nodes
                .values()
                .filter_map(|f| f.scroll)
                .find(|s| s.owner != tree.nodes[&tree.root].owner)
                .unwrap()
                .owner
        })
    };
    let slot = scroller(left);
    assert_eq!(scroller(right), slot);
    let offset = |doc: DocumentId, y, generation| ScrollOffset {
        owner: doc.node(slot),
        offset: Point { x: 0., y },
        generation,
    };
    b.sync_scroll(&[offset(right, 75., 5), offset(left, 16., 10)])
        .unwrap();
    d.pump().unwrap();
    assert_eq!(read(&d, "[topOf(first),topOf(second)]"), json!([16, 75]));
    d.eval("first.remove();const third=make()").unwrap();
    let replacement = children(b).into_iter().find(|id| *id != right).unwrap();
    assert_ne!(replacement, left);
    assert_eq!(scroller(replacement), slot);
    b.sync_scroll(&[offset(left, 52., 11), offset(right, 40., 4)])
        .unwrap();
    d.pump().unwrap();
    assert_eq!(read(&d, "[topOf(second),topOf(third)]"), json!([75, 0]));
    d.shutdown().unwrap();
}

#[test]
fn native_selection_stays_in_the_active_frame_and_rejects_stale_runs() {
    let d = document(None);
    d.eval(
        r#"
        const owner=document.body.appendChild(document.createElement("iframe"));
        const child=owner.contentDocument;
        const field=child.body.appendChild(child.createElement("textarea"));
        field.value="A😀";field.focus();field.setSelectionRange(1,3,"backward");
    "#,
    )
    .unwrap();
    d.frame().unwrap();
    let b = d.bridge();
    let tree = b.accessibility().unwrap();
    let focus = tree.focus.unwrap();
    let selection = *tree
        .nodes
        .iter()
        .find(|(id, _)| *id == focus)
        .unwrap()
        .1
        .text_selection()
        .unwrap();
    let owner = b.accessibility_node(focus).unwrap();
    assert_ne!(owner.document, DocumentId::ROOT);
    assert_eq!(d.focused_document().unwrap(), owner.document);
    d.eval("field.setSelectionRange(0,0)").unwrap();
    let [anchor, end] = b.accessibility_selection(focus, &selection).unwrap();
    assert_eq!([anchor, end], [3, 1]);
    d.eval_in(owner.document,&format!(
        "__oxreact.performAccessibility({},'setTextSelection',performance.now(),[{anchor},{end}])",owner.node.raw()
    )).unwrap();
    assert_eq!(
        read(
            &d,
            "[field.selectionStart,field.selectionEnd,field.selectionDirection]"
        ),
        json!([1, 3, "backward"])
    );
    d.eval("field.value='different'").unwrap();
    assert_eq!(b.accessibility_selection(focus, &selection), None);
    d.eval("owner.remove()").unwrap();
    assert_eq!(b.accessibility_node(focus), None);
    d.shutdown().unwrap();
}

#[test]
fn child_intersection_uses_outer_clipping_and_resize_can_remove_itself() {
    let d = document(None);
    d.eval(
        r#"
        document.body.replaceChildren();
        const owner=document.body.appendChild(document.createElement('iframe'));
        owner.style.cssText='position:fixed;top:400px;left:0;border:0;width:160px;height:100px';
        const w=owner.contentWindow;
        const target=w.document.body.appendChild(w.document.createElement('div'));
        target.style.cssText='width:80px;height:40px';
        const changes=[];
        new w.IntersectionObserver(items=>changes.push(items[0].isIntersecting)).observe(target);
        const sizes=[];
        w.addEventListener("resize",()=>sizes.push(w.innerWidth));
    "#,
    )
    .unwrap();
    d.frame().unwrap();
    d.pump().unwrap();
    assert_eq!(read(&d, "changes"), json!([false]));
    d.eval("sizes.length=0;owner.style.top='20px';owner.style.width='175px'")
        .unwrap();
    d.frame().unwrap();
    assert_eq!(read(&d, "sizes"), json!([175]));
    d.pump().unwrap();
    assert_eq!(read(&d, "changes"), json!([false, true]));
    d.eval("new w.ResizeObserver(()=>owner.remove()).observe(target)")
        .unwrap();
    d.frame().unwrap();
    assert!(children(d.bridge()).is_empty());
    d.shutdown().unwrap();
}

#[test]
fn same_origin_blob_access_ends_with_the_creating_document() {
    let d = document(None);
    d.eval(
        r#"
        const owner=document.body.appendChild(document.createElement('iframe'));
        const w=owner.contentWindow;
        const marker=w.URL.createObjectURL(new w.Blob(['inside']));
        const oldFetch=w.__oxreact.fetchStart;
        const oldRegister=w.__oxreact.blobRegister;
        const received=[];
        fetch(marker).then(r=>r.text()).then(name=>received.push(name));
    "#,
    )
    .unwrap();
    d.pump().unwrap();
    d.pump().unwrap();
    assert_eq!(read(&d, "received"), json!(["inside"]));
    d.eval("owner.remove();fetch(marker).catch(e=>received.push(e.name))")
        .unwrap();
    d.pump().unwrap();
    assert_eq!(read(&d, "received"), json!(["inside", "TypeError"]));
    assert!(
        d.eval("oldRegister(new Uint8Array([1]),'text/plain')")
            .is_err()
    );
    assert!(d.eval("oldFetch(1,marker,'GET',[],null,'follow')").is_err());
    d.shutdown().unwrap();
}

#[test]
fn packaged_menu_routes_to_root_after_child_handles_its_own_save() {
    use oxreact_types::{
        host::{HostRequest, HostValue},
        native::{MenuItem, WindowOp},
    };
    let root =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/frame-menu");
    let html = std::fs::read_to_string(root.join("index.html")).unwrap();
    let initial = compile_html_to_document_bin(&html, "/index.html").unwrap();
    let mut builder = PackBuilder::new();
    builder
        .add_entry(
            DOCUMENT_PATH,
            MimeSpec::from_mime("application/octet-stream"),
            initial.bytes,
        )
        .unwrap();
    for name in ["index.html", "preview.html"] {
        builder
            .add_entry(
                format!("/{name}"),
                MimeSpec::from_mime("text/html"),
                std::fs::read(root.join(name)).unwrap(),
            )
            .unwrap();
    }
    let mut file = tempfile::tempfile().unwrap();
    file.write_all(&builder.build_v2().unwrap()).unwrap();
    let pack = Arc::new(Pack::open_file(file).unwrap());
    let requests = Rc::new(RefCell::new(Vec::new()));
    let sent = requests.clone();
    let d = CompactDocument::open_configured(pack, 520, 400, 1., None, |bridge| {
        bridge.set_platform(
            Platform {
                window: true,
                ..Default::default()
            },
            move |request, reply| {
                let HostRequest::Window {
                    op: WindowOp::SetMenu(menu),
                    ..
                } = request
                else {
                    panic!("unexpected platform request")
                };
                sent.borrow_mut().push(menu);
                reply(Ok(HostValue::Done));
            },
        );
        Ok(())
    })
    .unwrap();
    d.frame().unwrap();
    {
        let requests = requests.borrow();
        let [Some(menu)] = requests.as_slice() else {
            panic!("expected menu")
        };
        let MenuItem::Submenu { items, .. } = &menu.items[0] else {
            panic!("expected submenu")
        };
        assert_eq!(
            items,
            &[MenuItem::command("save", "Save preview").with_accelerator("CmdOrCtrl+S")]
        );
    }
    d.eval("document.querySelector('iframe').contentDocument.getElementById('editor').focus()")
        .unwrap();
    let child = d.focused_document().unwrap();
    assert_ne!(child, DocumentId::ROOT);
    let save = r#"__oxreact.dispatchInput({id:1,target:1,related:0,type:"keydown",cancelable:true,time:performance.now(),
        fields:{code:"KeyS",key:"s",ctrlKey:true,shiftKey:false,metaKey:false,altKey:false,location:0,repeat:false,isComposing:false}})"#;
    assert_eq!(d.eval_in(child, save).unwrap(), "true");
    d.pump().unwrap();
    let counts = "document.getElementById('counts').textContent";
    assert_eq!(read(&d, counts), json!("Preview saves: 1 / Menu saves: 0"));
    d.eval("__oxreact.dispatchMenu('save')").unwrap();
    assert_eq!(read(&d, counts), json!("Preview saves: 1 / Menu saves: 1"));
    assert_eq!(d.focused_document().unwrap(), child);
    d.eval(
        r#"
        globalThis.clicks=[];
        const win=globalThis[Symbol.for("oxreact.native")].window;
        win.setMenu([{id:"open",click: item=>clicks.push(item.id)}]);
        win.setMenu([{role:"unknown"}]).catch(e=>clicks.push(String(e).includes("invalid menu")));
    "#,
    )
    .unwrap();
    d.pump().unwrap();
    d.eval("__oxreact.dispatchMenu('open')").unwrap();
    assert_eq!(read(&d, "clicks"), json!([true, "open"]));
    d.eval("win.setMenu(null)").unwrap();
    d.pump().unwrap();
    d.eval("__oxreact.dispatchMenu('open')").unwrap();
    assert_eq!(read(&d, "clicks"), json!([true, "open"]));
    assert!(matches!(
        requests.borrow().as_slice(),
        [Some(_), Some(_), None]
    ));
    d.shutdown().unwrap();
}

#[test]
fn observer_records_and_performance_now_share_the_frame_clock() {
    let d = document(None);
    assert_eq!(d.frames.timestamp(d.bridge().time_origin()), 0.0);
    d.eval(
        r#"
        const frame = document.body.appendChild(document.createElement('iframe'));
        const child = frame.contentWindow;
        const box = child.document.body.appendChild(child.document.createElement('div'));
        box.style.cssText = 'width:50px;height:50px';
        const times = [];
        for (const win of [window, child]) {
            const before = win.performance.now();
            new win.IntersectionObserver(([entry]) => {
                times.push(entry.time >= before && entry.time <= win.performance.now());
            }).observe(box);
        }
    "#,
    )
    .unwrap();
    d.frame().unwrap();
    d.pump().unwrap();
    assert_eq!(read(&d, "times"), json!([true, true]));
}
