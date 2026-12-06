// SPDX-License-Identifier: MIT

pub(crate) mod activation;
#[cfg(any(target_os = "linux", windows))]
pub(crate) mod instance;
pub(crate) mod launches;
