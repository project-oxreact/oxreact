// SPDX-License-Identifier: MIT
//! Tauri menu and tooltip builders backed by the owning native window's tray.

use std::{
    marker::PhantomData,
    sync::atomic::{AtomicU64, Ordering},
};

use oxreact_native::{ShellError, TrayItem, TrayOptions};

use crate::{Error, Manager, Result, Runtime, Wry, menu::Menu};

#[derive(Debug)]
pub struct TrayIconBuilder<R: Runtime = Wry> {
    options: TrayOptions,
    runtime: PhantomData<fn() -> R>,
}

impl<R: Runtime> Default for TrayIconBuilder<R> {
    fn default() -> Self {
        Self::new()
    }
}

impl<R: Runtime> TrayIconBuilder<R> {
    pub fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self::with_id(format!(
            "tauri-tray-{}",
            NEXT.fetch_add(1, Ordering::Relaxed)
        ))
    }

    pub fn with_id(id: impl Into<String>) -> Self {
        Self {
            options: TrayOptions {
                id: id.into(),
                ..Default::default()
            },
            runtime: PhantomData,
        }
    }

    pub fn tooltip(mut self, text: impl AsRef<str>) -> Self {
        self.options.tooltip = text.as_ref().to_owned();
        self
    }

    pub fn menu(mut self, menu: &Menu<R>) -> Self {
        self.options.menu = menu.to_native();
        self
    }

    /// Create on a module worker. Use the returned native handle to update or remove the item.
    pub fn build(self, manager: &impl Manager<R>) -> Result<TrayItem> {
        let app = manager.app_handle().native();
        crate::desktop_reply(app, app.tray().create(self.options))
    }

    /// Create from an async task, including one spawned by a lifecycle callback.
    pub async fn build_async(self, manager: &impl Manager<R>) -> Result<TrayItem> {
        manager
            .app_handle()
            .native()
            .tray()
            .create(self.options)
            .await
            .map_err(error)
    }
}

fn error(error: ShellError) -> Error {
    Error(match error {
        ShellError::Unsupported => "System tray is not available".into(),
        ShellError::Failed(message) => message,
    })
}
