// SPDX-License-Identifier: MIT
//! Live WinRT toasts from an installed app's Start-menu identity.
use super::image::Attachment;
use super::*;
use ::windows::{
    Data::Xml::Dom::XmlDocument,
    Foundation::TypedEventHandler,
    UI::Notifications::{
        NotificationSetting, ToastNotification, ToastNotificationManager, ToastNotifier,
    },
    core::HSTRING,
};
use std::collections::HashMap;
use tokio::time::{MissedTickBehavior, interval};

fn xml_text(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn toast_xml(options: &NotificationOptions, image: Option<&Url>) -> String {
    let image = image.map_or_else(String::new, |url| {
        format!(
            r#"<image placement="appLogoOverride" src="{}"/>"#,
            xml_text(url.as_str())
        )
    });
    let audio = if options.silent {
        r#"<audio silent="true"/>"#
    } else {
        ""
    };
    format!(
        r#"<toast><visual><binding template="ToastGeneric"><text>{}</text><text>{}</text>{image}</binding></visual>{audio}</toast>"#,
        xml_text(&options.title),
        xml_text(&options.body)
    )
}

struct Active {
    toast: ToastNotification,
    tag: String,
    slot: u64,
    activated: Option<i64>,
    dismissed: Option<i64>,
    failed: Option<i64>,
    _image: Option<Attachment>,
}

impl Active {
    fn new(
        options: NotificationOptions,
        image: Option<Attachment>,
        id: u64,
        slot: u64,
        events: &channel::UnboundedSender<NotificationEvent>,
    ) -> ::windows::core::Result<Self> {
        let url = image.as_ref().and_then(|a| Url::from_file_path(&a.0).ok());
        let doc = XmlDocument::new()?;
        doc.LoadXml(&HSTRING::from(toast_xml(&options, url.as_ref())))?;
        let toast = ToastNotification::CreateToastNotification(&doc)?;
        if !options.tag.is_empty() {
            // WinRT limits tag length. Give each logical tag a local slot and reuse
            // it on replacement, so arbitrary web tags never reach the platform.
            toast.SetGroup(&HSTRING::from(format!("ox-{:x}", std::process::id())))?;
            toast.SetTag(&HSTRING::from(format!("{slot:x}")))?;
        }
        let mut active = Self {
            toast,
            tag: options.tag,
            slot,
            activated: None,
            dismissed: None,
            failed: None,
            _image: image,
        };
        let send = |kind| {
            let events = events.clone();
            move || {
                let _ = events.send(NotificationEvent { id, kind });
                Ok(())
            }
        };
        let click = send(Kind::Click);
        active.activated = Some(
            active
                .toast
                .Activated(&TypedEventHandler::new(move |_, _| click()))?,
        );
        let close = send(Kind::Close);
        active.dismissed = Some(
            active
                .toast
                .Dismissed(&TypedEventHandler::new(move |_, _| close()))?,
        );
        let failed = send(Kind::Error);
        active.failed = Some(
            active
                .toast
                .Failed(&TypedEventHandler::new(move |_, _| failed()))?,
        );
        Ok(active)
    }
}
impl Drop for Active {
    fn drop(&mut self) {
        if let Some(token) = self.activated.take() {
            let _ = self.toast.RemoveActivated(token);
        }
        if let Some(token) = self.dismissed.take() {
            let _ = self.toast.RemoveDismissed(token);
        }
        if let Some(token) = self.failed.take() {
            let _ = self.toast.RemoveFailed(token);
        }
    }
}

struct Center {
    notifier: ToastNotifier,
    active: HashMap<u64, Active>,
}

impl Center {
    fn connect(identifier: &str) -> Option<Self> {
        let notifier =
            ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(identifier)).ok()?;
        notifier.Setting().ok()?;
        Some(Self {
            notifier,
            active: HashMap::new(),
        })
    }

    fn show(
        &mut self,
        app: &AppInfo,
        options: NotificationOptions,
        id: u64,
        callbacks: &channel::UnboundedSender<NotificationEvent>,
        emit: &Emit,
    ) -> Result<ShellValue, ShellError> {
        if self.notifier.Setting().map_err(failed)? != NotificationSetting::Enabled {
            return Err(failed("Windows notification delivery is disabled"));
        }
        let old = self.active.iter().find_map(|(id, prior)| {
            (!prior.tag.is_empty() && prior.tag == options.tag).then_some((*id, prior.slot))
        });
        let image = Attachment::from_pack(app, options.icon.as_deref());
        let slot = old.map_or(id, |(_, slot)| slot);
        let note = Active::new(options, image, id, slot, callbacks).map_err(failed)?;
        self.notifier.Show(&note.toast).map_err(failed)?;
        if let Some((old, _)) = old {
            finish(
                &mut self.active,
                NotificationEvent {
                    id: old,
                    kind: Kind::Close,
                },
                emit,
            );
        }
        self.active.insert(id, note);
        Ok(ShellValue::NotificationId(id))
    }
    fn close(&mut self, id: u64, emit: &Emit) -> Result<(), ShellError> {
        if let Some(note) = self.active.get(&id) {
            self.notifier.Hide(&note.toast).map_err(failed)?;
            finish(
                &mut self.active,
                NotificationEvent {
                    id,
                    kind: Kind::Close,
                },
                emit,
            );
        }
        Ok(())
    }
    fn stop(&mut self, emit: &Emit, kind: Kind) {
        for (id, note) in self.active.drain() {
            let _ = self.notifier.Hide(&note.toast);
            emit(NotificationEvent { id, kind });
        }
    }
}

