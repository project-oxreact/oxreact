// SPDX-License-Identifier: MIT

//! The host side of native modules (architecture §13): window operations,
//! dialogs and external links for module code, and the window sink that page
//! window operations share.

use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
};

use oxreact_types::host::AppWindowId;
use oxreact_types::native::{
    Activation, DialogRequest, NativeDispatcher, NativeHost, NotificationRequest, OpenWindowReply,
    ShellError, ShellReply, ShellRequest, ShellValue, UpdaterReply, UpdaterRequest, WindowOp,
    WindowOptions,
};

use crate::services::{FileDialogKind, FileDialogQueue, open_external_url};

/// Applies a window operation. Returns false when the window has gone.
pub(crate) type WindowSink = Arc<dyn Fn(WindowOp) -> bool + Send + Sync>;

/// Window operations of a run without a real window (headless or test
/// control), kept so tests can read what the app asked for.
#[derive(Clone, Default)]
pub(crate) struct RecordedWindow(Arc<Mutex<Vec<WindowOp>>>);

impl RecordedWindow {
    pub(crate) fn sink(&self) -> WindowSink {
        let ops = Arc::clone(&self.0);
        Arc::new(move |op| {
            ops.lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .push(op);
            true
        })
    }

    #[cfg(test)]
    pub(crate) fn ops(&self) -> Vec<WindowOp> {
        self.0
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .clone()
    }
}

/// Where module dialogs come from: the system, or paths a test queued.
#[derive(Clone)]
pub(crate) enum ModuleDialogs {
    System,
    Queued(FileDialogQueue),
}

