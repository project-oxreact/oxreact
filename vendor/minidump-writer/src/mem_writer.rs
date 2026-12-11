use {
    crate::{
        minidump_format::{MDLocationDescriptor, MDRVA},
        serializers::*,
    },
    scroll::ctx::{SizeWith, TryIntoCtx},
};

#[derive(Debug, thiserror::Error, serde::Serialize)]
pub enum MemoryWriterError {
    #[error("IO error when writing to DumpBuf")]
    IOError(
        #[from]
        #[serde(serialize_with = "serialize_io_error")]
        std::io::Error,
    ),
    #[error("Failed integer conversion")]
    TryFromIntError(
        #[from]
        #[serde(skip)]
        std::num::TryFromIntError,
    ),
    #[error("Failed to write to buffer")]
    Scroll(
        #[from]
        #[serde(serialize_with = "serialize_scroll_error")]
        scroll::Error,
    ),
}

type WriteResult<T> = std::result::Result<T, MemoryWriterError>;

macro_rules! size {
    ($t:ty) => {
        <$t>::size_with(&scroll::Endian::Little)
    };
}

pub const MAX_DUMP_BYTES: usize = 64 * 1024 * 1024;

pub struct Buffer {
    limit: usize,
    pub(crate) exceeded: bool,
    inner: Vec<u8>,
}

impl Buffer {
    pub fn with_capacity(cap: usize) -> Self {
        Self {
            inner: Vec::with_capacity(cap.min(MAX_DUMP_BYTES)),
            limit: MAX_DUMP_BYTES,
            exceeded: false,
        }
    }

    #[inline]
    pub fn position(&self) -> u64 {
        self.inner.len() as u64
    }

    fn end(&mut self, start: usize, len: usize) -> Result<usize, scroll::Error> {
        if !self.exceeded
            && let Some(end) = start.checked_add(len).filter(|end| *end <= self.limit)
        {
            if end > self.inner.capacity() {
                let capacity = self
                    .inner
                    .capacity()
                    .saturating_mul(2)
                    .max(end)
                    .min(self.limit);
                if self
                    .inner
                    .try_reserve_exact(capacity - self.inner.len())
                    .is_err()
                {
                    self.exceeded = true;
                    return Err(scroll::Error::BadInput {
                        size: len,
                        msg: "minidump allocation failed",
                    });
                }
            }
            Ok(end)
        } else {
            self.exceeded = true;
            Err(scroll::Error::BadInput {
                size: len,
                msg: "minidump exceeds capture budget",
            })
        }
    }

    fn reserve(&mut self, count: usize, size: usize) -> WriteResult<usize> {
        let mark = self.inner.len();
        let end = self.end(mark, count.saturating_mul(size))?;
        self.inner.resize(end, 0);
        Ok(mark)
    }

    #[inline]
    fn write<N, E>(&mut self, val: N) -> Result<usize, E>
    where
        N: TryIntoCtx<scroll::Endian, Error = E> + SizeWith<scroll::Endian>,
        E: From<scroll::Error>,
    {
        self.write_at(self.inner.len(), val)
    }

    fn write_at<N, E>(&mut self, offset: usize, val: N) -> Result<usize, E>
    where
        N: TryIntoCtx<scroll::Endian, Error = E> + SizeWith<scroll::Endian>,
        E: From<scroll::Error>,
    {
        let to_write = size!(N);
        let end = self.end(offset, to_write)?;
        if end > self.inner.len() {
            self.inner.resize(end, 0);
        }

        let dst = &mut self.inner[offset..offset + to_write];
        val.try_into_ctx(dst, scroll::Endian::Little)
    }

    /// Reserve the final output range before requesting any remote memory.
    pub(crate) fn output_range(&mut self, size: usize) -> WriteResult<&mut [u8]> {
        let start = self.reserve(1, size)?;
        Ok(&mut self.inner[start..])
    }

