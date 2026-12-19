// SPDX-License-Identifier: MIT
//! The VM-free native host on the shared engine: real layout, the painter's
//! hit test and the native input controller, with no GPU unless
//! `OXREACT_GPU_TESTS=1` and no window unless `OXREACT_WINDOW_TESTS=1`.
//! Packs are written in-process from the compiled counter fixture.
//!
//! Behavioural parity with React through @oxreact/dom's own input
//! controller, and pixel parity with the V8 runtime, are checked end to
//! end by `tests/aot/roots/native.mjs` (run by native.test.mjs).

use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicU32, Ordering};

use oxreact_assets::Pack;
use oxreact_roots::compiler::{RootDecl, compile_root};
use oxreact_roots::ir::Program;
use oxreact_roots::journal::{HTML_NAMESPACE, HostSeed, JournalOut};
use oxreact_roots::native::headless::{Message, Session};
use oxreact_roots::native::host::RootHost;
use oxreact_roots::native::scene::Scene;
use oxreact_roots::native::ua::Modifiers;
use oxreact_roots::native::{PROGRAM_PATH, pack_program};

use oxreact_types::journal::{AtomKind, ElementState, Opcode};
use oxreact_types::pack::{
    BatchDirEntry, DOCUMENT_PATH, DocumentHeader, PACK_ENTRY_SIZE, PACK_HEADER_SIZE, PackEntry,
    PackHeader, QuirksMode, fnv1a_64,
};
use oxreact_types::{NodeId, Point};

const HOVER: u32 = ElementState::HOVER.bits();
const FOCUS: u32 = ElementState::FOCUS.bits();
const FOCUS_VISIBLE: u32 = ElementState::FOCUS_VISIBLE.bits();
const FOCUS_WITHIN: u32 = ElementState::FOCUS_WITHIN.bits();
const DISABLED: u32 = ElementState::DISABLED.bits();

const CSS: &str = "body { margin: 0; font: 16px/1.4 sans-serif }
button { font: inherit; padding: 6px 14px; margin: 4px }
button:hover { background: rgb(230, 238, 252) }
button:focus-visible { outline: 3px solid rgb(214, 158, 46) }";

fn counter() -> Program {
    let decl = RootDecl {
        entry: Some("main.tsx".into()),
        module: "App.tsx".into(),
        export: "Counter".into(),
        container: "root".into(),
    };
    let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/aot/roots/fixtures/counter");
    let report = compile_root(&decl, &base).unwrap();
    assert!(report.eligible, "{:?}", report.reasons);
    report.program.unwrap()
}

/// `<html><head><style>CSS</style></head><body>EXTRA<div id=root>` as the
/// document's one batch. `extra` adds an element (tag, attribute) to body.
fn document(extra: Option<(&str, &str)>) -> Vec<u8> {
    let mut out = JournalOut::new(&HostSeed::default());
    let ns = out.intern(AtomKind::Namespace, HTML_NAMESPACE);
    for (id, tag) in [
        (2, "html"),
        (3, "head"),
        (4, "style"),
        (6, "body"),
        (7, "div"),
    ] {
        let tag = out.intern(AtomKind::Tag, tag);
        out.record(Opcode::CreateElement, 0, id, tag, ns);
    }
    out.record(Opcode::CreateText, 0, 5, CSS, 0u32);
    let id = out.intern(AtomKind::Attribute, "id");
    out.record(Opcode::SetAttr, 0, 7, id, "root");
    let mut links = vec![(1, 2), (2, 3), (3, 4), (4, 5), (2, 6)];
    if let Some((tag, attr)) = extra {
        let tag = out.intern(AtomKind::Tag, tag);
        out.record(Opcode::CreateElement, 0, 8, tag, ns);
        if !attr.is_empty() {
            let attr = out.intern(AtomKind::Attribute, attr);
            out.record(Opcode::SetAttr, 0, 8, attr, "x");
        }
        links.push((6, 8));
    }
    links.push((6, 7));
    for (parent, child) in links {
        out.record(Opcode::Insert, 0, parent, child, 0u32);
    }
    let mut batches = out.take();
    assert_eq!(batches.len(), 1);
    batches.remove(0)
}

