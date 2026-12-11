// SPDX-License-Identifier: MIT
//! The journal tap file: a recorded session that can be replayed without
//! JavaScript.
//!
//! A tap file is the magic, a little-endian `u32` format version, then
//! events. Each event is one kind byte, a `u32` payload length, the payload
//! and the CRC-32 of the three before it, so a crash leaves a readable prefix
//! and corruption is found at the event that has it. The first event is the
//! [`Header`] and a finished file ends with `End`.
//!
//! Batches are the journal's own wire bytes, unchanged, so replay validates
//! them with the decoder the live run used.

use std::{
    fmt,
    io::{self, Read, Write},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering},
        mpsc,
    },
    thread::{self, JoinHandle},
    time::Duration,
};

use oxreact_types::{
    DocumentId, DocumentNode, NodeId, Point, ScrollOffset,
    engine::{ColorScheme, Contrast, MediaState, PointerMedia, ScrollbarProfile, ScrollbarTheme},
    journal::BATCH_VERSION,
};

/// The first eight bytes of every tap file.
pub const TAP_MAGIC: [u8; 8] = *b"OXJTAP\r\n";
/// The format version this crate reads and writes.
pub const TAP_VERSION: u32 = 1;
/// A payload larger than this is treated as corruption, not allocated.
pub const MAX_EVENT_BYTES: u32 = 512 * 1024 * 1024;

/// Header and `End` flags: what the recording did not capture.
pub mod flags {
    /// An iframe document existed; only the top-level document is recorded.
    pub const EMBEDDED_DOCUMENTS: u32 = 1 << 0;
    /// More than one window existed; only the primary window is recorded.
    pub const OTHER_WINDOWS: u32 = 1 << 1;
    /// The session loaded assets from a dev server; those are not in the file.
    pub const REMOTE_ASSETS: u32 = 1 << 2;
    /// The recorder stopped early (its queue filled or the disk failed).
    pub const INCOMPLETE: u32 = 1 << 3;
}

#[derive(Debug)]
pub enum TapError {
    Io(io::Error),
    /// Not a tap file.
    Magic,
    /// The file was written by a newer or unknown format.
    Version {
        file: u32,
        supported: u32,
    },
    /// The file's journal batch version is one this build cannot decode.
    JournalVersion {
        file: u32,
        supported: u32,
    },
    /// An event failed its CRC. `events` events before it were good.
    Corrupt {
        events: u64,
        offset: u64,
    },
    /// The file ends inside an event or before `End`.
    Truncated {
        events: u64,
        offset: u64,
    },
    /// An event's payload does not parse.
    Malformed {
        events: u64,
        reason: &'static str,
    },
    /// The first event was not the header.
    MissingHeader,
}

impl fmt::Display for TapError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => error.fmt(f),
            Self::Magic => f.write_str("not a journal tap file"),
            Self::Version { file, supported } => write!(
                f,
                "journal tap format version {file} is not supported (this build reads version {supported})"
            ),
            Self::JournalVersion { file, supported } => write!(
                f,
                "the tap holds journal batches of version {file}, but this build decodes version {supported}"
            ),
            Self::Corrupt { events, offset } => write!(
                f,
                "journal tap is corrupt at byte {offset}, after {events} good events"
            ),
            Self::Truncated { events, offset } => write!(
                f,
                "journal tap ends early at byte {offset}, after {events} good events"
            ),
            Self::Malformed { events, reason } => {
                write!(f, "journal tap event {events} is malformed: {reason}")
            }
            Self::MissingHeader => f.write_str("journal tap does not start with a header"),
        }
    }
}

impl std::error::Error for TapError {}

impl From<io::Error> for TapError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Header {
    /// The journal batch version of every batch in the file.
    pub journal_version: u32,
    pub runtime_version: String,
    pub platform: String,
    /// Seconds since the Unix epoch when recording started.
    pub created_unix: u64,
    pub flags: u32,
}

impl Header {
    pub fn new(runtime_version: &str, platform: &str, created_unix: u64, flags: u32) -> Self {
        Self {
            journal_version: BATCH_VERSION,
            runtime_version: runtime_version.to_owned(),
            platform: platform.to_owned(),
            created_unix,
            flags,
        }
    }
}

/// One entry of the recorded app's pack. Script modules and source maps are
/// not recorded: replay never runs JavaScript.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Asset {
    pub path: String,
    pub mime: String,
    pub bytes: Vec<u8>,
}

/// One journal flush: the wire bytes and the canvas blobs staged with it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Batch {
    pub document: u64,
    pub bytes: Vec<u8>,
    pub staged: Vec<(u32, Vec<u8>)>,
}

/// [`MediaState`] as stable codes, so the file does not depend on the enums'
/// layout.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Media {
    pub scrollbar_theme: u8,
    pub jump_on_track_click: bool,
    pub color_scheme: u8,
    pub reduced_motion: bool,
    pub contrast: u8,
    pub primary_pointer: u8,
    pub any_fine_pointer: bool,
    pub any_coarse_pointer: bool,
    pub primary_hover: bool,
    pub any_hover: bool,
}

impl From<MediaState> for Media {
    fn from(state: MediaState) -> Self {
        Self {
            scrollbar_theme: match state.scrollbars.theme {
                ScrollbarTheme::Fluent => 0,
                ScrollbarTheme::MacOverlay => 1,
                ScrollbarTheme::MacLegacy => 2,
            },
            jump_on_track_click: state.scrollbars.jump_on_track_click,
            color_scheme: match state.color_scheme {
                ColorScheme::Light => 0,
                ColorScheme::Dark => 1,
            },
            reduced_motion: state.reduced_motion,
            contrast: match state.contrast {
                Contrast::NoPreference => 0,
                Contrast::More => 1,
                Contrast::Less => 2,
                Contrast::Custom => 3,
            },
            primary_pointer: match state.primary_pointer {
                PointerMedia::None => 0,
                PointerMedia::Coarse => 1,
                PointerMedia::Fine => 2,
            },
            any_fine_pointer: state.any_fine_pointer,
            any_coarse_pointer: state.any_coarse_pointer,
            primary_hover: state.primary_hover,
            any_hover: state.any_hover,
        }
    }
}

