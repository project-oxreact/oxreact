// SPDX-License-Identifier: MIT
use oxreact_assets::Pack;
use oxreact_types::pack::{
    PACK_DATA_ALIGN, PACK_ENTRY_DATA_ALIGN, PACK_ENTRY_SIZE, PACK_HEADER_SIZE, PackEntry,
    PackHeader, fnv1a_64,
};
use std::{collections::BTreeMap, io::Write};

pub type Files = BTreeMap<String, Vec<u8>>;

// A minimal standalone v1 pack lets negative tests deliberately encode
// inconsistent manifests without depending on the CLI's packaging checks.
pub fn pack(files: &Files) -> Pack {
    let mut index = Vec::new();
    let mut paths = Vec::new();
    let mut data = Vec::new();
    for (name, bytes) in files {
        data.resize(data.len().next_multiple_of(PACK_ENTRY_DATA_ALIGN), 0);
        index.extend(
            PackEntry {
                path_hash: fnv1a_64(name.as_bytes()),
                path_off: paths.len() as u32,
                path_len: name.len() as u16,
                mime_id: 0,
                data_off: data.len() as u32,
                data_len: bytes.len() as u32,
                mime_off: 0,
                mime_len: 0,
                entry_flags: 0,
            }
            .encode(),
        );
        paths.extend_from_slice(name.as_bytes());
        data.extend_from_slice(bytes);
    }
    let pool = PACK_HEADER_SIZE + PACK_ENTRY_SIZE * files.len();
    let start = (pool + paths.len()).next_multiple_of(PACK_DATA_ALIGN);
    let mut bytes = PackHeader {
        entry_count: files.len() as u32,
        index_offset: PACK_HEADER_SIZE as u32,
        strings_offset: pool as u32,
        strings_len: paths.len() as u32,
        data_offset: start as u32,
    }
    .encode()
    .to_vec();
    bytes.extend(index);
    bytes.extend(paths);
    bytes.resize(start, 0);
    bytes.extend(data);
    let mut file = tempfile::tempfile().unwrap();
    file.write_all(&bytes).unwrap();
    Pack::open(&file).unwrap()
}
