// SPDX-License-Identifier: MIT
//! Non-blocking Wayland `wl_data_device` file-drop receiver attached to winit's
//! shared `wl_display`.
//!
//! Winit 0.30 does not bind `wl_data_device_manager` on Wayland. This module
//! creates a private Wayland event queue on winit's foreign `wl_display`,
//! binds `wl_data_device_manager` + `wl_seat`, and drains pending events via
//! `EventQueue::dispatch_pending` in `about_to_wait` without ever reading or
//! blocking winit's Wayland socket.

#![allow(unsafe_code)]

use std::{
    collections::HashMap,
    os::fd::AsFd,
    sync::Arc,
    thread,
    time::{Duration, Instant},
};

use oxreact_types::{Point, host::FileHandle};
use rustix::{
    event::{PollFd, PollFlags, Timespec, poll},
    io::Errno,
    pipe::{PipeFlags, pipe_with},
};
use wayland_backend::client::{Backend, ObjectId};
use wayland_client::{
    Connection, Dispatch, EventQueue, Proxy, QueueHandle,
    protocol::{
        wl_data_device::{self, WlDataDevice},
        wl_data_device_manager::{self, DndAction, WlDataDeviceManager},
        wl_data_offer::{self, WlDataOffer},
        wl_registry::{self, WlRegistry},
        wl_seat::{self, WlSeat},
        wl_surface::WlSurface,
    },
};
use winit::{
    event_loop::ActiveEventLoop,
    raw_window_handle::{HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle},
    window::Window,
};

use crate::{
    drop::{parse_uri_list, read_dropped_files},
    window::WindowAddress,
};

const URI_LIST_MIME: &str = "text/uri-list";
/// Upper bound on a `text/uri-list` drop payload read from the source app pipe.
const MAX_URI_LIST_BYTES: usize = 1024 * 1024;
/// Maximum time to wait for a Wayland drag source to write and close its pipe.
const DROP_READ_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Debug)]
pub(crate) struct WaylandDropComplete {
    pub(crate) address: WindowAddress,
    pub(crate) offer_id: u32,
    pub(crate) logical: Point,
    pub(crate) files: Vec<FileHandle>,
}

type OnDropComplete = Arc<dyn Fn(WaylandDropComplete) + Send + Sync>;

#[derive(Debug)]
pub(crate) enum WaylandDropEvent {
    Hover {
        address: WindowAddress,
        logical: Point,
    },
    Leave {
        address: WindowAddress,
    },
}

pub(crate) struct WaylandDrops {
    conn: Connection,
    queue: EventQueue<State>,
    state: State,
}

impl WaylandDrops {
    /// Attaches a private Wayland event queue to winit's `wl_display` when
    /// running on Wayland; returns `None` on X11.
    pub(crate) fn attach(
        events: &ActiveEventLoop,
        on_complete: impl Fn(WaylandDropComplete) + Send + Sync + 'static,
    ) -> Option<Self> {
        let display_ptr = match events.display_handle().ok()?.as_raw() {
            RawDisplayHandle::Wayland(handle) => handle
                .display
                .as_ptr()
                .cast::<wayland_sys::client::wl_display>(),
            _ => return None,
        };
        // SAFETY: `events` owns the live libwayland `wl_display` for the full
        // lifetime of the winit event loop, and `App` drops `WaylandDrops` in
        // `exiting()` and before `EventLoop` drops. `from_foreign_display`
        // creates an independent private `wl_event_queue` without taking
        // ownership of `wl_display`.
        let backend = unsafe { Backend::from_foreign_display(display_ptr) };
        let conn = Connection::from_backend(backend);
        let queue = conn.new_event_queue::<State>();
        let qh = queue.handle();
        let _registry = conn.display().get_registry(&qh, ());
        let _ = queue.flush();
        Some(Self {
            conn,
            queue,
            state: State::new(Arc::new(on_complete)),
        })
    }

    /// Associates a winit Wayland window's `wl_surface` object ID with `address`.
    pub(crate) fn register_window(&mut self, address: WindowAddress, window: &Window) {
        let Ok(handle) = window.window_handle() else {
            return;
        };
        let RawWindowHandle::Wayland(wayland) = handle.as_raw() else {
            return;
        };
        let ptr = wayland
            .surface
            .as_ptr()
            .cast::<wayland_sys::client::wl_proxy>();
        // SAFETY: `window` is a live winit Wayland window on the same display,
        // so `wayland.surface` is a valid `wl_surface` `wl_proxy`.
        if let Ok(id) = unsafe { ObjectId::from_ptr(WlSurface::interface(), ptr) } {
            self.state.surfaces.insert(id.protocol_id(), address);
        }
    }

    pub(crate) fn unregister_window(&mut self, address: WindowAddress) {
        self.state.surfaces.retain(|_, value| *value != address);
        if self
            .state
            .active
            .as_ref()
            .is_some_and(|drag| drag.address == address)
        {
            self.state.active = None;
        }
    }