impl Media {
    /// `None` when a code is unknown, which a newer writer could produce.
    pub fn state(self) -> Option<MediaState> {
        Some(MediaState {
            scrollbars: ScrollbarProfile {
                theme: match self.scrollbar_theme {
                    0 => ScrollbarTheme::Fluent,
                    1 => ScrollbarTheme::MacOverlay,
                    2 => ScrollbarTheme::MacLegacy,
                    _ => return None,
                },
                jump_on_track_click: self.jump_on_track_click,
            },
            color_scheme: match self.color_scheme {
                0 => ColorScheme::Light,
                1 => ColorScheme::Dark,
                _ => return None,
            },
            reduced_motion: self.reduced_motion,
            contrast: match self.contrast {
                0 => Contrast::NoPreference,
                1 => Contrast::More,
                2 => Contrast::Less,
                3 => Contrast::Custom,
                _ => return None,
            },
            primary_pointer: match self.primary_pointer {
                0 => PointerMedia::None,
                1 => PointerMedia::Coarse,
                2 => PointerMedia::Fine,
                _ => return None,
            },
            any_fine_pointer: self.any_fine_pointer,
            any_coarse_pointer: self.any_coarse_pointer,
            primary_hover: self.primary_hover,
            any_hover: self.any_hover,
        })
    }
}

/// A compositor scroll offset the frame saw.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Scroll {
    pub document: u64,
    pub node: u32,
    pub x: f32,
    pub y: f32,
    pub generation: u64,
}

impl From<&ScrollOffset> for Scroll {
    fn from(offset: &ScrollOffset) -> Self {
        Self {
            document: offset.owner.document.0,
            node: offset.owner.node.raw(),
            x: offset.offset.x,
            y: offset.offset.y,
            generation: offset.generation,
        }
    }
}

impl Scroll {
    pub fn offset(self) -> ScrollOffset {
        ScrollOffset {
            owner: DocumentNode {
                document: DocumentId(self.document),
                node: NodeId::from_raw(self.node),
            },
            offset: Point {
                x: self.x,
                y: self.y,
            },
            generation: self.generation,
        }
    }
}

/// One frame tick: everything the engine and painter take as input.
/// Times are nanoseconds since the first frame's `vsync`.
#[derive(Clone, Debug, PartialEq)]
pub struct Frame {
    pub document: u64,
    pub sequence: u64,
    pub vsync_ns: u64,
    pub present_ns: u64,
    pub deadline_ns: u64,
    pub css: [f32; 2],
    pub device: [u32; 2],
    pub scale: f64,
    pub epoch: u64,
    pub media: Media,
    pub scroll_frame: u64,
    pub scroll_tick: u64,
    pub scroll: Vec<Scroll>,
    pub active_document: u64,
    pub window_active: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    Header(Header),
    Asset(Asset),
    Batch(Batch),
    Frame(Frame),
    /// The end of a complete file. `flags` adds to the header's.
    End {
        flags: u32,
    },
}

const HEADER: u8 = 0;
const ASSET: u8 = 1;
const BATCH: u8 = 2;
const FRAME: u8 = 3;
const END: u8 = 0xff;

struct Out(Vec<u8>);

impl Out {
    fn u8(&mut self, value: u8) {
        self.0.push(value);
    }
    fn bool(&mut self, value: bool) {
        self.0.push(u8::from(value));
    }
    fn u32(&mut self, value: u32) {
        self.0.extend_from_slice(&value.to_le_bytes());
    }
    fn u64(&mut self, value: u64) {
        self.0.extend_from_slice(&value.to_le_bytes());
    }
    fn f32(&mut self, value: f32) {
        self.0.extend_from_slice(&value.to_le_bytes());
    }
    fn f64(&mut self, value: f64) {
        self.0.extend_from_slice(&value.to_le_bytes());
    }
    fn bytes(&mut self, value: &[u8]) -> io::Result<()> {
        let len = u32::try_from(value.len())
            .ok()
            .filter(|&len| len <= MAX_EVENT_BYTES)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "tap field is too large"))?;
        self.u32(len);
        self.0.extend_from_slice(value);
        Ok(())
    }
}

struct In<'a>(&'a [u8]);

impl In<'_> {
    fn take<const N: usize>(&mut self) -> Option<[u8; N]> {
        let (head, rest) = self.0.split_first_chunk::<N>()?;
        self.0 = rest;
        Some(*head)
    }
    fn u8(&mut self) -> Option<u8> {
        self.take::<1>().map(|[value]| value)
    }
    fn bool(&mut self) -> Option<bool> {
        match self.u8()? {
            0 => Some(false),
            1 => Some(true),
            _ => None,
        }
    }
    fn u32(&mut self) -> Option<u32> {
        self.take().map(u32::from_le_bytes)
    }
    fn u64(&mut self) -> Option<u64> {
        self.take().map(u64::from_le_bytes)
    }
    fn f32(&mut self) -> Option<f32> {
        self.take().map(f32::from_le_bytes)
    }
    fn f64(&mut self) -> Option<f64> {
        self.take().map(f64::from_le_bytes)
    }
    fn bytes(&mut self) -> Option<Vec<u8>> {
        let len = self.u32()? as usize;
        let (head, rest) = self.0.split_at_checked(len)?;
        self.0 = rest;
        Some(head.to_vec())
    }
    fn string(&mut self) -> Option<String> {
        String::from_utf8(self.bytes()?).ok()
    }
}

