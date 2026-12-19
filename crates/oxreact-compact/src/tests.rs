// SPDX-License-Identifier: MIT
//! In-process traces. No window, display server or GPU required.
use super::CompactDocument;
use oxreact_assets::Pack;
use oxreact_cli::{
    html::compile_html_to_document_bin,
    pack::{MimeSpec, PackBuilder},
};
use oxreact_types::{Point, pack::DOCUMENT_PATH};
use serde_json::{Value, json};
use std::{fs, io::Write, path::Path, process::Command, sync::Arc};

fn open(dir: &Path, bytecode: bool) -> Result<CompactDocument, String> {
    fn add(builder: &mut PackBuilder, root: &Path, dir: &Path) {
        for entry in fs::read_dir(dir).unwrap() {
            let file = entry.unwrap().path();
            if file.is_dir() {
                add(builder, root, &file);
            } else {
                let name = file
                    .strip_prefix(root)
                    .unwrap()
                    .to_str()
                    .unwrap()
                    .replace('\\', "/");
                builder
                    .add_entry(
                        format!("/{name}"),
                        MimeSpec::from_path(&file),
                        fs::read(&file).unwrap(),
                    )
                    .unwrap();
            }
        }
    }
    let html = fs::read_to_string(dir.join("index.html")).unwrap();
    let mut builder = PackBuilder::new();
    let binary = MimeSpec::from_mime("application/octet-stream");
    let initial = compile_html_to_document_bin(&html, "/index.html").unwrap();
    builder
        .add_entry(DOCUMENT_PATH, binary.clone(), initial.bytes)
        .unwrap();
    add(&mut builder, dir, dir);
    if bytecode {
        for (name, bytes) in oxreact_bytecode::precompile(dir, "index.html").unwrap() {
            builder.add_entry(name, binary.clone(), bytes).unwrap();
        }
    }
    let mut file = tempfile::tempfile().unwrap();
    file.write_all(&builder.build_v2().unwrap()).unwrap();
    let pack = Pack::open_file(file).unwrap();
    CompactDocument::open(Arc::new(pack), 800, 600, 1.0)
}

fn fixture(html: &str, sources: &[(&str, &str)]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("index.html"), html).unwrap();
    for (path, source) in sources {
        let path = dir.path().join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, source).unwrap();
    }
    dir
}

fn read(doc: &CompactDocument, expr: &str) -> Value {
    let encoded = doc.eval(&format!("JSON.stringify(\n{expr}\n)")).unwrap();
    serde_json::from_str(&encoded).unwrap()
}

#[test]
fn module_graph_and_async_startup() {
    let dir = fixture(
        r#"<!doctype html>
        <script>implicitGlobal = [1]; Promise.resolve().then(()=>implicitGlobal.push(2))</script>
        <script type="module" src="/app/main.js"></script>
        <script type="module">implicitGlobal.push(6)</script>"#,
        &[
            (
                "app/main.js",
                r#"import { n, increment } from "./count.js";
            export function initial(){return 2}
            increment(); implicitGlobal.push(n);
            await new Promise(r=>setTimeout(r,0));
            const lazy = await import('../lazy.js');
            implicitGlobal.push(lazy.value, ++globalThis.runs);
            globalThis.originURL = import.meta.url;
            await import('./../lazy.js');"#,
            ),
            (
                "app/count.js",
                "import { initial } from './main.js'; export let n=initial(); export function increment(){n++}",
            ),
            ("lazy.js", "globalThis.runs=4; export const value=4;"),
        ],
    );
    for compiled in [false, true] {
        let doc = open(dir.path(), compiled).unwrap();
        doc.frame().unwrap();
        assert_eq!(
            read(
                &doc,
                "[implicitGlobal, runs, originURL, document.readyState]"
            ),
            json!([
                [1, 2, 3, 4, 5, 6],
                5,
                "http://oxreact.invalid/app/main.js",
                "complete"
            ])
        );
        doc.shutdown().unwrap();
    }
}

#[test]
fn denied_imports_reject_and_exceptions_keep_stacks() {
    let dir = fixture("<!doctype html>", &[]);
    let doc = open(dir.path(), false).unwrap();
    doc.eval(r#"globalThis.denied = [];
        for (const name of ["nonexistent","./missing.js","https://example.org/a.js","oxreact-runtime:///index.js","/a%2fb.js","/__oxreact_aot/hidden.js"])
           import(name).catch(()=>denied.push(name));"#).unwrap();
    assert_eq!(doc.eval("denied.length").unwrap(), "6");
    let error = doc
        .eval("function broken(){throw Error('oops')} broken()")
        .unwrap_err();
    assert!(
        error.contains("oops") && error.contains("broken"),
        "{error}"
    );
    assert!(
        doc.eval("queueMicrotask(()=>{throw Error('job error')})")
            .unwrap_err()
            .contains("job error")
    );
    assert_eq!(doc.eval("1+1").unwrap(), "2");
    doc.shutdown().unwrap();
    let broken = fixture(
        "<script type=module src='/fail.js'></script>",
        &[("fail.js", "throw Error('startup failure')")],
    );
    assert!(
        open(broken.path(), false)
            .unwrap_err()
            .contains("startup failure")
    );
}

#[test]
fn isolated_realms_tasks_rejections_and_shutdown() {
    let dir = fixture("<!doctype html>", &[]);
    let doc = open(dir.path(), false).unwrap();
    let second = open(dir.path(), false).unwrap();
    let semantics = read(&doc, include_str!("../tests/semantics.js"));
    eprintln!("QuickJS-ng semantics {semantics}");
    for name in [
        "bigint",
        "coercion",
        "eval",
        "finalization",
        "proxy",
        "regexp",
        "weakRef",
    ] {
        assert_eq!(semantics[name], true, "{name}");
    }
    doc.eval(r#"globalThis.trace=[];
      const cancelled=setTimeout(()=>trace.push(0),0); clearTimeout(cancelled);
      setTimeout(()=>{trace.push(3); queueMicrotask(()=>trace.push(4))},0);
      queueMicrotask(()=>trace.push(1)); Promise.resolve().then(()=>trace.push(2));
      requestAnimationFrame(()=>{trace.push(5); requestAnimationFrame(()=>trace.push(6))});
      const source={}; source.link=source; source.m=new Map([[source,42]]);
      const copy=structuredClone(source); if(copy===source || copy.link!==copy || copy.m.get(copy)!==42) throw Error("alias");
      globalThis.errors=[];
      addEventListener("unhandledrejection",e=>{e.preventDefault(); errors.push(e.reason)});
      addEventListener("rejectionhandled",()=>errors.push("handled"));
      Promise.reject("ignored").catch(()=>{});
      globalThis.later = Promise.reject("uncaught");"#).unwrap();
    assert_eq!(read(&doc, "trace"), json!([1, 2]));
    doc.eval("later.catch(()=>{})").unwrap();
    assert_eq!(read(&doc, "errors"), json!(["uncaught", "handled"]));
    doc.frame().unwrap();
    assert_eq!(read(&doc, "trace"), json!([1, 2, 3, 4, 5]));
    doc.frame().unwrap();
    assert_eq!(read(&doc, "trace"), json!([1, 2, 3, 4, 5, 6]));
    assert_eq!(second.eval("typeof trace").unwrap(), "undefined");
    doc.eval("setTimeout(()=>{throw Error('late callback')},0)")
        .unwrap();
    doc.shutdown().unwrap();
    second.shutdown().unwrap();
}

fn click(doc: &CompactDocument, selector: &str) {
    let position = read(
        doc,
        &format!(
            r#"(()=>{{ const r=document.querySelector('{selector}').getBoundingClientRect();
        return [r.x+r.width/2,r.y+r.height/2] }})()"#
        ),
    );
    let x = position[0].as_f64().unwrap() as f32;
    let y = position[1].as_f64().unwrap() as f32;
    let target = doc
        .bridge()
        .hit_test(Point { x, y })
        .unwrap()
        .unwrap()
        .raw();
    for (id, kind, buttons) in [(1, "pointerdown", 1), (2, "pointerup", 0)] {
        let message = json!({"id":id,"type":kind,"target":target,"related":0,"cancelable":true,
          "fields":{"x":x,"y":y,"button":0,"buttons":buttons,"pointerId":1,"pointerType":"mouse",
                    "isPrimary":true,"samples":[],"boundaryUpdate":false}});
        doc.eval(&format!(
            "__oxreact.dispatchInput({{...{message},time:performance.now()}})"
        ))
        .unwrap();
        doc.pump().unwrap();
    }
}

