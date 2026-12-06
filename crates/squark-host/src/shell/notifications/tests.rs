// SPDX-License-Identifier: MIT

use super::*;
use std::{path::Path, process::Command, sync::Mutex};
use zbus::{object_server::SignalEmitter, zvariant::OwnedValue};

#[derive(Debug)]
struct Call {
    replaces: u32,
    body: String,
    actions: Vec<String>,
    silent: bool,
}

#[derive(Default)]
struct Daemon {
    calls: Arc<Mutex<Vec<Call>>>,
}

#[zbus::interface(name = "org.freedesktop.Notifications")]
impl Daemon {
    fn get_capabilities(&self) -> Vec<String> {
        ["actions", "body-markup"].map(str::to_owned).into()
    }
    #[allow(clippy::too_many_arguments)]
    async fn notify(
        &self,
        app: &str,
        replaces: u32,
        _icon: &str,
        title: &str,
        body: String,
        actions: Vec<String>,
        hints: HashMap<String, OwnedValue>,
        _expiration: i32,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
        #[zbus(connection)] connection: &Connection,
    ) -> u32 {
        assert_eq!(app, "SQ notification fixture");
        if title == "release name during delivery" {
            connection.release_name(NAME).await.unwrap();
            return 37;
        }
        if replaces != 0 {
            Self::action_invoked(&emitter, replaces, "default")
                .await
                .unwrap();
        }
        self.calls.lock().unwrap().push(Call {
            replaces,
            body,
            actions,
            silent: hints
                .get("suppress-sound")
                .and_then(|v| bool::try_from(v).ok())
                .unwrap_or(false),
        });
        37
    }
    async fn close_notification(
        &self,
        id: u32,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) {
        Self::notification_closed(&emitter, id, 3).await.unwrap();
    }
    #[zbus(signal)]
    async fn action_invoked(emitter: &SignalEmitter<'_>, id: u32, action: &str)
    -> zbus::Result<()>;
    #[zbus(signal)]
    async fn notification_closed(
        emitter: &SignalEmitter<'_>,
        id: u32,
        reason: u32,
    ) -> zbus::Result<()>;
}

fn service() -> (Service, mpsc::Receiver<NotificationEvent>) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/runtime.sqpak");
    let pack = Arc::new(crate::document::open_pack(&path).unwrap());
    let entry = crate::document::document_location(&pack).unwrap().0;
    let (send, receive) = mpsc::channel();
    let service = Service::new(
        "SQ notification fixture".into(),
        None,
        pack,
        entry,
        move |event| {
            let _ = send.send(event);
        },
    );
    (service, receive)
}

fn request(service: &mut Service, request: Request) -> Result<ShellValue, ShellError> {
    let (send, recv) = mpsc::channel();
    service.request(request, Box::new(move |reply| send.send(reply).unwrap()));
    recv.recv_timeout(LIMIT * 2).unwrap()
}

fn show(service: &mut Service) -> u64 {
    let reply = request(
        service,
        Request::Show(NotificationOptions {
            title: "Strange Quark".into(),
            body: "Saved <one> & two".into(),
            tag: "save".into(),
            silent: true,
            ..Default::default()
        }),
    )
    .unwrap();
    let ShellValue::NotificationId(id) = reply else {
        panic!("expected ID: {reply:?}")
    };
    id
}

#[test]
fn notification_server_lifecycle_on_private_bus() {
    const CHILD: &str = "SQUARK_TEST_PRIVATE_NOTIFICATION_BUS";
    if std::env::var_os(CHILD).is_none() {
        if Command::new("dbus-run-session")
            .arg("--version")
            .output()
            .is_err()
        {
            eprintln!("private notification bus test requires dbus-run-session");
            return;
        }
        let output = Command::new("timeout")
            .args(["25s", "dbus-run-session", "--config-file"])
            .arg(
                Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/notifications-bus.conf"),
            )
            .arg("--")
            .arg(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "shell::notifications::tests::notification_server_lifecycle_on_private_bus",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    }
    let (mut service, events) = service();
    assert_eq!(
        request(&mut service, Request::Permission),
        Err(ShellError::Unsupported)
    );
    let desktop = service.desktop.clone();
    let (send_permission, permissions) = mpsc::channel();
    let watch: Arc<DesktopNotificationReceiver> = Arc::new(move |event| {
        if matches!(event, DesktopNotificationUpdate::PermissionChanged) {
            send_permission.send(desktop.permission()).unwrap();
        }
    });
    service.desktop.watch(Arc::downgrade(&watch));
    let runtime = squark_native::shared_runtime().unwrap();
    let daemon = Daemon::default();
    let calls = daemon.calls.clone();
    let connection = runtime.block_on(async {
        zbus::connection::Builder::session()
            .unwrap()
            .name(NAME)
            .unwrap()
            .serve_at(PATH, daemon)
            .unwrap()
            .build()
            .await
            .unwrap()
    });
    assert_eq!(
        permissions.recv_timeout(LIMIT).unwrap(),
        Some(NotificationPermission::Granted)
    );
    assert_eq!(
        request(&mut service, Request::RequestPermission),
        Ok(ShellValue::Permission(NotificationPermission::Granted))
    );
    let old = show(&mut service);
    let new = show(&mut service);
    assert_ne!(old, new);
    let expect = |id, kind| {
        assert_eq!(
            events.recv_timeout(LIMIT).unwrap(),
            NotificationEvent { id, kind }
        )
    };
    expect(old, Kind::Click);
    expect(old, Kind::Close);
    {
        let calls = calls.lock().unwrap();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].replaces, 0);
        assert_eq!(calls[1].replaces, 37);
        assert!(calls[1].silent);
        assert_eq!(calls[1].actions, ["default", "Open"]);
        assert_eq!(calls[1].body, "Saved &lt;one&gt; &amp; two");
    }
    request(&mut service, Request::Close(old)).unwrap();
    runtime
        .block_on(connection.emit_signal(
            None::<&str>,
            PATH,
            NAME,
            "ActionInvoked",
            &(37u32, "default"),
        ))
        .unwrap();
    expect(new, Kind::Click);
    request(&mut service, Request::Close(new)).unwrap();
    expect(new, Kind::Close);
    let pending = show(&mut service);
    runtime.block_on(connection.release_name(NAME)).unwrap();
    expect(pending, Kind::Error);
    assert_eq!(permissions.recv_timeout(LIMIT).unwrap(), None);
    assert_eq!(
        request(&mut service, Request::Permission),
        Err(ShellError::Unsupported)
    );
    runtime.block_on(connection.request_name(NAME)).unwrap();
    assert_eq!(
        permissions.recv_timeout(LIMIT).unwrap(),
        Some(NotificationPermission::Granted)
    );
    let last = show(&mut service);
    assert_ne!(last, pending);
    request(&mut service, Request::Close(last)).unwrap();
    expect(last, Kind::Close);
    assert!(matches!(
        request(
            &mut service,
            Request::Show(NotificationOptions {
                title: "release name during delivery".into(),
                ..Default::default()
            })
        ),
        Err(ShellError::Failed(_))
    ));
}

#[test]
#[ignore = "shows and immediately closes one notification on the current desktop"]
fn live_notification_show_and_close() {
    let (mut service, events) = service();
    assert_eq!(
        request(&mut service, Request::Permission),
        Ok(ShellValue::Permission(NotificationPermission::Granted))
    );
    let id = show(&mut service);
    request(&mut service, Request::Close(id)).unwrap();
    assert_eq!(
        events.recv_timeout(LIMIT).unwrap(),
        NotificationEvent {
            id,
            kind: Kind::Close
        }
    );
}