impl Event {
    fn encode(&self) -> io::Result<(u8, Vec<u8>)> {
        let mut out = Out(Vec::new());
        let kind = match self {
            Self::Header(header) => {
                out.u32(header.journal_version);
                out.bytes(header.runtime_version.as_bytes())?;
                out.bytes(header.platform.as_bytes())?;
                out.u64(header.created_unix);
                out.u32(header.flags);
                HEADER
            }
            Self::Asset(asset) => {
                out.bytes(asset.path.as_bytes())?;
                out.bytes(asset.mime.as_bytes())?;
                out.bytes(&asset.bytes)?;
                ASSET
            }
            Self::Batch(batch) => {
                out.u64(batch.document);
                out.bytes(&batch.bytes)?;
                out.u32(u32::try_from(batch.staged.len()).map_err(|_| {
                    io::Error::new(io::ErrorKind::InvalidInput, "too many staged blobs")
                })?);
                for (id, blob) in &batch.staged {
                    out.u32(*id);
                    out.bytes(blob)?;
                }
                BATCH
            }
            Self::Frame(frame) => {
                out.u64(frame.document);
                out.u64(frame.sequence);
                out.u64(frame.vsync_ns);
                out.u64(frame.present_ns);
                out.u64(frame.deadline_ns);
                out.f32(frame.css[0]);
                out.f32(frame.css[1]);
                out.u32(frame.device[0]);
                out.u32(frame.device[1]);
                out.f64(frame.scale);
                out.u64(frame.epoch);
                let media = frame.media;
                out.u8(media.scrollbar_theme);
                out.bool(media.jump_on_track_click);
                out.u8(media.color_scheme);
                out.bool(media.reduced_motion);
                out.u8(media.contrast);
                out.u8(media.primary_pointer);
                out.bool(media.any_fine_pointer);
                out.bool(media.any_coarse_pointer);
                out.bool(media.primary_hover);
                out.bool(media.any_hover);
                out.u64(frame.scroll_frame);
                out.u64(frame.scroll_tick);
                out.u32(u32::try_from(frame.scroll.len()).map_err(|_| {
                    io::Error::new(io::ErrorKind::InvalidInput, "too many scroll offsets")
                })?);
                for scroll in &frame.scroll {
                    out.u64(scroll.document);
                    out.u32(scroll.node);
                    out.f32(scroll.x);
                    out.f32(scroll.y);
                    out.u64(scroll.generation);
                }
                out.u64(frame.active_document);
                out.bool(frame.window_active);
                FRAME
            }
            Self::End { flags } => {
                out.u32(*flags);
                END
            }
        };
        Ok((kind, out.0))
    }

    /// `Ok(None)` for a kind this version does not know, so a reader can skip
    /// an event a later minor version added.
    fn decode(kind: u8, payload: &[u8]) -> Result<Option<Self>, &'static str> {
        let mut input = In(payload);
        let bad = "payload does not match its kind";
        let event = match kind {
            HEADER => Self::Header(Header {
                journal_version: input.u32().ok_or(bad)?,
                runtime_version: input.string().ok_or(bad)?,
                platform: input.string().ok_or(bad)?,
                created_unix: input.u64().ok_or(bad)?,
                flags: input.u32().ok_or(bad)?,
            }),
            ASSET => Self::Asset(Asset {
                path: input.string().ok_or(bad)?,
                mime: input.string().ok_or(bad)?,
                bytes: input.bytes().ok_or(bad)?,
            }),
            BATCH => {
                let document = input.u64().ok_or(bad)?;
                let bytes = input.bytes().ok_or(bad)?;
                let count = input.u32().ok_or(bad)?;
                let mut staged = Vec::new();
                for _ in 0..count {
                    staged.push((input.u32().ok_or(bad)?, input.bytes().ok_or(bad)?));
                }
                Self::Batch(Batch {
                    document,
                    bytes,
                    staged,
                })
            }
            FRAME => {
                let document = input.u64().ok_or(bad)?;
                let sequence = input.u64().ok_or(bad)?;
                let vsync_ns = input.u64().ok_or(bad)?;
                let present_ns = input.u64().ok_or(bad)?;
                let deadline_ns = input.u64().ok_or(bad)?;
                let css = [input.f32().ok_or(bad)?, input.f32().ok_or(bad)?];
                let device = [input.u32().ok_or(bad)?, input.u32().ok_or(bad)?];
                let scale = input.f64().ok_or(bad)?;
                let epoch = input.u64().ok_or(bad)?;
                let media = Media {
                    scrollbar_theme: input.u8().ok_or(bad)?,
                    jump_on_track_click: input.bool().ok_or(bad)?,
                    color_scheme: input.u8().ok_or(bad)?,
                    reduced_motion: input.bool().ok_or(bad)?,
                    contrast: input.u8().ok_or(bad)?,
                    primary_pointer: input.u8().ok_or(bad)?,
                    any_fine_pointer: input.bool().ok_or(bad)?,
                    any_coarse_pointer: input.bool().ok_or(bad)?,
                    primary_hover: input.bool().ok_or(bad)?,
                    any_hover: input.bool().ok_or(bad)?,
                };
                let scroll_frame = input.u64().ok_or(bad)?;
                let scroll_tick = input.u64().ok_or(bad)?;
                let count = input.u32().ok_or(bad)?;
                let mut scroll = Vec::new();
                for _ in 0..count {
                    scroll.push(Scroll {
                        document: input.u64().ok_or(bad)?,
                        node: input.u32().ok_or(bad)?,
                        x: input.f32().ok_or(bad)?,
                        y: input.f32().ok_or(bad)?,
                        generation: input.u64().ok_or(bad)?,
                    });
                }
                Self::Frame(Frame {
                    document,
                    sequence,
                    vsync_ns,
                    present_ns,
                    deadline_ns,
                    css,
                    device,
                    scale,
                    epoch,
                    media,
                    scroll_frame,
                    scroll_tick,
                    scroll,
                    active_document: input.u64().ok_or(bad)?,
                    window_active: input.bool().ok_or(bad)?,
                })
            }
            END => Self::End {
                flags: input.u32().ok_or(bad)?,
            },
            _ => return Ok(None),
        };
        // Trailing bytes are a later minor version's fields.
        Ok(Some(event))
    }
}

