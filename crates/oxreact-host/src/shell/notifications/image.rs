// SPDX-License-Identifier: MIT
use super::AppInfo;
#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;
use std::{fs::OpenOptions, io::Cursor, path::PathBuf};

// The native attachment API requires a file URL. Only decode bounded images
// from the app pack, then hand the OS a private PNG until it accepts the request.
pub(super) struct Attachment(pub(super) PathBuf);
impl Drop for Attachment {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}
impl Attachment {
    pub(super) fn from_pack(app: &AppInfo, icon: Option<&str>) -> Option<Self> {
        use ring::rand::{SecureRandom, SystemRandom};
        let path = app.icon_path(icon)?;
        let asset = app.pack.entry(&path)?;
        let mut reader = image::ImageReader::new(Cursor::new(asset.bytes))
            .with_guessed_format()
            .ok()?;
        let mut limits = image::Limits::default();
        limits.max_image_width = Some(1024);
        limits.max_image_height = Some(1024);
        limits.max_alloc = Some(16 * 1024 * 1024);
        reader.limits(limits);
        let image = reader.decode().ok()?;
        let mut nonce = [0; 16];
        SystemRandom::new().fill(&mut nonce).ok()?;
        let path = std::env::temp_dir().join(format!(
            "oxreact-notification-{:032x}.png",
            u128::from_ne_bytes(nonce)
        ));
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        options.mode(0o600);
        let mut file = options.open(&path).ok()?;
        let attachment = Self(path);
        image.write_to(&mut file, image::ImageFormat::Png).ok()?;
        Some(attachment)
    }
}