fn vite(project: &str) -> tempfile::TempDir {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap();
    let dist = tempfile::tempdir_in(root.join("target")).unwrap();
    assert!(
        Command::new("node")
            .current_dir(&root)
            .args([
                "scripts/with-timeout.mjs",
                "90",
                "node",
                "node_modules/vite/bin/vite.js",
                "build",
                project,
                "--outDir"
            ])
            .arg(dist.path())
            .status()
            .unwrap()
            .success()
    );
    dist
}

#[test]
fn unchanged_react_counter() {
    let dist = vite("apps/counter");
    for compiled in [false, true] {
        let doc = open(dist.path(), compiled).unwrap();
        doc.frame().unwrap();
        let snapshot = r#"[document.querySelector('[data-testid=count]').textContent,
          [...document.querySelectorAll('li')].map(i=>i.textContent),document.activeElement?.dataset?.testid]"#;
        assert_eq!(read(&doc, snapshot), json!(["0", [], null]));
        click(&doc, "[data-testid=inc]");
        click(&doc, "[data-testid=inc]");
        let changed = read(&doc, snapshot);
        assert_eq!(changed, json!(["2", ["+1 → 1", "+1 → 2"], "inc"]));
        let tree = doc.bridge().accessibility().unwrap();
        assert!(tree.nodes.iter().any(|(id, node)| Some(*id) == tree.focus
            && node.label() == Some("+1")
            && node.role() == accesskit::Role::Button));
        let geometry = read(
            &doc,
            r#"(()=>{const el=document.querySelector(".card");const w=el.getBoundingClientRect().width;
           el.style.width="407px";return [w,el.getBoundingClientRect().width]})()"#,
        );
        assert_eq!(geometry, json!([360, 407]));
        eprintln!("bytecode={compiled} clicked={changed} geometry={geometry}");
        click(&doc, "[data-testid=reset]");
        assert_eq!(read(&doc, snapshot), json!(["0", [], "reset"]));
        doc.shutdown().unwrap();
    }
}

#[test]
fn conditional_react_mount_measure_and_cleanup() {
    let dist = vite("tests/aot/traces/fixtures/conditional-counter");
    let snapshot = r#"[document.querySelector('[data-testid=count]').textContent,
        !!document.querySelector('[data-testid=below-threshold]'),
        document.querySelector('[data-testid=threshold-banner]')?.textContent,
        [...document.querySelectorAll('li')].map(i=>i.textContent)]"#;
    for compiled in [false, true] {
        let doc = open(dist.path(), compiled).unwrap();
        doc.frame().unwrap();
        assert_eq!(read(&doc, snapshot), json!(["0", true, null, []]));
        click(&doc, "[data-testid=inc]");
        click(&doc, "[data-testid=inc]");
        assert_eq!(
            read(&doc, snapshot),
            json!(["2", false, "Threshold reached: 2", ["threshold:mount"]])
        );
        click(&doc, "[data-testid=batch-inc]");
        assert_eq!(
            read(&doc, snapshot),
            json!(["4", false, "Threshold reached: 4", ["threshold:mount"]])
        );
        click(&doc, "[data-testid=grow-and-measure]");
        let measured = doc
            .eval("document.querySelector('[data-testid=geometry-readout]').textContent")
            .unwrap();
        assert!(measured.starts_with("40 -> 120 (+80px, w="), "{measured}");
        click(&doc, "[data-testid=reset]");
        let reset = read(&doc, snapshot);
        assert_eq!(
            reset,
            json!(["0", true, null, ["threshold:mount", "threshold:unmount"]])
        );
        eprintln!("bytecode={compiled} conditional={reset} geometry={measured}");
        click(&doc, "[data-testid=unmount-root]");
        assert_eq!(
            read(
                &doc,
                "[document.body.dataset.appUnmounted,document.querySelector('#root').childElementCount]"
            ),
            json!(["true", 0])
        );
        doc.shutdown().unwrap();
    }
}

#[test]
fn nested_constructor_check_preserves_custom_elements() {
    let dir = fixture(
        r#"<!doctype html><script type="module" src="/register.js"></script>"#,
        &[(
            "register.js",
            r#"class Registered extends HTMLElement {
            connectedCallback() { this.textContent = "connected"; }
        }
        customElements.define("registered-tag", Registered);
        document.body.appendChild(document.createElement("registered-tag"));
        try { customElements.define("arrow-tag", () => ({})) }
        catch (error) { globalThis.invalidRejected = error instanceof TypeError; }"#,
        )],
    );
    for compiled in [false, true] {
        let doc = open(dir.path(), compiled).unwrap();
        assert_eq!(
            read(
                &doc,
                "[document.querySelector('registered-tag').textContent,invalidRejected]"
            ),
            json!(["connected", true])
        );
        doc.shutdown().unwrap();
    }
}

#[test]
fn posted_continuation_runs_after_nested_jobs_before_next_task() {
    let dir = fixture("<!doctype html>", &[]);
    let doc = open(dir.path(), false).unwrap();
    doc.eval(
        r#"globalThis.order = [];
        __oxreact.postTask(() => {
            order.push("request");
            Promise.resolve().then(() => queueMicrotask(() => order.push("nested")));
        }, () => {
            order.push("advance");
            queueMicrotask(() => order.push("committed"));
        });
        __oxreact.postTask(() => order.push("next"));"#,
    )
    .unwrap();
    assert_eq!(read(&doc, "order"), json!([]));
    doc.pump().unwrap();
    assert_eq!(
        read(&doc, "order"),
        json!(["request", "nested", "advance", "committed", "next"])
    );
    doc.shutdown().unwrap();
}

#[test]
fn legacy_regexp_captures_are_snapshots() {
    let dir = fixture("<!doctype html>", &[]);
    let doc = open(dir.path(), false).unwrap();
    assert_eq!(
        read(
            &doc,
            r#"(() => {
          const matched = "M 123".match(/^([a-zA-Z])/);
          matched[1] = "changed";
          const token = RegExp.$1;
          const length = RegExp.$1.length;
          /(1)(2)(x)?/.test("M 123");
          /no/.exec("M 123");
          return [token, length, RegExp.$1, RegExp.$2, RegExp.$3, RegExp.lastMatch,
            RegExp.lastParen, RegExp.leftContext, RegExp.rightContext, RegExp.input];
        })()"#
        ),
        json!(["M", 1, "1", "2", "", "12", "", "M ", "3", "M 123"])
    );
    doc.shutdown().unwrap();
}

#[test]
fn locale_decimal_grouping_and_rounding() {
    let dir = fixture("<!doctype html>", &[]);
    let doc = open(dir.path(), false).unwrap();
    assert_eq!(
        read(
            &doc,
            r#"(() => {
          const formatter = Intl.NumberFormat("de-de", {maximumFractionDigits: 2});
          let unsupported;
          try { new Intl.NumberFormat("en-US", {style: "currency", currency: "USD"}); }
          catch(e) { unsupported = e instanceof RangeError; }
          return [formatter.resolvedOptions().locale, formatter.format(-1234.235),
            (10000).toLocaleString("en-US"), (9007199254740993n).toLocaleString("en-US"),
            new Intl.NumberFormat("en-US", { minimumFractionDigits: 2 }).format(-0),
            new Intl.NumberFormat().format(42), unsupported];
        })()"#
        ),
        json!([
            "de-DE",
            "-1.234,24",
            "10,000",
            "9,007,199,254,740,993",
            "-0.00",
            "42",
            true
        ])
    );
    doc.shutdown().unwrap();
}

#[test]
fn indexed_db_request_microtasks_can_extend_transaction() {
    let dir = fixture("<!doctype html>", &[]);
    let doc = open(dir.path(), false).unwrap();
    doc.eval(
        r#"globalThis.phases = [];
      const request = indexedDB.open("transactions", 1);
      request.onupgradeneeded = () => request.result.createObjectStore("values");
      request.onsuccess = () => {
        const db = request.result;
        const tx = db.transaction("values", "readwrite");
        const values = tx.objectStore("values");
        values.put("first", 1).onsuccess = () => Promise.resolve().then(() => {
          phases.push("promise");
          values.put("second", 2).onsuccess = () => phases.push("saved");
        });
        tx.oncomplete = () => {
          phases.push("complete");
          const read = db.transaction("values").objectStore("values").get(2);
          read.onsuccess = () => { phases.push(read.result); db.close(); };
        };
      };"#,
    )
    .unwrap();
    doc.pump().unwrap();
    doc.frame().unwrap();
    assert_eq!(
        read(&doc, "phases"),
        json!(["promise", "saved", "complete", "second"])
    );
    doc.shutdown().unwrap();
}

