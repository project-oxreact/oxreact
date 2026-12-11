// SPDX-License-Identifier: MIT

use oxreact_types::host::{
    ImeKind, Input, InputTask, KeyKind, Modifiers, PointerKind, PointerType,
};

use super::*;

fn input(target: NodeId, time: Instant, request: u32, input: Input) -> InputTask {
    InputTask {
        document: oxreact_types::DocumentId::ROOT,
        request,
        target,
        related: NodeId::from_raw(0),
        time: time + Duration::from_millis(u64::from(request)),
        modifiers: Modifiers::default(),
        input,
    }
}

fn key_press(runner: &mut DocumentRunner<'_>, time: Instant, key: &str, shift: bool) -> bool {
    let mut task = input(
        BODY,
        time,
        9,
        Input::Key {
            kind: KeyKind::Down,
            key: key.into(),
            code: key.into(),
            location: 0,
            repeat: false,
            composing: false,
        },
    );
    task.modifiers.shift = shift;
    runner.input(&task).unwrap().default_prevented
}

fn ime(
    runner: &mut DocumentRunner<'_>,
    time: Instant,
    target: NodeId,
    kind: ImeKind,
    text: &str,
    selection_utf16: Option<[u32; 2]>,
) -> bool {
    runner
        .input(&input(
            target,
            time,
            10,
            Input::Ime {
                kind,
                text: text.into(),
                selection_utf16,
            },
        ))
        .unwrap()
        .default_prevented
}

#[test]
fn host_ime_updates_replace_preedit_and_dispatch_input_events_in_order() {
    support::initialize_v8();
    let origin = Instant::now();
    let trace = Trace::default();
    let engine = Engine::new(trace.clone());
    let journal = engine.journal.clone();
    let mut runner = DocumentRunner::new(
        options(origin, true),
        &fixture(&[]),
        sources(|_| None),
        Box::new(engine),
        Box::new(Paint(trace)),
        move || origin,
    )
    .unwrap();
    runner.eval(r#"
        globalThis.events = [];
        globalThis.editor = document.body.appendChild(document.createElement("input"));
        editor.id = "editor";
        editor.value = "aOLDz";
        editor.focus();
        editor.setSelectionRange(1, 4);
        for (const type of ["compositionstart","compositionupdate","beforeinput","input","compositionend"]) {
          editor.addEventListener(type, e => events.push([e.type, e.data, e.inputType ?? null, e.isComposing ?? null,
            e.cancelable, editor.value, editor.selectionStart, editor.selectionEnd]));
        }
    "#).unwrap();
    runner.frame(tick(origin, 1, 0)).unwrap();
    let target = journal.borrow().ids["editor"];
    assert!(!ime(&mut runner, origin, target, ImeKind::Start, "", None));
    assert!(!ime(
        &mut runner,
        origin,
        target,
        ImeKind::Update,
        "💡",
        Some([1, 2])
    ));
    runner.frame(tick(origin, 2, 16)).unwrap();
    {
        let log = journal.borrow();
        let edits = log
            .editing
            .iter()
            .filter(|(record, _)| record.a == target.raw())
            .collect::<Vec<_>>();
        assert_eq!(
            edits
                .iter()
                .filter(|(record, _)| record.op == Opcode::SetValue)
                .count(),
            1
        );
        assert_eq!(
            (
                edits[edits.len() - 2].0.op,
                edits[edits.len() - 2].0.b,
                edits[edits.len() - 2].0.c
            ),
            (Opcode::SetSelection, 1, 4)
        );
        let (preedit, text) = edits.last().unwrap();
        assert_eq!(
            (preedit.op, preedit.c, text.as_deref()),
            (Opcode::SetPreedit, 2, Some(&[0xd83d, 0xdca1][..]))
        );
    }
    assert!(!ime(&mut runner, origin, target, ImeKind::Update, "", None));
    assert!(!ime(
        &mut runner,
        origin,
        target,
        ImeKind::Commit,
        "字",
        None
    ));
    assert!(!ime(&mut runner, origin, target, ImeKind::End, "", None));
    runner.frame(tick(origin, 3, 32)).unwrap();
    {
        let log = journal.borrow();
        let edits = &log.editing;
        let commit = &edits[edits.len() - 3..];
        assert_eq!(commit[0].0.op, Opcode::SetPreedit);
        assert_eq!(commit[0].1, Some(vec![]));
        assert_eq!(commit[1].0.op, Opcode::SetValue);
        assert_eq!(commit[1].1, Some("a字z".encode_utf16().collect()));
        assert_eq!(
            (commit[2].0.op, commit[2].0.b, commit[2].0.c),
            (Opcode::SetSelection, 2, 2)
        );
    }
    assert_eq!(
        runner.eval("events").unwrap(),
        r#"[
        ["compositionstart","OLD",null,null,true,"aOLDz",1,4],
        ["compositionupdate","💡",null,null,true,"aOLDz",1,4],
        ["beforeinput","💡","insertCompositionText",true,false,"aOLDz",1,4],
        ["input","💡","insertCompositionText",true,false,"a💡z",2,3],
        ["compositionupdate","",null,null,true,"a💡z",1,3],
        ["beforeinput","","insertCompositionText",true,false,"a💡z",1,3],
        ["input",null,"insertCompositionText",true,false,"az",1,1],
        ["compositionupdate","字",null,null,true,"az",1,1],
        ["beforeinput","字","insertCompositionText",true,false,"az",1,1],
        ["input","字","insertCompositionText",true,false,"a字z",2,2],
        ["compositionend","字",null,null,true,"a字z",2,2]
    ]"#
        .split_whitespace()
        .collect::<String>()
    );

    runner
        .eval(
            r#"
        events.length = 0;
        editor.addEventListener("beforeinput", e => e.preventDefault(), { once: true });
    "#,
        )
        .unwrap();
    assert!(ime(
        &mut runner,
        origin,
        target,
        ImeKind::Commit,
        "cancel",
        None
    ));
    assert_eq!(runner.eval("editor.value").unwrap(), "\"a字z\"");
    ime(
        &mut runner,
        origin,
        target,
        ImeKind::Update,
        "preedit",
        None,
    );
    key_press(&mut runner, origin, "Escape", false);
    assert_eq!(
        runner
            .eval("[editor.value, events.at(-1)[0], events.at(-1)[1]]")
            .unwrap(),
        r#"["a字z","compositionend",""]"#
    );

    ime(&mut runner, origin, target, ImeKind::Update, "keep", None);
    runner
        .eval(
            r#"
        globalThis.other = document.body.appendChild(document.createElement("input"));
        other.focus();
    "#,
        )
        .unwrap();
    ime(&mut runner, origin, target, ImeKind::Commit, "stale", None);
    assert_eq!(
        runner
            .eval("[editor.value, other.value, events.at(-1)[0]]")
            .unwrap(),
        r#"["a字keepz","","compositionend"]"#
    );
}