/// Writes a tap file. Every event is a single `write_all` of a complete
/// frame, so a crash cannot leave half an event unless the OS does.
#[derive(Debug)]
pub struct TapWriter<W: Write> {
    inner: W,
}

impl<W: Write> TapWriter<W> {
    /// Writes the magic, the version and the header event.
    pub fn new(mut inner: W, header: &Header) -> io::Result<Self> {
        inner.write_all(&TAP_MAGIC)?;
        inner.write_all(&TAP_VERSION.to_le_bytes())?;
        let mut writer = Self { inner };
        writer.write(&Event::Header(header.clone()))?;
        Ok(writer)
    }

    pub fn write(&mut self, event: &Event) -> io::Result<()> {
        let (kind, payload) = event.encode()?;
        let len = u32::try_from(payload.len())
            .ok()
            .filter(|&len| len <= MAX_EVENT_BYTES)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "tap event is too large"))?;
        let mut frame = Vec::with_capacity(payload.len() + 9);
        frame.push(kind);
        frame.extend_from_slice(&len.to_le_bytes());
        frame.extend_from_slice(&payload);
        let crc = crc32fast::hash(&frame);
        frame.extend_from_slice(&crc.to_le_bytes());
        self.inner.write_all(&frame)
    }

    pub fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }

    /// Writes `End` and returns the sink.
    pub fn finish(mut self, flags: u32) -> io::Result<W> {
        self.write(&Event::End { flags })?;
        self.inner.flush()?;
        Ok(self.inner)
    }
}

/// Reads a tap file event by event.
#[derive(Debug)]
pub struct TapReader<R: Read> {
    inner: R,
    header: Header,
    events: u64,
    offset: u64,
    ended: Option<u32>,
}

impl<R: Read> TapReader<R> {
    /// Checks the magic and versions and reads the header.
    pub fn new(mut inner: R) -> Result<Self, TapError> {
        let mut prefix = [0; 12];
        read_full(&mut inner, &mut prefix).map_err(|error| match error.kind() {
            io::ErrorKind::UnexpectedEof => TapError::Magic,
            _ => TapError::Io(error),
        })?;
        if prefix[..8] != TAP_MAGIC {
            return Err(TapError::Magic);
        }
        let version = u32::from_le_bytes(prefix[8..].try_into().expect("four bytes"));
        if version != TAP_VERSION {
            return Err(TapError::Version {
                file: version,
                supported: TAP_VERSION,
            });
        }
        let mut reader = Self {
            inner,
            header: Header::new("", "", 0, 0),
            events: 0,
            offset: 12,
            ended: None,
        };
        match reader.read_event()? {
            Some(Event::Header(header)) => {
                if header.journal_version != BATCH_VERSION {
                    return Err(TapError::JournalVersion {
                        file: header.journal_version,
                        supported: BATCH_VERSION,
                    });
                }
                reader.header = header;
                Ok(reader)
            }
            _ => Err(TapError::MissingHeader),
        }
    }

    pub fn header(&self) -> &Header {
        &self.header
    }

    /// Events read so far, including the header.
    pub fn events(&self) -> u64 {
        self.events
    }

    /// The flags of the `End` event once it has been read.
    pub fn end_flags(&self) -> Option<u32> {
        self.ended
    }

    /// The next event; `Ok(None)` after `End`. A file that stops without
    /// `End` is `Truncated`, after the events before it were returned.
    pub fn next_event(&mut self) -> Result<Option<Event>, TapError> {
        if self.ended.is_some() {
            return Ok(None);
        }
        loop {
            match self.read_event()? {
                Some(Event::End { flags }) => {
                    self.ended = Some(flags);
                    return Ok(None);
                }
                Some(event) => return Ok(Some(event)),
                None => continue,
            }
        }
    }

    /// One framed event; `Ok(None)` is an event of an unknown kind.
    fn read_event(&mut self) -> Result<Option<Event>, TapError> {
        let start = self.offset;
        let mut head = [0; 5];
        match read_full(&mut self.inner, &mut head) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => {
                return Err(TapError::Truncated {
                    events: self.events,
                    offset: start,
                });
            }
            Err(error) => return Err(error.into()),
        }
        let len = u32::from_le_bytes(head[1..].try_into().expect("four bytes"));
        if len > MAX_EVENT_BYTES {
            return Err(TapError::Corrupt {
                events: self.events,
                offset: start,
            });
        }
        let mut body = vec![0; len as usize + 4];
        match read_full(&mut self.inner, &mut body) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => {
                return Err(TapError::Truncated {
                    events: self.events,
                    offset: start,
                });
            }
            Err(error) => return Err(error.into()),
        }
        let (payload, crc) = body.split_at(len as usize);
        let mut hasher = crc32fast::Hasher::new();
        hasher.update(&head);
        hasher.update(payload);
        if hasher.finalize().to_le_bytes() != crc {
            return Err(TapError::Corrupt {
                events: self.events,
                offset: start,
            });
        }
        self.offset += u64::from(len) + 9;
        let event = Event::decode(head[0], payload).map_err(|reason| TapError::Malformed {
            events: self.events,
            reason,
        })?;
        self.events += 1;
        Ok(event)
    }
}