#[test]
fn reporting_listener_failures_preserves_dispatch_and_the_original_exception() {
    let dir = fixture("<!doctype html>", &[]);
    let doc = open(dir.path(), false).unwrap();
    let observed = read(
        &doc,
        r#"(() => {
        let observed, next = false, receiver;
        const original = new TypeError("listener");
        const target = new EventTarget();
        window.addEventListener("error", event => { observed = event.error; });
        console.error = () => { throw new Error("logging failure"); };
        target.addEventListener("go", function () { receiver = this; throw original; });
        target.addEventListener("go", () => { next = true; });
        const ok = target.dispatchEvent(new Event("go"));
        const stack = original.stack;
        original.stack = "edited";
        return [ok, observed === original, receiver === target, next,
                stack.startsWith("TypeError: listener\n"), original.stack];
    })()"#,
    );
    assert_eq!(observed, json!([true, true, true, true, true, "edited"]));
    doc.shutdown().unwrap();
}

#[test]
fn frame_blank_and_nested_globals() {
    let dir = fixture(
        "<!doctype html><body><iframe></iframe><script>globalThis.tag=frames[0].document.body.localName</script>",
        &[],
    );
    let doc = open(dir.path(), false).unwrap();
    let value = read(
        &doc,
        r#"(()=>{
      const frame=document.createElement('iframe');
      frame.name='preview';
      document.body.append(frame);
      const w=frame.contentWindow,d=frame.contentDocument;
      const nested=d.body.appendChild(d.createElement('iframe'));
      return [tag,length,preview===w,w.parent===window,w.frameElement===frame,w.top===window,
        d===w.document,d.defaultView===w,d instanceof w.Document,w.Document!==Document,w.Array!==Array,
        nested.contentWindow.parent===w,nested.contentWindow.top===window,d.URL,d.compatMode];
    })()"#,
    );
    assert_eq!(
        value,
        json!([
            "body",
            2,
            true,
            true,
            true,
            true,
            true,
            true,
            true,
            true,
            true,
            true,
            true,
            "about:blank",
            "BackCompat"
        ])
    );
    doc.shutdown().unwrap();
}

#[test]
fn frame_navigation_modules_and_isolation() {
    let dir = fixture(
        r#"<!doctype html><body><script>
      globalThis.events=[];
      onmessage=e=>events.push([e.data,e.source===frame.contentWindow]);
      globalThis.frame=document.createElement("iframe");
      frame.srcdoc='<base href="/preview/"><body><script>parent.events.push(document.querySelector("p")===null); parent.postMessage("hi","*"); onload=()=>parent.events.push("child")<\/script><p>ready</p><script type=module src="./index.js"><\/script>';
      frame.onload=()=>events.push("element");
      onload=()=>events.push("parent");
      document.body.append(frame);
      globalThis.saved=frame.contentWindow;
      globalThis.old=saved.document;
      globalThis.ctor=saved.Array;
      saved.marker=12;
    </script>"#,
        &[
            (
                "preview/index.js",
                "import {v} from './module.js';parent.events.push([v,import.meta.url,document.querySelector('p').textContent]);",
            ),
            ("preview/module.js", "export const v='loaded'"),
            ("served.html", "<!doctype html><p>served</p>"),
        ],
    );
    for compiled in [false, true] {
        let doc = open(dir.path(), compiled).unwrap();
        doc.frame().unwrap();
        let state = read(
            &doc,
            r#"[events,saved===frame.contentWindow,old!==saved.document,old.defaultView,saved.Array===ctor,saved.marker,saved.document.URL,saved.document.baseURI]"#,
        );
        assert_eq!(
            state,
            json!([
                [
                    true,
                    ["loaded", "http://oxreact.invalid/preview/index.js", "ready"],
                    "child",
                    "element",
                    "parent",
                    ["hi", true]
                ],
                true,
                true,
                null,
                true,
                12,
                "about:srcdoc",
                "http://oxreact.invalid/preview/"
            ])
        );
        doc.eval("frame.src='/served.html';frame.removeAttribute('srcdoc');frame.srcdoc='superseded';frame.removeAttribute('srcdoc')").unwrap();
        doc.frame().unwrap();
        doc.frame().unwrap();
        assert_eq!(
            read(
                &doc,
                "[saved===frame.contentWindow,ctor!==saved.Array,typeof saved.marker,saved.document.body.textContent,saved.location.href]"
            ),
            json!([
                true,
                true,
                "undefined",
                "served",
                "http://oxreact.invalid/served.html"
            ])
        );
        doc.eval(
            r#"frame.setAttribute("sandbox","");frame.srcdoc="<script>parent.leak=1</script>""#,
        )
        .unwrap();
        doc.frame().unwrap();
        let denied = "(()=>{let err;try{saved.document}catch(e){err=e.name}return [frame.contentDocument,typeof leak,frame.contentWindow===saved,err]})()";
        assert_eq!(
            read(&doc, denied),
            json!([null, "undefined", true, "SecurityError"])
        );
        doc.eval("frame.src='https://example.org/';frame.removeAttribute('srcdoc');frame.removeAttribute('sandbox')").unwrap();
        doc.frame().unwrap();
        assert_eq!(
            read(&doc, denied),
            json!([null, "undefined", true, "SecurityError"])
        );
        doc.eval("frame.removeAttribute('src')").unwrap();
        doc.frame().unwrap();
        assert_eq!(doc.eval("saved.document.URL").unwrap(), "about:blank");
        doc.shutdown().unwrap();
    }
}

#[test]
fn frame_preview_react_portal_and_packaged_file() {
    let dir = vite("apps/frame-preview");
    for compiled in [false, true] {
        let doc = open(dir.path(), compiled).unwrap();
        doc.frame().unwrap();
        assert_eq!(
            doc.eval("frames[0].document.querySelector('#draft').textContent")
                .unwrap(),
            "Select draft"
        );
        let draft = doc.frames.ids()[0];
        click_in_frame(&doc, draft, "#draft");
        doc.pump().unwrap();
        let status = "document.querySelector('#status').textContent";
        assert_eq!(doc.eval(status).unwrap(), "Draft selected");
        click(&doc, "#update");
        doc.frame().unwrap();
        assert_eq!(doc.eval(status).unwrap(), "Proof 1");
        assert!(doc.eval_in(draft, "document.title").is_err());
        let proof = doc.frames.ids()[0];
        doc.eval_in(
            proof,
            "const input=document.querySelector('input');input.focus();input.value='hello'",
        )
        .unwrap();
        click_in_frame(&doc, proof, "#send");
        doc.pump().unwrap();
        assert_eq!(doc.focused_document().unwrap(), proof);
        assert_eq!(doc.eval(status).unwrap(), "hello");
        click(&doc, "#file");
        doc.frame().unwrap();
        doc.frame().unwrap();
        assert_eq!(doc.eval(status).unwrap(), "File opened");
        click(&doc, "#close");
        doc.frame().unwrap();
        assert_eq!(
            read(&doc, &format!("[length,{status}]")),
            json!([0, "Closed"])
        );
        assert!(doc.frames.ids().is_empty());
        doc.shutdown().unwrap();
    }
}

#[test]
fn frame_message_channels_and_removal() {
    let dir = fixture("<!doctype html><body>", &[]);
    let doc = open(dir.path(), false).unwrap();
    doc.eval(
        r#"globalThis.events=[];
        const make=()=>document.body.appendChild(document.createElement("iframe"));
        const a=make().contentWindow,b=make().contentWindow;
        a.Function("onmessage=e=>parent.events.push([e.data,e.source===parent.frames[1]])")();
        b.Function(`onmessage=e=>{
          parent.events.push([e.data.tag,e.source===parent.frames[0],e.source===parent,
              e.origin===origin,e.isTrusted,e.data instanceof Object,e.data.bytes[0]]);
          if(e.data.tag==='own')e.source.postMessage('reply');
        }`)();
        a.Function(`globalThis.send=tag=>{
          const bytes=new Uint8Array([17]);
          parent.frames[1].postMessage({tag,bytes},{transfer:[bytes.buffer]});
          if(bytes.byteLength)throw Error('transfer did not detach');
        }; setTimeout(()=>send('own'),0)`)();
        a.send('nested');
        const removed=make();
        removed.contentWindow.onmessage=()=>events.push("leaked");
        removed.contentWindow.setTimeout(()=>events.push("timer"),0);
        removed.contentWindow.postMessage("queued");
        const saved=removed.contentWindow;
        removed.contentWindow.postMessage({get x(){removed.remove();return 1}});
        const after=new ArrayBuffer(4);
        saved.postMessage("after removal", {transfer:[after]});
        if (after.byteLength) throw Error("removed target skipped serialization");
        const skip=new ArrayBuffer(4);
        b.postMessage("skip","https://elsewhere.test",[skip]);"#,
    )
    .unwrap();
    assert_eq!(read(&doc, "[events.length,skip.byteLength]"), json!([0, 0]));
    doc.pump().unwrap();
    assert_eq!(
        read(&doc, "events.sort()"),
        json!([
            ["nested", false, true, true, true, true, 17],
            ["own", true, false, true, true, true, 17],
            ["reply", true]
        ])
    );
    doc.shutdown().unwrap();
}

