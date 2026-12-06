// SPDX-License-Identifier: MIT

use super::{
    Dispatch,
    menu::{MenuObject, Tree},
};
use crate::menu::Activation;
use squark_assets::Pack;
use squark_types::{
    native::{TrayEventKind, TrayOptions, TrayUpdate},
    pack::{ICON_PATH, is_valid_pack_path},
};
use std::{
    io::Cursor,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};
use zbus::{Connection, fdo, object_server::SignalEmitter, zvariant::ObjectPath};

pub(super) const PATH: &str = "/StatusNotifierItem";
const MENU: &str = "/Menu";
type Pixmap = (i32, i32, Vec<u8>);
pub(super) type Tooltip = (String, Vec<Pixmap>, String, String);

fn icon(pack: &Pack, path: Option<&str>) -> Result<Pixmap, String> {
    let path = path.filter(|p| !p.is_empty()).unwrap_or(ICON_PATH);
    if !is_valid_pack_path(path) {
        return Err("tray icon must be an absolute pack path".into());
    }
    let bytes = pack
        .entry(path)
        .ok_or_else(|| format!("missing packed tray icon {path}"))?
        .bytes;
    let mut reader = image::ImageReader::with_format(Cursor::new(bytes), image::ImageFormat::Png);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(1024);
    limits.max_image_height = Some(1024);
    limits.max_alloc = Some(16 * 1024 * 1024);
    reader.limits(limits);
    let rgba = reader.decode().map_err(|e| e.to_string())?.into_rgba8();
    let (w, h) = rgba.dimensions();
    let mut bytes = rgba.into_raw();
    for pixel in bytes.as_chunks_mut::<4>().0 {
        pixel.rotate_right(1);
    }
    Ok((w as i32, h as i32, bytes))
}

pub(super) struct Data {
    pub menu: Tree,
    pixmap: Pixmap,
    tooltip: String,
}
#[derive(Clone)]
pub(super) struct Item {
    pub id: String,
    title: String,
    pub data: Arc<Mutex<Data>>,
    dispatch: Dispatch,
    pub active: Arc<AtomicBool>,
}
impl Item {
    pub fn new(
        pack: &Pack,
        title: &str,
        options: TrayOptions,
        dispatch: Dispatch,
    ) -> Result<Self, String> {
        let pixmap = icon(pack, options.icon.as_deref())?;
        let menu = Tree::new(options.menu, 1, 1)?;
        Ok(Self {
            id: options.id,
            title: title.into(),
            dispatch,
            active: Arc::default(),
            data: Arc::new(Mutex::new(Data {
                pixmap,
                tooltip: options.tooltip,
                menu,
            })),
        })
    }
    fn click(&self, kind: TrayEventKind) {
        if self.active.load(Ordering::Acquire) {
            (self.dispatch)(super::Action::Event(kind));
        }
    }
    pub fn activate_menu(&self, id: i32) -> fdo::Result<Option<bool>> {
        let mut data = self.data.lock().unwrap();
        if !self.active.load(Ordering::Acquire) {
            return Err(fdo::Error::Failed("tray item removed".into()));
        }
        let (action, checked) = data
            .menu
            .activate(id)
            .ok_or_else(|| fdo::Error::InvalidArgs("unknown or disabled tray command".into()))?;
        let event = match action {
            Activation::Command(id) => super::Action::Event(TrayEventKind::Menu {
                command: id,
                revision: data.menu.revision,
            }),
            role => super::Action::Role(role),
        };
        drop(data);
        (self.dispatch)(event);
        Ok(checked)
    }
    pub async fn export(&self) -> zbus::Result<Connection> {
        zbus::connection::Builder::session()?
            .method_timeout(super::LIMIT)
            .serve_at(PATH, KdeItem(self.clone()))?
            .serve_at(PATH, FreedesktopItem(self.clone()))?
            .serve_at(MENU, MenuObject(self.clone()))?
            .build()
            .await
    }
    pub async fn update(
        &self,
        pack: &Pack,
        update: TrayUpdate,
        connection: Option<&Connection>,
    ) -> Result<(), String> {
        let image = update
            .icon
            .as_ref()
            .map(|path| icon(pack, Some(path)))
            .transpose()?;
        let icon_changed = image.is_some();
        let tip_changed = update.tooltip.is_some();
        let revision = {
            let mut data = self.data.lock().unwrap();
            let menu = update.menu.map(|m| data.menu.replacement(m)).transpose()?;
            let revision = menu.as_ref().map(|m| m.revision);
            if let Some(menu) = menu {
                data.menu = menu;
            }
            if let Some(image) = image {
                data.pixmap = image;
            }
            if let Some(tip) = update.tooltip {
                data.tooltip = tip;
            }
            revision
        };
        if let Some(c) = connection {
            // The exported object is authoritative; a disconnected host reads its
            // latest properties and layout on the next registration.
            let emitter = SignalEmitter::new(c, PATH).expect("static item path");
            if icon_changed {
                let _ = KdeItem::new_icon(&emitter).await;
                let _ = FreedesktopItem::new_icon(&emitter).await;
            }
            if tip_changed {
                let _ = KdeItem::new_tool_tip(&emitter).await;
                let _ = FreedesktopItem::new_tool_tip(&emitter).await;
            }
            if let Some(revision) = revision {
                let emitter = SignalEmitter::new(c, MENU).expect("static menu path");
                let _ = MenuObject::layout_updated(&emitter, revision, 0).await;
            }
        }
        Ok(())
    }
}

