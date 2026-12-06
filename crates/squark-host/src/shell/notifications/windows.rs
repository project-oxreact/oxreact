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
        events: &channel::UnboundedSender<NotificationEvent>,
    ) -> ::windows::core::Result<Self> {
        let url = image.as_ref().and_then(|a| Url::from_file_path(&a.0).ok());
        let doc = XmlDocument::new()?;
        doc.LoadXml(&HSTRING::from(toast_xml(&options, url.as_ref())))?;
        let toast = ToastNotification::CreateToastNotification(&doc)?;
        let mut active = Self {
            toast,
            tag: options.tag,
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
        if !installed(identifier) {
            return None;
        }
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
            (!prior.tag.is_empty() && prior.tag == options.tag).then_some(*id)
        });
        let image = Attachment::from_pack(app, options.icon.as_deref());
        let note = Active::new(options, image, id, callbacks).map_err(failed)?;
        self.notifier.Show(&note.toast).map_err(failed)?;
        if let Some(old) = old
            && let Err(error) = self.close(old, emit)
        {
            let _ = self.notifier.Hide(&note.toast);
            return Err(error);
        }
        self.active.insert(id, note);
        Ok(ShellValue::NotificationId(id))
    }
    fn close(&mut self, id: u64, emit: &Emit) -> Result<(), ShellError> {
        if let Some(note) = self.active.get(&id) {
            self.notifier.Hide(&note.toast).map_err(failed)?;
            self.event(
                NotificationEvent {
                    id,
                    kind: Kind::Close,
                },
                emit,
            );
        }
        Ok(())
    }
    fn event(&mut self, event: NotificationEvent, emit: &Emit) {
        if self.active.remove(&event.id).is_some() {
            emit(event);
            if event.kind == Kind::Click {
                emit(NotificationEvent {
                    id: event.id,
                    kind: Kind::Close,
                });
            }
        }
    }
    fn stop(&mut self, emit: &Emit, kind: Kind) {
        for (id, note) in self.active.drain() {
            let _ = self.notifier.Hide(&note.toast);
            emit(NotificationEvent { id, kind });
        }
    }
}

pub(super) async fn run(
    mut commands: channel::Receiver<Command>,
    app: Arc<AppInfo>,
    emit: Emit,
    desktop: Arc<Desktop>,
) {
    let (send, mut callbacks) = channel::unbounded_channel();
    let mut next: u64 = 0;
    let mut center: Option<Center> = None;
    let mut probe = interval(Duration::from_secs(5));
    probe.set_missed_tick_behavior(MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            _ = probe.tick() => {
                if let Some(old) = &mut center && (old.notifier.Setting().is_err() || !app.desktop_entry.as_deref().is_some_and(installed)) {
                    old.stop(&emit, Kind::Error);
                    center = None;
                }
                if center.is_none() { center = app.desktop_entry.as_deref().and_then(Center::connect); }
                desktop.publish(DesktopNotificationUpdate::PermissionChanged, center.as_ref().map(|_| NotificationPermission::Granted));
            }
            Some(event) = callbacks.recv() => if let Some(center) = &mut center { center.event(event, &emit); },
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

fn installed(identifier: &str) -> bool {
    use known_folders::{KnownFolder, get_known_folder_path};
    let (Ok(exe), Some(local), Some(programs)) = (
        std::env::current_exe(),
        get_known_folder_path(KnownFolder::LocalAppData),
        get_known_folder_path(KnownFolder::Programs),
    ) else {
        return false;
    };
    installed_at(identifier, &exe, &local, &programs)
}

fn single_name(name: &str) -> bool {
    !name.is_empty()
        && !name.ends_with(['.', ' '])
        && !name
            .chars()
            .any(|c| c.is_control() || r#"<>:"/\|?*"#.contains(c))
}

// metadata.ini stores NSIS strings as UTF-16 LE with a BOM. Read only the
// app section and the two fields used by the installer to name the link.
fn shortcut_name(bytes: &[u8], identifier: &str) -> Option<String> {
    let bytes = bytes.strip_prefix(&[0xff, 0xfe])?;
    if !bytes.len().is_multiple_of(2) {
        return None;
    }
    let units: Vec<_> = bytes
        .chunks_exact(2)
        .map(|b| u16::from_le_bytes([b[0], b[1]]))
        .collect();
    let text = String::from_utf16(&units).ok()?;
    let mut lines = text.lines();
    if lines.next()? != "[app]" {
        return None;
    }
    let mut matches_id = false;
    let mut link = None;
    for line in lines.take_while(|line| !line.starts_with('[')) {
        if let Some(value) = line.strip_prefix("identifier=") {
            matches_id = value == identifier;
        }
        if let Some(value) = line.strip_prefix("link=") {
            let value = value.strip_prefix('"')?.strip_suffix('"')?;
            if single_name(value) {
                link = Some(format!("{value}.lnk"));
            }
        }
    }
    matches_id.then_some(link).flatten()
}

fn installed_at(
    identifier: &str,
    exe: &std::path::Path,
    local: &std::path::Path,
    programs: &std::path::Path,
) -> bool {
    use std::fs;
    if !single_name(identifier) {
        return false;
    }
    let dir = local.join("Programs").join(identifier).join("current");
    let Ok(expected) = fs::canonicalize(dir.join("app.exe")) else {
        return false;
    };
    if fs::canonicalize(exe).ok().as_ref() != Some(&expected) {
        return false;
    }
    let meta = dir.join("metadata.ini");
    if !fs::metadata(&meta).is_ok_and(|m| m.is_file() && m.len() <= 1024 * 1024) {
        return false;
    }
    let Some(name) = fs::read(meta)
        .ok()
        .and_then(|bytes| shortcut_name(&bytes, identifier))
    else {
        return false;
    };
    // NSIS stamps its AUMID and target once, then copies those bytes to the Programs folder.
    // A same-named shortcut from another application must not enable this notifier.
    let read_link = |file: std::path::PathBuf| {
        use std::io::Read;
        let mut bytes = Vec::new();
        std::fs::File::open(file)
            .ok()?
            .take(1024 * 1024 + 1)
            .read_to_end(&mut bytes)
            .ok()?;
        (!bytes.is_empty() && bytes.len() <= 1024 * 1024).then_some(bytes)
    };
    read_link(dir.join("start.lnk")).is_some_and(|original| {
        read_link(programs.join(identifier).join(name)).as_ref() == Some(&original)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn ini(id: &str, link: &str) -> Vec<u8> {
        std::iter::once(0xfeff)
            .chain(
                format!(
                    "[app]\r\nidentifier={id}\r\nlink=\"{link}\"\r\n[schemes]\r\nlink=\"wrong\""
                )
                .encode_utf16(),
            )
            .flat_map(u16::to_le_bytes)
            .collect()
    }
    #[test]
    fn installer_metadata_uses_the_exact_identifier_and_a_single_link_name() {
        let id = "org.example.App";
        assert_eq!(
            shortcut_name(&ini(id, "Résumé 手帳"), id).as_deref(),
            Some("Résumé 手帳.lnk")
        );
        assert_eq!(shortcut_name(&ini(id, "App"), "org.example.app"), None);
        for name in ["", "..", "A/B", r"..\App", r"C:\Other", "name."] {
            assert_eq!(shortcut_name(&ini(id, name), id), None);
        }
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
