// SPDX-License-Identifier: MIT
//! Native calls, replies and events shared by the document and host.

pub use oxreact_native::bridge::*;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open_window_reply_accepts_the_host_window_id() {
        let reply: OpenWindowReply = Box::new(|result| {
            let id: crate::host::AppWindowId = result.unwrap();
            assert_eq!(id.to_string(), "1");
        });
        reply(Ok(oxreact_native::AppWindowId::PRIMARY));
    }
}
