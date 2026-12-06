// SPDX-License-Identifier: MIT
//! The system validates the app bundle and owns the authorization prompt.
//! Keep delivery and response waits off the AppKit event loop.
use super::*;
use mac_usernotifications::{AuthorizationStatus, Notification};
use std::{
    collections::HashMap,
    fs::{File, OpenOptions},
    io::Cursor,
    os::unix::fs::OpenOptionsExt,
    path::PathBuf,
};
use tokio::{
    task::{AbortHandle, JoinSet},
    time::{interval, timeout},
};

fn permission(status: AuthorizationStatus) -> NotificationPermission {
    match status {
        AuthorizationStatus::Authorized
        | AuthorizationStatus::Provisional
        | AuthorizationStatus::Ephemeral => NotificationPermission::Granted,
        AuthorizationStatus::NotDetermined => NotificationPermission::Default,
        AuthorizationStatus::Denied | AuthorizationStatus::Unknown => {
            NotificationPermission::Denied
        }
    }
}

async fn settings(desktop: &Desktop) -> Result<NotificationPermission, ShellError> {
    let value = timeout(LIMIT, mac_usernotifications::get_notification_settings())
        .await
        .map_err(failed)?
        .map(|s| permission(s.authorization_status))
        .map_err(failed);
    desktop.publish(
        DesktopNotificationUpdate::PermissionChanged,
        value.as_ref().ok().copied(),
    );
    value
}

// The native attachment API requires a file URL. Only decode bounded images
// from the app pack, then hand the OS a private PNG until it accepts the request.
struct Attachment(PathBuf);
impl Drop for Attachment {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}
impl Attachment {
    fn from_pack(app: &AppInfo, icon: Option<&str>) -> Option<Self> {
        use ring::rand::{SecureRandom, SystemRandom};
        let path = app.icon_path(icon)?;
        let asset = app.pack.entry(&path)?;
        let mut reader = image::ImageReader::new(Cursor::new(asset.bytes))
            .with_guessed_format()
            .ok()?;
        let mut limits = image::Limits::default();
        limits.max_image_width = Some(1024);
        limits.max_image_height = Some(1024);
        limits.max_alloc = Some(16 * 1024 * 1024);
        reader.limits(limits);
        let image = reader.decode().ok()?;
        let mut nonce = [0; 16];
        SystemRandom::new().fill(&mut nonce).ok()?;
        let path = std::env::temp_dir().join(format!(
            "squark-notification-{:032x}.png",
            u128::from_ne_bytes(nonce)
        ));
        let mut file: File = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)
            .ok()?;
        let attachment = Self(path);
        image.write_to(&mut file, image::ImageFormat::Png).ok()?;
        Some(attachment)
    }
}

struct Live {
    tag: String,
    system_id: String,
    response: AbortHandle,
}

#[derive(Default)]
struct Center {
    next_id: u64,
    live: HashMap<u64, Live>,
    responses: JoinSet<(u64, Kind)>,
}

impl Center {
    async fn show(
        &mut self,
        app: &AppInfo,
        options: NotificationOptions,
        emit: &Emit,
    ) -> Result<ShellValue, ShellError> {
        let id = self
            .next_id
            .checked_add(1)
            .ok_or_else(|| failed("notification IDs exhausted"))?;
        let attachment = Attachment::from_pack(app, options.icon.as_deref());
        let mut note = Notification::new()
            .title(options.title)
            .message(options.body);
        if !options.silent {
            note = note.default_sound();
        }
        if let Some(path) = attachment.as_ref().and_then(|file| file.0.to_str()) {
            note = note.image_path(path);
        }
        let handle = note.send().await.map_err(failed)?;
        self.next_id = id;
        let system_id = handle.notification_id().to_owned();
        if !options.tag.is_empty()
            && let Some((&prior, _)) = self.live.iter().find(|(_, n)| n.tag == options.tag)
        {
            self.remove(prior, emit).await;
        }
        let response = self.responses.spawn(async move {
            let kind = match handle.response().await {
                Ok(response) if response.is_default_action() => Kind::Click,
                Ok(_) => Kind::Close,
                Err(_) => Kind::Error,
            };
            (id, kind)
        });
        self.live.insert(
            id,
            Live {
                tag: options.tag,
                system_id,
                response,
            },
        );
        Ok(ShellValue::NotificationId(id))
    }

