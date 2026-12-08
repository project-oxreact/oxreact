// SPDX-License-Identifier: MIT
use oxreact_native::bridge::{
    DialogRequest, NativeDispatcher, NativeHost, NotificationOptions, NotificationPermission,
    NotificationRequest, ShellError, ShellReply, ShellRequest, ShellValue, WindowOp,
};
use oxreact_tauri::{AppHandle, GlobalShortcutExt, NotificationExt, plugin::PermissionState};
use std::sync::Arc;

struct Host {
    on_event_loop: bool,
}

impl NativeHost for Host {
    fn window(&self, _: WindowOp) {}
    fn open_external(&self, _: &str) -> Result<(), String> {
        unreachable!()
    }
    fn dialog(&self, _: DialogRequest) -> Option<Vec<std::path::PathBuf>> {
        unreachable!()
    }
    fn is_event_loop_thread(&self) -> bool {
        self.on_event_loop
    }
    fn shell(&self, request: ShellRequest, reply: ShellReply) {
        let result = match request {
            ShellRequest::Notification(NotificationRequest::Permission) => {
                Ok(ShellValue::Permission(NotificationPermission::Default))
            }
            ShellRequest::Notification(NotificationRequest::RequestPermission) => {
                Ok(ShellValue::Permission(NotificationPermission::Granted))
            }
            ShellRequest::Notification(NotificationRequest::Show(options)) => {
                assert_eq!(
                    options,
                    NotificationOptions {
                        title: "Saved".into(),
                        body: "Notes".into(),
                        icon: Some("app.png".into()),
                        silent: true,
                        ..Default::default()
                    }
                );
                Ok(ShellValue::NotificationId(42))
            }
            ShellRequest::Shortcut(request) => {
                use oxreact_native::bridge::{ShortcutRegistration, ShortcutRequest};
                Ok(match request {
                    ShortcutRequest::Register {
                        accelerator,
                        description,
                    } => {
                        assert_eq!(accelerator, "Ctrl+F9");
                        assert!(description.is_empty());
                        ShellValue::Shortcut(ShortcutRegistration {
                            id: 7,
                            accelerator,
                            trigger_description: None,
                        })
                    }
                    ShortcutRequest::IsRegistered(key) => {
                        ShellValue::ShortcutRegistered(key == "Ctrl+F9")
                    }
                    ShortcutRequest::Unregister(key) => {
                        assert_eq!(key, "Ctrl+F9");
                        ShellValue::Done
                    }
                })
            }
            _ => Err(ShellError::Unsupported),
        };
        reply(result);
    }
}

fn app(on_event_loop: bool) -> AppHandle {
    let dispatcher = oxreact_native::dispatcher([]);
    dispatcher.start(Arc::new(Host { on_event_loop }), &[]);
    AppHandle::from_native(dispatcher.app().clone())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn notification_extension_uses_the_native_service() {
    let app = app(false);
    let notes = app.notification();
    assert_eq!(notes.permission_state().unwrap(), PermissionState::Prompt);
    assert_eq!(
        notes.request_permission().unwrap(),
        PermissionState::Granted
    );
    notes
        .builder()
        .title("Saved")
        .body("Notes")
        .icon("app.png")
        .silent()
        .show()
        .unwrap();
}

#[test]
fn synchronous_notification_cannot_block_the_window_event_loop() {
    assert!(
        app(true)
            .notification()
            .builder()
            .title("Test")
            .show()
            .unwrap_err()
            .to_string()
            .contains("event-loop")
    );
}

#[test]
fn shortcut_extension_delegates_registration_and_lookup() {
    let app = app(false);
    let keys = app.global_shortcut();
    keys.register("Ctrl+F9").unwrap();
    assert!(keys.is_registered("Ctrl+F9"));
    assert!(!keys.is_registered("Ctrl+F10"));
    keys.unregister("Ctrl+F9").unwrap();
}
