// SPDX-License-Identifier: MIT
//! Tray ownership and delivery shared by the session bus and native event loop.
use oxreact_assets::Pack;
use oxreact_types::{
    native::{AppWindowId, ShellError, TrayChange, TrayEvent, TrayEventKind, TrayGeometry},
    pack::{ICON_PATH, is_valid_pack_path},
};
use std::{
    io::Cursor,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};

pub(crate) enum Action {
    Event(TrayEventKind, TrayGeometry),
    Role(crate::menu::Activation),
}
pub(crate) enum Delivery {
    Event(TrayEvent),
    Role(crate::menu::Activation),
}
pub(super) type Emit = Arc<dyn Fn(AppWindowId, Delivery) + Send + Sync>;
pub(super) type Dispatch = Arc<dyn Fn(Action) + Send + Sync>;
pub(super) type Listener = dyn Fn(TrayChange) + Send + Sync;
pub(crate) struct Owner {
    pub id: u64,
    pub window: AppWindowId,
    pub alive: AtomicBool,
    pub open: Box<dyn Fn() -> bool + Send + Sync>,
    pub listener: Mutex<Option<Arc<Listener>>>,
}
impl Owner {
    pub fn notify(&self, change: TrayChange) {
        let listener = self.listener.lock().unwrap().clone();
        if let Some(listener) = listener {
            listener(change);
        }
    }

    pub fn new(window: AppWindowId, open: impl Fn() -> bool + Send + Sync + 'static) -> Arc<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Arc::new(Self {
            id: NEXT.fetch_add(1, Ordering::Relaxed),
            window,
            alive: true.into(),
            open: Box::new(open),
            listener: Mutex::default(),
        })
    }
    pub fn dispatch(self: &Arc<Self>, handle: u64, id: String, emit: Emit) -> Dispatch {
        let weak = Arc::downgrade(self);
        Arc::new(move |action| {
            let Some(owner) = weak
                .upgrade()
                .filter(|o| o.alive.load(Ordering::Acquire) && (o.open)())
            else {
                return;
            };
            let delivery = match action {
                Action::Role(role) => Delivery::Role(role),
                Action::Event(kind, geometry) => {
                    let event = TrayEvent {
                        handle,
                        id: id.clone(),
                        kind,
                        geometry,
                    };
                    owner.notify(TrayChange::Event(event.clone()));
                    Delivery::Event(event)
                }
            };
            emit(owner.window, delivery);
        })
    }
}
pub(super) fn failed(e: impl ToString) -> ShellError {
    ShellError::Failed(e.to_string())
}

pub(super) fn image(pack: &Pack, path: Option<&str>) -> Result<image::RgbaImage, String> {
    let path = path.filter(|p| !p.is_empty()).unwrap_or(ICON_PATH);
    if !is_valid_pack_path(path) {
        return Err("tray icon must be an absolute pack path".into());
    }
    let bytes = pack
        .read_entry(path)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("missing packed tray icon {path}"))?
        .bytes;
    let mut reader = image::ImageReader::with_format(Cursor::new(bytes), image::ImageFormat::Png);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(1024);
    limits.max_image_height = Some(1024);
    limits.max_alloc = Some(16 * 1024 * 1024);
    reader.limits(limits);
    Ok(reader.decode().map_err(|e| e.to_string())?.into_rgba8())
}
