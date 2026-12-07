// SPDX-License-Identifier: MIT
//! V2 keeps the v1 header and index layout. Between index and string pool
//! are two little-endian CRC32s (metadata excluding its own CRC, data
//! including alignment padding) followed by one SHA-256 per index record.
use super::{PACK_DATA_ALIGN, PACK_ENTRY_SIZE, PACK_HEADER_SIZE, PackHeader};

pub const MAGIC: [u8; 8] = *b"SQPK\x00\x02\x00\x00";
pub const CAPABILITY: &[u8; 8] = b"SQPKv2OK";
pub const DIGEST_SIZE: usize = 32;
pub const CRC_FIELDS: usize = 8;

#[derive(Clone, Copy, Debug)]
pub struct Checksums<'a> {
    pub data_crc: u32,
    pub digests: &'a [[u8; DIGEST_SIZE]],
}

pub fn index_end(count: u32) -> Option<usize> {
    (count as usize)
        .checked_mul(PACK_ENTRY_SIZE)?
        .checked_add(PACK_HEADER_SIZE)
}

pub fn pool_start(count: u32) -> Option<usize> {
    index_end(count)?
        .checked_add(CRC_FIELDS)?
        .checked_add((count as usize).checked_mul(DIGEST_SIZE)?)
}

/// Establish the exact metadata extent before the reader allocates it.
pub fn metadata_size(header: &PackHeader) -> Result<usize, &'static str> {
    let pool = pool_start(header.entry_count).ok_or("v2 digest table length")?;
    let end = pool
        .checked_add(header.strings_len as usize)
        .and_then(|end| end.checked_next_multiple_of(PACK_DATA_ALIGN))
        .ok_or("v2 metadata size")?;
    if pool != header.strings_offset as usize || end != header.data_offset as usize {
        return Err("v2 metadata layout");
    }
    Ok(end)
}

pub fn metadata_crc(metadata: &[u8], field: usize) -> u32 {
    let mut crc = crc32fast::Hasher::new();
    crc.update(&metadata[..field]);
    crc.update(&metadata[field + 4..]);
    crc.finalize()
}

pub fn checksums<'a>(
    header: &PackHeader,
    metadata: &'a [u8],
) -> Result<Checksums<'a>, &'static str> {
    let start = index_end(header.entry_count).ok_or("v2 index length")?;
    let end = pool_start(header.entry_count).ok_or("v2 digest table length")?;
    if metadata.len() != metadata_size(header)? {
        return Err("v2 metadata layout");
    }
    let table = metadata.get(start..end).ok_or("v2 digest table range")?;
    let stored = u32::from_le_bytes(table[..4].try_into().unwrap());
    if stored != metadata_crc(metadata, start) {
        return Err("v2 metadata CRC32");
    }
    Ok(Checksums {
        data_crc: u32::from_le_bytes(table[4..8].try_into().unwrap()),
        digests: table[CRC_FIELDS..].as_chunks().0,
    })
}

pub fn combined_crc(metadata: &[u8], data_crc: u32, data_len: u64) -> u32 {
    let mut crc = crc32fast::Hasher::new();
    crc.update(metadata);
    crc.combine(&crc32fast::Hasher::new_with_initial_len(data_crc, data_len));
    crc.finalize()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_crc_matches_the_bytes_including_empty_payloads() {
        for data in [b"".as_slice(), b"packed data\0\0"] {
            let prefix = b"metadata";
            assert_eq!(
                combined_crc(prefix, crc32fast::hash(data), data.len() as u64),
                crc32fast::hash(&[prefix.as_slice(), data].concat())
            );
        }
    }
}
