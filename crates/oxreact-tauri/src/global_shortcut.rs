// SPDX-License-Identifier: MIT
use crate::{Manager, Result, Runtime, desktop_reply};
use oxreact_native::App;

pub trait GlobalShortcutExt<R: Runtime> {
    fn global_shortcut(&self) -> GlobalShortcut<'_>;
}

impl<R: Runtime, M: Manager<R>> GlobalShortcutExt<R> for M {
    fn global_shortcut(&self) -> GlobalShortcut<'_> {
        GlobalShortcut(self.app_handle().native())
    }
}

#[derive(Debug)]
pub struct GlobalShortcut<'a>(&'a App);

impl GlobalShortcut<'_> {
    pub fn register(&self, shortcut: impl AsRef<str>) -> Result<()> {
        desktop_reply(
            self.0,
            self.0.global_shortcuts().register(shortcut.as_ref(), ""),
        )
        .map(|_| ())
    }
    pub fn unregister(&self, shortcut: impl AsRef<str>) -> Result<()> {
        desktop_reply(
            self.0,
            self.0.global_shortcuts().unregister(shortcut.as_ref()),
        )
    }
    pub fn is_registered(&self, shortcut: impl AsRef<str>) -> bool {
        desktop_reply(
            self.0,
            self.0.global_shortcuts().is_registered(shortcut.as_ref()),
        )
        .unwrap_or(false)
    }
}