// Panels use either namespace for the same StatusNotifierItem protocol.
macro_rules! notifier_interface {
    ($wrapper:ident, $name:literal) => {
        struct $wrapper(Item);
        #[zbus::interface(name = $name)]
        impl $wrapper {
            #[zbus(property)]
            fn category(&self) -> &str {
                "ApplicationStatus"
            }
            #[zbus(property)]
            fn id(&self) -> &str {
                &self.0.id
            }
            #[zbus(property)]
            fn title(&self) -> &str {
                &self.0.title
            }
            #[zbus(property)]
            fn status(&self) -> &str {
                "Active"
            }
            #[zbus(property)]
            fn window_id(&self) -> u32 {
                0
            }
            #[zbus(property)]
            fn icon_name(&self) -> &str {
                ""
            }
            #[zbus(property)]
            fn icon_pixmap(&self) -> Vec<Pixmap> {
                vec![self.0.data.lock().unwrap().pixmap.clone()]
            }
            #[zbus(property)]
            fn overlay_icon_name(&self) -> &str {
                ""
            }
            #[zbus(property)]
            fn overlay_icon_pixmap(&self) -> Vec<Pixmap> {
                vec![]
            }
            #[zbus(property)]
            fn attention_icon_name(&self) -> &str {
                ""
            }
            #[zbus(property)]
            fn attention_icon_pixmap(&self) -> Vec<Pixmap> {
                vec![]
            }
            #[zbus(property)]
            fn attention_movie_name(&self) -> &str {
                ""
            }
            #[zbus(property)]
            fn tool_tip(&self) -> Tooltip {
                (
                    String::new(),
                    vec![],
                    self.0.data.lock().unwrap().tooltip.clone(),
                    String::new(),
                )
            }
            #[zbus(property)]
            fn item_is_menu(&self) -> bool {
                false
            }
            #[zbus(property)]
            fn menu(&self) -> ObjectPath<'static> {
                ObjectPath::from_static_str(MENU).unwrap()
            }
            fn activate(&self, _x: i32, _y: i32) {
                self.0.click(TrayEventKind::Primary);
            }
            fn secondary_activate(&self, _x: i32, _y: i32) {
                self.0.click(TrayEventKind::Secondary);
            }
            fn context_menu(&self, _x: i32, _y: i32) {
                self.0.click(TrayEventKind::Context);
            }
            fn scroll(&self, _delta: i32, _orientation: &str) {}
            #[zbus(signal)]
            async fn new_icon(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;
            #[zbus(signal)]
            async fn new_tool_tip(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;
        }
    };
}
notifier_interface!(KdeItem, "org.kde.StatusNotifierItem");
notifier_interface!(FreedesktopItem, "org.freedesktop.StatusNotifierItem");