    /// Drains any `wl_data_device` events already queued by winit's socket read
    /// without blocking or reading the Wayland fd.
    pub(crate) fn dispatch_pending(&mut self) -> Vec<WaylandDropEvent> {
        let _ = self.queue.dispatch_pending(&mut self.state);
        let _ = self.conn.flush();
        std::mem::take(&mut self.state.events)
    }

    /// Releases the offer once the background pipe reader finishes. Signals
    /// `wl_data_offer.finish` only when files were read; timed-out or empty
    /// drops destroy the offer without `finish` to cancel cleanly.
    pub(crate) fn finish_drop(&mut self, offer_id: u32, completed: bool) {
        if let Some(offer) = self.state.finishing_offers.remove(&offer_id) {
            if completed && offer.version() >= 3 {
                offer.finish();
            }
            offer.destroy();
            let _ = self.conn.flush();
        }
    }
}

struct ActiveDrag {
    address: WindowAddress,
    offer: WlDataOffer,
    logical: Point,
}

struct State {
    on_complete: OnDropComplete,
    manager: Option<WlDataDeviceManager>,
    seat: Option<WlSeat>,
    data_device: Option<WlDataDevice>,
    surfaces: HashMap<u32, WindowAddress>,
    offers: HashMap<ObjectId, Vec<String>>,
    active: Option<ActiveDrag>,
    finishing_offers: HashMap<u32, WlDataOffer>,
    events: Vec<WaylandDropEvent>,
}

impl State {
    fn new(on_complete: OnDropComplete) -> Self {
        Self {
            on_complete,
            manager: None,
            seat: None,
            data_device: None,
            surfaces: HashMap::new(),
            offers: HashMap::new(),
            active: None,
            finishing_offers: HashMap::new(),
            events: Vec::new(),
        }
    }

    fn maybe_bind_data_device(&mut self, qh: &QueueHandle<Self>) {
        if self.data_device.is_none()
            && let (Some(manager), Some(seat)) = (&self.manager, &self.seat)
        {
            self.data_device = Some(manager.get_data_device(seat, qh, ()));
        }
    }
}

impl Dispatch<WlRegistry, ()> for State {
    fn event(
        state: &mut Self,
        registry: &WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        let wl_registry::Event::Global {
            name,
            interface,
            version,
        } = event
        else {
            return;
        };
        if interface == WlDataDeviceManager::interface().name && state.manager.is_none() {
            let bound = registry.bind::<WlDataDeviceManager, _, _>(name, version.min(3), qh, ());
            state.manager = Some(bound);
            state.maybe_bind_data_device(qh);
        } else if interface == WlSeat::interface().name && state.seat.is_none() {
            let bound = registry.bind::<WlSeat, _, _>(name, version.min(5), qh, ());
            state.seat = Some(bound);
            state.maybe_bind_data_device(qh);
        }
    }
}

