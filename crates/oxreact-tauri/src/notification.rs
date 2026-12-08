// SPDX-License-Identifier: MIT
use crate::{Manager, Result, Runtime, desktop_reply, plugin::PermissionState};
use oxreact_native::{App, NotificationOptions, NotificationPermission};

pub trait NotificationExt<R: Runtime> {
    fn notification(&self) -> Notification<'_>;
}

impl<R: Runtime, M: Manager<R>> NotificationExt<R> for M {
    fn notification(&self) -> Notification<'_> {
        Notification(self.app_handle().native())
    }
}

#[derive(Debug)]
pub struct Notification<'a>(&'a App);

impl<'a> Notification<'a> {
    pub fn builder(&self) -> NotificationBuilder<'a> {
        NotificationBuilder {
            app: self.0,
            options: NotificationOptions::default(),
        }
    }

    pub fn permission_state(&self) -> Result<PermissionState> {
        desktop_reply(self.0, self.0.notifications().permission()).map(permission)
    }

    pub fn request_permission(&self) -> Result<PermissionState> {
        desktop_reply(self.0, self.0.notifications().request_permission()).map(permission)
    }
}

fn permission(state: NotificationPermission) -> PermissionState {
    match state {
        NotificationPermission::Granted => PermissionState::Granted,
        NotificationPermission::Denied => PermissionState::Denied,
        NotificationPermission::Default => PermissionState::Prompt,
    }
}

#[derive(Debug)]
pub struct NotificationBuilder<'a> {
    app: &'a App,
    options: NotificationOptions,
}

impl NotificationBuilder<'_> {
    pub fn title(mut self, title: impl Into<String>) -> Self {
        self.options.title = title.into();
        self
    }
    pub fn body(mut self, body: impl Into<String>) -> Self {
        self.options.body = body.into();
        self
    }
    pub fn icon(mut self, icon: impl Into<String>) -> Self {
        self.options.icon = Some(icon.into());
        self
    }
    pub fn silent(mut self) -> Self {
        self.options.silent = true;
        self
    }
    pub fn show(self) -> Result<()> {
        desktop_reply(self.app, self.app.notifications().show(self.options)).map(|_| ())
    }
}