// Resolve the same display list, transforms, clips and resource prefix as
// the desktop presenter, without a window system or GPU.
fn painted_hits(doc: &CompactDocument) -> oxreact_paint::HitSnapshot {
    use oxreact_paint::{CommittedFrame, HitSnapshot, SelectionPaint, build_window_frame};
    use oxreact_types::{
        DocumentId,
        render::{FrameFocus, FrameId},
    };
    let bridge = doc.bridge();
    bridge.layout().unwrap();
    let viewport = bridge.tick().viewport;
    let watermark = bridge.resources().watermark();
    let focus = FrameFocus {
        active_document: doc.focused_document().unwrap(),
        window_active: true,
    };
    let frame = bridge
        .with_documents(|fragments, mirror, documents| {
            build_window_frame(
                DocumentId::ROOT,
                fragments,
                mirror,
                watermark,
                viewport.scale,
                documents,
                SelectionPaint {
                    focus,
                    caret_visible: true,
                },
            )
        })
        .unwrap();
    HitSnapshot::new(&CommittedFrame {
        id: FrameId(1),
        viewport,
        frame,
        publication: None,
        drag_overlay: None,
        debug: None,
    })
}

fn click_in_frame(doc: &CompactDocument, document: oxreact_types::DocumentId, selector: &str) {
    let center = doc
        .eval_in(
            document,
            &format!(
                r#"JSON.stringify((()=>{{
      const rect=document.querySelector('{selector}').getBoundingClientRect();
      return [rect.x+rect.width/2,rect.y+rect.height/2];
    }})())"#
            ),
        )
        .unwrap();
    let [x, y]: [f32; 2] = serde_json::from_str(&center).unwrap();
    let snapshot = painted_hits(doc);
    let point = snapshot
        .document_to_window(document, Point { x, y })
        .unwrap();
    let hit = oxreact_paint::hit_test(&snapshot, point).unwrap();
    assert_eq!(hit.document, document);
    assert!((hit.local.x - x).abs() < 0.01 && (hit.local.y - y).abs() < 0.01);
    for (id, kind, buttons) in [(1, "pointerdown", 1), (2, "pointerup", 0)] {
        let message = json!({"id":id,"type":kind,"target":hit.target.raw(),"related":0,"cancelable":true,
            "fields":{"x":hit.local.x,"y":hit.local.y,"button":0,"buttons":buttons,"pointerId":1,
                "pointerType":"mouse","isPrimary":true,"samples":[],"boundaryUpdate":false}});
        doc.eval_in(
            hit.document,
            &format!("__oxreact.dispatchInput({{...{message},time:performance.now()}})"),
        )
        .unwrap();
        doc.pump().unwrap();
    }
}

#[test]
fn frame_sync_geometry_nested_focus_and_retired_input() {
    let dir = fixture("<!doctype html><body>", &[]);
    let doc = open(dir.path(), false).unwrap();
    doc.eval(r#"const outer=document.createElement('iframe');
      outer.style.cssText='width:200px;height:90px;border:4px solid;padding:6px;transform:scale(1.25);transform-origin:0 0';
      const w=document.body.appendChild(outer).contentWindow;
      const box=w.document.body.appendChild(w.document.createElement('div'));
      box.style.cssText='position:fixed;right:0;bottom:0;width:25%;height:20px';
      const media=w.matchMedia('(min-width: 150px)');
      const measure=()=>{const r=box.getBoundingClientRect();return [w.innerWidth,w.innerHeight,media.matches,r.x,r.y,r.width,r.height]};
    "#).unwrap();
    assert_eq!(
        read(&doc, "[measure(),(outer.style.width='100px',measure())]"),
        json!([
            [200, 90, true, 150, 70, 50, 20],
            [100, 90, false, 75, 70, 25, 20]
        ])
    );
    doc.eval(
        r#"const nested=w.document.createElement('iframe');
      nested.style.cssText='position:fixed;left:0;top:0;width:50%;height:50px;border:0';
      w.document.body.append(nested);
      outer.style.width='180px';
      const inside=nested.contentWindow;
      inside.document.body.innerHTML='<button>child</button>';
      inside.document.querySelector('button').onclick=e=>window.trusted=e.isTrusted;
      w.onresize=()=>window.lastWidth=w.innerWidth;
    "#,
    )
    .unwrap();
    assert_eq!(doc.eval("inside.innerWidth").unwrap(), "90");
    doc.resize(800, 600, 1.25).unwrap();
    doc.frame().unwrap();
    let id = doc.frames.ids()[1];
    assert_eq!(
        read(&doc, "[lastWidth,inside.devicePixelRatio]"),
        json!([180, 1.25])
    );
    click_in_frame(&doc, id, "button");
    assert_eq!(doc.focused_document().unwrap(), id);
    assert_eq!(
        read(
            &doc,
            "[trusted,document.activeElement===outer,w.document.activeElement===nested]"
        ),
        json!([true, true, true])
    );
    let old = painted_hits(&doc);
    doc.eval("outer.remove()").unwrap();
    assert_eq!(
        doc.focused_document().unwrap(),
        oxreact_types::DocumentId::ROOT
    );
    assert!(old.regions.contains_document(id));
    assert!(!painted_hits(&doc).regions.contains_document(id));
    assert!(doc.eval_in(id, "parent.leak=true").is_err());
    doc.shutdown().unwrap();
}

#[test]
fn frame_shared_storage_and_receiver_local_clone() {
    let dir = fixture(
        "<!doctype html><body><iframe></iframe><iframe></iframe>",
        &[],
    );
    let doc = open(dir.path(), false).unwrap();
    doc.eval(r#"const first=frames[0],second=frames[1];
      globalThis.observed=[];
      onstorage=e=>observed.push([e.key,e.newValue,e.storageArea===sessionStorage]);
      sessionStorage.setItem('preview','root');
      const initial=first.sessionStorage.preview;
      second.sessionStorage.setItem('preview','sibling');
      const foreign=first.document.body;
      const bytes=new Uint8Array([4,6]);
      const copy=first.structuredClone({bytes},{transfer:[bytes.buffer]});
      function rejected(){try {structuredClone(foreign)}catch(e){return e.name}}
      const before=[initial,sessionStorage.preview,bytes.byteLength,copy.bytes[1],copy instanceof first.Object,copy.bytes instanceof first.Uint8Array,rejected()];
      first.frameElement.srcdoc='<script>window.seen=sessionStorage.preview</script>';
    "#).unwrap();
    doc.frame().unwrap();
    doc.frame().unwrap();
    assert_eq!(
        read(&doc, "[before,first.seen,observed,rejected()]"),
        json!([
            ["root", "sibling", 0, 6, true, true, "DataCloneError"],
            "sibling",
            [["preview", "sibling", true]],
            "DataCloneError"
        ])
    );
    doc.shutdown().unwrap();
}

#[test]
fn frame_callback_generation_and_sender_at_checkpoint() {
    let dir = fixture("<!doctype html><body>", &[]);
    let doc = open(dir.path(), false).unwrap();
    doc.eval(r#"globalThis.jobs=[];
        const first=document.body.appendChild(document.createElement('iframe'));
        first.contentWindow.eval(`
           setTimeout(()=>parent.jobs.push('late timer'),0);
           queueMicrotask(()=>parent.jobs.push('late job'));
           Promise.resolve().then(()=>parent.jobs.push('late promise'));
           requestAnimationFrame(()=>parent.jobs.push('late animation'))`);
        first.remove();
        const second=document.createElement('iframe');
        onmessage=e=>jobs.push([e.data,e.source===second.contentWindow]);
        second.srcdoc='<script>Promise.resolve().then(()=>parent.postMessage("promise"));queueMicrotask(()=>parent.postMessage("queue"));setTimeout(()=>parent.postMessage("task"),0)</script>';
        document.body.append(second);
    "#).unwrap();
    doc.frame().unwrap();
    doc.pump().unwrap();
    assert_eq!(
        read(&doc, "jobs"),
        json!([["promise", true], ["queue", true], ["task", true]])
    );
    doc.shutdown().unwrap();
}

#[test]
fn frame_exceptions_are_reported_to_their_own_window() {
    let dir = fixture("<!doctype html><body><iframe></iframe>", &[]);
    let doc = open(dir.path(), false).unwrap();
    let id = doc.frames.ids()[0];
    doc.eval("globalThis.events=[]; onerror=()=>events.push('parent'); onunhandledrejection=()=>events.push('parent')").unwrap();
    doc.eval_in(id,r#"addEventListener('unhandledrejection',e=>{e.preventDefault();parent.events.push(e.reason.message)});
        addEventListener('error',e=>{e.preventDefault();parent.events.push(e.error.message)});
        Promise.reject(new Error('reject'));
        queueMicrotask(()=>{throw new Error('microtask')});
        setTimeout(()=>{throw Error('timer')},0);
        requestAnimationFrame(()=>{throw Error('raf')});
    "#).unwrap();
    doc.frame().unwrap();
    assert_eq!(
        read(&doc, "events"),
        json!(["microtask", "reject", "timer", "raf"])
    );
    doc.eval(
        "globalThis.savedHost=frames[0].__oxreact.now;document.querySelector('iframe').remove()",
    )
    .unwrap();
    assert!(doc.eval("savedHost()").unwrap_err().contains("removed"));
    doc.shutdown().unwrap();
}

#[test]
fn rejection_listeners_can_schedule_a_second_notification_in_the_same_checkpoint() {
    let dir = fixture("<!doctype html>", &[]);
    let doc = open(dir.path(), false).unwrap();
    doc.eval(
        r#"globalThis.log = [];
        onunhandledrejection = event => {
          event.preventDefault();
          log.push(event.reason);
          if (event.reason === 1) Promise.reject(2);
        };
        Promise.reject(1); void 0"#,
    )
    .unwrap();
    assert_eq!(read(&doc, "log"), json!([1, 2]));
}

#[test]
fn interrupted_document_can_resume_and_close() {
    use oxreact_types::realm::Interrupt;
    let dir = fixture("<!doctype html>", &[]);
    let doc = open(dir.path(), true).unwrap();
    let stop = doc.interrupt();
    let handle = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(25));
        stop.terminate();
    });
    assert!(doc.eval("for (;;) {}").is_err());
    handle.join().unwrap();
    doc.interrupt().resume();
    assert_eq!(doc.eval("6*7").unwrap(), "42");
    doc.shutdown().unwrap();
}

#[test]
fn xml_documents_preserve_namespaces_and_report_invalid_markup() {
    let dir = fixture("<!doctype html>", &[]);
    let doc = open(dir.path(), false).unwrap();
    assert_eq!(
        read(
            &doc,
            r#"(() => {
        const parse = s => new DOMParser().parseFromString(s, 'application/xml');
        const xml = parse('<a:box xmlns:a="urn:box"><label>ok</label></a:box>');
        return [xml.defaultView, xml.documentElement.namespaceURI, xml.documentElement.textContent,
            parse('<test>').getElementsByTagName('parsererror').length > 0];
    })()"#
        ),
        json!([null, "urn:box", "ok", true])
    );
}