fn read_full(reader: &mut impl Read, buffer: &mut [u8]) -> io::Result<()> {
    reader.read_exact(buffer)
}

/// What the document thread calls. Implementations must not block it.
pub trait JournalTap: Send + Sync {
    /// A journal flush for `document`, with its staged canvas blobs.
    fn batch(&self, document: DocumentId, bytes: &[u8], staged: &[(u32, &[u8])]);
    /// A frame tick committed for `document`'s window.
    fn frame(&self, frame: Frame);
    /// Something the recording will not hold; see [`flags`].
    fn note(&self, _flags: u32) {}
}

/// Events waiting for the writer thread. A full queue stops the recording
/// instead of slowing the app.
const QUEUE: usize = 4096;

/// Bytes of batches and canvas blobs waiting for the writer. The event limit
/// alone lets image-heavy frames queue gigabytes behind a slow disk. An
/// event that arrives at an empty queue is always admitted, however large.
const QUEUE_BYTES: usize = 64 << 20;

/// What the writer thread reads while it runs. It does not own the recorder:
/// a thread that held the recorder would keep its sender open for as long as
/// it waited for another event, and dropping the last caller's handle could
/// never end the recording.
struct Shared {
    stopped: AtomicBool,
    noted: AtomicU32,
    /// Bytes queued and not yet taken by the writer.
    queued: AtomicUsize,
}

/// The writer thread, then its one outcome. `finish` joins under this lock, so
/// a second caller waits for the join and gets what the first got, instead of
/// seeing an empty handle and reporting success early.
enum Completion {
    Running(Option<JoinHandle<io::Result<()>>>),
    Done(Result<(), (io::ErrorKind, String)>),
}

/// What an event holds that is worth counting against the queue's byte limit.
fn weight(event: &Event) -> usize {
    match event {
        Event::Batch(batch) => {
            batch.bytes.len()
                + batch
                    .staged
                    .iter()
                    .map(|(_, blob)| blob.len())
                    .sum::<usize>()
        }
        _ => 0,
    }
}

/// Writes a tap file on its own thread.
pub struct TapRecorder {
    sender: Mutex<Option<mpsc::SyncSender<Event>>>,
    shared: Arc<Shared>,
    thread: Mutex<Completion>,
    /// Only the root document is recorded.
    root: DocumentId,
}

impl TapRecorder {
    /// Starts the writer thread on `sink`. `assets` are written first, so the
    /// file holds the pack before the first batch.
    pub fn start<W: Write + Send + 'static>(
        sink: W,
        header: &Header,
        assets: impl IntoIterator<Item = Asset>,
    ) -> io::Result<Arc<Self>> {
        let mut writer = TapWriter::new(io::BufWriter::new(sink), header)?;
        for asset in assets {
            writer.write(&Event::Asset(asset))?;
        }
        let (sender, receiver) = mpsc::sync_channel::<Event>(QUEUE);
        let shared = Arc::new(Shared {
            stopped: AtomicBool::new(false),
            noted: AtomicU32::new(header.flags),
            queued: AtomicUsize::new(0),
        });
        let recorder = Arc::new(Self {
            sender: Mutex::new(Some(sender)),
            shared: Arc::clone(&shared),
            thread: Mutex::new(Completion::Running(None)),
            root: DocumentId::ROOT,
        });
        let handle = thread::Builder::new()
            .name("oxreact-journal-tap".into())
            .spawn(move || {
                let mut result = Ok(());
                loop {
                    match receiver.recv_timeout(Duration::from_millis(100)) {
                        Ok(event) => {
                            shared.queued.fetch_sub(weight(&event), Ordering::AcqRel);
                            if let Err(error) = writer.write(&event) {
                                result = Err(error);
                                break;
                            }
                        }
                        Err(mpsc::RecvTimeoutError::Timeout) => {
                            if let Err(error) = writer.flush() {
                                result = Err(error);
                                break;
                            }
                        }
                        Err(mpsc::RecvTimeoutError::Disconnected) => break,
                    }
                }
                let mut flags = shared.noted.load(Ordering::Acquire);
                if result.is_err() || shared.stopped.load(Ordering::Acquire) {
                    flags |= flags::INCOMPLETE;
                }
                let finished = writer.finish(flags).map(drop);
                result.and(finished)
            })?;
        *recorder.thread.lock().unwrap_or_else(|e| e.into_inner()) =
            Completion::Running(Some(handle));
        Ok(recorder)
    }

    /// Reserves `size` queue bytes before the caller copies anything, or says
    /// to drop the event: the recording is stopped or finished, or the queue
    /// holds too much already (which stops it).
    fn admit(&self, size: usize) -> bool {
        let mut guard = self.sender.lock().unwrap_or_else(|e| e.into_inner());
        if guard.is_none() || self.shared.stopped.load(Ordering::Acquire) {
            return false;
        }
        let queued = self.shared.queued.fetch_add(size, Ordering::AcqRel);
        if queued != 0 && queued + size > QUEUE_BYTES {
            self.shared.queued.fetch_sub(size, Ordering::AcqRel);
            self.shared.stopped.store(true, Ordering::Release);
            *guard = None;
            return false;
        }
        true
    }

    /// Queues an event that `admit` reserved `size` bytes for.
    fn send(&self, event: Event, size: usize) {
        let mut guard = self.sender.lock().unwrap_or_else(|e| e.into_inner());
        let Some(sender) = guard.as_ref() else {
            self.shared.queued.fetch_sub(size, Ordering::AcqRel);
            return;
        };
        if sender.try_send(event).is_err() {
            // Full or the writer failed: stop here and say so in `End`.
            self.shared.queued.fetch_sub(size, Ordering::AcqRel);
            self.shared.stopped.store(true, Ordering::Release);
            *guard = None;
        }
    }

    /// Whether the recording was cut short.
    pub fn is_incomplete(&self) -> bool {
        self.shared.stopped.load(Ordering::Acquire)
    }

    /// Ends the file and waits for the writer. Every caller, concurrent or
    /// later, gets the writer's one result.
    pub fn finish(&self) -> io::Result<()> {
        self.sender.lock().unwrap_or_else(|e| e.into_inner()).take();
        let mut state = self.thread.lock().unwrap_or_else(|e| e.into_inner());
        if let Completion::Running(handle) = &mut *state {
            let outcome = match handle.take() {
                Some(handle) => handle
                    .join()
                    .unwrap_or_else(|_| Err(io::Error::other("the tap writer panicked"))),
                None => Ok(()),
            };
            *state = Completion::Done(outcome.map_err(|error| (error.kind(), error.to_string())));
        }
        match &*state {
            Completion::Done(Err((kind, message))) => Err(io::Error::new(*kind, message.clone())),
            _ => Ok(()),
        }
    }
}

