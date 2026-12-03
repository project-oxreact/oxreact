// SPDX-License-Identifier: MIT

//! A menu bar attached to one live winit HWND on its creating thread.
#![allow(unsafe_code)]

use super::native_menu::MenuBindings;
use crate::menu::{MenuSelection, MenuState};
use muda::{Menu, MenuId};
use std::{error::Error, sync::Arc};
use winit::{
    raw_window_handle::{HasWindowHandle, RawWindowHandle},
    window::Window,
};

pub(super) struct AttachedMenu {
    menu: Menu,
    hwnd: isize,
    // The Menu is !Send and this strong reference keeps its HWND alive
    // until both the explicit detach and muda's destructor are complete.
    _window: Arc<Window>,
    bindings: MenuBindings,
}
impl AttachedMenu {
    pub(super) fn new(window: Arc<Window>, state: &MenuState) -> Result<Self, Box<dyn Error>> {
        let RawWindowHandle::Win32(raw) = window.window_handle()?.as_raw() else {
            return Err("expected a Win32 window".into());
        };
        let hwnd = raw.hwnd.get();
        let menu = Menu::new();
        let mut bindings = MenuBindings::default();
        for (index, item) in state
            .model()
            .ok_or("missing window menu")?
            .items
            .iter()
            .enumerate()
        {
            menu.append(bindings.build(item, state, &mut vec![index])?.as_ref())?;
        }
        // SAFETY: winit supplied this HWND on the owning event-loop thread.
        // No previous bar is attached, and _window keeps it alive through Drop.
        unsafe {
            menu.init_for_hwnd(hwnd)?;
        }
        Ok(Self {
            menu,
            hwnd,
            _window: window,
            bindings,
        })
    }
    pub(super) fn action(&self, id: &MenuId) -> Option<MenuSelection> {
        self.bindings.action(id)
    }
    pub(super) fn set_checked(&self, selection: &MenuSelection, value: bool) {
        self.bindings.set_checked(selection, value);
    }
}
impl Drop for AttachedMenu {
    fn drop(&mut self) {
        // SAFETY: This is the same live HWND attached in new. The !Send menu
        // stays on its original thread, and _window is dropped after this call.
        if let Err(error) = unsafe { self.menu.remove_for_hwnd(self.hwnd) } {
            eprintln!("squark-runtime: could not detach the window menu: {error}");
        }
    }
}
