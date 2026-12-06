// SPDX-License-Identifier: MIT
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{self, BufReader, Read};
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Component, Path, PathBuf};

use backhand::{FilesystemReader, InnerNode, Node, SquashfsFileReader};

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

/// Type-2 images place SquashFS immediately after the launcher's ELF section table.
pub fn offset(file: &mut File) -> Result<u64> {
    let mut header = [0; 64];
    file.read_exact(&mut header)?;
    if &header[..6] != b"\x7fELF\x02\x01" || &header[8..11] != b"AI\x02" {
        return Err("expected a little-endian ELF64 type-2 AppImage".into());
    }
    let table = u64::from_le_bytes(header[40..48].try_into()?);
    let entry = u16::from_le_bytes(header[58..60].try_into()?);
    let count = u16::from_le_bytes(header[60..62].try_into()?);
    let end = table.checked_add(u64::from(entry) * u64::from(count));
    if table < 64 || count == 0 || entry != 64 {
        return Err("invalid launcher section table".into());
    }
    end.filter(|n| *n < file.metadata().map_or(0, |m| m.len()))
        .ok_or_else(|| "missing SquashFS payload".into())
}

pub struct Image {
    pub fs: FilesystemReader<'static>,
    pub nodes: Vec<Node<SquashfsFileReader>>,
    pub paths: HashMap<PathBuf, u64>,
}

impl Image {
    pub fn open() -> Result<Self> {
        // This handle still names the running image after an updater renames a replacement.
        let mut file = File::open("/proc/self/exe")?;
        let start = offset(&mut file)?;
        let fs = FilesystemReader::from_reader_with_offset(BufReader::new(file), start)?;
        let nodes: Vec<_> = fs.files().cloned().collect();
        let mut paths = HashMap::new();
        for (index, node) in nodes.iter().enumerate() {
            let path = &node.fullpath;
            let relative = path.strip_prefix("/")?;
            if !relative
                .components()
                .all(|c| matches!(c, Component::Normal(_)))
                || paths.insert(path.clone(), index as u64 + 1).is_some()
            {
                return Err("invalid or duplicate AppDir path".into());
            }
        }
        if paths.get(Path::new("/")) != Some(&1) {
            return Err("missing AppDir root".into());
        }
        for node in &nodes {
            if let Some(parent) = node.fullpath.parent() {
                let index = *paths.get(parent).ok_or("missing AppDir directory")? as usize;
                if !matches!(nodes[index - 1].inner, InnerNode::Dir(_)) {
                    return Err("invalid AppDir parent".into());
                }
            }
            match &node.inner {
                InnerNode::Dir(_) | InnerNode::File(_) => {}
                InnerNode::Symlink(link) => {
                    if !link
                        .link
                        .components()
                        .all(|c| matches!(c, Component::Normal(_)))
                    {
                        return Err("invalid AppDir link target".into());
                    }
                    let target = node
                        .fullpath
                        .parent()
                        .ok_or("invalid root link")?
                        .join(&link.link);
                    let index = *paths.get(&target).ok_or("missing AppDir link target")? as usize;
                    if !matches!(nodes[index - 1].inner, InnerNode::File(_)) {
                        return Err("AppDir links must point to files".into());
                    }
                }
                _ => return Err("unsupported AppDir entry".into()),
            }
        }
        Ok(Self { fs, nodes, paths })
    }

    /// The caller creates an empty, private root. Parents are real directories,
    /// all file creation is exclusive, and links are materialized last.
    pub fn extract(&self, root: &Path) -> Result<()> {
        for node in self.nodes.iter().skip(1) {
            let path = root.join(node.fullpath.strip_prefix("/")?);
            match &node.inner {
                InnerNode::Dir(_) => fs::create_dir(&path)?,
                InnerNode::File(file) => {
                    let mut output = File::create_new(&path)?;
                    let bytes = io::copy(&mut self.fs.file(file).reader(), &mut output)?;
                    if bytes != file.file_len() as u64 {
                        return Err("truncated AppDir file".into());
                    }
                    output.set_permissions(fs::Permissions::from_mode(
                        u32::from(node.header.permissions) & 0o755,
                    ))?;
                }
                _ => {}
            }
        }
        for node in &self.nodes {
            if let InnerNode::Symlink(link) = &node.inner {
                symlink(&link.link, root.join(node.fullpath.strip_prefix("/")?))?;
            }
        }
        Ok(())
    }
}
