// SPDX-License-Identifier: MIT
use super::*;
use std::{sync::mpsc, time::Duration};
use zbus::{
    Connection,
    message::Header,
    zvariant::{OwnedObjectPath, OwnedValue, Value},
};
const LIMIT: Duration = Duration::from_secs(5);
const NAME: &str = "org.freedesktop.portal.Desktop";
const PATH: &str = "/org/freedesktop/portal/desktop";
const IFACE: &str = "org.freedesktop.portal.GlobalShortcuts";
type Dict = HashMap<String, OwnedValue>;

fn path(kind: &str, sender: &str, token: &str) -> OwnedObjectPath {
    format!(
        "{PATH}/{kind}/{}/{token}",
        sender.trim_start_matches(':').replace('.', "_")
    )
    .try_into()
    .unwrap()
}
struct Session(mpsc::Sender<()>);
#[zbus::interface(name = "org.freedesktop.portal.Session")]
impl Session {
    fn close(&self) {
        let _ = self.0.send(());
    }
}
struct Request(mpsc::Sender<()>);
#[zbus::interface(name = "org.freedesktop.portal.Request")]
impl Request {
    fn close(&self) {
        let _ = self.0.send(());
    }
}
struct Portal {
    binds: mpsc::Sender<(String, OwnedObjectPath, String)>,
    sessions: mpsc::Sender<()>,
    requests: mpsc::Sender<()>,
}
#[zbus::interface(name = "org.freedesktop.portal.GlobalShortcuts")]
impl Portal {
    #[zbus(property, name = "version")]
    fn version(&self) -> u32 {
        1
    }

    async fn create_session(
        &self,
        opts: Dict,
        #[zbus(connection)] bus: &Connection,
        #[zbus(header)] h: Header<'_>,
    ) -> OwnedObjectPath {
        let sender = h.sender().unwrap().as_str();
        let session = path(
            "session",
            sender,
            <&str>::try_from(&opts["session_handle_token"]).unwrap(),
        );
        let request = path(
            "request",
            sender,
            <&str>::try_from(&opts["handle_token"]).unwrap(),
        );
        bus.object_server()
            .at(&session, Session(self.sessions.clone()))
            .await
            .unwrap();
        let data = HashMap::from([("session_handle", Value::from(session.as_str()))]);
        bus.emit_signal(
            Some(sender),
            &request,
            "org.freedesktop.portal.Request",
            "Response",
            &(0u32, data),
        )
        .await
        .unwrap();
        request
    }
    async fn bind_shortcuts(
        &self,
        session: OwnedObjectPath,
        shortcuts: Vec<(String, Dict)>,
        _parent: String,
        opts: Dict,
        #[zbus(connection)] bus: &Connection,
        #[zbus(header)] h: Header<'_>,
    ) -> OwnedObjectPath {
        let sender = h.sender().unwrap().as_str();
        let request = path(
            "request",
            sender,
            <&str>::try_from(&opts["handle_token"]).unwrap(),
        );
        let (id, props) = shortcuts.into_iter().next().unwrap();
        assert_eq!(
            <&str>::try_from(&props["preferred_trigger"]).unwrap(),
            "CTRL+F9"
        );
        self.binds
            .send((sender.into(), session.clone(), id.clone()))
            .unwrap();
        let mode = <&str>::try_from(&props["description"]).unwrap();
        if mode == "wait" {
            bus.object_server()
                .at(&request, Request(self.requests.clone()))
                .await
                .unwrap();
        } else {
            if mode == "Open palette" {
                bus.emit_signal(
                    Some(sender),
                    PATH,
                    IFACE,
                    "Activated",
                    &(&session, &id, 1u64, Dict::new()),
                )
                .await
                .unwrap();
            }
            let status = u32::from(mode == "deny");
            let ids = if mode == "omit" {
                vec![]
            } else {
                vec![(
                    id,
                    HashMap::from([("trigger_description", Value::from("Alt F10"))]),
                )]
            };
            let data = HashMap::from([("shortcuts", Value::from(ids))]);
            bus.emit_signal(
                Some(sender),
                &request,
                "org.freedesktop.portal.Request",
                "Response",
                &(status, data),
            )
            .await
            .unwrap();
        }
        request
    }
}