fn real_runner<'a>(
    pack: &'a Arc<Pack>,
    bundle: Option<Vec<u8>>,
    origin: Instant,
) -> (
    DocumentRunner<'a>,
    mpsc::Receiver<oxreact_types::render::ResourceMessage>,
) {
    support::initialize_v8();
    let bytes = pack.document_bytes().unwrap();
    let (resources, receiver) = resource_channel();
    let painter = Paint(Trace::default());
    let lookup = pack.clone();
    let engine = StaticDocument::from_pack(pack, URL.parse().unwrap(), resources).unwrap();
    let mut media = MediaState::default();
    media.scrollbars.theme = oxreact_types::engine::ScrollbarTheme::Fluent;
    let runner = DocumentRunner::new_with_media(
        options(origin, true),
        bytes,
        sources(move |path| {
            if let Some(bytes) = bundle.as_ref().filter(|_| path == "/radix-editing.js") {
                return Some(("text/javascript".into(), bytes.clone()));
            }
            let asset = lookup.entry(path)?;
            Some((asset.mime.into(), asset.bytes.to_vec()))
        }),
        Box::new(engine),
        Box::new(painter),
        move || origin,
        media,
    )
    .unwrap();
    (runner, receiver)
}

fn fixture_pack() -> Arc<Pack> {
    Arc::new(
        Pack::open(&File::open(key("tests/fixtures/pack/basic.appended.bin")).unwrap()).unwrap(),
    )
}

fn get_node(runner: &mut DocumentRunner<'_>, pack: &Pack, id: &str) -> NodeId {
    let root = DocumentRunner::document_id(pack.document_bytes().unwrap()).unwrap();
    let value = runner
        .eval(&format!(
            "__oxreact.query(5, {}, {{selector: '#{id}', mode: 'first'}})",
            root.raw()
        ))
        .unwrap();
    NodeId::from_raw(value.parse().unwrap())
}