/// A pack holding `document.bin` and, when given, the compiled program.
fn pack(batch: &[u8], program: Option<&Program>) -> Pack {
    let path = pack_file(batch, program);
    let pack = Pack::open_file(std::fs::File::open(&path).unwrap()).unwrap();
    let _ = std::fs::remove_file(&path);
    pack
}

fn pack_file(batch: &[u8], program: Option<&Program>) -> std::path::PathBuf {
    let header = DocumentHeader {
        quirks_mode: QuirksMode::Standards,
        document_node_id: NodeId::from_raw(1),
        batch_count: 1,
        batch_dir_offset: 64,
        script_strings_offset: 80,
        script_strings_len: 12,
        script_count: 0,
        script_table_offset: 92,
    };
    let mut doc = header.encode().to_vec();
    doc.extend(
        BatchDirEntry {
            offset: 92,
            len: batch.len() as u64,
        }
        .encode(),
    );
    doc.extend([0; 12]);
    doc.extend(batch);
    let json = program.map(|p| serde_json::to_vec(p).unwrap());
    let mut assets: Vec<(&str, u16, &[u8])> = vec![(DOCUMENT_PATH, 0, &doc)];
    if let Some(json) = &json {
        assets.push((PROGRAM_PATH, 4, json));
    }
    assets.sort_unstable_by_key(|(path, _, _)| *path);
    let (mut strings, mut index, mut data) = (Vec::new(), Vec::new(), Vec::new());
    for (path, mime_id, payload) in assets {
        data.resize(data.len().next_multiple_of(8), 0);
        index.push(PackEntry {
            path_hash: fnv1a_64(path.as_bytes()),
            path_off: strings.len() as u32,
            path_len: path.len() as u16,
            mime_id,
            data_off: data.len() as u32,
            data_len: payload.len() as u32,
            mime_off: 0,
            mime_len: 0,
            entry_flags: 0,
        });
        strings.extend_from_slice(path.as_bytes());
        data.extend_from_slice(payload);
    }
    let strings_offset = PACK_HEADER_SIZE + index.len() * PACK_ENTRY_SIZE;
    let data_offset = (strings_offset + strings.len()).next_multiple_of(64) as u32;
    let mut bytes = PackHeader {
        entry_count: index.len() as u32,
        index_offset: PACK_HEADER_SIZE as u32,
        strings_offset: strings_offset as u32,
        strings_len: strings.len() as u32,
        data_offset,
    }
    .encode()
    .to_vec();
    for entry in index {
        bytes.extend(entry.encode());
    }
    bytes.extend(strings);
    bytes.resize(data_offset as usize, 0);
    bytes.extend(data);
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let path = std::env::temp_dir().join(format!(
        "oxreact-roots-native-{}-{}.oxpak",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::File::create(&path)
        .unwrap()
        .write_all(&bytes)
        .unwrap();
    path
}

fn state(session: &Session<'_>, id: u32) -> u32 {
    session.host.mirror().nodes[&id].state
}

fn testid(session: &Session<'_>, id: &str) -> u32 {
    session.host.mirror().find_attr("data-testid", id).unwrap()
}

fn count(session: &Session<'_>) -> String {
    let id = testid(session, "count");
    session.host.mirror().inner_html(id)
}

fn body(session: &Session<'_>) -> u32 {
    session
        .host
        .mirror()
        .find_attr("id", "root")
        .map(|_| 6)
        .unwrap()
}

#[test]
fn the_pack_carries_the_program_and_the_host_refuses_a_pack_without_one() {
    let program = counter();
    let with = pack(&document(None), Some(&program));
    assert_eq!(
        serde_json::to_value(pack_program(&with).unwrap()).unwrap(),
        serde_json::to_value(&program).unwrap()
    );
    let without = pack(&document(None), None);
    assert!(pack_program(&without).unwrap_err().contains(PROGRAM_PATH));
}

#[test]
fn documents_that_need_a_javascript_dom_are_refused_before_anything_renders() {
    for (extra, expect) in [
        (("input", ""), "<input>"),
        (("form", ""), "<form>"),
        (("div", "onclick"), "attribute"),
        (("div", "contenteditable"), "attribute"),
    ] {
        let pack = pack(&document(Some(extra)), None);
        let (_scene, resources) = Scene::new();
        let error = RootHost::open(&pack, counter(), (800, 600, 1.0), resources).unwrap_err();
        assert!(error.contains(expect), "{extra:?}: {error}");
    }
    // A plain extra element is fine.
    let pack = pack(&document(Some(("p", "title"))), None);
    let (_scene, resources) = Scene::new();
    RootHost::open(&pack, counter(), (800, 600, 1.0), resources).unwrap();
}

#[test]
fn pointer_input_is_hit_tested_and_drives_hover_focus_and_clicks() {
    let pack = pack(&document(None), None);
    let mut s = Session::open(&pack, counter(), (800, 600, 1.0), None).unwrap();
    assert_eq!(count(&s), "0");
    let inc = testid(&s, "inc");
    let point = s.point_of("inc").unwrap();
    // The painter resolves the button's center to the button or its text.
    let hit = s.hit(point).unwrap().raw();
    assert!(hit == inc || s.host.mirror().nodes[&hit].parent == Some(inc));
    s.click_at(point).unwrap();
    s.click_at(point).unwrap();
    assert_eq!(count(&s), "2");
    // A mouse press focuses without focus-visible; hover covers the chain.
    assert_eq!(s.host.focused(), Some(inc));
    assert_eq!(s.host.mirror().focused, Some(inc));
    assert_eq!(
        state(&s, inc) & (HOVER | FOCUS | FOCUS_VISIBLE),
        HOVER | FOCUS
    );
    assert_eq!(
        state(&s, body(&s)) & (HOVER | FOCUS_WITHIN),
        HOVER | FOCUS_WITHIN
    );
    // Moving off the page clears hover.
    s.move_to(Point { x: -1., y: -1. }).unwrap();
    assert_eq!(state(&s, inc) & HOVER, 0);
    assert_eq!(state(&s, body(&s)) & HOVER, 0);
    // Clicking text that is not focusable blurs the button.
    let output = s.point_of("count").unwrap();
    s.click_at(output).unwrap();
    assert_eq!(s.host.focused(), None);
    assert_eq!(state(&s, inc) & FOCUS, 0);
    assert!(s.frames >= 4);
}

#[test]
fn a_disabled_button_neither_clicks_nor_takes_focus() {
    let pack = pack(&document(None), None);
    let mut s = Session::open(&pack, counter(), (800, 600, 1.0), None).unwrap();
    let dec = testid(&s, "dec");
    assert_eq!(state(&s, dec) & DISABLED, DISABLED);
    let point = s.point_of("dec").unwrap();
    s.click_at(point).unwrap();
    assert_eq!(count(&s), "0");
    assert_eq!(s.host.focused(), None);
}

#[test]
fn keyboard_focus_moves_in_tab_order_and_activates_with_enter_and_space() {
    let pack = pack(&document(None), None);
    let mut s = Session::open(&pack, counter(), (800, 600, 1.0), None).unwrap();
    let none = Modifiers::default();
    let shift = Modifiers {
        shift: true,
        ..none
    };
    let (dec, inc) = (testid(&s, "dec"), testid(&s, "inc"));
    // The disabled decrement button is skipped.
    s.key("Tab", none).unwrap();
    assert_eq!(s.host.focused(), Some(inc));
    assert_eq!(
        state(&s, inc) & (FOCUS | FOCUS_VISIBLE),
        FOCUS | FOCUS_VISIBLE
    );
    s.key("Enter", none).unwrap();
    assert_eq!(count(&s), "1");
    s.key("Tab", shift).unwrap();
    assert_eq!(s.host.focused(), Some(dec));
    // Space activates on release; the button then disables itself and the
    // focus fixup blurs it.
    s.key(" ", none).unwrap();
    assert_eq!(count(&s), "0");
    assert_eq!(state(&s, dec) & (DISABLED | FOCUS), DISABLED);
    assert_eq!(s.host.focused(), None);
    assert_eq!(s.host.mirror().focused, None);
    assert_eq!(state(&s, body(&s)) & FOCUS_WITHIN, 0);
}

#[test]
fn unmount_releases_every_node_and_clears_input_state() {
    let pack = pack(&document(None), None);
    let mut s = Session::open(&pack, counter(), (800, 600, 1.0), None).unwrap();
    let point = s.point_of("inc").unwrap();
    s.click_at(point).unwrap();
    assert!(s.host.focused().is_some());
    let root = s.host.container();
    s.host.unmount().unwrap();
    s.frame().unwrap();
    assert_eq!(s.host.runtime().live_nodes(), 0);
    assert_eq!(s.host.mirror().inner_html(root), "");
    assert_eq!(s.host.focused(), None);
    assert_eq!(s.host.mirror().focused, None);
    assert_eq!(state(&s, body(&s)) & (HOVER | FOCUS_WITHIN), 0);
}

#[test]
fn the_script_runner_records_checkpoints_and_the_input_log() {
    let pack = pack(&document(None), None);
    let s = Session::open(&pack, counter(), (800, 600, 1.0), None).unwrap();
    let script: oxreact_roots::Script = serde_json::from_str(
        r#"{ "steps": [
            { "op": "click", "target": "inc", "repeat": 3 },
            { "op": "key", "key": "Tab" },
            { "op": "hover", "target": "reset" },
            { "op": "checkpoint", "name": "three" },
            { "op": "unmount" }
        ] }"#,
    )
    .unwrap();
    let recording = s.play(&pack, &script, None).unwrap();
    let names: Vec<_> = recording
        .trace
        .checkpoints
        .iter()
        .map(|c| c.name.as_str())
        .collect();
    assert_eq!(names, ["mount", "three", "unmount"]);
    assert!(recording.trace.checkpoints[1].html.contains(">3</output>"));
    assert!(!recording.trace.checkpoints[0].batches.is_empty());
    // 3 clicks of move/down/up, a key pair, a hover move, 3 checkpoints,
    // unmount, and one boundary update: unmounting removes the hovered
    // button from under the stationary pointer.
    assert_eq!(recording.input.len(), 3 * 3 + 2 + 1 + 3 + 1 + 1);
    let boundaries: Vec<usize> = recording
        .input
        .iter()
        .enumerate()
        .filter(|(_, m)| matches!(m, Message::Pointer { boundary: true, .. }))
        .map(|(i, _)| i)
        .collect();
    let unmount = recording
        .input
        .iter()
        .position(|m| matches!(m, Message::Unmount))
        .expect("unmount");
    assert_eq!(boundaries, [unmount + 1]);
    assert!(recording.timing.records > 0 && recording.frames >= 6);
    // A target the page does not have is an error, not a silent skip.
    let s = Session::open(&pack, counter(), (800, 600, 1.0), None).unwrap();
    let script: oxreact_roots::Script =
        serde_json::from_str(r#"{ "steps": [{ "op": "click", "target": "missing" }] }"#).unwrap();
    assert!(
        s.play(&pack, &script, None)
            .unwrap_err()
            .contains("missing")
    );
}

fn gpu_tests() -> bool {
    std::env::var_os("OXREACT_GPU_TESTS").is_some_and(|v| v == "1")
}

#[test]
fn screenshots_render_the_committed_frame() {
    if !gpu_tests() {
        eprintln!("skipped: set OXREACT_GPU_TESTS=1");
        return;
    }
    let pack = pack(&document(None), None);
    let adapter = std::env::var("OXREACT_GPU_ADAPTER")
        .ok()
        .and_then(|a| a.parse().ok())
        .unwrap_or_default();
    let mut s = Session::open(&pack, counter(), (320, 240, 1.0), Some(adapter)).unwrap();
    let dir =
        std::env::temp_dir().join(format!("oxreact-roots-native-shots-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let before = dir.join("before.png");
    s.screenshot(&before).unwrap();
    let point = s.point_of("inc").unwrap();
    s.click_at(point).unwrap();
    let after = dir.join("after.png");
    s.screenshot(&after).unwrap();
    let decode = |p: &Path| {
        let decoder = png::Decoder::new(std::io::BufReader::new(std::fs::File::open(p).unwrap()));
        let mut reader = decoder.read_info().unwrap();
        let mut buf = vec![0; reader.output_buffer_size().unwrap()];
        reader.next_frame(&mut buf).unwrap();
        buf
    };
    let (a, b) = (decode(&before), decode(&after));
    assert_eq!(a.len(), 320 * 240 * 4);
    assert!(a.chunks(4).any(|p| p != &a[..4]), "a blank frame");
    // The count changed and the button is hovered: the pixels differ.
    assert_ne!(a, b);
}

#[test]
fn the_app_binary_opens_a_window_presents_and_exits() {
    if !std::env::var_os("OXREACT_WINDOW_TESTS").is_some_and(|v| v == "1") {
        eprintln!("skipped: set OXREACT_WINDOW_TESTS=1");
        return;
    }
    // winit needs the main thread: run the real binary on a pack file.
    let path = pack_file(&document(None), Some(&counter()));
    let mut child = std::process::Command::new(env!("CARGO_BIN_EXE_oxreact-roots-app"))
        .args([path.to_str().unwrap(), "--width", "320", "--height", "240"])
        .args(["--exit-after-frames", "3"])
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if std::time::Instant::now() > deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("the window did not present 3 frames in 30s");
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    };
    let mut stderr = String::new();
    std::io::Read::read_to_string(&mut child.stderr.take().unwrap(), &mut stderr).unwrap();
    let _ = std::fs::remove_file(&path);
    assert!(status.success(), "{stderr}");
    assert!(stderr.contains("presented its first frame"), "{stderr}");
}

#[test]
fn accessibility_actions_reach_the_dom_node_they_name() {
    let pack = pack(&document(None), None);
    let (_scene, resources) = Scene::new();
    let mut host = RootHost::open(&pack, counter(), (800, 600, 1.0), resources).unwrap();
    let find = |host: &RootHost<'_>, id: &str| host.mirror().find_attr("data-testid", id).unwrap();
    let (inc, dec, count) = (find(&host, "inc"), find(&host, "dec"), find(&host, "count"));
    let tree = host.accessibility().unwrap();
    let buttons: Vec<_> = tree
        .nodes
        .iter()
        .filter(|(_, node)| node.role() == accesskit::Role::Button)
        .map(|(id, _)| *id)
        .collect();
    assert!(buttons.len() >= 10, "{} buttons", buttons.len());
    let node_of = |host: &mut RootHost<'_>, dom: u32| {
        buttons
            .iter()
            .copied()
            .find(|id| host.accessibility_target(*id).map(|n| n.raw()) == Some(dom))
            .unwrap()
    };
    // Click activates like element.click(); a disabled control ignores it.
    let target = node_of(&mut host, inc);
    let id = host.accessibility_target(target).unwrap();
    host.activate(id).unwrap();
    assert_eq!(host.mirror().inner_html(count), "1");
    host.activate(id).unwrap();
    assert_eq!(host.mirror().inner_html(count), "2");
    // Focus focuses a focusable element and shows in the tree.
    host.focus(id).unwrap();
    assert_eq!(host.focused(), Some(inc));
    assert_eq!(host.accessibility().unwrap().focus, Some(target));
    // An id the tree does not hold maps to nothing.
    assert_eq!(host.accessibility_target(accesskit::NodeId(u64::MAX)), None);
    // Decrementing to zero disables the button; then Click is ignored.
    let dec_node = node_of(&mut host, dec);
    let dec_id = host.accessibility_target(dec_node).unwrap();
    host.activate(dec_id).unwrap();
    host.activate(dec_id).unwrap();
    assert_eq!(host.mirror().inner_html(count), "0");
    assert_eq!(host.mirror().nodes[&dec].state & DISABLED, DISABLED);
    host.activate(dec_id).unwrap();
    assert_eq!(host.mirror().inner_html(count), "0");
}