fn finish(active: &mut HashMap<u64, Active>, event: NotificationEvent, emit: &Emit) {
    if active.remove(&event.id).is_some() {
        emit(event);
        if event.kind == Kind::Click {
            emit(NotificationEvent {
                id: event.id,
                kind: Kind::Close,
            });
        }
    }
}

pub(super) async fn run(
    mut commands: channel::Receiver<Command>,
    app: Arc<AppInfo>,
    emit: Emit,
    desktop: Arc<Desktop>,
) {
    // The installed identity belongs to this executable for its lifetime. Folder
    // redirection can involve network I/O, so resolve it once off the event loop.
    let check = app.desktop_entry.clone();
    let installed =
        tokio::task::spawn_blocking(move || check.filter(|id| super::installed::available(id)))
            .await
            .ok()
            .flatten();
    let Some(identifier) = installed else {
        eprintln!(
            "oxreact: Windows notifications unavailable: install this app with its per-user installer to register its Start-menu shortcut"
        );
        while let Some((_, reply)) = commands.recv().await {
            reply(Err(ShellError::Unsupported));
        }
        return;
    };
    let (send, mut callbacks) = channel::unbounded_channel();
    let mut next: u64 = 0;
    let mut center = Center::connect(&identifier);
    desktop.publish(
        DesktopNotificationUpdate::PermissionChanged,
        center.as_ref().map(|_| NotificationPermission::Granted),
    );
    let mut probe = interval(Duration::from_secs(5));
    probe.set_missed_tick_behavior(MissedTickBehavior::Skip);
    probe.tick().await;
    loop {
        tokio::select! {
            _ = probe.tick() => {
                if let Some(old) = &mut center && old.notifier.Setting().is_err() {
                    old.stop(&emit, Kind::Error);
                    center = None;
                }
                if center.is_none() { center = Center::connect(&identifier); }
                desktop.publish(DesktopNotificationUpdate::PermissionChanged, center.as_ref().map(|_| NotificationPermission::Granted));
            }
            Some(event) = callbacks.recv() => if let Some(center) = &mut center { finish(&mut center.active, event, &emit); },
            command = commands.recv() => {
                let Some((req, reply)) = command else { break };
                let Some(center) = &mut center else { reply(Err(ShellError::Unsupported)); continue; };
                let result = match req {
                    Request::Permission | Request::RequestPermission => Ok(ShellValue::Permission(NotificationPermission::Granted)),
                    Request::Close(id) => center.close(id, &emit).map(|_| ShellValue::Done),
                    Request::Show(options) => match next.checked_add(1) {
                        Some(id) => { next = id; center.show(&app, options, id, &send, &emit) },
                        None => Err(failed("notification IDs exhausted")),
                    }
                };
                reply(result);
            }
        }
    }
    if let Some(mut center) = center {
        center.stop(&emit, Kind::Close);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn standalone_executable_reports_an_unavailable_service() {
        let path =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/runtime.oxpak");
        let pack = Arc::new(crate::document::open_pack(&path).unwrap());
        let entry = crate::document::document_location(&pack).unwrap().0;
        let service = Service::new(
            "Test".into(),
            Some("org.example.ToastTest".into()),
            pack,
            entry,
            |_| {},
        );
        let (send, receive) = mpsc::channel();
        service.request(
            Request::RequestPermission,
            Box::new(move |reply| send.send(reply).unwrap()),
        );
        assert_eq!(
            receive.recv_timeout(LIMIT * 2).unwrap(),
            Err(ShellError::Unsupported)
        );
        assert_eq!(service.desktop.permission(), None);
    }

    #[test]
    fn replaced_or_closed_toasts_ignore_late_callbacks() {
        let (callbacks, _) = channel::unbounded_channel();
        let mut active = HashMap::new();
        for id in 1..=3 {
            let options = NotificationOptions {
                tag: "long tag 🚀".repeat(20),
                ..Default::default()
            };
            let note = Active::new(options, None, id, 1, &callbacks).unwrap();
            assert_eq!(note.toast.Tag().unwrap(), "1");
            active.insert(id, note);
        }
        let (tx, rx) = mpsc::channel();
        let emit: Emit = Arc::new(move |event| tx.send((event.id, event.kind)).unwrap());
        for (id, kind) in [
            (1, Kind::Close),
            (1, Kind::Click),
            (2, Kind::Click),
            (2, Kind::Close),
            (3, Kind::Error),
            (3, Kind::Close),
        ] {
            finish(&mut active, NotificationEvent { id, kind }, &emit);
        }
        assert!(active.is_empty());
        assert_eq!(
            rx.try_iter().collect::<Vec<_>>(),
            [
                (1, Kind::Close),
                (2, Kind::Click),
                (2, Kind::Close),
                (3, Kind::Error)
            ]
        );
    }
    #[test]
    fn winrt_parses_the_user_text_as_text_and_sets_silent_audio() {
        let options = NotificationOptions {
            title: "<x>&".into(),
            body: "\"quoted\" & text".into(),
            silent: true,
            ..Default::default()
        };
        let doc = XmlDocument::new().unwrap();
        let xml = toast_xml(
            &options,
            Some(&Url::parse("file:///C:/app/icon.png").unwrap()),
        );
        doc.LoadXml(&HSTRING::from(xml)).unwrap();
        assert_eq!(
            doc.GetElementsByTagName(&HSTRING::from("text"))
                .unwrap()
                .Item(0)
                .unwrap()
                .InnerText()
                .unwrap(),
            "<x>&"
        );
        assert_eq!(
            doc.GetElementsByTagName(&HSTRING::from("audio"))
                .unwrap()
                .Length()
                .unwrap(),
            1
        );
    }
}
