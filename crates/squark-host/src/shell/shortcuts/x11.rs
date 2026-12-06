// SPDX-License-Identifier: MIT
use super::{Binding, Chord, ShortcutState};
use rustix::net::{AddressFamily, sockopt::socket_domain};
use std::{collections::BTreeSet, io, os::fd::AsFd};
use tokio::{
    io::Interest,
    net::{TcpStream, UnixStream},
    sync::watch,
};
use x11rb::{
    connection::Connection,
    protocol::{
        Event,
        xkb::{self, ConnectionExt as _},
        xproto::{ConnectionExt, GrabMode, Mapping, ModMask},
    },
    rust_connection::RustConnection,
};

type Grabs = BTreeSet<(u32, u8, u16)>;
type Error = Box<dyn std::error::Error + Send + Sync>;
fn desired(bus: &RustConnection, chord: &Chord) -> Result<Grabs, Error> {
    let setup = bus.setup();
    let first = setup.min_keycode;
    let map = bus
        .get_keyboard_mapping(first, setup.max_keycode - first + 1)?
        .reply()?;
    let width = usize::from(map.keysyms_per_keycode);
    if width == 0 {
        return Err("empty X11 keyboard mapping".into());
    }
    let symbols = |key: u8| -> &[u32] {
        let Some(index) = key.checked_sub(first).map(|i| usize::from(i) * width) else {
            return &[];
        };
        map.keysyms.get(index..index + width).unwrap_or_default()
    };
    let mods = bus.get_modifier_mapping()?.reply()?;
    let count = usize::from(mods.keycodes_per_modifier());
    if count == 0 {
        return Err("empty X11 modifier mapping".into());
    }
    let mask = |syms: &[u32]| -> u16 {
        mods.keycodes
            .chunks_exact(count)
            .enumerate()
            .filter(|(_, keys)| {
                keys.iter()
                    .any(|k| symbols(*k).iter().any(|s| syms.contains(s)))
            })
            .fold(0, |mask, (i, _)| mask | (1 << i))
    };
    let alt = mask(&[0xffe9, 0xffea]);
    let logo = mask(&[0xffeb, 0xffec]);
    if (chord.modifiers.alt && alt == 0) || (chord.modifiers.meta && logo == 0) {
        return Err("shortcut modifier is unavailable on this keyboard".into());
    }
    let locks = mask(&[0xffe5, 0xffe6, 0xff7f, 0xff14]);
    let base = u16::from(chord.modifiers.shift) | (u16::from(chord.modifiers.ctrl) << 2);
    let mut grabs = Grabs::new();
    for key in first..=setup.max_keycode {
        let column = symbols(key);
        // Keypad navigation and numeric symbols share a physical keypad key.
        if column.first() != Some(&chord.symbol)
            && !(chord.symbol >= 0xff80 && chord.symbol <= 0xffbd && column.contains(&chord.symbol))
        {
            continue;
        }
        for bits in 0..=255u16 {
            if bits & base != base
                || (bits & alt != 0) != chord.modifiers.alt
                || (bits & logo != 0) != chord.modifiers.meta
                || bits & !(base | alt | logo | locks) != 0
            {
                continue;
            }
            for screen in &setup.roots {
                grabs.insert((screen.root, key, bits));
            }
        }
    }
    if grabs.is_empty() {
        return Err("shortcut key is unavailable on this keyboard".into());
    }
    Ok(grabs)
}
fn configure_keyboard(bus: &RustConnection) -> Result<(), Error> {
    if bus.query_extension(b"XKEYBOARD")?.reply()?.present
        && bus.xkb_use_extension(1, 0)?.reply()?.supported
    {
        let device = u16::from(xkb::ID::USE_CORE_KBD);
        let repeat = xkb::PerClientFlag::DETECTABLE_AUTO_REPEAT;
        bus.xkb_per_client_flags(
            device,
            repeat,
            repeat,
            0u32.into(),
            0u32.into(),
            0u32.into(),
        )?
        .reply()?;
        let parts = xkb::MapPart::KEY_SYMS | xkb::MapPart::MODIFIER_MAP;
        bus.xkb_select_events(
            device,
            0u16.into(),
            xkb::EventType::MAP_NOTIFY | xkb::EventType::NEW_KEYBOARD_NOTIFY,
            parts,
            parts,
            &Default::default(),
        )?
        .check()?;
    }
    Ok(())
}
fn install(bus: &RustConnection, chord: &Chord, old: &Grabs) -> Result<Grabs, Error> {
    let new = desired(bus, chord)?;
    // The connection owns only this chord. Dropping it also rolls back any
    // partial set of grabs, including a conflict on a later root/lock variant.
    for &(root, key, mask) in new.difference(old) {
        bus.grab_key(
            false,
            root,
            ModMask::from(mask),
            key,
            GrabMode::ASYNC,
            GrabMode::ASYNC,
        )?
        .check()?;
    }
    for &(root, key, mask) in old.difference(&new) {
        bus.ungrab_key(key, root, ModMask::from(mask))?.check()?;
    }
    Ok(new)
}