#[test]
fn radix_traps_focus_in_a_portal_and_dismisses_on_escape_and_outside_pointer() {
    let bundle = crate::timeout::output(
        esbuild()
            .arg(key("crates/oxreact-js/tests/fixtures/radix-editing.mjs"))
            .args([
                "--bundle",
                "--platform=browser",
                "--format=esm",
                "--define:process.env.NODE_ENV=\"production\"",
            ]),
        Duration::from_secs(30),
    )
    .expect("run esbuild for the Radix fixture");
    assert!(
        bundle.status.success(),
        "Run npm install first. {}",
        String::from_utf8_lossy(&bundle.stderr)
    );
    let pack = fixture_pack();
    let origin = Instant::now();
    let (mut runner, _resources) = real_runner(&pack, Some(bundle.stdout), origin);
    runner
        .eval(
            r#"
        import("/radix-editing.js").catch(error => { globalThis.importError = String(error); });
        null
    "#,
        )
        .unwrap();
    assert_eq!(runner.eval("globalThis.importError").unwrap(), "null");
    runner
        .eval("document.getElementById('trigger').focus(); openRadix()")
        .unwrap();
    runner.run_ready().unwrap();
    assert_eq!(runner.eval(r#"
        [document.activeElement.id, document.getElementById("scope").parentNode.id, getSelection().toString()]
    "#).unwrap(), r#"["first","portal","modal"]"#);
    assert!(!key_press(&mut runner, origin, "Tab", false));
    assert_eq!(
        runner.eval("document.activeElement.id").unwrap(),
        "\"last\""
    );
    assert!(key_press(&mut runner, origin, "Tab", false));
    assert_eq!(
        runner.eval("document.activeElement.id").unwrap(),
        "\"first\""
    );
    assert!(key_press(&mut runner, origin, "Tab", true));
    assert_eq!(
        runner.eval("document.activeElement.id").unwrap(),
        "\"last\""
    );

    runner
        .eval("document.getElementById('outside').focus()")
        .unwrap();
    assert_eq!(
        runner.eval("document.activeElement.id").unwrap(),
        "\"last\""
    );
    runner
        .eval("document.getElementById('first').focus(); document.activeElement.select()")
        .unwrap();
    runner.frame(tick(origin, 1, 1)).unwrap();
    let field = get_node(&mut runner, &pack, "first");
    ime(
        &mut runner,
        origin,
        field,
        ImeKind::Update,
        "に",
        Some([1, 1]),
    );
    ime(&mut runner, origin, field, ImeKind::Commit, "日本", None);
    assert_eq!(
        runner
            .eval(
                r#"[
        document.getElementById("echo").textContent, document.activeElement.value,
        radixEvents.slice(-3)
    ]"#
            )
            .unwrap(),
        r#"["日本","日本",[["compositionupdate","に"],["compositionupdate","日本"],["compositionend","日本"]]]"#
    );
    runner.eval("removeFocusedField()").unwrap();
    assert_eq!(
        runner.eval("document.activeElement.id").unwrap(),
        "\"scope\""
    );

    assert!(key_press(&mut runner, origin, "Escape", false));
    runner.run_ready().unwrap();
    assert_eq!(runner.eval("[document.activeElement.id, document.getElementById('layer'), radixEvents.slice(-2)]").unwrap(),
        r#"["trigger",null,[["escape","scope"],["dismiss"]]]"#);
    runner.eval("openRadix()").unwrap();
    runner.run_ready().unwrap();
    runner.frame(tick(origin, 2, 2)).unwrap();
    let outside = get_node(&mut runner, &pack, "outside");
    runner
        .input(&input(
            outside,
            origin,
            11,
            Input::Pointer {
                kind: PointerKind::Down,
                boundary_update: false,
                scrollbar: false,
                click_count: None,
                id: 1,
                device: PointerType::Mouse,
                primary: true,
                css: Point { x: 1., y: 1. },
                pressure: 0.5,
                button: 0,
                buttons: 1,
                samples: Box::new([]),
            },
        ))
        .unwrap();
    runner.run_ready().unwrap();
    assert_eq!(
        runner
            .eval(r#"[document.getElementById("layer"), radixEvents.slice(-2)]"#)
            .unwrap(),
        r#"[null,[["outside","outside"],["dismiss"]]]"#
    );
}

#[test]
fn line_breaks_expose_the_interface_used_by_editor_shortcuts() {
    let pack = fixture_pack();
    let origin = Instant::now();
    let (mut runner, _resources) = real_runner(&pack, None, origin);
    assert_eq!(
        runner
            .eval(
                r#"
        (() => {
          const editor = document.createElement("div");
          editor.innerHTML = "<br clear='left'><textarea></textarea>";
          const lineBreak = editor.firstChild;
          const created = document.createElement("br");
          const initial = created.clear;
          created.clear = "all";
          const svg = document.createElementNS("http://www.w3.org/2000/svg", "br");
          return [lineBreak instanceof HTMLBRElement, lineBreak.clear,
            created instanceof HTMLBRElement, initial, created.getAttribute("clear"),
            editor.lastChild instanceof HTMLBRElement, svg instanceof HTMLBRElement];
        })()
        "#
            )
            .unwrap(),
        r#"[true,"left",true,"","all",false,false]"#
    );
}

#[test]
fn ime_edits_a_transformed_textarea_and_marks_shortcuts_as_composing() {
    let pack = fixture_pack();
    let origin = Instant::now();
    let (mut runner, _resources) = real_runner(&pack, None, origin);
    runner.eval(r#"
        globalThis.editor = document.body.appendChild(document.createElement("textarea"));
        editor.id = "editor";
        editor.style.cssText = "position:absolute; left:15px; top:10px; width:96px; height:30px; border:0; padding:0; transform-origin:0 0; transform:translate(9px,6px) scale(1.25)";
        editor.value = "Edit text";
        editor.focus();
        editor.setSelectionRange(5, 9);
        globalThis.actions = [];
        editor.addEventListener("keydown", e => {
          if (e.ctrlKey && e.key === "Enter") {
            e.preventDefault();
            actions.push([e.isComposing, e.keyCode]);
          }
        });
        editor.addEventListener("input", e => actions.push([e.inputType, e.data, editor.value]));
    "#).unwrap();
    runner.frame(tick(origin, 1, 0)).unwrap();
    let node = get_node(&mut runner, &pack, "editor");
    assert_eq!(
        runner
            .eval(
                r#"
            (() => {
              const r = editor.getBoundingClientRect();
              return [document.activeElement === editor, r.x, r.y, r.width, r.height];
            })()
        "#
            )
            .unwrap(),
        "[true,24,16,120,37.5]"
    );
    ime(
        &mut runner,
        origin,
        node,
        ImeKind::Update,
        "に",
        Some([1, 1]),
    );
    let mut submit = input(
        node,
        origin,
        12,
        Input::Key {
            kind: KeyKind::Down,
            key: "Enter".into(),
            code: "Enter".into(),
            location: 0,
            repeat: false,
            composing: false,
        },
    );
    submit.modifiers.ctrl = true;
    assert!(runner.input(&submit).unwrap().default_prevented);
    ime(&mut runner, origin, node, ImeKind::Commit, "日本", None);
    assert!(runner.input(&submit).unwrap().default_prevented);
    assert_eq!(
        runner
            .eval("[editor.value, editor.selectionStart, editor.selectionEnd, actions]")
            .unwrap(),
        r#"["Edit 日本",7,7,[["insertCompositionText","に","Edit に"],[true,229],["insertCompositionText","日本","Edit 日本"],[false,13]]]"#
    );
}

#[test]
fn computed_style_and_svg_geometry_read_the_real_engine() {
    let pack = fixture_pack();
    let origin = Instant::now();
    let (mut runner, _resources) = real_runner(&pack, None, origin);
    assert_eq!(runner.eval(r#"
        const box = document.createElement("div");
        document.body.append(box);
        box.style.display = "none";
        const computed = getComputedStyle(box);
        const before = computed.display;
        box.style.display = "block";
        box.style.color = "rgb(0, 128, 0)";
        let readonly = false;
        try { computed.display = "none"; } catch (e) { readonly = e.name === "NoModificationAllowedError"; }

        const ns = "http://www.w3.org/2000/svg";
        const svg = document.body.appendChild(document.createElementNS(ns, "svg"));
        const rect = svg.appendChild(document.createElementNS(ns, "rect"));
        rect.setAttribute("x", "4");
        rect.setAttribute("y", "7");
        rect.setAttribute("width", "10");
        rect.setAttribute("height", "20");
        const text = svg.appendChild(document.createElementNS(ns, "text"));
        text.textContent = "oxreact";
        const bbox = rect.getBBox();
        [before, computed.display, computed.getPropertyValue("color"), readonly,
         svg instanceof SVGSVGElement, rect instanceof SVGGraphicsElement,
         bbox.x, bbox.y, bbox.width, bbox.height, text.getComputedTextLength() > 0]
    "#).unwrap(), r#"["none","block","rgb(0, 128, 0)",true,true,true,4,7,10,20,true]"#);
}

#[test]
fn tab_uses_positive_order_then_document_order_and_escape_clears_search() {
    let pack = fixture_pack();
    let origin = Instant::now();
    let (mut runner, _resources) = real_runner(&pack, None, origin);
    runner
        .eval(
            r#"
      const container = document.body.appendChild(document.createElement("section"));
      function make(tag, id, index = null) {
        const node = container.appendChild(document.createElement(tag));
        node.id = id;
        if (index !== null) node.tabIndex = index;
        return node;
      }
      make("button","natural");
      make("button","second",2);
      make("button","first",1);
      globalThis.programmatic = make("span","programmatic",-1);
      make("button","hidden").style.visibility = "hidden";
      make("button","disabled").disabled = true;
      globalThis.search = make("input","search");
      search.type = "search";
      search.value = "query";
      globalThis.events = [];
      search.addEventListener("search", e => events.push([e.isTrusted, search.value]));
    "#,
        )
        .unwrap();
    for expected in ["first", "second", "natural", "search"] {
        key_press(&mut runner, origin, "Tab", false);
        assert_eq!(
            runner.eval("document.activeElement.id").unwrap(),
            format!("\"{expected}\"")
        );
    }
    key_press(&mut runner, origin, "Escape", false);
    assert_eq!(runner.eval("events").unwrap(), r#"[[true,""]]"#);
    runner.eval("programmatic.focus()").unwrap();
    key_press(&mut runner, origin, "Tab", false);
    assert_eq!(
        runner.eval("document.activeElement.id").unwrap(),
        "\"search\""
    );
}

fn sample(owner: NodeId, left: f32, top: f32, generation: u64) -> ScrollOffset {
    ScrollOffset {
        owner: oxreact_types::DocumentId::ROOT.node(owner),
        offset: Point { x: left, y: top },
        generation,
    }
}

#[test]
fn scroll_sync_rejects_old_generations_and_dispatches_once_before_raf() {
    support::initialize_v8();
    let origin = Instant::now();
    let trace = Trace::default();
    let engine = Engine::new(trace.clone());
    let reads = engine.scroll_reads.clone();
    let mut runner = DocumentRunner::new(
        options(origin, true),
        &fixture(&[]),
        sources(|_| None),
        Box::new(engine),
        Box::new(Paint(trace)),
        move || origin,
    )
    .unwrap();
    runner.eval(r#"
        globalThis.events = [];
        globalThis.pane = document.body;
        pane.addEventListener("scroll", e => events.push([e.type, e.target === pane, pane.scrollLeft, pane.scrollTop]));
        addEventListener("scroll", e => events.push([e.type, e.target === document, scrollX, scrollY]));
        requestAnimationFrame(() => events.push(["raf", pane.scrollTop]));
    "#).unwrap();
    let (send, receive) = mpsc::channel();
    let (before_tx, before_rx) = mpsc::channel();
    let (after_tx, after_rx) = mpsc::channel();
    for (tick, offsets) in [
        (3, vec![sample(BODY, 3., 9., 3)]),
        (5, vec![sample(BODY, 7., 12., 5), sample(ROOT, 1., 8., 1)]),
        // A later frame timestamp cannot make an older owner generation new.
        (6, vec![sample(BODY, 20., 99., 4), sample(ROOT, 1., 8., 2)]),
    ] {
        send.send(DocumentTask::ScrollSync {
            frame: FrameId(1),
            tick,
            offsets: offsets.into_boxed_slice(),
        })
        .unwrap();
    }
    send.send(DocumentTask::Eval {
        script: "pane.getBoundingClientRect(); [pane.scrollLeft, pane.scrollTop, document.scrollingElement.scrollTop, events.length]".into(),
        reply: before_tx,
    }).unwrap();
    send.send(tick(origin, 2, 10).into()).unwrap();
    let mut send = Some(send);
    runner
        .run(receive, |_| {
            let send = send.take().unwrap();
            send.send(DocumentTask::Eval {
                script: "events".into(),
                reply: after_tx.clone(),
            })
            .unwrap();
        })
        .unwrap();
    assert_eq!(before_rx.try_recv().unwrap().unwrap(), "[7,12,8,0]");
    assert_eq!(
        after_rx.try_recv().unwrap().unwrap(),
        r#"[["scroll",true,7,12],["scroll",true,1,8],["raf",12]]"#
    );
    assert!(!reads.borrow().is_empty());
    assert!(
        reads
            .borrow()
            .iter()
            .all(|values| values == &[sample(ROOT, 1., 8., 2), sample(BODY, 7., 12., 5)])
    );
}

#[test]
fn document_scroll_reads_reconcile_commands_before_compositor_acknowledgement() {
    let pack = fixture_pack();
    let origin = Instant::now();
    let (mut runner, _resources) = real_runner(&pack, None, origin);
    runner.eval(r#"
        document.body.replaceChildren();
        document.body.style.margin = "0px";
        globalThis.pane = document.body.appendChild(document.createElement("div"));
        pane.id = "pane";
        pane.style.cssText = "position: relative; width: 120px; height: 60px; overflow: auto;";
        const filler = pane.appendChild(document.createElement("div"));
        filler.style.cssText = "width: 400px; height: 320px;";
        globalThis.target = filler.appendChild(document.createElement("div"));
        target.style.cssText = "position: absolute; left: 160px; top: 125px; width: 20px; height: 10px;";
    "#).unwrap();
    runner.frame(tick(origin, 1, 0)).unwrap();
    let pane = get_node(&mut runner, &pack, "pane");
    assert_eq!(
        runner
            .eval("[target.getBoundingClientRect().x, target.getBoundingClientRect().y]")
            .unwrap(),
        "[160,125]"
    );
    runner
        .scroll_sync(FrameId(1), 2, &[sample(pane, 15., 20., 2)])
        .unwrap();
    assert_eq!(runner.eval("[pane.scrollLeft, pane.scrollTop, target.getBoundingClientRect().x, target.getBoundingClientRect().y]").unwrap(), "[15,20,145,105]");
    runner
        .eval(
            r#"
        pane.scrollTop = 40;
        pane.scrollLeft = 23;
        pane.scrollTo({top: 50});
        globalThis.scrollEvents = [];
        pane.addEventListener("scroll", () => scrollEvents.push(pane.scrollTop));
    "#,
        )
        .unwrap();
    assert_eq!(
        runner
            .eval("[target.getBoundingClientRect().x, target.getBoundingClientRect().y, pane.scrollLeft, pane.scrollTop]")
            .unwrap(),
        "[137,75,23,50]"
    );
    runner
        .scroll_sync(FrameId(2), 3, &[sample(pane, 90., 100., 3)])
        .unwrap();
    runner
        .eval("pane.scrollTo({top: 90}); target.scrollIntoView({block:'start', inline:'nearest', container:'nearest'})")
        .unwrap();
    assert_eq!(
        runner.eval("target.getBoundingClientRect().y").unwrap(),
        "0"
    );
    assert_eq!(
        runner.eval("pane.scrollTop = 9000; [pane.scrollTop === pane.scrollHeight - pane.clientHeight, pane.scrollLeft === 180 - pane.clientWidth]").unwrap(),
        "[true,true]"
    );
    runner.frame(tick(origin, 2, 10)).unwrap();
    assert_eq!(
        runner
            .eval("[scrollEvents.length, scrollEvents[0] === pane.scrollTop]")
            .unwrap(),
        "[1,true]"
    );
}

#[test]
fn pointer_selects_text_using_the_engine_caret_geometry() {
    let pack = fixture_pack();
    let origin = Instant::now();
    let (mut runner, _resources) = real_runner(&pack, None, origin);
    runner.eval(r#"
        document.body.replaceChildren();
        globalThis.editor = document.body.appendChild(document.createElement("input"));
        editor.id = "editor";
        editor.style.cssText = "width: 180px; font: 16px monospace";
        editor.value = "abcdef";
        globalThis.selected = [];
        editor.onselect = () => selected.push([editor.selectionStart, editor.selectionEnd, editor.selectionDirection]);
    "#).unwrap();
    runner.frame(tick(origin, 1, 0)).unwrap();
    let node = get_node(&mut runner, &pack, "editor");
    let caret = |runner: &mut DocumentRunner<'_>, offset: u32| {
        let coordinates = runner.eval(&format!(r#"
            (() => {{ const r = __oxreact.query(11, {}, {}); return [r.x + 0.1, r.y + r.height / 2]; }})()
        "#, node.raw(), offset)).unwrap();
        let [x, y]: [f32; 2] = serde_json::from_str(&coordinates).unwrap();
        Point { x, y }
    };
    let start = caret(&mut runner, 4);
    let end = caret(&mut runner, 1);
    let pointer = |kind, request, position, buttons| {
        input(
            node,
            origin,
            request,
            Input::Pointer {
                kind,
                boundary_update: false,
                scrollbar: false,
                click_count: None,
                id: 1,
                device: PointerType::Mouse,
                primary: true,
                css: position,
                pressure: 0.,
                button: if kind == PointerKind::Move { -1 } else { 0 },
                buttons,
                samples: Box::new([]),
            },
        )
    };
    runner
        .input(&pointer(PointerKind::Down, 1, start, 1))
        .unwrap();
    assert_eq!(
        runner
            .eval("[editor.selectionStart, editor.selectionEnd]")
            .unwrap(),
        "[4,4]"
    );
    runner
        .input(&pointer(PointerKind::Move, 2, end, 1))
        .unwrap();
    runner.input(&pointer(PointerKind::Up, 3, end, 0)).unwrap();
    runner.run_ready().unwrap();
    assert_eq!(
        runner
            .eval("[getSelection().toString(), selected]")
            .unwrap(),
        r#"["bcd",[[1,4,"backward"]]]"#
    );
}

#[test]
fn text_rect_and_caret_queries_hit_test_through_the_painter() {
    support::initialize_v8();
    let pack = fixture_pack();
    let origin = Instant::now();
    let bytes = pack.document_bytes().unwrap();
    let (resources, _receiver) = resource_channel();
    let engine = StaticDocument::from_pack(&pack, URL.parse().unwrap(), resources.clone()).unwrap();
    let painter = Painter::new(Arc::new(FrameMailbox::default()), resources);
    let lookup = pack.clone();
    let mut runner = DocumentRunner::new(
        options(origin, true),
        bytes,
        sources(move |path| {
            let asset = lookup.entry(path)?;
            Some((asset.mime.into(), asset.bytes.to_vec()))
        }),
        Box::new(engine),
        Box::new(painter),
        move || origin,
    )
    .unwrap();
    runner
        .eval(
            r#"
        document.body.replaceChildren();
        document.body.style.cssText = "margin: 0; font: 16px/20px monospace";
        const line = document.body.appendChild(document.createElement("div"));
        line.id = "line";
        line.style.cssText = "position: absolute; left: 30px; top: 10px; width: 200px; white-space: pre";
        line.appendChild(document.createElement("span")).textContent = "const x";
        const cover = document.body.appendChild(document.createElement("div"));
        cover.id = "cover";
        cover.style.cssText = "position: absolute; left: 200px; top: 100px; width: 40px; height: 40px";
    "#,
        )
        .unwrap();
    runner.frame(tick(origin, 1, 0)).unwrap();
    let line = get_node(&mut runner, &pack, "line");
    let cover = get_node(&mut runner, &pack, "cover");
    // The caret query at the start of the line names the Text node.
    let at_start = runner.eval("__oxreact.query(15, 1, [30, 20])").unwrap();
    let (text, offset): (u32, u32) = serde_json::from_str(&at_start).unwrap();
    assert_eq!(offset, 0);
    assert!(text != line.raw() && text != cover.raw());
    let rects: Vec<[f32; 4]> = serde_json::from_str(
        &runner
            .eval(&format!(
                "[[0, 1], [0, 2], [2, 2]].map(range => __oxreact.query(14, {text}, range))
                    .map(([r]) => [r.x, r.y, r.width, r.height])"
            ))
            .unwrap(),
    )
    .unwrap();
    let [one, two, caret] = rects[..] else {
        unreachable!()
    };
    assert_eq!(one[0], 30.0);
    assert!(one[2] > 0.0 && (two[2] - 2.0 * one[2]).abs() < 0.01);
    assert!(one[1] < 20.0 && 20.0 < one[1] + one[3]);
    assert_eq!(caret, [30.0 + two[2], one[1], 0.0, one[3]]);
    // The installed monospace font determines the glyph advance. A point
    // within the first half of the third glyph lands at offset 2.
    let x = caret[0] + one[2] * 0.3;
    assert_eq!(
        runner
            .eval(&format!("__oxreact.query(15, 1, [{x}, 20])"))
            .unwrap(),
        format!("[{text},2]")
    );
    assert_eq!(
        runner
            .eval(&format!(
                "[
                    __oxreact.query(15, 1, [220, 20]), __oxreact.query(15, 1, [220, 120]),
                    __oxreact.query(15, 1, [-5, 20]), __oxreact.query(14, {cover}, [0, 1]),
                ]",
                cover = cover.raw()
            ))
            .unwrap(),
        format!("[[{text},7],[{},0],null,[]]", cover.raw())
    );
    assert!(runner.eval("__oxreact.query(15, 1, [NaN, 20])").is_err());
}

#[test]
fn reads_computed_scrollbar_parts() {
    let pack = fixture_pack();
    let (mut runner, _resources) = real_runner(&pack, None, Instant::now());
    assert_eq!(
        runner
            .eval(
                r#"
        const port = document.body.appendChild(document.createElement("div"));
        port.style.scrollbarWidth = "none";
        const names = ["", "-thumb", "-track", "-corner", "-button"];
        const sheet = document.head.appendChild(document.createElement("style"));
        sheet.textContent = names.map((name, i) =>
            "div::-webkit-scrollbar" + name + " {width:" + (10 + i) + "px}").join("\n");
        names.map(name => getComputedStyle(port, "::-webkit-scrollbar" + name).width)
    "#
            )
            .unwrap(),
        r#"["10px","11px","12px","13px","14px"]"#
    );
}

#[test]
fn container_gutters_reflow_after_dom_and_stylesheet_edits() {
    let pack = fixture_pack();
    let (mut runner, _resources) = real_runner(&pack, None, Instant::now());
    assert_eq!(
        runner
            .eval(
                r##"
        const sheet = document.head.appendChild(document.createElement("style"));
        sheet.textContent = "#port::-webkit-scrollbar {width:23px;height:11px}";
        const port = document.body.appendChild(document.createElement("div"));
        port.id = "port";
        port.style.cssText = "width:100px;height:80px;overflow:auto";
        const metrics = () => [port.clientWidth, port.clientHeight, port.offsetWidth];
        const sizes = [metrics()];
        const child = port.appendChild(document.createElement("div"));
        child.style.cssText = "width:90px;height:81px";
        sizes.push(metrics());
        sheet.textContent = "#port::-webkit-scrollbar {width:5px;height:11px}";
        sizes.push(metrics());
        child.remove();
        sizes.push(metrics());
        port.style.overflow = "scroll";
        port.style.setProperty("scrollbar-width", "none");
        sizes.push(metrics());
        sizes
    "##
            )
            .unwrap(),
        "[[100,80,100],[77,69,100],[95,80,100],[100,80,100],[100,80,100]]"
    );
}

#[test]
fn scroll_into_view_aligns_with_the_usable_viewport() {
    let pack = fixture_pack();
    let origin = Instant::now();
    let (mut runner, _resources) = real_runner(&pack, None, origin);
    runner.eval(r#"
        document.body.replaceChildren();
        document.documentElement.style.cssText = 'overflow:scroll;scrollbar-gutter:stable both-edges';
        document.body.style.cssText = 'margin:0;width:2000px;height:2000px';
        globalThis.edge = document.body.appendChild(document.createElement('div'));
        edge.style.cssText = 'position:absolute;left:1200px;top:1200px;width:40px;height:20px';
        globalThis.port = document.body.appendChild(document.createElement('div'));
        port.style.cssText = 'position:fixed;inset:0';
    "#).unwrap();
    runner.frame(tick(origin, 1, 0)).unwrap();
    assert_eq!(
        runner
            .eval(
                r#"
        edge.scrollIntoView({block:'end',inline:'end'});
        const target = edge.getBoundingClientRect(), bounds = port.getBoundingClientRect();
        [bounds.left, target.right === bounds.right, target.bottom === bounds.bottom, scrollY > 0];
    "#
            )
            .unwrap(),
        "[15,true,true,true]"
    );
}

#[test]
fn serializes_and_validates_inline_scrollbar_declarations() {
    let pack = fixture_pack();
    let (mut runner, _resources) = real_runner(&pack, None, Instant::now());
    assert_eq!(
        runner
            .eval(
                r##"
        const el = document.createElement('div');
        el.setAttribute('style', 'scrollbar-gutter: both-edges stable; scrollbar-width: huge');
        el.style.scrollbarWidth = 'thin';
        el.style.scrollbarWidth = 'auto thin';
        el.style.scrollbarColor = '#FF0000 #00FF00';
        [el.style.scrollbarWidth, el.style.scrollbarGutter, el.style.scrollbarColor]
    "##
            )
            .unwrap(),
        r#"["thin","stable both-edges","rgb(255, 0, 0) rgb(0, 255, 0)"]"#
    );
}

#[test]
fn copy_projection_reads_selectable_text_and_passive_reads_do_not_reveal() {
    let pack = fixture_pack();
    let (mut runner, _resources) = real_runner(&pack, None, Instant::now());
    runner
        .eval(
            r#"
        const abc = document.body.appendChild(document.createElement('div'));
        abc.id = 'abc'; abc.style.userSelect = 'none';
        abc.innerHTML = 'A<span style="user-select:text">B</span>C';
        abc.getBoundingClientRect(); // Publish the DOM journal before calling the raw binding.
    "#,
        )
        .unwrap();
    let parent = get_node(&mut runner, &pack, "abc").raw();

    assert_eq!(
        runner
            .eval(&format!("__oxreact.query(18,{parent},[0,{parent},3])"))
            .unwrap(),
        r#""B""#
    );
    assert_eq!(
        runner
            .eval(&format!("__oxreact.query(17,{parent},[{parent},0])"))
            .unwrap(),
        "false"
    );
}

#[test]
fn selection_modify_updates_directed_endpoints_through_layout() {
    let pack = fixture_pack();
    let (mut runner, _resources) = real_runner(&pack, None, Instant::now());
    assert_eq!(
        runner
            .eval(
                r#"
        const editor = document.body.appendChild(document.createElement('div'));
        editor.contentEditable='true'; editor.innerHTML='<b>first</b> next';
        const a=editor.firstChild.firstChild, b=editor.lastChild, s=getSelection();
        s.removeAllRanges();
        s.modify('move','forward','word');
        const empty=s.rangeCount;
        s.collapse(a,4);
        s.modify('EXTEND','BACKWARD','WORD');
        const backwards=[s.anchorNode===a,s.anchorOffset,s.focusNode===a,s.focusOffset,s.direction];
        s.modify('move','right','character');
        s.modify('move','forward','character');
        s.modify('extend','forward','character');
        const cross=[s.anchorNode===b,s.anchorOffset,s.focusNode===b,s.focusOffset];
        s.modify('move','up','word');
        const invalid=s.focusOffset;
        s.modify('move','left','character');
        const left = [s.focusNode===a,s.focusOffset];
        [empty,backwards,cross,invalid,left,Selection.prototype.modify.length]
    "#
            )
            .unwrap(),
        r#"[0,[true,4,true,0,"backward"],[true,0,true,1],1,[false,0],0]"#
    );
}

#[test]
fn selection_modify_retains_line_coordinate_until_a_script_moves_the_caret() {
    let pack = fixture_pack();
    let (mut runner, _resources) = real_runner(&pack, None, Instant::now());
    assert_eq!(
        runner
            .eval(
                r#"
        const host = document.body.appendChild(document.createElement('div'));
        host.contentEditable = 'true';
        host.style.fontFamily = 'monospace';
        host.innerHTML = '<div>abcdefgh</div><div>x</div><div>abcdefgh</div>';
        const [first, short, last] = Array.from(host.children, child => child.firstChild);
        const s = getSelection();
        s.collapse(first, 6);
        s.modify('move', 'forward', 'line');
        const clamped = [s.focusNode === short, s.focusOffset];
        s.modify('extend', 'forward', 'line');
        const extended = [s.anchorNode === short, s.focusNode === last, s.focusOffset];
        s.collapse(short, 0);
        s.modify('move', 'forward', 'line');
        [clamped, extended, s.focusNode === last, s.focusOffset]
    "#
            )
            .unwrap(),
        "[[true,1],[true,true,6],true,0]"
    );
}

#[test]
fn pointer_hit_binding_resolves_bidi_word_in_scrolled_content() {
    let pack = fixture_pack();
    let (mut runner, _resources) = real_runner(&pack, None, Instant::now());
    runner.eval(r#"
        const scroller = document.body.appendChild(document.createElement('div'));
        scroller.style.cssText = 'width:150px;height:64px;overflow:auto;transform:translateX(6px)';
        scroller.innerHTML = '<div style="height:130px"></div><div id="rtl" dir="rtl">שלום עולם</div>';
        scroller.scrollTop = 120;
        const word = document.getElementById('rtl');
        const range = document.createRange(); range.setStart(word.firstChild,1); range.setEnd(word.firstChild,2);
        const bounds = range.getBoundingClientRect();
    "#).unwrap();
    let target = get_node(&mut runner, &pack, "rtl").raw();
    assert_eq!(runner.eval(&format!(r#"
        const hit = __oxreact.query(20,{target},{{x:bounds.left+bounds.width/2,y:bounds.top+bounds.height/2,clickCount:2,anchor:0,anchorOffset:0}});
        [hit[0][0]===hit[1][0], hit[0].slice(1),hit[1].slice(1),scroller.scrollTop>0]
    "#)).unwrap(), "[true,[0,false],[4,true],true]");
}

#[test]
fn document_pointer_defaults_extend_reverse_and_honor_cancelation() {
    let pack = fixture_pack();
    let origin = Instant::now();
    let (mut runner, _resources) = real_runner(&pack, None, origin);
    runner.eval(r#"
        document.body.innerHTML = '<div id="p">one <b id="mark">two</b> three</div><div id="next">next</div>';
        const p = document.getElementById('p'), mark = p.children[0], s = getSelection();
        p.style.cssText = 'font:20px/26px monospace';
        const [a, b, c] = [p.firstChild, mark.firstChild, p.lastChild];
        const at = (node,offset) => {
            const r = document.createRange(); r.setStart(node,offset); r.setEnd(node,offset+1);
            const bounds = r.getBoundingClientRect(); return [bounds.left+0.1,bounds.top+bounds.height/2];
        };
        const log = [];
        p.addEventListener('selectstart', e => log.push([e.target.nodeName,e.isTrusted,e.cancelable]));
        const changes = []; document.addEventListener("selectionchange", () => changes.push(s.direction));
        const result = () => [[a,b,c].indexOf(s.anchorNode),s.anchorOffset,[a,b,c].indexOf(s.focusNode),s.focusOffset,s.direction];
    "#).unwrap();
    runner.frame(tick(origin, 1, 0)).unwrap();
    let paragraph = get_node(&mut runner, &pack, "p");
    let mark = get_node(&mut runner, &pack, "mark");
    let mut position = |expression| {
        let p: [f32; 2] = serde_json::from_str(&runner.eval(expression).unwrap()).unwrap();
        Point { x: p[0], y: p[1] }
    };
    let first = position("at(a,1)");
    let middle = position("at(b,1)");
    let last = position("at(c,2)");
    let mut request = 0;
    let mut dispatch = |r: &mut DocumentRunner<'_>, target, point, kind, count, shift| {
        request += 1;
        let mut task = input(
            target,
            origin,
            request,
            Input::Pointer {
                kind,
                boundary_update: false,
                scrollbar: false,
                click_count: Some(count),
                id: 1,
                device: PointerType::Mouse,
                primary: true,
                css: point,
                pressure: 0.,
                button: if kind == PointerKind::Move { -1 } else { 0 },
                buttons: if matches!(kind, PointerKind::Up | PointerKind::Cancel) {
                    0
                } else {
                    1
                },
                samples: Box::new([]),
            },
        );
        task.modifiers.shift = shift;
        r.input(&task).unwrap();
    };
    use PointerKind::{Cancel, Down, Move, Up};
    let dir = |direction: &'static str| {
        if cfg!(target_os = "macos") {
            "none"
        } else {
            direction
        }
    };
    let shifted = if cfg!(target_os = "macos") {
        r#"[0,0,2,2,"none"]"#
    } else {
        r#"[1,3,2,2,"forward"]"#
    };
    dispatch(&mut runner, mark, middle, Down, 2, false);
    assert_eq!(
        runner.eval("result()").unwrap(),
        format!(r#"[1,0,1,3,"{}"]"#, dir("forward"))
    );
    dispatch(&mut runner, paragraph, last, Move, 2, false);
    assert_eq!(
        runner.eval("result()").unwrap(),
        format!(r#"[1,0,2,6,"{}"]"#, dir("forward"))
    );
    dispatch(&mut runner, paragraph, first, Move, 2, false);
    assert_eq!(
        runner.eval("result()").unwrap(),
        format!(r#"[1,3,0,0,"{}"]"#, dir("backward"))
    );
    dispatch(&mut runner, paragraph, first, Up, 2, false);
    dispatch(&mut runner, paragraph, last, Down, 1, true);
    assert_eq!(runner.eval("result()").unwrap(), shifted);
    dispatch(&mut runner, paragraph, last, Cancel, 1, true);
    runner.run_ready().unwrap();
    assert_eq!(
        runner.eval("changes.at(-1)").unwrap(),
        format!(r#""{}""#, dir("forward"))
    );
    runner.eval("changes.length=0").unwrap();
    runner
        .eval("p.onselectstart=e=>e.preventDefault()")
        .unwrap();
    dispatch(&mut runner, paragraph, first, Down, 1, false);
    dispatch(&mut runner, mark, middle, Move, 1, false);
    dispatch(&mut runner, mark, middle, Up, 1, false);
    assert_eq!(runner.eval("result()").unwrap(), shifted);
    runner
        .eval("p.onselectstart=null; p.onmousedown=e=>e.preventDefault()")
        .unwrap();
    dispatch(&mut runner, paragraph, first, Down, 1, false);
    dispatch(&mut runner, paragraph, first, Up, 1, false);
    assert_eq!(
        runner.eval("log").unwrap(),
        r##"[["#text",true,true],["#text",true,true],["#text",true,true]]"##
    );
    runner.run_ready().unwrap();
    assert_eq!(runner.eval("changes.length").unwrap(), "0");
    runner.eval("p.onmousedown=null").unwrap();
    dispatch(&mut runner, paragraph, first, Down, 3, false);
    assert_eq!(
        runner
            .eval(
                "[s.anchorNode===a,s.anchorOffset,s.focusNode===p.nextElementSibling,s.focusOffset]"
            )
            .unwrap(),
        "[true,0,true,0]"
    );
    dispatch(&mut runner, paragraph, first, Up, 3, false);
    runner
        .eval("s.collapse(a,0); mark.onselectstart=()=>mark.remove()")
        .unwrap();
    dispatch(&mut runner, mark, middle, Down, 1, false);
    assert_eq!(
        runner
            .eval("[s.anchorNode===a,s.focusNode===a,s.focusOffset]")
            .unwrap(),
        "[true,true,0]"
    );
}

#[test]
fn read_write_selectors_follow_editable_hosts_and_control_mutability() {
    let pack = fixture_pack();
    let (mut runner, _resources) = real_runner(&pack, None, Instant::now());
    assert_eq!(runner.eval(r#"
        const style = document.head.appendChild(document.createElement("style"));
        style.textContent = ".probe:read-write {width:51px} .probe:read-only {width:37px}";
        const host = document.body.appendChild(document.createElement("div"));
        host.innerHTML = '<span class="probe">text</span><div contenteditable="false"><b>locked</b></div>';
        const [leaf, island] = host.children;
        const result = [];
        const sample = () => result.push([leaf.matches(":read-write"), getComputedStyle(leaf).width]);
        sample();
        host.contentEditable = "true";
        sample();
        island.appendChild(leaf);
        sample();
        host.appendChild(leaf);
        sample();
        const input = host.appendChild(document.createElement("input"));
        const writable = () => input.matches(":read-write") && !input.matches(":read-only");
        const states = [writable()];
        input.readOnly = true; states.push(writable());
        input.readOnly = false; input.disabled = true; states.push(writable());
        input.disabled = false; input.type = "checkbox"; states.push(writable());
        input.type = "date"; states.push(writable());
        [result, states, island.firstChild.matches(":read-only")]
    "#).unwrap(), r#"[[[false,"37px"],[true,"51px"],[false,"37px"],[true,"51px"]],[true,false,false,false,true],true]"#);
}

#[test]
fn tab_through_nested_editing_hosts_and_controls() {
    let pack = fixture_pack();
    let origin = Instant::now();
    let (mut runner, _resources) = real_runner(&pack, None, origin);
    runner.eval(r#"
        document.body.innerHTML = '<button id="before">Before</button><div id="host" contenteditable><b contenteditable>word</b><div contenteditable="false"><div id="inner" contenteditable="plaintext-only"></div></div><input id="control"></div><button id="after">After</button>';
        document.getElementById("before").focus();
        const sel = getSelection();
        function sample() {
          const node = sel.anchorNode;
          return [document.activeElement.id, node?.id || node?.nodeName, sel.anchorOffset];
        }
    "#).unwrap();
    for expected in [
        r##"["host","#text",0]"##,
        r#"["inner","inner",0]"#,
        r#"["control","host",2]"#,
        r#"["after","host",2]"#,
    ] {
        key_press(&mut runner, origin, "Tab", false);
        assert_eq!(runner.eval("sample()").unwrap(), expected);
    }
    runner
        .eval(
            r#"
        const field = document.getElementById("host");
        const text = field.firstChild.firstChild;
        sel.setBaseAndExtent(text, 3, text, 1);
        field.focus();
    "#,
        )
        .unwrap();
    assert_eq!(
        runner.eval("[sel.direction, sel.toString()]").unwrap(),
        r#"["backward","or"]"#
    );
}

#[test]
fn synchronous_reads_observe_the_directed_document_selection_in_the_mirror() {
    support::initialize_v8();
    let pack = fixture_pack();
    let (mirror, _, _) = oxreact_style::Cascade::from_pack(
        &pack,
        URL.parse().unwrap(),
        oxreact_style::screen(320., 240., 1.),
    )
    .unwrap();
    let mirror = Rc::new(RefCell::new(mirror));
    let trace = Trace::default();
    let mut engine = Engine::new(trace.clone());
    let journal = engine.journal.clone();
    let destination = mirror.clone();
    engine.on_flush = Some(Box::new(move |batch| {
        destination.borrow_mut().apply_decoded(batch).unwrap();
    }));
    let origin = Instant::now();
    let mut runner = DocumentRunner::new(
        options(origin, true),
        pack.document_bytes().unwrap(),
        sources(|_| None),
        Box::new(engine),
        Box::new(Paint(trace)),
        move || origin,
    )
    .unwrap();
    let mut read = |script: &str| {
        runner
            .eval(&format!(
                "{script}; document.body.getBoundingClientRect(); 0"
            ))
            .unwrap();
        mirror.borrow().document_selection()
    };
    let start = read(
        r#"
        const sel = getSelection();
        const host = document.body.appendChild(document.createElement('div'));
        host.contentEditable = 'true'; host.append('abc');
        const text = host.firstChild;
        host.focus(); sel.collapse(text, 1)
    "#,
    )
    .unwrap();
    let host = mirror.borrow().focused().unwrap();
    assert_eq!(start.host, Some(host));
    assert!(start.caret);
    assert_eq!(start.anchor, start.focus);
    assert_eq!(start.focus.1, 1);

    let backward = read("sel.setBaseAndExtent(text, 3, text, 1)").unwrap();
    assert_eq!(backward.anchor, (start.focus.0, 3));
    assert_eq!(backward.focus, start.focus);
    assert!(!backward.caret);
    let count = || {
        journal
            .borrow()
            .records
            .iter()
            .filter(|r| r.op == Opcode::DocumentSelection)
            .count()
    };
    let previous = count();
    assert_eq!(
        read("sel.setBaseAndExtent(text, 3, text, 1)"),
        Some(backward)
    );
    assert_eq!(count(), previous);
    let blurred = read("host.blur()").unwrap();
    assert_eq!(blurred.anchor, backward.anchor);
    assert_eq!(blurred.focus, backward.focus);
    assert_eq!(blurred.host, None);
    assert_eq!(read("host.focus()"), Some(backward));

    let split = read("const tail = text.splitText(2)").unwrap();
    assert_ne!(split.anchor.0, start.focus.0);
    assert_eq!(split.anchor.1, 1);
    assert_eq!(split.focus, start.focus);
    assert_eq!(read("host.normalize()"), Some(backward));
    assert_eq!(read("text.deleteData(0, 1)").unwrap().focus.1, 0);
    let removed = read("text.remove()").unwrap();
    assert_eq!(removed.anchor, (host, 0));
    assert_eq!(removed.anchor, removed.focus);
    assert!(removed.caret);
    let inserted = read("host.append('one'); sel.collapse(host, 1); host.prepend('two')").unwrap();
    assert_eq!(inserted.focus, (host, 2));
    assert_eq!(read("host.blur()").unwrap().host, None);
    assert!(read("host.focus()").unwrap().caret);
    assert_eq!(read("host.contentEditable = 'false'").unwrap().host, None);
    assert_eq!(
        read(
            "const field = document.body.appendChild(document.createElement('input')); field.focus()"
        ),
        None
    );
    assert_eq!(read("sel.collapse(host, 0)").unwrap().focus, (host, 0));
    assert_eq!(read("sel.removeAllRanges()"), None);
}

#[test]
fn host_navigation_keys_apply_after_dispatch_without_editing() {
    let pack = fixture_pack();
    let origin = Instant::now();
    let (mut runner, _resources) = real_runner(&pack, None, origin);
    runner.eval(r#"
        const h=document.body.appendChild(document.createElement('div'));
        h.contentEditable='true'; h.style.cssText='font:16px/20px monospace;width:200px;height:24px;overflow:auto';
        h.innerHTML='<div>one two three</div><div>x</div><div>one two three</div>';
        const a=h.firstChild.firstChild,b=h.children[1].firstChild,c=h.lastChild.firstChild;
        const s=getSelection(), events=[];
        h.addEventListener('beforeinput',e=>events.push(e.type)); h.addEventListener('input',e=>events.push(e.type));
        h.focus(); s.collapse(a,0);
    "#).unwrap();
    let press = |r: &mut DocumentRunner<'_>, key: &str, modifiers: Modifiers, repeat, composing| {
        let mut task = input(
            BODY,
            origin,
            1,
            Input::Key {
                kind: KeyKind::Down,
                key: key.into(),
                code: key.into(),
                location: 0,
                repeat,
                composing,
            },
        );
        task.modifiers = modifiers;
        r.input(&task).unwrap();
    };
    let word = Modifiers {
        shift: true,
        ctrl: !cfg!(target_os = "macos"),
        alt: cfg!(target_os = "macos"),
        ..Default::default()
    };
    press(&mut runner, "ArrowRight", word, false, false);
    assert_eq!(
        runner
            .eval("[s.anchorNode===a,s.anchorOffset,s.focusOffset]")
            .unwrap(),
        if cfg!(target_os = "windows") {
            "[true,0,4]"
        } else {
            "[true,0,3]"
        }
    );
    runner.eval("s.collapse(a,7)").unwrap();
    press(&mut runner, "ArrowDown", Default::default(), false, false);
    assert_eq!(
        runner.eval("[s.focusNode===b,s.focusOffset]").unwrap(),
        "[true,1]"
    );
    press(&mut runner, "ArrowDown", Default::default(), true, false);
    assert_eq!(
        runner
            .eval("[s.focusNode===c,s.focusOffset,h.scrollTop>0]")
            .unwrap(),
        "[true,7,true]"
    );
    let edge = if cfg!(target_os = "macos") {
        "ArrowRight"
    } else {
        "End"
    };
    press(
        &mut runner,
        edge,
        Modifiers {
            meta: cfg!(target_os = "macos"),
            ..Default::default()
        },
        false,
        false,
    );
    assert_eq!(runner.eval("s.focusOffset").unwrap(), "13");
    runner
        .eval("h.addEventListener('keydown',e=>e.preventDefault(),{once:true})")
        .unwrap();
    press(&mut runner, "ArrowLeft", Default::default(), false, false);
    press(&mut runner, "ArrowLeft", Default::default(), false, true);
    assert_eq!(runner.eval("[s.focusOffset,events]").unwrap(), "[13,[]]");
}

#[test]
fn native_scroll_actions_use_the_dom_scrollport_and_window_coordinates() {
    use oxreact_types::{
        DocumentId,
        a11y::{A11yNode, accesskit as ax},
    };
    let pack = fixture_pack();
    let now = Instant::now();
    let (mut runner, _resources) = real_runner(&pack, None, now);
    runner.eval(r#"
        document.body.innerHTML = '';
        document.body.style.margin = '0px';
        const pane = document.body.appendChild(document.createElement('div'));
        pane.id = 'pane';
        pane.style.cssText = 'position:relative;left:8px;top:12px;width:120px;height:100px;overflow:scroll;font-size:12px;line-height:18px';
        const filler = pane.appendChild(document.createElement('div'));
        filler.style.cssText = 'width:600px;height:600px';
        const item = filler.appendChild(document.createElement('div'));
        item.id = 'item';
        item.style.cssText = 'position:absolute;left:200px;top:300px;width:8px;height:8px';
        let wheel = 0; pane.onwheel = () => ++wheel;
    "#).unwrap();
    let mut tick = tick(now, 1, 16);
    tick.viewport.scale = 2.;
    tick.viewport.device = [640, 480];
    runner.frame(tick).unwrap();
    let pane = get_node(&mut runner, &pack, "pane");
    let item = get_node(&mut runner, &pack, "item");
    let send = |runner: &mut DocumentRunner, node, action, data| {
        runner
            .dispatch_accessibility_action(
                A11yNode::Dom(DocumentId::ROOT.node(node)),
                &ax::ActionRequest {
                    action,
                    data,
                    target_tree: ax::TreeId::ROOT,
                    target_node: ax::NodeId(1),
                },
            )
            .unwrap();
    };
    // Chromium 159 AXObject::Scroll moves 4/5ths of a page; scroll offsets
    // use local pixels, whereas the native destination uses window coordinates.
    send(
        &mut runner,
        pane,
        ax::Action::ScrollDown,
        Some(ax::ActionData::ScrollUnit(ax::ScrollUnit::Page)),
    );
    assert_eq!(
        runner
            .eval("Math.abs(pane.scrollTop - Math.round(pane.clientHeight * .8)) <= 1")
            .unwrap(),
        "true"
    );
    send(
        &mut runner,
        pane,
        ax::Action::ScrollUp,
        Some(ax::ActionData::ScrollUnit(ax::ScrollUnit::Item)),
    );
    assert_eq!(
        runner
            .eval("Math.abs(pane.scrollTop + 18 - Math.round(pane.clientHeight * .8)) <= 1")
            .unwrap(),
        "true"
    );
    send(&mut runner, pane, ax::Action::ScrollRight, None);
    send(&mut runner, pane, ax::Action::ScrollLeft, None);
    assert_eq!(runner.eval("pane.scrollLeft").unwrap(), "0");
    send(
        &mut runner,
        pane,
        ax::Action::SetScrollOffset,
        Some(ax::ActionData::SetScrollOffset(ax::Point::new(36., 22.))),
    );
    assert_eq!(
        runner.eval("[pane.scrollLeft,pane.scrollTop]").unwrap(),
        "[36,22]"
    );
    // The pinned AT-SPI ScrollTo(TOP_EDGE) trace preserves horizontal offset
    // even when the target is entirely outside the horizontal scrollport.
    send(
        &mut runner,
        item,
        ax::Action::ScrollIntoView,
        Some(ax::ActionData::ScrollHint(ax::ScrollHint::TopEdge)),
    );
    assert_eq!(
        runner
            .eval("[pane.scrollLeft,item.getBoundingClientRect().y]")
            .unwrap(),
        "[36,12]"
    );
    send(
        &mut runner,
        item,
        ax::Action::ScrollIntoView,
        Some(ax::ActionData::ScrollHint(ax::ScrollHint::TopLeft)),
    );
    assert_eq!(
        runner
            .eval("[item.getBoundingClientRect().x,item.getBoundingClientRect().y]")
            .unwrap(),
        "[8,12]"
    );
    send(
        &mut runner,
        item,
        ax::Action::ScrollToPoint,
        Some(ax::ActionData::ScrollToPoint(ax::Point::new(32., 44.))),
    );
    assert_eq!(
        runner
            .eval("[item.getBoundingClientRect().x,item.getBoundingClientRect().y,wheel]")
            .unwrap(),
        "[16,22,0]"
    );
}
