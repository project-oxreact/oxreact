// SPDX-License-Identifier: MIT
use std::ffi::OsStr;
use std::io::{Read, Seek, SeekFrom};
use std::os::unix::ffi::OsStrExt;
use std::time::{Duration, UNIX_EPOCH};

use backhand::{InnerNode, Node, SquashfsFileReader};
use fuser::{
    FileAttr, FileType, Filesystem, ReplyAttr, ReplyData, ReplyDirectory, ReplyEntry, Request,
};
use rustix::io::Errno;

use crate::image::Image;

impl Image {
    fn node(&self, ino: u64) -> Option<&Node<SquashfsFileReader>> {
        self.nodes.get(usize::try_from(ino.checked_sub(1)?).ok()?)
    }

    fn attr(&self, ino: u64) -> Option<FileAttr> {
        let node = self.node(ino)?;
        let (kind, size) = match &node.inner {
            InnerNode::File(file) => (FileType::RegularFile, file.file_len()),
            InnerNode::Symlink(link) => (FileType::Symlink, link.link.as_os_str().as_bytes().len()),
            InnerNode::Dir(_) => (FileType::Directory, 0),
            _ => return None,
        };
        Some(FileAttr {
            ino,
            size: size as u64,
            blocks: (size as u64).div_ceil(512),
            atime: UNIX_EPOCH,
            mtime: UNIX_EPOCH,
            ctime: UNIX_EPOCH,
            crtime: UNIX_EPOCH,
            kind,
            perm: if ino == 1 {
                0o700
            } else {
                node.header.permissions & 0o755
            },
            nlink: 1,
            uid: rustix::process::getuid().as_raw(),
            gid: rustix::process::getgid().as_raw(),
            rdev: 0,
            blksize: 131072,
            flags: 0,
        })
    }
}

const TTL: Duration = Duration::from_secs(3600);

impl Filesystem for Image {
    fn lookup(&mut self, _: &Request<'_>, parent: u64, name: &OsStr, reply: ReplyEntry) {
        let attr = self
            .node(parent)
            .and_then(|dir| self.paths.get(&dir.fullpath.join(name)))
            .and_then(|ino| self.attr(*ino));
        match attr {
            Some(attr) => reply.entry(&TTL, &attr, 0),
            None => reply.error(Errno::NOENT.raw_os_error()),
        }
    }

    fn getattr(&mut self, _: &Request<'_>, ino: u64, _: Option<u64>, reply: ReplyAttr) {
        match self.attr(ino) {
            Some(attr) => reply.attr(&TTL, &attr),
            None => reply.error(Errno::NOENT.raw_os_error()),
        }
    }

    fn readlink(&mut self, _: &Request<'_>, ino: u64, reply: ReplyData) {
        match self.node(ino).map(|n| &n.inner) {
            Some(InnerNode::Symlink(link)) => reply.data(link.link.as_os_str().as_bytes()),
            _ => reply.error(Errno::INVAL.raw_os_error()),
        }
    }

    fn readdir(&mut self, _: &Request<'_>, ino: u64, _: u64, off: i64, mut reply: ReplyDirectory) {
        let Some(node) = self.node(ino) else {
            return reply.error(Errno::NOENT.raw_os_error());
        };
        let dir = &node.fullpath;
        let parent = dir
            .parent()
            .and_then(|p| self.paths.get(p))
            .copied()
            .unwrap_or(1);
        let prefix = [
            (ino, FileType::Directory, OsStr::new(".")),
            (parent, FileType::Directory, OsStr::new("..")),
        ];
        let children = self
            .nodes
            .iter()
            .enumerate()
            .filter(|(_, n)| n.fullpath.parent() == Some(dir.as_path()))
            .map(|(i, n)| {
                (
                    i as u64 + 1,
                    self.attr(i as u64 + 1).unwrap().kind,
                    n.fullpath.file_name().unwrap(),
                )
            });
        for (i, (child, kind, name)) in prefix
            .into_iter()
            .chain(children)
            .enumerate()
            .skip(off as usize)
        {
            if reply.add(child, i as i64 + 1, kind, name) {
                break;
            }
        }
        reply.ok();
    }

    fn read(
        &mut self,
        _: &Request<'_>,
        ino: u64,
        _: u64,
        off: i64,
        size: u32,
        _: i32,
        _: Option<u64>,
        reply: ReplyData,
    ) {
        let Some(InnerNode::File(file)) = self.node(ino).map(|n| &n.inner) else {
            return reply.error(Errno::INVAL.raw_os_error());
        };
        let Ok(pos) = usize::try_from(off) else {
            return reply.error(Errno::INVAL.raw_os_error());
        };
        let len = file.file_len().saturating_sub(pos).min(size as usize);
        let mut buf = vec![0; len];
        let file = self.fs.file(file);
        let mut reader = file.reader();
        match reader
            .seek(SeekFrom::Start(pos as u64))
            .and_then(|_| reader.read_exact(&mut buf))
        {
            Ok(()) => reply.data(&buf),
            Err(_) => reply.error(Errno::IO.raw_os_error()),
        }
    }
}
