// SPDX-License-Identifier: MIT
//! Locate an appended pack at physical EOF or immediately before a final PE
//! attribute certificate table. Signature trust belongs to the OS verifier.
use std::io::{self, Read, Seek, SeekFrom};

use super::{PACK_HEADER_SIZE, PackTrailer, TRAILER_SIZE};

/// Locate without taking ownership of the file or changing a shared cursor.
/// All reads are bounded by the supplied physical file length. The caller
/// must check the CRC before using the payload.
pub fn locate_at(
    len: u64,
    mut read: impl FnMut(u64, &mut [u8]) -> io::Result<()>,
) -> io::Result<Option<PackTrailer>> {
    if len < TRAILER_SIZE as u64 {
        return Ok(None);
    }
    let mut magic = [0; 2];
    read(0, &mut magic)?;
    let mut end = len;
    let mut image_end = 0;
    if &magic == b"MZ" && len >= 64 {
        match pe_overlay(len, &mut read)? {
            Overlay::Signed { start, certificate } => {
                end = certificate;
                image_end = start;
            }
            Overlay::Unsigned => {}
            Overlay::Invalid => return Ok(None),
        }
    }
    let max_padding = if end < len { 7 } else { 0 };
    let window_len = (end.min(TRAILER_SIZE as u64 + max_padding)) as usize;
    let mut window = [0; TRAILER_SIZE + 7];
    read(end - window_len as u64, &mut window[..window_len])?;
    for padding in 0..=max_padding as usize {
        let Some(stop) = window_len.checked_sub(padding) else {
            break;
        };
        let Some(start) = stop.checked_sub(TRAILER_SIZE) else {
            break;
        };
        if window[stop..window_len].iter().any(|b| *b != 0) {
            break;
        }
        let Ok(trailer) = PackTrailer::decode(window[start..stop].try_into().unwrap()) else {
            continue;
        };
        let trailer_pos = end - window_len as u64 + start as u64;
        if trailer.pack_offset >= image_end
            && trailer.pack_len >= PACK_HEADER_SIZE as u32
            && trailer.pack_offset.checked_add(u64::from(trailer.pack_len)) == Some(trailer_pos)
        {
            return Ok(Some(trailer));
        }
    }
    Ok(None)
}

pub fn locate(reader: &mut (impl Read + Seek), len: u64) -> io::Result<Option<PackTrailer>> {
    locate_at(len, |pos, bytes| {
        reader.seek(SeekFrom::Start(pos))?;
        reader.read_exact(bytes)
    })
}

enum Overlay {
    Unsigned,
    Invalid,
    Signed { start: u64, certificate: u64 },
}

fn word(bytes: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes(bytes[offset..offset + 2].try_into().unwrap())
}
fn dword(bytes: &[u8], offset: usize) -> u64 {
    u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap()).into()
}

