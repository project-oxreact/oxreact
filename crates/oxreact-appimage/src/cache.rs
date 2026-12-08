// SPDX-License-Identifier: MIT
use std::io;

struct Block {
    inode: u64,
    start: usize,
    bytes: Vec<u8>,
}

/// A private mount serves one immutable image. Index the last few inflated
/// blocks directly so unaligned loader reads can reuse their shared edges.
pub struct BlockCache {
    block_size: usize,
    slots: Vec<Option<Block>>,
}

impl BlockCache {
    pub fn new(block_size: usize) -> Self {
        let slots = (4 * 1024 * 1024 / block_size).clamp(1, 32);
        Self {
            block_size,
            slots: (0..slots).map(|_| None).collect(),
        }
    }

    pub fn read(
        &mut self,
        inode: u64,
        offset: usize,
        requested: usize,
        file_size: usize,
        mut fill: impl FnMut(usize, &mut [u8]) -> io::Result<()>,
    ) -> io::Result<Vec<u8>> {
        let len = requested.min(file_size.saturating_sub(offset));
        let mut data = Vec::with_capacity(len);
        while data.len() < len {
            let pos = offset + data.len();
            let number = pos / self.block_size;
            let start = number * self.block_size;
            let index = (inode as usize ^ number) % self.slots.len();
            let slot = &mut self.slots[index];
            let block = match slot {
                Some(block) if block.inode == inode && block.start == start => block,
                _ => {
                    let mut bytes = vec![0; self.block_size.min(file_size - start)];
                    fill(start, &mut bytes)?;
                    slot.insert(Block {
                        inode,
                        start,
                        bytes,
                    })
                }
            };
            let available = &block.bytes[pos - start..];
            let count = (len - data.len()).min(available.len());
            data.extend_from_slice(&available[..count]);
        }
        Ok(data)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overlapping_reads_share_inflated_blocks_and_stop_at_eof() {
        let mut cache = BlockCache::new(4);
        let input = b"0123456789";
        let mut reads = vec![];
        let mut fetch = |start, dst: &mut [u8]| {
            reads.push(start);
            dst.copy_from_slice(&input[start..start + dst.len()]);
            Ok(())
        };
        assert_eq!(cache.read(1, 2, 4, 10, &mut fetch).unwrap(), b"2345");
        assert_eq!(cache.read(1, 3, 20, 10, &mut fetch).unwrap(), b"3456789");
        assert!(
            cache
                .read(1, usize::MAX, 2, 10, &mut fetch)
                .unwrap()
                .is_empty()
        );
        assert_eq!(reads, [0, 4, 8]);
    }

    #[test]
    fn colliding_files_reload_and_a_failed_fill_can_be_retried() {
        let mut cache = BlockCache::new(4);
        for ino in [1, 33, 1] {
            let data = cache
                .read(ino, 0, 1, 1, |_, dst| {
                    dst[0] = ino as u8;
                    Ok(())
                })
                .unwrap();
            assert_eq!(data, [ino as u8]);
        }
        assert!(
            cache
                .read(33, 0, 1, 1, |_, _| Err(io::ErrorKind::UnexpectedEof.into()))
                .is_err()
        );
        assert_eq!(
            cache
                .read(33, 0, 1, 1, |_, dst| {
                    dst[0] = 99;
                    Ok(())
                })
                .unwrap(),
            [99]
        );
    }
}