#[test]
fn observer_exception_belongs_to_the_callback_window() {
    let dir = fixture("<!doctype html><div>target</div>", &[]);
    let doc = open(dir.path(), false).unwrap();
    doc.eval(
        r#"
        globalThis.errors = [];
        for (let i = 0; i < 3; i++) {
            const frame = document.createElement("iframe");
            document.body.appendChild(frame);
            frame.contentWindow.onerror = () => { errors.push(i); return true; };
        }
        const observer = new frames[0].ResizeObserver(new frames[1].Function(
            'throw new parent.frames[2].Error("observer");'));
        const child = frames[0].document;
        const target = child.createElement("div");
        target.textContent = "target";
        child.body.appendChild(target);
        observer.observe(target);
        void 0;
    "#,
    )
    .unwrap();
    for _ in 0..3 {
        doc.frame().unwrap();
    }
    assert_eq!(read(&doc, "errors"), json!([1]));
}

#[test]
fn module_resolution_matches_shared_contract() {
    use oxreact_types::realm::{ModuleHost, conformance};
    use url::Url;
    let mut builder = PackBuilder::new();
    builder
        .add_entry(
            "/lib.js",
            MimeSpec::from_mime("text/javascript"),
            b"export default 7".to_vec(),
        )
        .unwrap();
    let mut file = tempfile::tempfile().unwrap();
    file.write_all(&builder.build_v2().unwrap()).unwrap();
    let resolver = super::modules::PackResolver(Arc::new(Pack::open_file(file).unwrap()));
    let parse = |s: &str| Url::parse(s).unwrap();
    let failures = conformance::resolution(&resolver, parse, ToString::to_string);
    assert!(failures.is_empty(), "{failures:?}");
    assert_eq!(
        resolver
            .fetch(&parse("http://oxreact.invalid/lib.js?q"))
            .unwrap(),
        "export default 7"
    );
    assert!(
        resolver
            .fetch(&parse("https://outside.example/lib.js"))
            .is_err()
    );
}

#[test]
fn scheduler_orders_ready_sources_and_checkpoints_in_each_window() {
    let dir = fixture("<!doctype html><iframe></iframe>", &[]);
    let doc = open(dir.path(), false).unwrap();
    for id in [oxreact_types::DocumentId::ROOT, doc.frames.ids()[0]] {
        doc.eval_in(
            id,
            r#"
            globalThis.events = [];
            // The host clock can return the same value several times. Adding
            // and cancelling a later timer must not move an existing one.
            const clock = __oxreact.now;
            __oxreact.now = () => 100;
            __oxreact.postTask(() => {
                events.push('post');
                queueMicrotask(() => events.push('job'));
            }, () => events.push('after'));
            __oxreact.postTask(() => events.push('post2'));
            setTimeout(() => events.push('timer'), 0);
            __oxreact.postTask(() => events.push('post3'));
            clearTimeout(setTimeout(() => events.push('cancelled'), 12));
            requestAnimationFrame(() => {
                events.push('frame');
                __oxreact.postTask(() => events.push('frame task'));
            });
            requestIdleCallback(() => events.push('idle'));
        "#,
        )
        .unwrap();
        doc.frame().unwrap();
        assert_eq!(
            doc.eval_in(id, "events.join(',')").unwrap(),
            "post,job,after,post2,timer,post3,frame"
        );
        doc.frame().unwrap();
        assert_eq!(
            doc.eval_in(id, "__oxreact.now=clock; events.slice(-2).join(',')")
                .unwrap(),
            "frame task,idle"
        );
    }
    doc.shutdown().unwrap();
}

#[test]
fn scheduler_reports_errors_and_drops_retired_continuations() {
    let dir = fixture("<!doctype html><iframe></iframe>", &[]);
    let doc = open(dir.path(), false).unwrap();
    doc.eval(
        r#"
        globalThis.events = [];
        addEventListener('error', e => { events.push(e.error.message); e.preventDefault(); });
        __oxreact.postTask(() => { throw Error('posted'); }, () => events.push('unexpected'));
        setTimeout(() => { throw Error('timer'); }, 0);
        requestAnimationFrame(() => { throw Error('animation'); });
        requestAnimationFrame(() => events.push('next'));
        const f = document.querySelector('iframe');
        f.contentWindow.__oxreact.postTask(() => {
            queueMicrotask(() => f.remove());
        }, () => events.push('retired'));
    "#,
    )
    .unwrap();
    doc.frame().unwrap();
    assert_eq!(
        read(&doc, "events"),
        json!(["posted", "timer", "animation", "next"])
    );
    assert!(doc.frames.ids().is_empty());
    doc.shutdown().unwrap();
}

