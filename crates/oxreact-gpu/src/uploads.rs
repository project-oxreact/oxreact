// SPDX-License-Identifier: MIT
//! Payloads issued by Oxreact on a window's render thread during a frame.
//! Count each nonempty buffer initialization, texture write or staged bitmap
//! once. Exclude row alignment, readbacks, GPU-only copies and writes inside
//! third-party renderers (Vello). These are API writes, not bus traffic.

use std::{cell::Cell, marker::PhantomData, rc::Rc};
use wgpu::util::{BufferInitDescriptor, DeviceExt};

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct UploadStats {
    pub count: u64,
    pub bytes: u64,
}

// SharedWindowRenderer can move between window threads. The thread running
// adopt/render/present owns the sample, independently of device sharing.
thread_local! {
    static ACTIVE: Cell<Option<UploadStats>> = const { Cell::new(None) };
}

/// Scoped timeline instrumentation. Dropping an unfinished frame discards
/// its counts and switches recording off, including on early return.
#[derive(Debug)]
#[must_use]
pub struct UploadScope(PhantomData<Rc<()>>);

impl UploadScope {
    /// Start one frame. Frame scopes on a single render thread must not overlap.
    pub fn begin() -> Self {
        assert!(ACTIVE.get().is_none(), "overlapping GPU upload scopes");
        ACTIVE.set(Some(UploadStats::default()));
        Self(PhantomData)
    }

    pub fn finish(self) -> UploadStats {
        ACTIVE.get().expect("active GPU upload scope")
    }
}

impl Drop for UploadScope {
    fn drop(&mut self) {
        ACTIVE.set(None);
    }
}

#[inline]
pub(crate) fn record(bytes: u64) {
    if let Some(mut stats) = ACTIVE.get()
        && bytes != 0
    {
        stats.count += 1;
        stats.bytes += bytes;
        ACTIVE.set(Some(stats));
    }
}

pub(crate) fn buffer(device: &wgpu::Device, desc: &BufferInitDescriptor<'_>) -> wgpu::Buffer {
    let buffer = device.create_buffer_init(desc);
    record(desc.contents.len() as u64);
    buffer
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upload_scope_is_local_and_cleared_on_early_exit() {
        record(10);
        assert_eq!(ACTIVE.get(), None);
        let frame = UploadScope::begin();
        record(11);
        std::thread::spawn(|| {
            assert_eq!(ACTIVE.get(), None);
            let other = UploadScope::begin();
            record(15);
            assert_eq!(
                other.finish(),
                UploadStats {
                    count: 1,
                    bytes: 15
                }
            );
        })
        .join()
        .unwrap();
        record(0);
        record(5);
        assert_eq!(
            frame.finish(),
            UploadStats {
                count: 2,
                bytes: 16
            }
        );
        assert_eq!(ACTIVE.get(), None);
        {
            let _aborted = UploadScope::begin();
            record(99);
        }
        assert_eq!(UploadScope::begin().finish(), UploadStats::default());
    }
}
