// SPDX-License-Identifier: MIT
//! Same observable checkpoints as oxreact-js/tests/document/worker.rs,
//! through real v2 packs in both compact modes. No V8 dependency.

use oxreact_assets::Pack;
use oxreact_cli::{
    html::compile_html_to_document_bin,
    pack::{MimeSpec, PackBuilder},
};
use oxreact_compact::CompactDocument;
use oxreact_types::pack::DOCUMENT_PATH;
use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    path::Path,
    process::Command,
    sync::Arc,
    time::{Duration, Instant},
};

fn document(files: &[(&str, &str)], compiled: bool) -> CompactDocument {
    let dir = tempfile::tempdir().unwrap();
    let html = "<!doctype html><title>Worker</title>";
    let mut builder = PackBuilder::new();
    let binary = MimeSpec::from_mime("application/octet-stream");
    let initial = compile_html_to_document_bin(html, "/index.html").unwrap();
    builder
        .add_entry(DOCUMENT_PATH, binary.clone(), initial.bytes)
        .unwrap();
    for &(path, source) in files.iter().chain([("/index.html", html)].iter()) {
        let file = dir.path().join(&path[1..]);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(&file, source).unwrap();
        builder
            .add_entry(path, MimeSpec::from_path(&file), source.as_bytes().to_vec())
            .unwrap();
    }
    if compiled {
        let extras = oxreact_bytecode::precompile(dir.path(), "index.html").unwrap();
        assert!(extras.len() > 1);
        for (name, bytes) in extras {
            builder.add_entry(name, binary.clone(), bytes).unwrap();
        }
    }
    let mut file = tempfile::tempfile().unwrap();
    file.write_all(&builder.build_v2().unwrap()).unwrap();
    let pack = Pack::open_file(file).unwrap();
    let doc = CompactDocument::open(Arc::new(pack), 800, 600, 1.).unwrap();
    doc.eval("globalThis.log = []; globalThis.onerror = message => {log.push(['window',message]);return true}").unwrap();
    doc
}

fn read(doc: &CompactDocument, expr: &str) -> Value {
    serde_json::from_str(&doc.eval(&format!("JSON.stringify({expr})")).unwrap()).unwrap()
}

// Drive the same deadline-based event loop as the desktop, bounded even
// when an assertion fails or the worker has no remaining tasks.
fn events(doc: &CompactDocument, count: usize) -> Value {
    let deadline = Instant::now() + Duration::from_secs(6);
    loop {
        doc.pump().unwrap();
        let result = read(doc, "log");
        if result.as_array().unwrap().len() >= count {
            return result;
        }
        let delay = doc
            .next_wake()
            .unwrap_or_else(|| panic!("no worker left: {result}"));
        assert!(Instant::now() < deadline, "timed out: {result}");
        std::thread::sleep(delay.min(deadline.saturating_duration_since(Instant::now())));
    }
}