    async fn remove(&mut self, id: u64, emit: &Emit) {
        if let Some(note) = self.live.remove(&id) {
            note.response.abort();
            mac_usernotifications::cancel_pending(&note.system_id).await;
            mac_usernotifications::close_delivered(&note.system_id).await;
            emit(NotificationEvent {
                id,
                kind: Kind::Close,
            });
        }
    }

    fn responded(&mut self, id: u64, kind: Kind, emit: &Emit) {
        if self.live.remove(&id).is_some() {
            emit(NotificationEvent { id, kind });
            if kind == Kind::Click {
                emit(NotificationEvent {
                    id,
                    kind: Kind::Close,
                });
            }
        }
    }
}

pub(super) async fn run(
    mut commands: channel::Receiver<Command>,
    app: Arc<AppInfo>,
    emit: Emit,
    desktop: Arc<Desktop>,
) {
    if mac_usernotifications::check_bundle().is_err() {
        while let Some((_, reply)) = commands.recv().await {
            reply(Err(ShellError::Unsupported));
        }
        return;
    }
    let mut center = Center::default();
    let mut probe = interval(Duration::from_secs(5));
    probe.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut prompts = JoinSet::new();
    let mut waiters: Vec<ShellReply> = Vec::new();
    loop {
        tokio::select! {
            _ = probe.tick() => { let _ = settings(&desktop).await; }
            Some(result) = prompts.join_next(), if !prompts.is_empty() => {
                let result = match result {
                    Ok(Ok(_)) => settings(&desktop).await,
                    Ok(Err(e)) => Err(failed(e)),
                    Err(e) => Err(failed(e)),
                };
                for reply in waiters.drain(..) { reply(result.clone().map(ShellValue::Permission)); }
            }
            Some(response) = center.responses.join_next(), if !center.responses.is_empty() => {
                if let Ok((id, result)) = response { center.responded(id, result, &emit); }
            }
            command = commands.recv() => {
                let Some((request, reply)) = command else { break };
                let result = match request {
                    Request::Permission => settings(&desktop).await.map(ShellValue::Permission),
                    Request::RequestPermission => {
                        match settings(&desktop).await {
                            Ok(NotificationPermission::Default) => {
                                waiters.push(reply);
                                if prompts.is_empty() { prompts.spawn(mac_usernotifications::request_auth()); }
                                continue;
                            }
                            other => other.map(ShellValue::Permission),
                        }
                    }
                    Request::Show(options) => match settings(&desktop).await {
                        Ok(NotificationPermission::Granted) => center.show(&app, options, &emit).await,
                        Ok(_) => Err(failed("macOS notification permission is not granted")),
                        Err(error) => Err(error),
                    },
                    Request::Close(id) => { center.remove(id, &emit).await; Ok(ShellValue::Done) }
                };
                reply(result);
            }
        }
    }
    for reply in waiters {
        reply(Err(ShellError::Unsupported));
    }
    for id in center.live.keys().copied().collect::<Vec<_>>() {
        center.remove(id, &emit).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn system_authorization_maps_to_page_permission() {
        use AuthorizationStatus::*;
        assert_eq!(permission(NotDetermined), NotificationPermission::Default);
        for s in [Authorized, Provisional, Ephemeral] {
            assert_eq!(permission(s), NotificationPermission::Granted);
        }
        for s in [Denied, Unknown] {
            assert_eq!(permission(s), NotificationPermission::Denied);
        }
    }
    #[tokio::test]
    async fn click_closes_only_its_original_handle_once() {
        let mut center = Center::default();
        let (sender, receiver) = std::sync::mpsc::channel();
        let emit: Emit = Arc::new(move |e| sender.send(e).unwrap());
        for id in [3, 4] {
            let response = center.responses.spawn(std::future::pending());
            center.live.insert(
                id,
                Live {
                    tag: "shared".into(),
                    system_id: format!("note-{id}"),
                    response,
                },
            );
        }
        // A removed or replaced note can still have a callback on the AppKit queue.
        center.live.remove(&3);
        center.responded(3, Kind::Click, &emit);
        center.responded(4, Kind::Click, &emit);
        center.responded(4, Kind::Click, &emit);
        assert_eq!(
            receiver.try_iter().collect::<Vec<_>>(),
            vec![
                NotificationEvent {
                    id: 4,
                    kind: Kind::Click
                },
                NotificationEvent {
                    id: 4,
                    kind: Kind::Close
                },
            ]
        );
    }

    #[test]
    fn unbundled_runner_has_no_notification_center() {
        assert!(mac_usernotifications::check_bundle().is_err());
    }
}