fn pe_overlay(
    len: u64,
    read: &mut impl FnMut(u64, &mut [u8]) -> io::Result<()>,
) -> io::Result<Overlay> {
    let mut pointer = [0; 4];
    read(0x3c, &mut pointer)?;
    let pe = dword(&pointer, 0);
    let mut coff = [0; 24];
    if pe + 24 > len {
        return Ok(Overlay::Unsigned);
    }
    read(pe, &mut coff)?;
    if &coff[..4] != b"PE\0\0" {
        return Ok(Overlay::Unsigned);
    }
    let sections = u64::from(word(&coff, 6));
    let opt = pe + 24;
    let opt_len = u64::from(word(&coff, 20));
    if opt_len < 2 || opt + opt_len > len {
        return Ok(Overlay::Invalid);
    }
    let mut magic = [0; 2];
    read(opt, &mut magic)?;
    // NumberOfRvaAndSizes precedes the first data directory. Security is
    // directory index four, and its address is a file offset rather than RVA.
    let count = match word(&magic, 0) {
        0x10b => 92,
        0x20b => 108,
        _ => return Ok(Overlay::Invalid),
    };
    if opt_len < count + 4 {
        return Ok(Overlay::Invalid);
    }
    read(opt + count, &mut pointer)?;
    let directories = dword(&pointer, 0);
    if count + 4 + directories * 8 > opt_len {
        return Ok(Overlay::Invalid);
    }
    if directories < 5 {
        return Ok(Overlay::Unsigned);
    }
    let entry = count + 4 + 4 * 8;
    let mut security = [0; 8];
    read(opt + entry, &mut security)?;
    let cert = dword(&security, 0);
    let size = dword(&security, 4);
    if cert == 0 && size == 0 {
        return Ok(Overlay::Unsigned);
    }
    let table = opt + opt_len;
    let mut image_end = table + sections * 40;
    if sections == 0
        || cert < image_end
        || !cert.is_multiple_of(8)
        || size < 8
        || !size.is_multiple_of(8)
        || cert + size != len
    {
        return Ok(Overlay::Invalid);
    }
    read(opt + 60, &mut pointer)?;
    image_end = image_end.max(dword(&pointer, 0)); // SizeOfHeaders
    for i in 0..sections {
        let mut section = [0; 8];
        read(table + i * 40 + 16, &mut section)?;
        let raw_size = dword(&section, 0);
        if raw_size > 0 {
            image_end = image_end.max(dword(&section, 4) + raw_size);
        }
    }
    if image_end > cert {
        return Ok(Overlay::Invalid);
    }
    let mut pos = cert;
    while pos < len {
        let mut header = [0; 8];
        read(pos, &mut header)?;
        let length = dword(&header, 0);
        if length <= 8 || !matches!(word(&header, 4), 0x100 | 0x200) || word(&header, 6) == 0 {
            return Ok(Overlay::Invalid);
        }
        pos += length.next_multiple_of(8);
        if pos > len {
            return Ok(Overlay::Invalid);
        }
    }
    Ok(Overlay::Signed {
        start: image_end,
        certificate: cert,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn image(payload: usize, padding: usize) -> (Vec<u8>, usize, PackTrailer) {
        let trailer = PackTrailer {
            pack_offset: 4096,
            pack_len: payload as u32,
            pack_crc32: 1,
        };
        let mut bytes = vec![0; 4096 + payload];
        bytes[..2].copy_from_slice(b"MZ");
        bytes[60] = 64;
        bytes[64..68].copy_from_slice(b"PE\0\0");
        bytes[70] = 1;
        bytes[84] = 240;
        bytes[88..90].copy_from_slice(&0x20bu16.to_le_bytes());
        bytes[88 + 108] = 16;
        bytes.extend(trailer.encode());
        bytes.resize(bytes.len() + padding, 0);
        let cert = bytes.len();
        bytes[88 + 144..88 + 148].copy_from_slice(&(cert as u32).to_le_bytes());
        bytes[88 + 148] = 32;
        for _ in 0..2 {
            bytes.extend(16u32.to_le_bytes());
            bytes.extend(0x200u16.to_le_bytes());
            bytes.extend(2u16.to_le_bytes());
            bytes.extend([0xab; 8]);
        }
        (bytes, cert, trailer)
    }

    fn find(bytes: &[u8]) -> Option<PackTrailer> {
        locate(&mut Cursor::new(bytes), bytes.len() as u64).unwrap()
    }

    #[test]
    fn reads_before_a_final_certificate_table_with_zero_to_seven_padding_bytes() {
        for padding in 0..8 {
            let (bytes, _, trailer) = image(256 - padding, padding);
            assert_eq!(find(&bytes), Some(trailer));
            let mut bad = bytes.clone();
            bad.pop();
            assert_eq!(find(&bad), None);
        }
    }

    #[test]
    fn rejects_bad_certificate_extents_padding_and_overlapping_sections() {
        let (bytes, cert, _) = image(255, 1);
        for (offset, value) in [(cert, 1), (cert + 16, 100), (cert - 1, 1), (88 + 144, 1)] {
            let mut bad = bytes.clone();
            bad[offset] = value;
            assert_eq!(find(&bad), None, "offset {offset}");
        }
        let mut bad = bytes;
        let section = 88 + 240;
        bad[section + 16..section + 20].copy_from_slice(&4100u32.to_le_bytes());
        assert_eq!(find(&bad), None);
    }
}
