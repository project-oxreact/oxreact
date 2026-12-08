// SPDX-License-Identifier: MIT

use super::*;
use oxreact_types::native::{
    Menu, MenuItem, MenuRole, TrayEvent, TrayEventKind, TrayOptions, TrayUpdate,
};
use std::sync::mpsc as sync;
use zbus::{
    message::Header,
    zvariant::{OwnedValue, Value},
};

const WATCHER: &str = "org.kde.StatusNotifierWatcher";
const ITEM: &str = "org.kde.StatusNotifierItem";
const MENU: &str = "com.canonical.dbusmenu";
struct Panel(sync::Sender<String>, Arc<AtomicBool>);

#[zbus::interface(name = "org.kde.StatusNotifierWatcher")]
impl Panel {
    #[zbus(property)]
    fn is_status_notifier_host_registered(&self) -> bool {
        self.1.load(Ordering::Relaxed)
    }
    fn register_status_notifier_item(&self, path: &str, #[zbus(header)] header: Header<'_>) {
        assert_eq!(path, item::PATH);
        self.0.send(header.sender().unwrap().to_string()).unwrap();
    }
}

struct FreedesktopPanel(sync::Sender<String>);
#[zbus::interface(name = "org.freedesktop.StatusNotifierWatcher")]
impl FreedesktopPanel {
    #[zbus(property)]
    fn is_status_notifier_host_registered(&self) -> bool {
        true
    }
    fn register_status_notifier_item(&self, service: &str, #[zbus(header)] header: Header<'_>) {
        assert_eq!(Some(service), header.sender().map(|s| s.as_str()));
        self.0.send(service.to_owned()).unwrap();
    }
}

fn request(client: &dyn TrayClient, r: TrayRequest) -> Result<ShellValue, ShellError> {
    let (tx, rx) = sync::channel();
    client.request(r, Box::new(move |result| tx.send(result).unwrap()));
    rx.recv_timeout(LIMIT * 2).unwrap()
}