impl fmt::Debug for TapRecorder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TapRecorder")
            .field("incomplete", &self.is_incomplete())
            .finish_non_exhaustive()
    }
}

impl JournalTap for TapRecorder {
    fn batch(&self, document: DocumentId, bytes: &[u8], staged: &[(u32, &[u8])]) {
        if document != self.root {
            self.shared
                .noted
                .fetch_or(flags::EMBEDDED_DOCUMENTS, Ordering::AcqRel);
            return;
        }
        let size = bytes.len() + staged.iter().map(|(_, blob)| blob.len()).sum::<usize>();
        if !self.admit(size) {
            return;
        }
        self.send(
            Event::Batch(Batch {
                document: document.0,
                bytes: bytes.to_vec(),
                staged: staged
                    .iter()
                    .map(|(id, blob)| (*id, blob.to_vec()))
                    .collect(),
            }),
            size,
        );
    }

    fn frame(&self, frame: Frame) {
        if frame.document != self.root.0 {
            self.shared
                .noted
                .fetch_or(flags::EMBEDDED_DOCUMENTS, Ordering::AcqRel);
            return;
        }
        self.send(Event::Frame(frame), 0);
    }

    fn note(&self, flags: u32) {
        self.shared.noted.fetch_or(flags, Ordering::AcqRel);
    }
}