    #[cfg(any(target_os = "linux", target_os = "android"))]
    pub(crate) fn read_stack(
        &mut self,
        size: usize,
        mut read: impl FnMut(usize, &mut [u8]) -> std::io::Result<usize>,
    ) -> WriteResult<&mut [u8]> {
        let start = self.inner.len();
        let mut copied = 0;
        while copied < size {
            let remaining = self.limit - self.inner.len();
            let chunk = (size - copied).min(64 * 1024).min(remaining.max(1));
            let dst = self.output_range(chunk)?;
            let n = match read(copied, dst) {
                Ok(n) => n,
                // A coalesced mapping may reach an unreadable guard. Keep the
                // readable prefix, as a single process_vm_readv would.
                Err(_) if copied != 0 => 0,
                Err(e) => return Err(e.into()),
            };
            copied += n;
            if n < chunk {
                self.truncate(start + copied);
                break;
            }
        }
        Ok(&mut self.inner[start..])
    }

    pub(crate) fn truncate(&mut self, size: usize) {
        self.inner.truncate(size);
    }

    #[inline]
    pub fn write_all(&mut self, buffer: &[u8]) {
        if self.end(self.inner.len(), buffer.len()).is_ok() {
            self.inner.extend_from_slice(buffer);
        }
    }
}

impl From<Buffer> for Vec<u8> {
    fn from(b: Buffer) -> Self {
        b.inner
    }
}

impl std::ops::Deref for Buffer {
    type Target = [u8];

    fn deref(&self) -> &Self::Target {
        &self.inner
    }
}

#[derive(Debug)]
pub struct MemoryWriter<T> {
    pub position: MDRVA,
    pub size: usize,
    phantom: std::marker::PhantomData<T>,
}

impl<T> MemoryWriter<T>
where
    T: TryIntoCtx<scroll::Endian, Error = scroll::Error> + SizeWith<scroll::Endian>,
{
    /// Create a slot for a type T in the buffer, we can fill right now with real values.
    pub fn alloc_with_val(buffer: &mut Buffer, val: T) -> WriteResult<Self> {
        // Mark the position as we may overwrite later
        let position = buffer.position();
        let size = buffer.write(val)?;

        Ok(Self {
            position: position as u32,
            size,
            phantom: std::marker::PhantomData,
        })
    }

    /// Create a slot for a type T in the buffer, we can fill later with real values.
    pub fn alloc(buffer: &mut Buffer) -> WriteResult<Self> {
        let size = size!(T);
        let position = buffer.reserve(1, size)? as u32;

        Ok(Self {
            position,
            size,
            phantom: std::marker::PhantomData,
        })
    }

    /// Write actual values in the buffer-slot we got during `alloc()`
    #[inline]
    pub fn set_value(&mut self, buffer: &mut Buffer, val: T) -> WriteResult<()> {
        Ok(buffer.write_at(self.position as usize, val).map(|_sz| ())?)
    }

    #[inline]
    pub fn location(&self) -> MDLocationDescriptor {
        MDLocationDescriptor {
            data_size: size!(T) as u32,
            rva: self.position,
        }
    }
}

#[derive(Debug)]
pub struct MemoryArrayWriter<T> {
    pub position: MDRVA,
    array_size: usize,
    phantom: std::marker::PhantomData<T>,
}

#[cfg(any(target_os = "linux", target_os = "android"))]
impl MemoryArrayWriter<u8> {
    #[inline]
    pub fn write_bytes(buffer: &mut Buffer, slice: &[u8]) -> Self {
        let position = buffer.position();
        buffer.write_all(slice);

        Self {
            position: position as u32,
            array_size: slice.len(),
            phantom: std::marker::PhantomData,
        }
    }
}

impl<T> MemoryArrayWriter<T>
where
    T: TryIntoCtx<scroll::Endian, Error = scroll::Error> + SizeWith<scroll::Endian> + Copy,
{
    pub fn alloc_from_array(buffer: &mut Buffer, array: &[T]) -> WriteResult<Self> {
        let array_size = array.len();
        let position = buffer.reserve(array_size, size!(T))?;

        for (idx, val) in array.iter().enumerate() {
            buffer.write_at(position + idx * size!(T), *val)?;
        }

        Ok(Self {
            position: position as u32,
            array_size,
            phantom: std::marker::PhantomData,
        })
    }
}

