// SPDX-License-Identifier: MIT

use std::sync::OnceLock;

use tokio::runtime::{Builder, Handle, Runtime};

/// The process-wide I/O pool for native commands and the network transport.
pub fn shared_runtime() -> Option<Handle> {
    static IO: OnceLock<Option<Runtime>> = OnceLock::new();
    IO.get_or_init(|| {
        Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("oxreact-net")
            .enable_all()
            .build()
            .ok()
    })
    .as_ref()
    .map(|runtime| runtime.handle().clone())
}