fn send(
    client: &dyn ShortcutClient,
    r: ShortcutRequest,
) -> mpsc::Receiver<Result<ShellValue, ShellError>> {
    let (tx, rx) = mpsc::channel();
    client.request(
        r,
        Box::new(move |r| {
            let _ = tx.send(r);
        }),
    );
    rx
}
fn register(key: &str, description: &str) -> ShortcutRequest {
    ShortcutRequest::Register {
        accelerator: key.into(),
        description: description.into(),
    }
}
#[test]
fn portal_registration_changes_cancellation_and_cleanup() {
    if !crate::shell::private_bus(
        "shell::shortcuts::tests::portal_registration_changes_cancellation_and_cleanup",
    ) {
        return;
    }
    let rt = oxreact_native::shared_runtime().unwrap();
    let (binds_rx, binds) = mpsc::channel();
    let (closed_rx, closed) = mpsc::channel();
    let (requests_rx, requests) = mpsc::channel();
    let (events_rx, events) = mpsc::channel();
    let service = Service::new(Backend::Portal, move |win, event| {
        events_rx.send((win, event)).unwrap();
    })
    .unwrap();
    let client = service.client(AppWindowId::PRIMARY, || true);
    let other = service.client(AppWindowId::PRIMARY, || true);
    let (avail_tx, avail) = mpsc::channel();
    client.listen(Box::new(move |c| {
        if matches!(c, ShortcutChange::Availability) {
            avail_tx.send(()).unwrap();
        }
    }));
    let key = "Ctrl+F9";
    let call = |r| send(&*client, r).recv_timeout(LIMIT).unwrap();
    assert_eq!(
        call(register(key, "no service")),
        Err(ShellError::Unsupported)
    );
    let bus = rt.block_on(async {
        zbus::connection::Builder::session()
            .unwrap()
            .serve_at(
                PATH,
                Portal {
                    binds: binds_rx,
                    sessions: closed_rx,
                    requests: requests_rx,
                },
            )
            .unwrap()
            .name(NAME)
            .unwrap()
            .build()
            .await
            .unwrap()
    });
    avail.recv_timeout(LIMIT).unwrap();
    for mode in ["deny", "omit"] {
        assert!(call(register(key, mode)).is_err());
        binds.recv_timeout(LIMIT).unwrap();
        closed.recv_timeout(LIMIT).unwrap();
    }
    let pending = send(&*client, register(key, "wait"));
    binds.recv_timeout(LIMIT).unwrap();
    assert!(call(register("CmdOrCtrl+F9", "duplicate")).is_err());
    assert_eq!(
        call(ShortcutRequest::Unregister(key.into())),
        Ok(ShellValue::Done)
    );
    assert!(pending.recv_timeout(LIMIT).unwrap().is_err());
    requests.recv_timeout(LIMIT).unwrap();
    closed.recv_timeout(LIMIT).unwrap();

    let Ok(ShellValue::Shortcut(registration)) = call(register(key, "Open palette")) else {
        panic!("missing registration")
    };
    let (dest, session, id) = binds.recv_timeout(LIMIT).unwrap();
    let early = events.recv_timeout(LIMIT).unwrap().1;
    assert_eq!(early.state, ShortcutState::Pressed);
    assert_eq!(early.registration, registration);
    assert_eq!(registration.trigger_description.as_deref(), Some("Alt F10"));
    assert_eq!(
        send(&*other, ShortcutRequest::IsRegistered(key.into()))
            .recv_timeout(LIMIT)
            .unwrap(),
        Ok(ShellValue::ShortcutRegistered(false))
    );
    send(&*other, ShortcutRequest::Unregister(key.into()))
        .recv_timeout(LIMIT)
        .unwrap()
        .unwrap();
    for (name, state) in [
        ("Activated", ShortcutState::Pressed),
        ("Deactivated", ShortcutState::Released),
    ] {
        rt.block_on(bus.emit_signal(
            Some(dest.as_str()),
            PATH,
            IFACE,
            name,
            &(&session, &id, 12u64, Dict::new()),
        ))
        .unwrap();
        let (window, event) = events.recv_timeout(LIMIT).unwrap();
        assert_eq!(window, AppWindowId::PRIMARY);
        assert_eq!(
            event,
            ShortcutEvent {
                registration: registration.clone(),
                state
            }
        );
    }
    rt.block_on(bus.emit_signal(
        Some(dest.as_str()),
        PATH,
        IFACE,
        "ShortcutsChanged",
        &(&session, vec![(&id, Dict::new())]),
    ))
    .unwrap();
    let (_, changed) = events.recv_timeout(LIMIT).unwrap();
    assert_eq!(changed.state, ShortcutState::Changed);
    assert!(changed.registration.trigger_description.is_none());
    assert_eq!(
        call(ShortcutRequest::IsRegistered(key.into())),
        Ok(ShellValue::ShortcutRegistered(false))
    );
    rt.block_on(bus.emit_signal(
        Some(dest.as_str()),
        &session,
        "org.freedesktop.portal.Session",
        "Closed",
        &(Dict::new(),),
    ))
    .unwrap();
    assert_eq!(
        events.recv_timeout(LIMIT).unwrap().1.state,
        ShortcutState::Closed
    );
    assert!(matches!(
        call(register(key, "again")),
        Ok(ShellValue::Shortcut(_))
    ));
    binds.recv_timeout(LIMIT).unwrap();
    rt.block_on(bus.release_name(NAME)).unwrap();
    assert_eq!(
        events.recv_timeout(LIMIT).unwrap().1.state,
        ShortcutState::Closed
    );
    avail.recv_timeout(LIMIT).unwrap();
    assert!(!client.available());
}