/// The modules a pack enables: `native.modules` in its manifest.
pub(crate) fn enabled_modules(manifest: Option<&serde_json::Value>) -> Vec<String> {
    manifest
        .and_then(|manifest| manifest.pointer("/native/modules"))
        .and_then(serde_json::Value::as_array)
        .map(|modules| {
            modules
                .iter()
                .filter_map(serde_json::Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

pub(crate) fn primary_label(manifest: Option<&serde_json::Value>) -> &str {
    manifest
        .and_then(|m| m.pointer("/window/label"))
        .and_then(|label| label.as_str())
        .unwrap_or("main")
}

/// An app runtime's native modules and the host they are started with.
#[derive(Clone)]
pub(crate) struct NativeRuntime {
    id: AppWindowId,
    pub(crate) dispatcher: Arc<dyn NativeDispatcher>,
    primary_host: Option<Arc<HostBridge>>,
}

impl NativeRuntime {
    pub(crate) fn primary(dispatcher: Arc<dyn NativeDispatcher>) -> Self {
        Self {
            id: AppWindowId::PRIMARY,
            dispatcher,
            primary_host: None,
        }
    }

    pub(crate) fn bind_window(
        &self,
        id: AppWindowId,
        window: WindowSink,
        dialogs: ModuleDialogs,
        opener: WindowOpener,
        updater: Option<Arc<crate::updater::UpdaterService>>,
    ) -> Result<Self, crate::HostError> {
        let host = Arc::new(HostBridge {
            window,
            dialogs,
            updater,
            label: opener.label.clone(),
            opener: Some(opener),
        });
        if id == AppWindowId::PRIMARY {
            return Ok(Self {
                primary_host: Some(host),
                ..self.clone()
            });
        }
        let dispatcher = self
            .dispatcher
            .bind_window(id, host)
            .map_err(|error| crate::failure("NativeError", error))?;
        Ok(Self {
            id,
            dispatcher,
            primary_host: None,
        })
    }

    pub(crate) fn start(
        &self,
        window: WindowSink,
        dialogs: ModuleDialogs,
        manifest: Option<&serde_json::Value>,
        updater: Option<Arc<crate::updater::UpdaterService>>,
    ) {
        if self.id != AppWindowId::PRIMARY {
            return;
        }
        let enabled = enabled_modules(manifest);
        let host = self.primary_host.clone().unwrap_or_else(|| {
            Arc::new(HostBridge {
                window,
                dialogs,
                updater,
                label: primary_label(manifest).into(),
                opener: None,
            })
        });
        let ready = host.opener.as_ref().and_then(|o| o.modules_ready.clone());
        self.dispatcher.start(host, &enabled);
        if let Some(ready) = ready {
            ready();
        }
    }
}

pub(crate) struct WindowOpener {
    pub(crate) shortcuts: Option<Arc<dyn oxreact_types::native::ShortcutClient>>,
    pub(crate) tray: Option<Arc<dyn oxreact_types::native::TrayClient>>,
    pub(crate) initial: Option<Arc<Activation>>,
    pub(crate) notification: Box<dyn Fn(NotificationRequest, ShellReply) + Send + Sync>,
    pub(crate) window_state: Box<dyn Fn(bool, ShellReply) + Send + Sync>,
    pub(crate) modules_ready: Option<Arc<dyn Fn() + Send + Sync>>,
    pub(crate) thread: std::thread::ThreadId,
    pub(crate) label: String,
    pub(crate) open: Box<dyn Fn(WindowOptions, OpenWindowReply) + Send + Sync>,
}

struct HostBridge {
    label: String,
    opener: Option<WindowOpener>,
    window: WindowSink,
    dialogs: ModuleDialogs,
    updater: Option<Arc<crate::updater::UpdaterService>>,
}

impl NativeHost for HostBridge {
    fn label(&self) -> Option<&str> {
        Some(&self.label)
    }

    fn is_event_loop_thread(&self) -> bool {
        self.opener
            .as_ref()
            .is_some_and(|opener| opener.thread == std::thread::current().id())
    }

    fn open_window(&self, options: WindowOptions, reply: OpenWindowReply) {
        match &self.opener {
            Some(opener) => (opener.open)(options, reply),
            None => reply(Err("headless mode supports only the primary window".into())),
        }
    }

    fn shell(&self, request: ShellRequest, reply: ShellReply) {
        match request {
            ShellRequest::Shortcut(request) => {
                match self.opener.as_ref().and_then(|o| o.shortcuts.as_ref()) {
                    Some(client) => client.request(request, reply),
                    None => reply(Err(ShellError::Unsupported)),
                }
            }
            ShellRequest::Tray(request) => match self.opener.as_ref().and_then(|o| o.tray.as_ref())
            {
                Some(client) => client.request(request, reply),
                None => reply(Err(ShellError::Unsupported)),
            },
            ShellRequest::Notification(request) => match &self.opener {
                Some(opener) => (opener.notification)(request, reply),
                None => reply(Err(ShellError::Unsupported)),
            },
            ShellRequest::WindowStateSave => match &self.opener {
                Some(opener) => (opener.window_state)(true, reply),
                None => reply(Err(ShellError::Unsupported)),
            },
            ShellRequest::WindowStateRestore => match &self.opener {
                Some(opener) => (opener.window_state)(false, reply),
                None => reply(Err(ShellError::Unsupported)),
            },
            ShellRequest::InitialActivation => reply(
                self.opener
                    .as_ref()
                    .and_then(|o| o.initial.as_deref())
                    .map(|a| ShellValue::InitialActivation(Some(a.clone())))
                    .ok_or(ShellError::Unsupported),
            ),
        }
    }

    fn window(&self, op: WindowOp) {
        let _ = (self.window)(op);
    }

    fn dialog(&self, request: DialogRequest) -> Option<Vec<PathBuf>> {
        match &self.dialogs {
            ModuleDialogs::Queued(queue) => {
                let kind = match request {
                    DialogRequest::SaveFile { .. } => FileDialogKind::Save,
                    _ => FileDialogKind::Open,
                };
                queue.pop(kind).map(|path| vec![path])
            }
            ModuleDialogs::System => system_dialog(request),
        }
    }

    fn open_external(&self, url: &str) -> Result<(), String> {
        open_external_url(url).map_err(|error| error.message)
    }

    fn updater(&self, request: UpdaterRequest, reply: UpdaterReply) {
        crate::updater::dispatch_native(self.updater.clone(), request, reply, self.window.clone());
    }
}

fn dialog(
    title: Option<String>,
    directory: Option<PathBuf>,
    filters: &[(String, Vec<String>)],
) -> rfd::FileDialog {
    let mut dialog = rfd::FileDialog::new();
    if let Some(title) = title {
        dialog = dialog.set_title(title);
    }
    if let Some(directory) = directory {
        dialog = dialog.set_directory(directory);
    }
    for (name, extensions) in filters {
        dialog = dialog.add_filter(name, extensions);
    }
    dialog
}

fn system_dialog(request: DialogRequest) -> Option<Vec<PathBuf>> {
    match request {
        DialogRequest::PickFolder { title, directory } => dialog(title, directory, &[])
            .pick_folder()
            .map(|path| vec![path]),
        DialogRequest::PickFiles {
            title,
            directory,
            filters,
            multiple,
        } => {
            let dialog = dialog(title, directory, &filters);
            if multiple {
                dialog.pick_files()
            } else {
                dialog.pick_file().map(|path| vec![path])
            }
        }
        DialogRequest::SaveFile {
            title,
            directory,
            file_name,
            filters,
        } => {
            let mut dialog = dialog(title, directory, &filters);
            if let Some(name) = file_name {
                dialog = dialog.set_file_name(name);
            }
            dialog.save_file().map(|path| vec![path])
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn headless_labels_follow_the_window_manifest() {
        assert_eq!(primary_label(None), "main");
        assert_eq!(
            primary_label(Some(&serde_json::json!({"window":{"width":400}}))),
            "main"
        );
        assert_eq!(
            primary_label(Some(&serde_json::json!({"window":{"label":"notes"}}))),
            "notes"
        );
    }

    #[test]
    fn manifest_lists_the_enabled_modules() {
        let manifest = serde_json::json!({ "native": { "modules": ["demo", 3, "extra"] } });
        assert_eq!(enabled_modules(Some(&manifest)), ["demo", "extra"]);
        assert!(enabled_modules(Some(&serde_json::json!({}))).is_empty());
        assert!(enabled_modules(None).is_empty());
    }

    #[test]
    fn queued_dialogs_answer_module_picks_in_order() {
        let queue = FileDialogQueue::default();
        queue.push(FileDialogKind::Open, PathBuf::from("/work/project"));
        queue.push(FileDialogKind::Save, PathBuf::from("/work/out.txt"));
        let bridge = HostBridge {
            label: "main".into(),
            opener: None,
            window: RecordedWindow::default().sink(),
            dialogs: ModuleDialogs::Queued(queue),
            updater: None,
        };
        let folder = bridge.dialog(DialogRequest::PickFolder {
            title: None,
            directory: None,
        });
        assert_eq!(folder, Some(vec![PathBuf::from("/work/project")]));
        let save = bridge.dialog(DialogRequest::SaveFile {
            title: None,
            directory: None,
            file_name: None,
            filters: Vec::new(),
        });
        assert_eq!(save, Some(vec![PathBuf::from("/work/out.txt")]));
        assert_eq!(
            bridge.dialog(DialogRequest::PickFolder {
                title: None,
                directory: None
            }),
            None
        );
    }

    #[test]
    fn recorded_windows_keep_operations_in_order() {
        let recorded = RecordedWindow::default();
        let sink = recorded.sink();
        assert!(sink(WindowOp::SetTitle("a".into())));
        assert!(sink(WindowOp::SetZoom(1.5)));
        assert_eq!(
            recorded.ops(),
            [WindowOp::SetTitle("a".into()), WindowOp::SetZoom(1.5)]
        );
    }
}
