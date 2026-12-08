// SPDX-License-Identifier: MIT
//! Query the live window-relative cursor position during an OS file drag.
//!
//! Winit's `HoveredFile` and `DroppedFile` carry no coordinates. On Linux X11
//! this uses safe `x11rb::protocol::xproto::query_pointer`; on Wayland it
//! returns `None` because `drop_wayland` receives exact surface-local
//! coordinates directly from `wl_data_device`. On Windows and macOS, this
//! narrow module queries the live cursor relative to the window's client area.

#![cfg_attr(any(windows, target_os = "macos"), allow(unsafe_code))]

use oxreact_types::{Point, render::Viewport};
use winit::window::Window;

/// Returns the live cursor position in viewport CSS coordinates, if available.
pub(crate) fn window_cursor_css(window: &Window, viewport: Viewport) -> Option<Point> {
    platform_cursor_css(window, viewport)
}

#[cfg(target_os = "linux")]
fn platform_cursor_css(window: &Window, viewport: Viewport) -> Option<Point> {
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};

    let xwin: u32 = match window.window_handle().ok()?.as_raw() {
        RawWindowHandle::Xlib(handle) => u32::try_from(handle.window).ok()?,
        RawWindowHandle::Xcb(handle) => handle.window.get(),
        _ => return None,
    };
    let (conn, _) = x11rb::connect(None).ok()?;
    let reply = x11rb::protocol::xproto::query_pointer(&conn, xwin)
        .ok()?
        .reply()
        .ok()?;
    Some(Point {
        x: (f64::from(reply.win_x) / viewport.scale) as f32,
        y: (f64::from(reply.win_y) / viewport.scale) as f32,
    })
}

#[cfg(windows)]
fn platform_cursor_css(window: &Window, viewport: Viewport) -> Option<Point> {
    use windows_sys::Win32::{
        Foundation::POINT, Graphics::Gdi::ScreenToClient, UI::WindowsAndMessaging::GetCursorPos,
    };
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};

    let hwnd = match window.window_handle().ok()?.as_raw() {
        RawWindowHandle::Win32(handle) => handle.hwnd.get() as *mut core::ffi::c_void,
        _ => return None,
    };
    let mut pt = POINT { x: 0, y: 0 };
    // SAFETY: `pt` is a valid writable `POINT` and `hwnd` is the live window
    // handle owned by `window` on the event-loop thread.
    let ok = unsafe { GetCursorPos(&mut pt) != 0 && ScreenToClient(hwnd, &mut pt) != 0 };
    if !ok {
        return None;
    }
    Some(Point {
        x: (f64::from(pt.x) / viewport.scale) as f32,
        y: (f64::from(pt.y) / viewport.scale) as f32,
    })
}

#[cfg(target_os = "macos")]
fn platform_cursor_css(window: &Window, viewport: Viewport) -> Option<Point> {
    use objc2_app_kit::{NSEvent, NSView};
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};

    let ns_view_ptr = match window.window_handle().ok()?.as_raw() {
        RawWindowHandle::AppKit(handle) => handle.ns_view.as_ptr().cast::<NSView>(),
        _ => return None,
    };
    // SAFETY: `window` is a live winit window on the AppKit main thread, so its
    // `NSView` pointer is valid for the duration of this call.
    let view: &NSView = unsafe { &*ns_view_ptr };
    let ns_window = view.window()?;
    let screen_pt = NSEvent::mouseLocation();
    let win_pt = ns_window.convertPointFromScreen(screen_pt);
    let view_pt = view.convertPoint_fromView(win_pt, None);
    let logical_y = if view.isFlipped() {
        view_pt.y
    } else {
        view.bounds().size.height - view_pt.y
    };
    let scale_ratio = window.scale_factor() / viewport.scale;
    Some(Point {
        x: (view_pt.x * scale_ratio) as f32,
        y: (logical_y * scale_ratio) as f32,
    })
}

#[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
fn platform_cursor_css(_window: &Window, _viewport: Viewport) -> Option<Point> {
    None
}