// Let Tokio wait on a duplicate of the nonblocking X socket. Only x11rb
// reads the protocol stream, including any events it already buffered.
enum Socket {
    Unix(UnixStream),
    Tcp(TcpStream),
}
impl Socket {
    fn new(bus: &RustConnection) -> io::Result<Self> {
        let fd = bus.stream().as_fd().try_clone_to_owned()?;
        match socket_domain(&fd)? {
            AddressFamily::UNIX => Ok(Self::Unix(UnixStream::from_std(fd.into())?)),
            AddressFamily::INET | AddressFamily::INET6 => {
                Ok(Self::Tcp(TcpStream::from_std(fd.into())?))
            }
            _ => Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "unknown X11 transport",
            )),
        }
    }
    async fn next(&self, bus: &RustConnection) -> io::Result<Event> {
        let poll = || {
            bus.poll_for_event()
                .map_err(io::Error::other)?
                .ok_or_else(|| io::Error::from(io::ErrorKind::WouldBlock))
        };
        match poll() {
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
            result => return result,
        }
        match self {
            Self::Unix(s) => s.async_io(Interest::READABLE, poll).await,
            Self::Tcp(s) => s.async_io(Interest::READABLE, poll).await,
        }
    }
}
pub(super) async fn run(
    chord: &Chord,
    binding: &Binding,
    mut cancel: watch::Receiver<bool>,
) -> Result<(), String> {
    run_inner(chord, binding, &mut cancel)
        .await
        .map_err(|e| e.to_string())
}
async fn run_inner(
    chord: &Chord,
    binding: &Binding,
    cancel: &mut watch::Receiver<bool>,
) -> Result<(), Error> {
    let (bus, _) = tokio::task::spawn_blocking(|| x11rb::connect(None)).await??;
    if *cancel.borrow() {
        return Ok(());
    }
    tokio::task::block_in_place(|| configure_keyboard(&bus))?;
    let socket = Socket::new(&bus)?;
    let mut current = tokio::task::block_in_place(|| install(&bus, chord, &Grabs::new()))?;
    binding.bound(Some(chord.trigger.clone()));
    let mut pressed = None;
    loop {
        let event = tokio::select! { biased; _=cancel.changed()=>break, r=socket.next(&bus)=>r? };
        match event {
            Event::KeyPress(e)
                if pressed.is_none()
                    && current.contains(&(e.root, e.detail, u16::from(e.state) & 255)) =>
            {
                pressed = Some(e.detail);
                binding.emit(ShortcutState::Pressed);
            }
            Event::KeyRelease(e) if pressed == Some(e.detail) => {
                pressed = None;
                binding.emit(ShortcutState::Released);
            }
            Event::MappingNotify(e) if e.request == Mapping::POINTER => {}
            Event::MappingNotify(_) | Event::XkbNewKeyboardNotify(_) | Event::XkbMapNotify(_) => {
                current = tokio::task::block_in_place(|| install(&bus, chord, &current))?;
            }
            _ => {}
        }
    }
    for (root, key, mask) in current {
        bus.ungrab_key(key, root, ModMask::from(mask))?.check()?;
    }
    Ok(())
}