fn classic(compiled: bool) {
    let doc = document(
        &[
            (
                "/scripts/echo.js",
                r#"
            importScripts("./lib.js", "/second.js");
            onmessage = async ({data: m}) => {
              m.view[0]++;
              postMessage([name, location.pathname, self === globalThis, Object.prototype.toString.call(self),
                typeof Worker, typeof window, typeof document, typeof __oxreact, typeof WebAssembly,
                self.answer, navigator.hardwareConcurrency > 0, await m.file.text(), m], [m.buffer]);
              postMessage([m.buffer.detached, m.view.byteLength]);
            }"#,
            ),
            ("/scripts/lib.js", "var n = 41;"),
            ("/second.js", "self.answer = n+1;"),
        ],
        compiled,
    );
    doc.eval(r#"
        const worker = new Worker("scripts/echo.js",{ name:"echo" });
        worker.onmessage = e => {
          const r=e.data;
          if (r.length === 2) {log.push(r);return}
          const m=r.pop();
          log.push([...r,m===m.self,m.map.get(m)===m.set,m.set.has(m),m.date.getTime(),m.pattern.flags,
             m.view.buffer===m.buffer,m.view.byteOffset,m.view[0],m.big===12345678901234567890n,
             Number.isNaN(m.nan), Object.is(m.zero,-0), m.sparse.length, 0 in m.sparse, 1 in m.sparse]);
        };
        const buffer=new Uint8Array([1,2,3]).buffer;
        const m={view:new Uint8Array(buffer,1),buffer,file:new Blob(["hi"]),date:new Date(5),
             pattern:/ab/gi,big:12345678901234567890n,nan:NaN,zero:-0,sparse:[,undefined]};
        m.self=m; m.set=new Set([m]); m.map=new Map([[m,m.set]]);
        worker.postMessage(m,{transfer:[buffer]});"#).unwrap();
    assert_eq!(
        read(&doc, "[buffer.detached,buffer.byteLength]"),
        json!([true, 0])
    );
    let result = events(&doc, 2);
    assert_eq!(
        result,
        json!([
            [
                "echo",
                "/scripts/echo.js",
                true,
                "[object DedicatedWorkerGlobalScope]",
                "undefined",
                "undefined",
                "undefined",
                "undefined",
                "undefined",
                42,
                true,
                "hi",
                true,
                true,
                true,
                5,
                "gi",
                true,
                1,
                3,
                true,
                true,
                true,
                2,
                false,
                true
            ],
            [true, 0]
        ])
    );
    doc.shutdown().unwrap();
}

fn clone_across_realms(compiled: bool) {
    let doc = document(
        &[(
            "/clone.js",
            r#"
        onmessage = ({data:x}) => {
          try { postMessage(() => 1); }
          catch (e) { postMessage([e.message, e instanceof DOMException]); }
          const c = structuredClone(x);
          let rejected;
          try { postMessage(new Proxy({},{}), [x.bytes.buffer]); }
          catch (e) { rejected = e.name; }
          postMessage([x, c.map.get(c) === c.file, x.file instanceof File,
            x.error instanceof SyntaxError, rejected], [x.bytes.buffer]);
          postMessage([x.bytes.byteLength, c.bytes[1]]);
        };
    "#,
        )],
        compiled,
    );
    doc.eval(r#"
        const frame = document.body.appendChild(document.createElement("iframe"));
        const w = frame.contentWindow;
        const worker = new Worker("/clone.js");
        worker.onmessage = ({data}) => {
          if (data.length === 2) { log.push(data); return; }
          const x = data.shift();
          log.push([x.map instanceof Map, x.map.get(x) === x.file, x.file instanceof File,
            x.file.name, x.file.lastModified, x.error instanceof SyntaxError, x.error.cause === x.file,
            x.bytes instanceof Uint8Array, x.bytes.buffer === x.view.buffer, x.view.byteOffset,
            x.bytes[1], ...data]);
        };
        const file = new w.File(["hi"], "a", {lastModified:3});
        const bytes = new w.Uint8Array(4);
        const x = {map:new w.Map(), file, bytes, view:new w.DataView(bytes.buffer,1),
          error:new w.SyntaxError("bad",{cause:file}), get end(){bytes[1]=88}};
        x.map.set(x,file);
        try { worker.postMessage(() => 1); }
        catch (e) { log.push([e.message, e instanceof DOMException]); }
        try { worker.postMessage({bad:new w.Event("x")}, [bytes.buffer]); }
        catch (e) { log.push([e.name, bytes.byteLength]); }
        worker.postMessage(x, [bytes.buffer]);
        frame.remove();
        log.push(bytes.byteLength);
    "#).unwrap();
    assert_eq!(
        events(&doc, 6),
        json!([
            [
                "Failed to execute 'postMessage' on 'Worker': () => 1 could not be cloned.",
                true
            ],
            ["DataCloneError", 4],
            0,
            [
                "Failed to execute 'postMessage' on 'DedicatedWorkerGlobalScope': () => 1 could not be cloned.",
                true
            ],
            [
                true,
                true,
                true,
                "a",
                3,
                true,
                true,
                true,
                true,
                1,
                88,
                true,
                true,
                true,
                "DataCloneError"
            ],
            [0, 88]
        ])
    );
    doc.shutdown().unwrap();
}

fn modules(compiled: bool) {
    let doc = document(
        &[
            (
                "/w/main.js",
                r#"
          import {value} from './dep.js';
          await new Promise(r => setTimeout(r,5));
          const lazy=await import('./inner/one.js');
          postMessage([value,lazy.result,import.meta.url,await import('./inner/one.js')===lazy]);
          try {importScripts("./dep.js")} catch(e){postMessage(e.name)}
          onmessage=e=>postMessage(e.data * 2)
        "#,
            ),
            ("/w/dep.js", "export const value=40;"),
            (
                "/w/inner/one.js",
                "export const result=(await import('../two.js')).answer;",
            ),
            (
                "/w/two.js",
                "import {value} from './dep.js';export const answer=value+2;",
            ),
        ],
        compiled,
    );
    doc.eval(r#"const w=new Worker('/w/main.js',{type:'module'}); w.onmessage=e=>log.push(e.data); w.postMessage(21)"#).unwrap();
    assert_eq!(
        events(&doc, 3),
        json!([
            [40, 42, "http://oxreact.invalid/w/main.js", true],
            "TypeError",
            42
        ])
    );
    doc.shutdown().unwrap();
}

fn concurrent(compiled: bool) {
    let doc = document(
        &[
            ("/busy.js", "postMessage('spinning'); for(;;){}"),
            (
                "/scripts/classic.js",
                r#"
                const loaded = import('./lib/counter.js');
                onmessage = async ({data}) => {
                    const {next} = await loaded;
                    postMessage([name, next(), data, typeof document]);
                };
                "#,
            ),
            (
                "/scripts/lib/counter.js",
                "let count = 0; export function next() { return ++count }",
            ),
        ],
        compiled,
    );
    doc.eval("const busy = new Worker('/busy.js'); busy.onmessage = e => log.push(e.data)")
        .unwrap();
    assert_eq!(events(&doc, 1), json!(["spinning"]));
    doc.eval(
        r#"
        for (const name of ['a', 'b']) {
            const worker = new Worker('/scripts/classic.js', {name});
            worker.onmessage = e => log.push(e.data);
            worker.postMessage('first');
            worker.postMessage('second');
        }
        "#,
    )
    .unwrap();
    events(&doc, 5);
    for name in ["a", "b"] {
        assert_eq!(
            read(&doc, &format!("log.filter(row => row[0] === '{name}')")),
            json!([
                [name, 1, "first", "undefined"],
                [name, 2, "second", "undefined"]
            ])
        );
    }
    doc.shutdown().unwrap();
}

fn tasks(compiled: bool) {
    let doc = document(
        &[
            (
                "/tasks.js",
                r#"
          const items = [];
          function done(x){items.push(String(x)); if(items.length===7)postMessage(items.sort())}
          queueMicrotask(()=>done('microtask'));
          setTimeout(()=>done('timeout'),1);
          let n=0; const t=setInterval(()=>{if(++n===3){clearInterval(t);done('interval')}},1);
          requestAnimationFrame(t=>done(t>0?'frame':'bad'));
          fetch('/data.json').then(r=>r.json()).then(x=>done(x.answer));
          fetch('data:text/plain,hello%20worker').then(r=>r.text()).then(done);
          crypto.subtle.digest('SHA-256',new TextEncoder().encode('abc')).then(b=>done(new Uint8Array(b)[0]));
          postMessage([structuredClone(new Map([[1,2]])).get(1),typeof localStorage,atob(btoa('ok'))])
        "#,
            ),
            ("/data.json", r#"{"answer":"packed"}"#),
        ],
        compiled,
    );
    doc.eval("new Worker('/tasks.js').onmessage=e=>log.push(e.data)")
        .unwrap();
    assert_eq!(
        events(&doc, 2),
        json!([
            [2, "undefined", "ok"],
            [
                "186",
                "frame",
                "hello worker",
                "interval",
                "microtask",
                "packed",
                "timeout"
            ]
        ])
    );
    doc.shutdown().unwrap();
}

fn errors(compiled: bool) {
    let doc = document(
        &[
            (
                "/listener.js",
                "onmessage=()=>{throw new TypeError('listener')}",
            ),
            (
                "/handled.js",
                "self.onerror=(message,file,line,col,error)=>{postMessage([message,String(error)]);return true};setTimeout(()=>{throw Error('handled')},0)",
            ),
            ("/throw.js", "throw Error('module boom')"),
        ],
        compiled,
    );
    doc.eval(r#"
        const w=new Worker('/listener.js');
        w.onerror=e=>log.push(['listener',e.message,e.filename,e.lineno,e.cancelable]);
        w.postMessage(null);
        new Worker('/handled.js').onmessage=e=>log.push(e.data);
        new Worker('/missing.js').onerror=e=>log.push([e.constructor.name,e.cancelable]);
        new Worker('/throw.js',{type:'module'}).onerror=e=>{log.push([e.message,e.filename]);e.preventDefault()};
    "#).unwrap();
    let result = events(&doc, 5);
    let log = result.as_array().unwrap();
    for expected in [
        json!([
            "listener",
            "Uncaught TypeError: listener",
            "http://oxreact.invalid/listener.js",
            1,
            true
        ]),
        json!(["window", "Uncaught TypeError: listener"]),
        json!(["Uncaught Error: handled", "Error: handled"]),
        json!(["Event", true]),
        json!([
            "Uncaught Error: module boom",
            "http://oxreact.invalid/throw.js"
        ]),
    ] {
        assert!(log.contains(&expected), "missing {expected} in {result}");
    }
    doc.shutdown().unwrap();
}

fn lifecycle(compiled: bool) {
    let doc = document(
        &[
            ("/busy.js", "postMessage('spinning'); for(;;){}"),
            (
                "/close.js",
                r#"onmessage=()=>{postMessage('before');close();postMessage('after');
           setTimeout(()=>postMessage('late'),0);queueMicrotask(()=>postMessage('microtask'))}"#,
            ),
        ],
        compiled,
    );
    doc.eval("const w=new Worker('/close.js');w.onmessage=e=>log.push(e.data);w.postMessage(0)")
        .unwrap();
    assert_eq!(events(&doc, 3), json!(["before", "after", "microtask"]));
    doc.eval("const b=new Worker('/busy.js');b.onmessage=e=>log.push(e.data)")
        .unwrap();
    assert_eq!(events(&doc, 4)[3], "spinning");
    let start = Instant::now();
    doc.eval("b.terminate();b.postMessage(0);b.terminate()")
        .unwrap();
    assert!(start.elapsed() < Duration::from_millis(200));
    doc.eval("new Worker('/busy.js').onmessage=e=>log.push(e.data)")
        .unwrap();
    assert_eq!(events(&doc, 5)[4], "spinning");
    let start = Instant::now();
    doc.shutdown().unwrap();
    assert!(start.elapsed() < Duration::from_secs(1));

    let other = document(&[("/live.js", "postMessage(1);for(;;){}")], compiled);
    other
        .eval("new Worker('/live.js').onmessage=e=>log.push(e.data)")
        .unwrap();
    assert_eq!(events(&other, 1), json!([1]));
    let start = Instant::now();
    drop(other);
    assert!(start.elapsed() < Duration::from_secs(1));
}

fn failures(compiled: bool) {
    let doc = document(
        &[
            (
                "/negative.js",
                r#"
          for (const path of ['/missing.js','/style.css','http://[bad']) {
            try { importScripts(path) } catch(e) { postMessage([e.name,e.code]) }
          }
          onerror = (msg) => { postMessage(msg); return true };
          onunhandledrejection = event => {event.preventDefault(); postMessage(event.reason)};
          queueMicrotask(()=>{throw Error('job')});
          Promise.reject('unhandled');
          Promise.reject('caught').catch(()=>{});
          setTimeout(()=>postMessage('survived'), 2);
        "#,
            ),
            ("/style.css", "body{}"),
        ],
        compiled,
    );
    doc.eval("new Worker('/negative.js').onmessage=e=>log.push(e.data)")
        .unwrap();
    assert_eq!(
        events(&doc, 6),
        json!([
            ["NetworkError", 19],
            ["NetworkError", 19],
            ["SyntaxError", 12],
            "Uncaught Error: job",
            "unhandled",
            "survived"
        ])
    );
    doc.shutdown().unwrap();
}

fn dynamic(compiled: bool) {
    let doc = document(&[("/dep.js", "export const value = 7;")], compiled);
    doc.eval(r#"
      const url=URL.createObjectURL(new Blob(["import {value} from 'http://oxreact.invalid/dep.js'; postMessage(value)"],{type:'text/javascript'}));
      new Worker(url,{type:'module'}).onmessage=e=>log.push(e.data);
      URL.revokeObjectURL(url);
      new Worker("data:text/javascript,postMessage(9)").onmessage=e=>log.push(e.data);
    "#).unwrap();
    assert_eq!(events(&doc, 2).as_array().unwrap().len(), 2);
    assert_eq!(read(&doc, "log.sort()"), json!([7, 9]));
    let errors = read(
        &doc,
        r#"(()=>{
        const buf = new ArrayBuffer(1);
        const w = new Worker('/dep.js',{type:'module'});
        const names=[];
        for(const call of [()=>new Worker('https://other.invalid/a.js'),()=>w.postMessage(()=>1,[buf]),()=>w.postMessage(1,[buf,buf])]){
          try{call()}catch(e){names.push(e.name)}
        }
        return [...names,buf.detached]
    })()"#,
    );
    assert_eq!(
        errors,
        json!(["SecurityError", "DataCloneError", "DataCloneError", false])
    );
    doc.shutdown().unwrap();
}

#[test]
fn dedicated_workers() {
    // Use a child environment to exercise the opt-in without racing other
    // tests or modifying process-global environment variables.
    if std::env::var_os("OXREACT_COMPACT_WORKERS").is_none_or(|v| v != "1") {
        let doc = document(&[], false);
        assert_eq!(doc.eval("typeof Worker").unwrap(), "undefined");
        doc.shutdown().unwrap();
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let status = Command::new("node")
            .current_dir(root)
            .args(["scripts/with-timeout.mjs", "90"])
            .arg(std::env::current_exe().unwrap())
            .args(["--exact", "dedicated_workers", "--nocapture"])
            .env("OXREACT_COMPACT_WORKERS", "1")
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }
    for compiled in [false, true] {
        for (name, test) in [
            ("classic", classic as fn(bool)),
            ("modules", modules),
            ("clone_across_realms", clone_across_realms),
            ("concurrent", concurrent),
            ("tasks", tasks),
            ("errors", errors),
            ("failures", failures),
            ("dynamic", dynamic),
            ("lifecycle", lifecycle),
        ] {
            eprintln!("worker case {name}, bytecode={compiled}");
            test(compiled);
        }
    }
}