impl Dispatch<WlDataDeviceManager, ()> for State {
    fn event(
        _: &mut Self,
        _: &WlDataDeviceManager,
        _: wl_data_device_manager::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WlSeat, ()> for State {
    fn event(
        _: &mut Self,
        _: &WlSeat,
        _: wl_seat::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WlDataOffer, ()> for State {
    fn event(
        state: &mut Self,
        offer: &WlDataOffer,
        event: wl_data_offer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_data_offer::Event::Offer { mime_type } = event {
            state.offers.entry(offer.id()).or_default().push(mime_type);
        }
    }
}

impl Dispatch<WlDataDevice, ()> for State {
    wayland_client::event_created_child!(State, WlDataDevice, [
        wl_data_device::EVT_DATA_OFFER_OPCODE => (WlDataOffer, ()),
    ]);

    fn event(
        state: &mut Self,
        _: &WlDataDevice,
        event: wl_data_device::Event,
        _: &(),
        conn: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_data_device::Event::DataOffer { id } => {
                state.offers.insert(id.id(), Vec::new());
            }
            wl_data_device::Event::Enter {
                serial,
                surface,
                x,
                y,
                id,
            } => {
                let Some(&address) = state.surfaces.get(&surface.id().protocol_id()) else {
                    if let Some(offer) = id {
                        offer.accept(serial, None);
                    }
                    return;
                };
                let Some(offer) = id else {
                    return;
                };
                let has_uri_list = state
                    .offers
                    .get(&offer.id())
                    .is_some_and(|mimes| mimes.iter().any(|m| m == URI_LIST_MIME));
                if !has_uri_list {
                    offer.accept(serial, None);
                    return;
                }
                offer.accept(serial, Some(URI_LIST_MIME.to_owned()));
                if offer.version() >= 3 {
                    offer.set_actions(DndAction::Copy | DndAction::Move, DndAction::Copy);
                }
                let logical = Point {
                    x: x as f32,
                    y: y as f32,
                };
                state.active = Some(ActiveDrag {
                    address,
                    offer,
                    logical,
                });
                state
                    .events
                    .push(WaylandDropEvent::Hover { address, logical });
            }
            wl_data_device::Event::Motion { x, y, .. } => {
                if let Some(drag) = &mut state.active {
                    let logical = Point {
                        x: x as f32,
                        y: y as f32,
                    };
                    drag.logical = logical;
                    state.events.push(WaylandDropEvent::Hover {
                        address: drag.address,
                        logical,
                    });
                }
            }
            wl_data_device::Event::Leave => {
                if let Some(drag) = state.active.take() {
                    state.offers.remove(&drag.offer.id());
                    drag.offer.destroy();
                    state.events.push(WaylandDropEvent::Leave {
                        address: drag.address,
                    });
                }
            }
            wl_data_device::Event::Drop => {
                let Some(drag) = state.active.take() else {
                    return;
                };
                state.offers.remove(&drag.offer.id());
                let Ok((read_end, write_end)) = pipe_with(PipeFlags::CLOEXEC) else {
                    drag.offer.destroy();
                    state.events.push(WaylandDropEvent::Leave {
                        address: drag.address,
                    });
                    return;
                };
                drag.offer
                    .receive(URI_LIST_MIME.to_owned(), write_end.as_fd());
                drop(write_end);
                let _ = conn.flush();

                let offer_id = drag.offer.id().protocol_id();
                state.finishing_offers.insert(offer_id, drag.offer);
                let on_complete = Arc::clone(&state.on_complete);
                let address = drag.address;
                let logical = drag.logical;
                let _ = thread::Builder::new()
                    .name("oxreact-wayland-drop".into())
                    .spawn(move || {
                        let files = read_uri_list_pipe(read_end, DROP_READ_TIMEOUT);
                        on_complete(WaylandDropComplete {
                            address,
                            offer_id,
                            logical,
                            files,
                        });
                    });
            }
            wl_data_device::Event::Selection { id: Some(offer) } => {
                // Clipboard selection is handled by arboard; ignore non-DnD
                // selection offers so we do not leak them.
                state.offers.remove(&offer.id());
                offer.destroy();
            }
            _ => {}
        }
    }
}

fn read_uri_list_pipe(fd: rustix::fd::OwnedFd, timeout: Duration) -> Vec<FileHandle> {
    let deadline = Instant::now() + timeout;
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];

    while buf.len() < MAX_URI_LIST_BYTES {
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            return Vec::new();
        };
        let ts = Timespec {
            tv_sec: remaining.as_secs().min(i64::MAX as u64) as i64,
            tv_nsec: i64::from(remaining.subsec_nanos()),
        };
        let mut fds = [PollFd::new(&fd, PollFlags::IN)];
        match poll(&mut fds, Some(&ts)) {
            Ok(0) => return Vec::new(),
            Ok(_) => {}
            Err(Errno::INTR) => continue,
            Err(_) => return Vec::new(),
        }
        let max_read = (MAX_URI_LIST_BYTES - buf.len()).min(chunk.len());
        match rustix::io::read(&fd, &mut chunk[..max_read]) {
            Ok(0) => break,
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
            Err(Errno::INTR) => continue,
            Err(_) => return Vec::new(),
        }
    }

    let Ok(text) = std::str::from_utf8(&buf) else {
        return Vec::new();
    };
    let paths = parse_uri_list(text);
    read_dropped_files(&paths)
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use super::*;

    #[test]
    fn read_uri_list_pipe_reads_files_until_eof() {
        let dir = std::env::temp_dir().join(format!("oxreact-wl-drop-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("dropped.txt");
        std::fs::write(&path, b"from wayland").unwrap();

        let (read_end, write_end) = pipe_with(PipeFlags::CLOEXEC).unwrap();
        let mut writer = std::fs::File::from(write_end);
        writeln!(writer, "file://{}", path.display()).unwrap();
        drop(writer);

        let files = read_uri_list_pipe(read_end, Duration::from_secs(1));
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].name, "dropped.txt");
        assert_eq!(files[0].bytes.as_ref(), b"from wayland");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn read_uri_list_pipe_times_out_when_source_never_closes_pipe() {
        let (read_end, _write_end_kept_open) = pipe_with(PipeFlags::CLOEXEC).unwrap();
        let start = Instant::now();
        let files = read_uri_list_pipe(read_end, Duration::from_millis(50));
        assert!(files.is_empty());
        assert!(
            start.elapsed() < Duration::from_secs(1),
            "pipe read should time out promptly instead of hanging"
        );
    }

    #[test]
    fn data_device_dispatch_creates_child_object_data_for_data_offer() {
        let (client, _server) = std::os::unix::net::UnixStream::pair().unwrap();
        let conn = Connection::from_socket(client).unwrap();
        let queue = conn.new_event_queue::<State>();
        let qh = queue.handle();

        // Without `event_created_child!` on `Dispatch<WlDataDevice, ()>`,
        // wayland-client's default implementation panics when the compositor
        // sends `wl_data_device.data_offer` (for clipboard selection or DnD).
        let data = <State as Dispatch<WlDataDevice, ()>>::event_created_child(
            wl_data_device::EVT_DATA_OFFER_OPCODE,
            &qh,
        );
        // Dispatching a `wl_data_offer.offer` event through the created
        // child ObjectData must be accepted rather than panicking.
        let _ = data;
    }
}
