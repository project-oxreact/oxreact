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
            eprintln!("oxreact-runtime: could not detach the window menu: {error}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::menu::Activation;
    use oxreact_types::native::{Menu as Model, MenuItem};
    use std::{
        path::Path,
        process::{self, Command},
        time::{Duration, Instant},
    };
    use winit::{
        event_loop::EventLoop,
        platform::{pump_events::EventLoopExtPumpEvents, windows::EventLoopBuilderExtWindows},
    };

    // This Windows-only test needs an HWND and a message pump, but no GPU.
    #[test]
    #[allow(deprecated)] // Windows supports creating HWNDs before running the loop.
    fn hidden_windows_keep_separate_menu_bindings() {
        if std::env::var("OXREACT_WINDOW_TESTS").as_deref() != Ok("1") {
            return;
        }
        let mut events = EventLoop::builder().with_any_thread(true).build().unwrap();
        let make_window = |label: &str| {
            let title = format!("oxreact-menu-{}-{label}", process::id());
            let window = events
                .create_window(
                    Window::default_attributes()
                        .with_visible(false)
                        .with_title(&title),
                )
                .unwrap();
            (Arc::new(window), title)
        };
        let (first, a) = make_window("first");
        let (second, b) = make_window("second");
        let model = Model {
            items: vec![MenuItem::submenu(
                "&File",
                vec![
                    MenuItem::command("save", "Save").with_accelerator("Ctrl+S"),
                    MenuItem::Command {
                        id: "check".into(),
                        label: "Checked".into(),
                        accelerator: None,
                        enabled: true,
                        checked: Some(true),
                    },
                    MenuItem::Command {
                        id: "off".into(),
                        label: "Disabled".into(),
                        accelerator: None,
                        enabled: false,
                        checked: None,
                    },
                ],
            )],
        };
        let mut left = MenuState::default();
        left.set(Some(model.clone()));
        let mut right = MenuState::default();
        right.set(Some(model.clone()));
        let primary = AttachedMenu::new(first, &left).unwrap();
        let child = AttachedMenu::new(second.clone(), &right).unwrap();
        let mut probe = |title: &str, action: &str| {
            let mut ps = Command::new("powershell.exe")
                .args(["-NoProfile", "-NonInteractive", "-File"])
                .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/win32-menu.ps1"))
                .arg(process::id().to_string())
                .args([title, action])
                .spawn()
                .unwrap();
            let deadline = Instant::now() + Duration::from_secs(60);
            while ps.try_wait().unwrap().is_none() {
                if Instant::now() >= deadline {
                    let _ = ps.kill();
                    let _ = ps.wait();
                    panic!("Win32 menu probe timed out after 60 s: {action} for {title}");
                }
                events.pump_events(Some(Duration::from_millis(10)), |_, _| {});
            }
            assert!(ps.wait().unwrap().success());
        };
        probe(&b, "select");
        let id = muda::MenuEvent::receiver().try_recv().unwrap().id;
        let selection = child.action(&id).unwrap();
        assert!(primary.action(&id).is_none());
        assert_eq!(
            right.resolve(&selection),
            Some(Activation::Command("save".into()))
        );
        drop(child);
        probe(&b, "absent");
        right.set(Some(model));
        let replacement = AttachedMenu::new(second, &right).unwrap();
        assert!(replacement.action(&id).is_none());
        assert!(right.resolve(&selection).is_none());
        probe(&b, "select");
        let id = muda::MenuEvent::receiver().try_recv().unwrap().id;
        assert!(primary.action(&id).is_none());
        assert_eq!(
            right.resolve(&replacement.action(&id).unwrap()),
            Some(Activation::Command("save".into()))
        );
        probe(&a, "select");
        let id = muda::MenuEvent::receiver().try_recv().unwrap().id;
        assert!(replacement.action(&id).is_none());
        assert_eq!(
            left.resolve(&primary.action(&id).unwrap()),
            Some(Activation::Command("save".into()))
        );
    }
}