#[test]
fn watcher_lifecycle_and_dbusmenu() {
    if !crate::shell::private_bus("shell::tray::tests::watcher_lifecycle_and_dbusmenu") {
        return;
    }
    let rt = oxreact_native::shared_runtime().unwrap();
    let pack = Arc::new(crate::icon::tests::icon_pack());
    let (events, seen) = sync::channel();
    let service = Service::new(pack, "OX tray".into(), move |win, event| {
        events.send((win, event)).unwrap()
    })
    .unwrap();
    let client = service.client(AppWindowId::PRIMARY, || true);
    let other = service.client(AppWindowId::PRIMARY, || true);
    let (tx, availability) = sync::channel();
    client.listen(Box::new(move |c| {
        if matches!(c, TrayChange::Availability) {
            tx.send(()).unwrap()
        }
    }));
    let options = TrayOptions {
        id: "notes".into(),
        tooltip: "ready".into(),
        menu: Menu {
            items: vec![MenuItem::submenu(
                "File",
                vec![
                    MenuItem::Command {
                        id: "open".into(),
                        label: "&Open".into(),
                        accelerator: None,
                        checked: Some(false),
                        enabled: true,
                    },
                    MenuItem::Separator,
                    MenuItem::role(MenuRole::Quit),
                ],
            )],
        },
        ..Default::default()
    };
    assert_eq!(
        request(&*client, TrayRequest::Create(options.clone())),
        Err(ShellError::Unsupported)
    );
    let (tx, registered) = sync::channel();
    let (fdo_tx, fdo_rx) = sync::channel();
    let present = Arc::new(AtomicBool::new(false));
    let bus = rt.block_on(async {
        zbus::connection::Builder::session()
            .unwrap()
            .serve_at("/StatusNotifierWatcher", Panel(tx, present.clone()))
            .unwrap()
            .serve_at("/StatusNotifierWatcher", FreedesktopPanel(fdo_tx))
            .unwrap()
            .name(WATCHER)
            .unwrap()
            .build()
            .await
            .unwrap()
    });
    assert!(!client.available());
    present.store(true, Ordering::Relaxed);
    rt.block_on(bus.emit_signal(
        None::<&str>,
        "/StatusNotifierWatcher",
        WATCHER,
        "StatusNotifierHostRegistered",
        &(),
    ))
    .unwrap();
    availability.recv_timeout(LIMIT).unwrap();
    assert!(client.available());
    let ShellValue::TrayHandle(h) =
        request(&*client, TrayRequest::Create(options.clone())).unwrap()
    else {
        panic!("missing handle")
    };
    let dest = registered.recv_timeout(LIMIT).unwrap();
    assert!(request(&*client, TrayRequest::Create(options)).is_err());
    assert!(request(&*other, TrayRequest::Remove(h)).is_err());
    let layout = |dest: &str| {
        let msg = rt
            .block_on(bus.call_method(
                Some(dest),
                "/Menu",
                Some(MENU),
                "GetLayout",
                &(0i32, -1i32, Vec::<String>::new()),
            ))
            .unwrap();
        type Node = (i32, HashMap<String, OwnedValue>, Vec<OwnedValue>);
        msg.body().deserialize::<(u32, Node)>().unwrap()
    };
    let (rev, root) = layout(&dest);
    type Node = (i32, HashMap<String, OwnedValue>, Vec<OwnedValue>);
    let submenu: Node = root.2.into_iter().next().unwrap().try_into().unwrap();
    let mut children = submenu.2.into_iter();
    let first: Node = children.next().unwrap().try_into().unwrap();
    assert_eq!(<&str>::try_from(&first.1["label"]).unwrap(), "_Open");
    let click = |id: i32| {
        rt.block_on(bus.call_method(
            Some(dest.as_str()),
            "/Menu",
            Some(MENU),
            "Event",
            &(id, "clicked", Value::from(""), 0u32),
        ))
    };
    click(first.0).unwrap();
    let (win, Delivery::Event(e)) = seen.recv_timeout(LIMIT).unwrap() else {
        panic!("expected menu event")
    };
    assert_eq!(win, AppWindowId::PRIMARY);
    assert_eq!(
        e.kind,
        TrayEventKind::Menu {
            command: "open".into(),
            revision: rev
        }
    );
    let state = rt
        .block_on(bus.call_method(
            Some(dest.as_str()),
            "/Menu",
            Some(MENU),
            "GetProperty",
            &(first.0, "toggle-state"),
        ))
        .unwrap();
    assert_eq!(
        i32::try_from(state.body().deserialize::<OwnedValue>().unwrap()).unwrap(),
        1
    );
    let pixels = rt
        .block_on(bus.call_method(
            Some(dest.as_str()),
            item::PATH,
            Some("org.freedesktop.DBus.Properties"),
            "Get",
            &(ITEM, "IconPixmap"),
        ))
        .unwrap();
    let pixels: Vec<(i32, i32, Vec<u8>)> = pixels
        .body()
        .deserialize::<OwnedValue>()
        .unwrap()
        .try_into()
        .unwrap();
    assert_eq!((pixels[0].0, pixels[0].1), (16, 16));
    assert_eq!(&pixels[0].2[..4], &[0xff, 0x10, 0x70, 0xe0]);
    let role: Node = children.nth(1).unwrap().try_into().unwrap();
    click(role.0).unwrap();
    assert!(matches!(
        seen.recv_timeout(LIMIT).unwrap().1,
        Delivery::Role(crate::menu::Activation::Quit)
    ));
    assert!(
        request(
            &*client,
            TrayRequest::Update(
                h,
                TrayUpdate {
                    icon: Some("/missing.png".into()),
                    tooltip: Some("incorrect".into()),
                    menu: Some(Menu::default())
                }
            )
        )
        .is_err()
    );
    assert_eq!(layout(&dest).0, rev);
    let tip = rt
        .block_on(bus.call_method(
            Some(dest.as_str()),
            item::PATH,
            Some("org.freedesktop.DBus.Properties"),
            "Get",
            &(ITEM, "ToolTip"),
        ))
        .unwrap();
    let tip: item::Tooltip = tip
        .body()
        .deserialize::<OwnedValue>()
        .unwrap()
        .try_into()
        .unwrap();
    assert_eq!(tip.2, "ready");
    request(
        &*client,
        TrayRequest::Update(
            h,
            TrayUpdate {
                menu: Some(Menu {
                    items: vec![MenuItem::command("new", "New")],
                }),
                ..Default::default()
            },
        ),
    )
    .unwrap();
    assert!(click(first.0).is_err());
    assert_eq!(layout(&dest).0, rev + 1);
    rt.block_on(bus.release_name(WATCHER)).unwrap();
    availability.recv_timeout(LIMIT).unwrap();
    assert!(!client.available());
    rt.block_on(bus.request_name(WATCHER)).unwrap();
    availability.recv_timeout(LIMIT).unwrap();
    let restarted = registered.recv_timeout(LIMIT).unwrap();
    assert_ne!(dest, restarted);
    let (current_revision, root) = layout(&restarted);
    assert_eq!(current_revision, rev + 1);
    let current_row: Node = root.2.into_iter().next().unwrap().try_into().unwrap();
    assert!(
        click(current_row.0).is_err(),
        "withdrawn export accepted a click"
    );
    rt.block_on(bus.call_method(
        Some(restarted.as_str()),
        item::PATH,
        Some(ITEM),
        "SecondaryActivate",
        &(-31i32, 47i32),
    ))
    .unwrap();
    assert!(matches!(
        seen.recv_timeout(LIMIT).unwrap().1,
        Delivery::Event(TrayEvent {
            kind: TrayEventKind::Secondary,
            geometry: oxreact_types::native::TrayGeometry {
                position: Some((-31, 47)),
                rect: None
            },
            ..
        })
    ));
    request(&*client, TrayRequest::Remove(h)).unwrap();
    assert!(
        rt.block_on(bus.call_method(
            Some(restarted.as_str()),
            item::PATH,
            Some(ITEM),
            "Activate",
            &(0i32, 0i32)
        ))
        .is_err()
    );
    rt.block_on(bus.release_name(WATCHER)).unwrap();
    availability.recv_timeout(LIMIT).unwrap();
    rt.block_on(bus.request_name("org.freedesktop.StatusNotifierWatcher"))
        .unwrap();
    availability.recv_timeout(LIMIT).unwrap();
    let result = request(
        &*client,
        TrayRequest::Create(TrayOptions {
            id: "restored".into(),
            ..Default::default()
        }),
    );
    assert!(matches!(result, Ok(ShellValue::TrayHandle(_))));
    let dest = fdo_rx.recv_timeout(LIMIT).unwrap();
    rt.block_on(bus.call_method(
        Some(dest.as_str()),
        item::PATH,
        Some("org.freedesktop.StatusNotifierItem"),
        "Activate",
        &(0i32, 0i32),
    ))
    .unwrap();
    assert!(matches!(
        seen.recv_timeout(LIMIT).unwrap().1,
        Delivery::Event(TrayEvent {
            kind: TrayEventKind::Primary,
            ..
        })
    ));
    drop(client);
    let end = std::time::Instant::now() + LIMIT;
    while rt
        .block_on(bus.call_method(
            Some(dest.as_str()),
            item::PATH,
            Some("org.freedesktop.StatusNotifierItem"),
            "Activate",
            &(0i32, 0i32),
        ))
        .is_ok()
    {
        assert!(
            std::time::Instant::now() < end,
            "retiring the client must remove its bus object"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}