/// A conflicting lock-mask grab must roll back earlier grabs. Exercise map
/// changes only on an X server created specifically for this test.
#[test]
fn x11_conflicts_mapping_changes_and_owner_cleanup() {
    use std::process::Command;
    use x11rb::{
        connection::Connection as _,
        protocol::xproto::{ConnectionExt, GrabMode, ModMask},
    };
    const CHILD: &str = "OXREACT_TEST_PRIVATE_SHORTCUT_DISPLAY";
    if std::env::var_os(CHILD).is_none() {
        if Command::new("xvfb-run").arg("--help").output().is_err() {
            return;
        }
        let out = Command::new("timeout")
            .args(["25s", "xvfb-run", "-a"])
            .arg(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "shell::shortcuts::tests::x11_conflicts_mapping_changes_and_owner_cleanup",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        return;
    }
    let (bus, screen) = x11rb::connect(None).unwrap();
    let setup = bus.setup();
    let root = setup.roots[screen].root;
    let first = setup.min_keycode;
    let map = bus
        .get_keyboard_mapping(first, setup.max_keycode - first + 1)
        .unwrap()
        .reply()
        .unwrap();
    let width = usize::from(map.keysyms_per_keycode);
    let keycode = |sym| {
        first
            + map
                .keysyms
                .chunks_exact(width)
                .position(|row| row[0] == sym)
                .unwrap() as u8
    };
    let f8 = keycode(0xffc5);
    let f9 = keycode(0xffc6);
    let ctrl = ModMask::CONTROL;
    let grab = |key, mask| {
        bus.grab_key(false, root, mask, key, GrabMode::ASYNC, GrabMode::ASYNC)
            .unwrap()
            .check()
    };
    let ungrab = |key, mask| bus.ungrab_key(key, root, mask).unwrap().check().unwrap();
    grab(f9, ctrl | ModMask::LOCK).unwrap();
    let (sender, events) = mpsc::channel();
    let service = Service::new(Backend::X11, move |_, event| {
        let _ = sender.send(event.state);
    })
    .unwrap();
    let client = service.client(AppWindowId::PRIMARY, || true);
    let call = |request| send(&*client, request).recv_timeout(LIMIT).unwrap();
    assert!(call(register("Ctrl+F9", "conflict")).is_err());
    grab(f9, ctrl).unwrap();
    ungrab(f9, ctrl);
    ungrab(f9, ctrl | ModMask::LOCK);
    assert!(matches!(
        call(register("Ctrl+F9", "remap")),
        Ok(ShellValue::Shortcut(_))
    ));
    assert!(grab(f9, ctrl).is_err());

    if Command::new("xdotool").arg("version").output().is_ok() {
        let keys = Command::new("xdotool")
            .args(["key", "Caps_Lock", "ctrl+F9"])
            .status()
            .unwrap();
        assert!(keys.success());
        for state in [ShortcutState::Pressed, ShortcutState::Released] {
            assert_eq!(events.recv_timeout(LIMIT).unwrap(), state);
        }
    }

    let low = f8.min(f9);
    let high = f8.max(f9);
    let mut rows =
        map.keysyms[(low - first) as usize * width..(high - first + 1) as usize * width].to_vec();
    for i in 0..width {
        rows.swap(i, (high - low) as usize * width + i);
    }
    bus.change_keyboard_mapping(high - low + 1, low, map.keysyms_per_keycode, &rows)
        .unwrap()
        .check()
        .unwrap();
    let deadline = std::time::Instant::now() + LIMIT;
    while grab(f9, ctrl).is_err() {
        assert!(
            std::time::Instant::now() < deadline,
            "old keycode was never released"
        );
        std::thread::sleep(Duration::from_millis(15));
    }
    ungrab(f9, ctrl);
    assert!(
        grab(f8, ctrl).is_err(),
        "new keycode must be grabbed before the old key is released"
    );
    drop(client);
    while grab(f8, ctrl).is_err() {
        assert!(
            std::time::Instant::now() < deadline,
            "closing the client left a passive grab"
        );
        std::thread::sleep(Duration::from_millis(15));
    }
}