impl Drop for TapRecorder {
    fn drop(&mut self) {
        let _ = self.finish();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(sequence: u64) -> Frame {
        Frame {
            document: 0,
            sequence,
            vsync_ns: sequence * 16_000_000,
            present_ns: sequence * 16_000_000 + 16_000_000,
            deadline_ns: sequence * 16_000_000 + 11_000_000,
            css: [800.0, 600.5],
            device: [1600, 1201],
            scale: 2.0,
            epoch: 3,
            media: MediaState {
                color_scheme: ColorScheme::Dark,
                reduced_motion: true,
                primary_pointer: PointerMedia::Fine,
                ..Default::default()
            }
            .into(),
            scroll_frame: 7,
            scroll_tick: sequence,
            scroll: vec![Scroll {
                document: 0,
                node: 0x0100_0005,
                x: 1.5,
                y: -20.25,
                generation: 9,
            }],
            active_document: 0,
            window_active: true,
        }
    }

    fn events() -> Vec<Event> {
        vec![
            Event::Asset(Asset {
                path: "/__oxreact/document.bin".into(),
                mime: "application/octet-stream".into(),
                bytes: vec![1, 2, 3, 4],
            }),
            Event::Batch(Batch {
                document: 0,
                bytes: (0..=255).collect(),
                staged: vec![(3, vec![9; 40]), (4, Vec::new())],
            }),
            Event::Frame(frame(1)),
            Event::Batch(Batch {
                document: 0,
                bytes: vec![0; 70_000],
                staged: Vec::new(),
            }),
            Event::Frame(frame(2)),
        ]
    }

    fn header() -> Header {
        Header::new("0.6.0", "linux-x86_64", 1_800_000_000, flags::REMOTE_ASSETS)
    }

    fn file(events: &[Event]) -> Vec<u8> {
        let mut writer = TapWriter::new(Vec::new(), &header()).unwrap();
        for event in events {
            writer.write(event).unwrap();
        }
        writer.finish(flags::OTHER_WINDOWS).unwrap()
    }

    fn read_all(bytes: &[u8]) -> Result<Vec<Event>, TapError> {
        let mut reader = TapReader::new(bytes)?;
        let mut out = Vec::new();
        while let Some(event) = reader.next_event()? {
            out.push(event);
        }
        Ok(out)
    }

    #[test]
    fn every_event_kind_round_trips() {
        let bytes = file(&events());
        let mut reader = TapReader::new(bytes.as_slice()).unwrap();
        assert_eq!(reader.header(), &header());
        let mut read = Vec::new();
        while let Some(event) = reader.next_event().unwrap() {
            read.push(event);
        }
        assert_eq!(read, events());
        assert_eq!(reader.end_flags(), Some(flags::OTHER_WINDOWS));
    }

    #[test]
    fn media_codes_round_trip_and_unknown_codes_are_refused() {
        let state = MediaState {
            scrollbars: ScrollbarProfile {
                theme: ScrollbarTheme::MacLegacy,
                jump_on_track_click: true,
            },
            contrast: Contrast::Custom,
            any_hover: true,
            ..Default::default()
        };
        assert_eq!(Media::from(state).state(), Some(state));
        let mut media = Media::from(state);
        media.contrast = 9;
        assert_eq!(media.state(), None);
    }

    #[test]
    fn scroll_offsets_round_trip_through_their_record() {
        let offset = ScrollOffset {
            owner: DocumentId(2).node(NodeId::from_raw(0x0300_0007)),
            offset: Point { x: 3.0, y: 4.5 },
            generation: 11,
        };
        assert_eq!(Scroll::from(&offset).offset(), offset);
    }

    #[test]
    fn a_flipped_byte_names_the_event_that_has_it() {
        let good = file(&events());
        // Find the second event's start: magic, version, header event.
        let mut reader = TapReader::new(good.as_slice()).unwrap();
        let header_end = reader.offset as usize;
        reader.next_event().unwrap();
        let second_end = reader.offset as usize;
        assert!(second_end > header_end);
        for position in [header_end, header_end + 1, header_end + 12, second_end - 1] {
            let mut bad = good.clone();
            bad[position] ^= 0x40;
            let mut reader = TapReader::new(bad.as_slice()).unwrap();
            let error = loop {
                match reader.next_event() {
                    Ok(Some(_)) => {}
                    Ok(None) => panic!("corruption at {position} went unseen"),
                    Err(error) => break error,
                }
            };
            match error {
                TapError::Corrupt { events, offset } => {
                    assert_eq!(events, 1, "byte {position}");
                    assert_eq!(offset, header_end as u64, "byte {position}");
                }
                other => panic!("byte {position}: {other}"),
            }
        }
    }

    #[test]
    fn a_truncated_file_yields_its_good_prefix_then_reports_where_it_stopped() {
        let good = file(&events());
        let cut = good.len() - 40;
        let mut reader = TapReader::new(&good[..cut]).unwrap();
        let mut read = 0;
        let error = loop {
            match reader.next_event() {
                Ok(Some(_)) => read += 1,
                Ok(None) => panic!("a cut file reported a clean end"),
                Err(error) => break error,
            }
        };
        assert!(read >= 1, "the prefix before the cut is readable");
        match error {
            TapError::Truncated { events, offset } => {
                assert_eq!(events, read + 1, "the header counts as an event");
                assert!(offset < cut as u64);
            }
            other => panic!("{other}"),
        }
        // Cut inside the magic and inside the header.
        assert!(matches!(TapReader::new(&good[..5]), Err(TapError::Magic)));
        assert!(matches!(
            TapReader::new(&good[..20]),
            Err(TapError::Truncated { .. })
        ));
    }

    #[test]
    fn wrong_magic_and_versions_say_what_they_found() {
        let mut bad = file(&[]);
        bad[0] = b'X';
        assert!(matches!(
            TapReader::new(bad.as_slice()),
            Err(TapError::Magic)
        ));

        let mut newer = file(&[]);
        newer[8..12].copy_from_slice(&(TAP_VERSION + 1).to_le_bytes());
        let error = TapReader::new(newer.as_slice()).err().unwrap();
        assert!(matches!(
            error,
            TapError::Version { file, supported } if file == TAP_VERSION + 1 && supported == TAP_VERSION
        ));
        assert_eq!(
            error.to_string(),
            "journal tap format version 2 is not supported (this build reads version 1)"
        );

        let mut other = header();
        other.journal_version = BATCH_VERSION + 1;
        let writer = TapWriter::new(Vec::new(), &other).unwrap();
        let bytes = writer.finish(0).unwrap();
        assert!(matches!(
            TapReader::new(bytes.as_slice()),
            Err(TapError::JournalVersion { .. })
        ));
    }

    #[test]
    fn an_oversized_length_is_corruption_not_an_allocation() {
        let mut bytes = file(&[]);
        let header_end = {
            let reader = TapReader::new(bytes.as_slice()).unwrap();
            reader.offset as usize
        };
        bytes.truncate(header_end);
        bytes.push(BATCH);
        bytes.extend_from_slice(&u32::MAX.to_le_bytes());
        let mut reader = TapReader::new(bytes.as_slice()).unwrap();
        assert!(matches!(
            reader.next_event(),
            Err(TapError::Corrupt { events: 1, .. })
        ));
    }

    #[test]
    fn an_event_kind_from_a_later_minor_version_is_skipped() {
        let mut writer = TapWriter::new(Vec::new(), &header()).unwrap();
        writer.write(&Event::Frame(frame(1))).unwrap();
        let mut bytes = writer.finish(0).unwrap();
        // Splice a well-formed event of unknown kind 0x42 before `End`.
        let end_len = 9 + 4;
        let end = bytes.split_off(bytes.len() - end_len);
        let mut extra = vec![0x42];
        extra.extend_from_slice(&3_u32.to_le_bytes());
        extra.extend_from_slice(&[1, 2, 3]);
        let crc = crc32fast::hash(&extra);
        extra.extend_from_slice(&crc.to_le_bytes());
        bytes.extend(extra);
        bytes.extend(end);
        assert_eq!(read_all(&bytes).unwrap(), vec![Event::Frame(frame(1))]);
    }

    #[derive(Clone, Default)]
    struct Shared(Arc<Mutex<Vec<u8>>>);

    impl Write for Shared {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn the_recorder_writes_assets_first_then_events_in_order_and_ends() {
        let sink = Shared::default();
        let recorder = TapRecorder::start(
            sink.clone(),
            &header(),
            [Asset {
                path: "/a.css".into(),
                mime: "text/css".into(),
                bytes: b"b{}".to_vec(),
            }],
        )
        .unwrap();
        recorder.batch(DocumentId::ROOT, &[1, 2, 3], &[(5, &[7, 7])]);
        recorder.frame(frame(1));
        // A child document is noted, not recorded.
        recorder.batch(DocumentId(4), &[9], &[]);
        recorder.note(flags::OTHER_WINDOWS);
        recorder.finish().unwrap();
        let bytes = sink.0.lock().unwrap().clone();
        let mut reader = TapReader::new(bytes.as_slice()).unwrap();
        let mut kinds = Vec::new();
        while let Some(event) = reader.next_event().unwrap() {
            kinds.push(match event {
                Event::Asset(_) => "asset",
                Event::Batch(_) => "batch",
                Event::Frame(_) => "frame",
                other => panic!("{other:?}"),
            });
        }
        assert_eq!(kinds, ["asset", "batch", "frame"]);
        assert_eq!(
            reader.end_flags(),
            Some(flags::REMOTE_ASSETS | flags::EMBEDDED_DOCUMENTS | flags::OTHER_WINDOWS)
        );
    }

    /// A sink that accepts no write until released, as a stalled disk.
    struct Gate {
        open: Arc<(Mutex<bool>, std::sync::Condvar)>,
    }

    impl Write for Gate {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            let (lock, wake) = &*self.open;
            let mut open = lock.lock().unwrap();
            while !*open {
                open = wake.wait(open).unwrap();
            }
            Ok(buf.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn a_stalled_disk_stops_the_recording_without_blocking_the_caller() {
        let open = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
        let recorder = TapRecorder::start(
            Gate {
                open: Arc::clone(&open),
            },
            &header(),
            [],
        )
        .unwrap();
        let started = std::time::Instant::now();
        for sequence in 0..(QUEUE as u64 * 3) {
            recorder.frame(frame(sequence));
        }
        assert!(started.elapsed() < Duration::from_secs(5));
        assert!(recorder.is_incomplete());
        let (lock, wake) = &*open;
        *lock.lock().unwrap() = true;
        wake.notify_all();
        recorder.finish().unwrap();
    }

    #[test]
    fn dropping_the_last_handle_finishes_the_file() {
        let sink = Shared::default();
        let recorder = TapRecorder::start(sink.clone(), &header(), []).unwrap();
        recorder.batch(DocumentId::ROOT, &[1, 2, 3], &[]);
        recorder.frame(frame(1));
        drop(recorder);
        let bytes = sink.0.lock().unwrap().clone();
        let mut reader = TapReader::new(bytes.as_slice()).unwrap();
        while reader.next_event().unwrap().is_some() {}
        assert_eq!(
            reader.end_flags(),
            Some(flags::REMOTE_ASSETS),
            "a recorder dropped without `finish` still ends its file, complete"
        );
    }

    /// A sink whose flush blocks, once armed, until released and then fails.
    struct FailingFlush {
        armed: Arc<AtomicBool>,
        entered: mpsc::Sender<()>,
        release: Arc<(Mutex<bool>, std::sync::Condvar)>,
    }

    impl Write for FailingFlush {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            Ok(buf.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            if !self.armed.load(Ordering::Acquire) {
                return Ok(());
            }
            let _ = self.entered.send(());
            let (lock, wake) = &*self.release;
            let mut released = lock.lock().unwrap();
            while !*released {
                released = wake.wait(released).unwrap();
            }
            Err(io::Error::other("the final flush failed"))
        }
    }

    #[test]
    fn every_finisher_gets_the_one_completion_result() {
        let armed = Arc::new(AtomicBool::new(false));
        let release = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
        let (entered, blocked) = mpsc::channel();
        let recorder = TapRecorder::start(
            FailingFlush {
                armed: Arc::clone(&armed),
                entered,
                release: Arc::clone(&release),
            },
            &header(),
            [],
        )
        .unwrap();
        armed.store(true, Ordering::Release);
        let first = {
            let recorder = Arc::clone(&recorder);
            thread::spawn(move || recorder.finish())
        };
        blocked.recv_timeout(Duration::from_secs(5)).unwrap();
        let second = {
            let recorder = Arc::clone(&recorder);
            thread::spawn(move || recorder.finish())
        };
        thread::sleep(Duration::from_millis(300));
        assert!(
            !second.is_finished(),
            "a second finisher returned before the writer finished"
        );
        *release.0.lock().unwrap() = true;
        release.1.notify_all();
        let first = first.join().unwrap();
        let second = second.join().unwrap();
        assert_eq!(first.unwrap_err().to_string(), "the final flush failed");
        assert_eq!(second.unwrap_err().to_string(), "the final flush failed");
        // And later callers see the same outcome.
        assert!(recorder.finish().is_err());
    }

    #[test]
    fn queued_bytes_stop_a_recording_long_before_the_event_count_does() {
        let open = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
        let recorder = TapRecorder::start(
            Gate {
                open: Arc::clone(&open),
            },
            &header(),
            [],
        )
        .unwrap();
        // 80 events is far below the queue's event limit; 80 MiB is not
        // below its byte limit.
        let blob = vec![0u8; 1 << 20];
        for _ in 0..80 {
            recorder.batch(DocumentId::ROOT, &[1], &[(1, &blob)]);
        }
        assert!(
            recorder.is_incomplete(),
            "the queue held 80 MiB of image data behind a stalled disk"
        );
        // Once stopped, later batches are not copied or counted.
        let queued = recorder.shared.queued.load(Ordering::Acquire);
        assert!(queued <= QUEUE_BYTES);
        for _ in 0..5 {
            recorder.batch(DocumentId::ROOT, &[1], &[(1, &blob)]);
        }
        assert_eq!(recorder.shared.queued.load(Ordering::Acquire), queued);
        let (lock, wake) = &*open;
        *lock.lock().unwrap() = true;
        wake.notify_all();
        recorder.finish().unwrap();
    }
}