#[test]
fn scheduler_toggle_source_precedes_later_zero_timer() {
    let dir = fixture(
        "<!doctype html><button>open</button><div popover></div>",
        &[],
    );
    for bytecode in [false, true] {
        let doc = open(dir.path(), bytecode).unwrap();
        doc.eval(
            r#"
            globalThis.events = [];
            const panel = document.querySelector('div'), button = document.querySelector('button');
            for (const name of ['beforetoggle','toggle']) panel.addEventListener(name, e => {
                events.push([name, e.newState, e.source === button]);
                queueMicrotask(() => events.push('job'));
            });
            panel.showPopover({source: button});
            Promise.resolve().then(() => setTimeout(() => events.push('timeout'), 0));
        "#,
        )
        .unwrap();
        doc.pump().unwrap();
        assert_eq!(
            read(&doc, "events"),
            json!([
                ["beforetoggle", "open", true],
                "job",
                ["toggle", "open", true],
                "job",
                "timeout"
            ])
        );
        doc.shutdown().unwrap();
    }
}

#[test]
fn scheduler_resize_loop_defers_followup_until_after_animation() {
    let dir = fixture("<!doctype html><iframe></iframe>", &[]);
    let doc = open(dir.path(), false).unwrap();
    doc.eval("globalThis.trace = []").unwrap();
    for id in [oxreact_types::DocumentId::ROOT, doc.frames.ids()[0]] {
        doc.eval_in(id, r#"
            const log = parent.trace;
            log.length = 0;
            globalThis.answer = null;
            const box = document.body.appendChild(document.createElement('div'));
            box.style.cssText = 'width:40px;height:20px';
            const ro = new ResizeObserver(([entry]) => {
                log.push(entry.contentRect.height);
                queueMicrotask(() => { box.style.height = '21px'; });
            });
            addEventListener('error', e => {
                log.push([e.message, e.isTrusted, e.cancelable, e.error instanceof Error, e.target === window]);
                e.preventDefault();
                box.style.height = '22px';
                fetch('data:text/plain,ready').then(r => r.text()).then(value => { answer = value; });
                queueMicrotask(() => log.push('error job'));
                requestAnimationFrame(() => { log.push('frame'); ro.disconnect(); });
            });
            ro.observe(box);
        "#).unwrap();
        doc.frame().unwrap();
        doc.pump().unwrap();
        doc.pump().unwrap();
        assert_eq!(doc.eval_in(id, "answer").unwrap(), "ready");
        let error = json!([
            "ResizeObserver loop completed with undelivered notifications.",
            true,
            true,
            true,
            true
        ]);
        assert_eq!(read(&doc, "trace"), json!([20, error, "error job"]));
        assert_eq!(doc.next_wake(), Some(std::time::Duration::ZERO));
        doc.frame().unwrap();
        assert_eq!(
            read(&doc, "trace"),
            json!([20, error, "error job", "frame"])
        );
    }
    doc.shutdown().unwrap();
}

fn mouse_over(doc: &CompactDocument, point: Point, down: bool) {
    let hit = oxreact_paint::hit_test(&painted_hits(doc), point).unwrap();
    let fields = json!({
        "x":hit.local.x,"y":hit.local.y,"button":if down {0} else {-1},
        "buttons":if down {1} else {0},"pointerId":7,"pointerType":"mouse",
        "isPrimary":true,"samples":[],"pressure":if down {0.5} else {0.0},
        "shiftKey":true,"boundaryUpdate":false
    });
    doc.record_mouse(point, hit.document.node(hit.target), &fields);
    let message = json!({"id":41,"type":if down {"pointerdown"} else {"pointermove"},
        "target":hit.target.raw(),"related":0,"cancelable":true,"fields":fields});
    doc.eval_in(
        hit.document,
        &format!("__oxreact.dispatchInput({{...{message},time:performance.now()}})"),
    )
    .unwrap();
}

#[test]
fn scheduler_stationary_mouse_tracks_presented_targets_only() {
    use oxreact_types::DocumentId;
    let dir = fixture(
        r#"<!doctype html><style>
        div {position: fixed; left: 0; top: 0; width: 80px; height: 60px}
        </style><div id="under"></div><div id="cover" hidden></div>"#,
        &[],
    );
    let doc = open(dir.path(), false).unwrap();
    let point = Point { x: 23., y: 19. };
    assert_eq!(doc.reconcile_mouse(&painted_hits(&doc)).unwrap(), None);
    mouse_over(&doc, point, false);
    let previous = painted_hits(&doc);
    doc.eval(r#"
        globalThis.events = [];
        for (const kind of ['pointerout','pointerover','pointermove','mousemove']) {
            document.addEventListener(kind, e => {
                events.push([kind,e.target.id,e.relatedTarget?.id,e.clientX,e.pointerId,e.shiftKey,e.isTrusted]);
                if (kind === 'pointerout') queueMicrotask(() => events.push('job'));
            });
        }
        cover.hidden = false;
    "#).unwrap();
    assert_eq!(doc.reconcile_mouse(&previous).unwrap(), None);
    let current = painted_hits(&doc);
    assert_eq!(
        doc.reconcile_mouse(&current).unwrap(),
        Some(DocumentId::ROOT)
    );
    assert_eq!(doc.reconcile_mouse(&current).unwrap(), None);
    assert_eq!(
        read(&doc, "events"),
        json!([
            ["pointerout", "under", "cover", 23, 7, true, true],
            "job",
            ["pointerover", "cover", "under", 23, 7, true, true]
        ])
    );
    doc.eval("events.length=0; cover.hidden=true").unwrap();
    assert_eq!(
        doc.reconcile_mouse(&painted_hits(&doc)).unwrap(),
        Some(DocumentId::ROOT)
    );
    assert_eq!(
        read(&doc, "events"),
        json!([
            ["pointerout", "cover", "under", 23, 7, true, true],
            "job",
            ["pointerover", "under", "cover", 23, 7, true, true]
        ])
    );
    // The same presentation becomes eligible after explicit release.
    mouse_over(&doc, point, true);
    doc.eval("events.length=0; under.setPointerCapture(7); cover.hidden=false")
        .unwrap();
    let covered = painted_hits(&doc);
    assert_eq!(doc.reconcile_mouse(&covered).unwrap(), None);
    assert_eq!(read(&doc, "events"), json!([]));
    doc.eval("under.releasePointerCapture(7)").unwrap();
    assert_eq!(
        doc.reconcile_mouse(&covered).unwrap(),
        Some(DocumentId::ROOT)
    );
    assert_eq!(
        read(&doc, "events.map(e=>Array.isArray(e) ? e[0] : e)"),
        json!(["pointerout", "job", "pointerover"])
    );
    doc.clear_mouse();
    assert_eq!(doc.reconcile_mouse(&current).unwrap(), None);
    assert!(doc.mouse_target().is_none());
    doc.shutdown().unwrap();
}

#[test]
fn scheduler_stationary_mouse_respects_capture_and_frame_generation() {
    use oxreact_types::DocumentId;
    let dir = fixture(
        r#"<!doctype html>
        <div id="under" style="position:fixed;inset:0"></div>
        <iframe style="position:fixed;left:22px;top:12px;width:120px;height:100px;border:0;transform:scale(2);transform-origin:0 0"></iframe>"#,
        &[],
    );
    let doc = open(dir.path(), false).unwrap();
    let id = doc.frames.ids()[0];
    doc.eval(r#"
        globalThis.trace = [];
        const f = document.querySelector("iframe");
        const child = f.contentDocument;
        const box = child.body.appendChild(child.createElement("div"));
        box.style.cssText = "position:fixed;inset:0";
        box.onpointerdown = e => box.setPointerCapture(e.pointerId);
        for (const el of [under,box]) {
            for (const kind of ["pointerover","pointerout","pointermove"]) {
                el.addEventListener(kind,e => trace.push([
                    el === under ? "parent" : "child",kind,e.clientX,e.clientY,e.relatedTarget===null,e.buttons
                ]));
            }
        }
    "#).unwrap();
    let point = Point { x: 42., y: 28. };
    mouse_over(&doc, point, true);
    assert_eq!(doc.mouse_target().unwrap().1.document, id);
    assert_eq!(doc.eval("box.hasPointerCapture(7)").unwrap(), "true");
    doc.eval("trace.length=0; f.style.left='200px'").unwrap();
    let shifted = painted_hits(&doc);
    assert_eq!(doc.reconcile_mouse(&shifted).unwrap(), None);
    assert_eq!(read(&doc, "trace"), json!([]));
    doc.eval("box.releasePointerCapture(7)").unwrap();
    assert_eq!(
        doc.reconcile_mouse(&shifted).unwrap(),
        Some(DocumentId::ROOT)
    );
    assert_eq!(
        read(&doc, "trace"),
        json!([
            ["child", "pointerout", -79, 8, true, 1],
            ["parent", "pointerover", 42, 28, true, 1]
        ])
    );
    doc.eval("trace.length=0; f.style.left='22px'").unwrap();
    let restored = painted_hits(&doc);
    assert_eq!(doc.reconcile_mouse(&restored).unwrap(), Some(id));
    assert_eq!(
        read(&doc, "trace"),
        json!([
            ["parent", "pointerout", 42, 28, true, 1],
            ["child", "pointerover", 10, 8, true, 1]
        ])
    );
    doc.eval("trace.length=0; f.remove()").unwrap();
    assert_eq!(
        doc.reconcile_mouse(&painted_hits(&doc)).unwrap(),
        Some(DocumentId::ROOT)
    );
    assert_eq!(doc.reconcile_mouse(&restored).unwrap(), None);
    assert_eq!(
        read(&doc, "trace"),
        json!([["parent", "pointerover", 42, 28, true, 1]])
    );
    doc.shutdown().unwrap();
}

#[test]
fn scheduler_frame_uses_one_vsync_and_snapshots_before_callbacks() {
    let dir = fixture("<!doctype html><iframe></iframe>", &[]);
    let doc = open(dir.path(), false).unwrap();
    doc.eval(
        r#"
        globalThis.events = [];
        const child = frames[0];
        requestAnimationFrame(time => {
            events.push(["parent",time]);
            queueMicrotask(() => events.push(["job",time]));
            child.requestAnimationFrame(t => events.push(["next",t]));
        });
        child.requestAnimationFrame(t => events.push(["child",t]));
    "#,
    )
    .unwrap();
    let mut tick = doc.bridge().tick();
    tick.sequence += 1;
    doc.bridge().set_tick(tick);
    doc.frame().unwrap();
    let first = doc.frames.timestamp(tick.vsync);
    assert_eq!(
        read(&doc, "events.map(([name])=>name)"),
        json!(["parent", "job", "child"])
    );
    // Compare the original doubles in QuickJS, before JSON conversion.
    assert_eq!(
        doc.eval(&format!("events.every(([,t])=>t==={first:?})"))
            .unwrap(),
        "true"
    );
    tick.vsync += std::time::Duration::from_millis(16);
    tick.sequence += 1;
    doc.bridge().set_tick(tick);
    doc.frame().unwrap();
    let next = doc.frames.timestamp(tick.vsync);
    assert_eq!(
        read(&doc, "events.slice(3).map(([name])=>name)"),
        json!(["next"])
    );
    assert_eq!(
        doc.eval(&format!("events[3][1]==={next:?}")).unwrap(),
        "true"
    );
    doc.shutdown().unwrap();
}

#[test]
fn scheduler_pointerout_job_can_retire_the_destination() {
    let dir = fixture(
        r#"<!doctype html>
        <div id="back" style="position:fixed;inset:0"></div>
        <iframe style="position:fixed;left:100px;top:0;width:60px;height:60px;border:0"></iframe>"#,
        &[],
    );
    let doc = open(dir.path(), false).unwrap();
    doc.eval(
        r#"
        const child = document.querySelector('iframe');
        child.contentDocument.body.innerHTML = '<div style="position:fixed;inset:0"></div>';
        globalThis.events = [];
        child.contentWindow.addEventListener('pointerover', () => events.push("stale"));
        back.onpointerout = () => {
            events.push('out');
            queueMicrotask(() => child.remove());
        };
        back.onpointerover = () => events.push('over');
    "#,
    )
    .unwrap();
    mouse_over(&doc, Point { x: 20., y: 22. }, false);
    doc.eval("child.style.left='0px'").unwrap();
    let snapshot = painted_hits(&doc);
    assert_eq!(doc.reconcile_mouse(&snapshot).unwrap(), None);
    assert!(doc.frames.ids().is_empty());
    assert_eq!(
        doc.reconcile_mouse(&painted_hits(&doc)).unwrap(),
        Some(oxreact_types::DocumentId::ROOT)
    );
    assert_eq!(read(&doc, "events"), json!(["over", "out", "over"]));
    doc.shutdown().unwrap();
}

#[test]
fn frame_burst_synchronous_siblings_and_reentrant_load() {
    let dir = fixture("<!doctype html><body>", &[]);
    let doc = open(dir.path(), false).unwrap();
    let heap = doc.context.runtime().memory_usage();
    eprintln!(
        "frame heap before children: malloc={} used={} objects={}",
        heap.malloc_size, heap.memory_used_size, heap.obj_count
    );
    doc.eval(r#"
        globalThis.loaded = [];
        const children = [];
        for (let i = 0; i < 24; ++i) {
            const frame = document.createElement("iframe");
            frame.onload = () => {
                const w = frame.contentWindow;
                loaded.push(i);
                w.Array.prototype.indexInParent = i;
                if (i === 17) {
                    const nested = w.document.createElement("iframe");
                    w.document.body.append(nested);
                    nested.contentWindow.fromLoad = nested.contentWindow.parent === w;
                }
            };
            document.body.append(frame);
            if (loaded.length !== i + 1 || window[i] !== frame.contentWindow ||
                frame.contentDocument.defaultView !== window[i]) throw Error("not synchronous: " + i);
            children.push(frame);
        }
    "#).unwrap();
    assert_eq!(doc.frames.ids().len(), 25);
    assert_eq!(
        read(
            &doc,
            r#"[length, loaded.every((n,i) => n === i),
        children.every((f,i) => new f.contentWindow.Array().indexInParent === i),
        Array.prototype.indexInParent === undefined, frames[17][0].fromLoad]"#
        ),
        json!([24, true, true, true, true])
    );
    let full = doc.context.runtime().memory_usage();
    doc.eval("for (const child of children) child.remove(); children.length = 0")
        .unwrap();
    doc.context.runtime().run_gc();
    let retired = doc.context.runtime().memory_usage();
    eprintln!(
        "frame heap live={} retired={} objects={}->{}",
        full.malloc_size, retired.malloc_size, full.obj_count, retired.obj_count
    );
    // Engine handles alone are insufficient evidence of teardown. Once
    // the page releases its references and the VM collects cycles, even
    // one retained child would keep roughly a root DOM worth of objects.
    assert!(retired.obj_count - heap.obj_count < heap.obj_count);
    assert!(doc.frames.ids().is_empty());
    assert_eq!(doc.eval("length").unwrap(), "0");
    doc.shutdown().unwrap();
}

#[test]
fn frame_burst_replayed_before_scripts_and_detach_during_load() {
    let dir = fixture(
        &format!(
            "<!doctype html><body>{}<script>globalThis.initial = Array.from(frames, w => w.document.URL)</script>",
            "<iframe></iframe>".repeat(20)
        ),
        &[],
    );
    let doc = open(dir.path(), false).unwrap();
    assert_eq!(read(&doc, "initial"), json!(vec!["about:blank"; 20]));
    let old = doc.frames.ids();
    let first = doc.bridge().document(old[0]).unwrap();
    doc.eval(r#"
        globalThis.events = [];
        document.body.replaceChildren();
        const target = document.createElement("iframe");
        target.onload = () => {
            const w = target.contentWindow;
            w.setTimeout(() => events.push("old task"), 0);
            w.queueMicrotask(() => events.push("old job"));
            w.requestAnimationFrame(() => events.push("old frame"));
            w.Array.prototype.old = true;
            target.onload = null;
            target.remove();
            document.body.append(target);
            events.push(w !== target.contentWindow, target.contentWindow.Array.prototype.old === undefined);
        };
        document.body.append(target);
    "#).unwrap();
    assert!(!first.is_live());
    assert_eq!(doc.frames.ids().len(), 1);
    assert!(!old.contains(&doc.frames.ids()[0]));
    doc.frame().unwrap();
    assert_eq!(read(&doc, "events"), json!([true, true]));
    doc.shutdown().unwrap();
}

#[test]
fn frame_burst_teardown_releases_subtree_even_if_one_child_throws() {
    let dir = fixture("<!doctype html><body>", &[]);
    let doc = open(dir.path(), false).unwrap();
    doc.eval(
        r#"
        const make = d => d.body.appendChild(d.createElement("iframe"));
        const outer = make(document);
        const a = make(outer.contentDocument);
        const b = make(outer.contentDocument);
        // Simulate a service failing while the host retires the subtree.
        a.contentWindow.__oxreact.workerShutdown = () => { throw Error("teardown failure"); };
    "#,
    )
    .unwrap();
    let old = doc
        .frames
        .ids()
        .into_iter()
        .map(|id| doc.bridge().document(id).unwrap())
        .collect::<Vec<_>>();
    assert_eq!(old.len(), 3);
    let err = doc.eval("outer.remove()").unwrap_err();
    assert!(err.contains("teardown failure"), "{err}");
    assert!(doc.frames.ids().is_empty());
    assert!(old.iter().all(|child| !child.is_live()));
    assert_eq!(
        doc.eval("make(document).contentDocument.URL").unwrap(),
        "about:blank"
    );
    doc.shutdown().unwrap();
}

#[test]
fn frame_burst_live_budget_includes_nested_and_opaque_children() {
    use super::frames::MAX_FRAMES;
    let dir = fixture("<!doctype html><body>", &[]);
    let doc = open(dir.path(), false).unwrap();
    doc.eval(&format!("globalThis.maxFrames = {MAX_FRAMES}"))
        .unwrap();
    doc.eval(
        r#"
        const make = (d = document) => d.body.appendChild(d.createElement('iframe'));
        const owner = make();
        const nested = make(owner.contentDocument);
        const opaque = document.createElement('iframe');
        opaque.setAttribute('sandbox', '');
        document.body.append(opaque);
        for (let i = 3; i < maxFrames; i++) make();
        globalThis.results = [];
        try { make(); } catch (e) { results.push(e.name); }
        results.push(length, opaque.contentDocument === null, nested.contentDocument.URL);
        // A replacement does not acquire a second slot.
        const proxy = nested.contentWindow;
        nested.setAttribute('sandbox', '');
        results.push(nested.contentWindow === proxy, nested.contentDocument === null);
        // Detaching the parent frees two slots synchronously. Neither the
        // previous failed reservation nor any earlier navigation counts.
        owner.remove();
        results.push(make().contentDocument.URL, make().contentDocument.URL);
    "#,
    )
    .unwrap();
    assert_eq!(
        read(&doc, "results"),
        json!([
            "RangeError",
            MAX_FRAMES - 1,
            true,
            "about:blank",
            true,
            true,
            "about:blank",
            "about:blank"
        ])
    );
    assert_eq!(doc.frames.ids().len(), MAX_FRAMES - 1);
    doc.eval("document.body.replaceChildren()").unwrap();
    assert!(doc.frames.ids().is_empty());
    doc.shutdown().unwrap();
}

#[test]
fn clone_graph_rejects_malformed_wire_and_preserves_legacy_records() {
    let dir = fixture("<!doctype html><body>", &[]);
    let doc = open(dir.path(), false).unwrap();
    doc.eval(
        r#"
        const decode = data => __oxreact.deserializeValue(new TextEncoder().encode(data));
        const legacy = decode(JSON.stringify([["ref",0],[
          ["object", [["__proto__",["ref",0]], ["view",["ref",1]], ["cause",["ref",3]]]],
          ["view",2,["ref",2],1,1], ["buffer","Bwg="], ["error",0,"old","trace",["ref",0],true]
        ]]));
        const bad = [
          "!", "null", "[{},[]]", '[["ref",1],[]]', '[["ref",-1],[]]',
          '[["number","0"],[]]', '[["bigint","0x10"],[]]',
          ...[
            ["function","unused"], ["buffer","?"], ["array",[],-1],
            ["object", [["x", 1], ["x", 2]]], ["object", [[{}, 1]]],
            ["array", [["length", 7]], 1], ["array", [["1", 1]], 1],
            ["map", [[0, ["ref",9]]]], ["set", [["invalid"]]],
            ["view", 2, ["ref",0],0,1], ["view",1,99,0,1],
            ["error",99,"","",null,false], ["date",["ref",0]], ["box",null],
            ["regexp",{}, ""], ["blob","AA==",{}], ["file","AA==","","name",null],
          ].map(record => JSON.stringify([["ref",0],[record]])),
          ...[[2,1,3], [1,0,-1], [99,0,1], [1,0,1.5]].map(([type,offset,length]) =>
            JSON.stringify([["ref",0],[["view",type,["ref",1],offset,length],["buffer","AA=="]]]))
        ];
        for (const data of bad) {
          let rejected = false;
          try { decode(data); } catch (e) { rejected = e.name === "DataCloneError"; }
          if (!rejected) throw Error("accepted invalid graph at index " + bad.indexOf(data));
        }
    "#,
    )
    .unwrap();
    assert_eq!(
        read(
            &doc,
            r#"[Object.getPrototypeOf(legacy) === Object.prototype,
          legacy.__proto__ === legacy, legacy.view[0], legacy.cause instanceof TypeError,
          legacy.cause.cause === legacy, legacy.cause.stack]"#
        ),
        json!([true, true, 8, true, true, "trace"])
    );
    doc.shutdown().unwrap();
}

#[test]
fn clone_graph_transfer_validation_and_snapshot_order() {
    let dir = fixture("<!doctype html><body>", &[]);
    let doc = open(dir.path(), false).unwrap();
    doc.eval(
        r#"
        const other = new ArrayBuffer(1);
        const last = new ArrayBuffer(2);
        let failure;
        try {
          structuredClone({get x() {last.transfer();}}, {transfer:[other,last]});
        } catch (e) { failure = e.name; }
        const view = new Uint8Array([2,3]);
        const c = structuredClone({view, get later(){view[0] = 9}, alias:view.buffer});
        const error = new RangeError("loop");
        Object.defineProperty(error,"cause",{value:error});
        const roundTrip = x => __oxreact.deserializeValue(__oxreact.serializeValue(x));
        const obj = { error, badDate:new Date(NaN), text:"\ud800", pattern:/a/gi, big:Object(8n) };
        obj.pattern.lastIndex = 2;
        obj.self = obj;
        const copy = roundTrip(obj);
        const deep = {};
        let p = deep;
        for (let i=0; i<2000; i++) p = p.next = {};
        let rejected = false;
        try { structuredClone(deep, {transfer:[other]}); } catch { rejected = true; }
    "#,
    )
    .unwrap();
    assert_eq!(
        read(
            &doc,
            r#"[failure,other.byteLength,last.detached,c.view[0],c.alias===c.view.buffer,
          copy.error.cause===copy.error, copy.error instanceof RangeError,copy.self===copy,
          Number.isNaN(+copy.badDate),copy.text.charCodeAt(0),copy.pattern.flags,
          copy.pattern.lastIndex,copy.big.valueOf()===8n,rejected]"#
        ),
        json!([
            "DataCloneError",
            1,
            true,
            2,
            true,
            true,
            true,
            true,
            true,
            55296,
            "gi",
            0,
            true,
            true
        ])
    );
    doc.shutdown().unwrap();
}

#[test]
fn clone_graph_private_records_and_receiver_intrinsics() {
    let dir = fixture("<!doctype html><body>", &[]);
    let doc = open(dir.path(), false).unwrap();
    doc.eval(r#"
        const original = {map:Map, date:Date, set:Set, error:TypeError, bigint:BigInt};
        const input = new Map([[5n, new Set([new Date(13), new TypeError("x")])]]);
        let touched = false;
        function unexpected() { touched = true; throw Error("unexpected hook"); }
        let result;
        try {
          Array.prototype.toJSON = unexpected;
          globalThis.Map = globalThis.Set = globalThis.Date = globalThis.TypeError = globalThis.BigInt = unexpected;
          result = __oxreact.deserializeValue(__oxreact.serializeValue(input));
        } finally {
          delete Array.prototype.toJSON;
          Object.assign(globalThis, {Map:original.map, Date:original.date, Set:original.set,
            TypeError:original.error, BigInt:original.bigint});
        }
        const [date, error] = result.get(5n);
        const revocable = Proxy.revocable({}, {});
        const callable = Proxy.revocable(() => 1, {});
        revocable.revoke();
        callable.revoke();
        for (const item of [revocable.proxy, callable.proxy, new Map().entries(), (function*(){})(),
            (async function*(){})(), new MessageChannel().port1, Object(Symbol())]) {
          let name;
          try { structuredClone(item); } catch (e) { name = e.name; }
          if (name !== "DataCloneError") throw Error("clone unexpectedly accepted an unsupported object");
        }
    "#).unwrap();
    assert_eq!(
        read(
            &doc,
            "[touched, result instanceof Map, result.get(5n) instanceof Set, date instanceof Date, +date, error instanceof TypeError]"
        ),
        json!([false, true, true, true, 13, true])
    );
    doc.shutdown().unwrap();
}