impl<T> MemoryArrayWriter<T>
where
    T: TryIntoCtx<scroll::Endian, Error = scroll::Error> + SizeWith<scroll::Endian>,
{
    /// Create a slot for a type T in the buffer, we can fill in the values in one go.
    pub fn alloc_from_iter<I>(
        buffer: &mut Buffer,
        iter: impl IntoIterator<Item = T, IntoIter = I>,
    ) -> WriteResult<Self>
    where
        I: std::iter::ExactSizeIterator<Item = T>,
    {
        let iter = iter.into_iter();
        let array_size = iter.len();
        let size = size!(T);
        let position = buffer.reserve(array_size, size)?;

        for (idx, val) in iter.enumerate() {
            buffer.write_at(position + idx * size, val)?;
        }

        Ok(Self {
            position: position as u32,
            array_size,
            phantom: std::marker::PhantomData,
        })
    }

    /// Create a slot for a type T in the buffer, we can fill later with real values.
    /// This function fills it with `Default::default()`, which is less performant than
    /// using uninitialized memory, but safe.
    pub fn alloc_array(buffer: &mut Buffer, array_size: usize) -> WriteResult<Self> {
        let position = buffer.reserve(array_size, size!(T))?;

        Ok(Self {
            position: position as u32,
            array_size,
            phantom: std::marker::PhantomData,
        })
    }

    /// Write actual values in the buffer-slot we got during `alloc()`
    #[inline]
    pub fn set_value_at(&mut self, buffer: &mut Buffer, val: T, index: usize) -> WriteResult<()> {
        Ok(buffer
            .write_at(self.position as usize + size!(T) * index, val)
            .map(|_sz| ())?)
    }

    #[inline]
    pub fn location(&self) -> MDLocationDescriptor {
        MDLocationDescriptor {
            data_size: (self.array_size * size!(T)) as u32,
            rva: self.position,
        }
    }

    #[inline]
    pub fn location_of_index(&self, idx: usize) -> MDLocationDescriptor {
        MDLocationDescriptor {
            data_size: size!(T) as u32,
            rva: self.position + (size!(T) * idx) as u32,
        }
    }
}

pub fn write_string_to_location(
    buffer: &mut Buffer,
    text: &str,
) -> WriteResult<MDLocationDescriptor> {
    let letters: Vec<u16> = text.encode_utf16().collect();

    // First write size of the string (x letters in u16, times the size of u16)
    let text_header = MemoryWriter::<u32>::alloc_with_val(
        buffer,
        (letters.len() * std::mem::size_of::<u16>()).try_into()?,
    )?;

    // Then write utf-16 letters after that
    let mut text_section = MemoryArrayWriter::<u16>::alloc_array(buffer, letters.len())?;
    for (index, letter) in letters.iter().enumerate() {
        text_section.set_value_at(buffer, *letter, index)?;
    }

    let mut location = text_header.location();
    location.data_size += text_section.location().data_size;

    Ok(location)
}

#[cfg(test)]
#[test]
fn rejects_oversize_minidumps_before_growing_the_buffer() {
    let mut buffer = Buffer::with_capacity(0);
    buffer.limit = 8;
    buffer.write_all(&[1; 8]);
    buffer.write_all(&[2]);
    assert!(buffer.exceeded);
    assert_eq!(&*buffer, &[1; 8]);
    let mut buffer = Buffer::with_capacity(0);
    assert!(buffer.reserve(usize::MAX, 2).is_err());
    assert!(buffer.is_empty());
}

#[test]
fn oversized_source_is_rejected_before_a_remote_read() {
    let mut buffer = Buffer::with_capacity(0);
    buffer.limit = 10;
    buffer.write_all(&[1; 4]);
    assert!(buffer.output_range(7).is_err());
    assert_eq!(buffer.len(), 4);
    assert!(buffer.exceeded);
}

#[cfg(target_os = "linux")]
#[test]
fn coalesced_stack_only_consumes_its_readable_prefix() {
    let mut buffer = Buffer::with_capacity(0);
    buffer.limit = 2048;
    let bytes = buffer
        .read_stack(usize::MAX, |offset, dst| {
            assert_eq!(offset, 0);
            assert_eq!(dst.len(), 2048);
            dst[..4].copy_from_slice(b"data");
            Ok(4)
        })
        .unwrap();
    assert_eq!(bytes, b"data");
    assert!(!buffer.exceeded);
}
