// SPDX-License-Identifier: MIT
#[cfg(target_os = "linux")]
mod cache;
#[cfg(target_os = "linux")]
mod image;
#[cfg(target_os = "linux")]
mod launch;
#[cfg(target_os = "linux")]
mod mount;

fn main() {
    #[cfg(target_os = "linux")]
    if let Err(error) = launch::run() {
        eprintln!("AppImage: {error}");
        std::process::exit(1);
    }
    #[cfg(not(target_os = "linux"))]
    {
        eprintln!("The AppImage launcher requires Linux");
        std::process::exit(1);
    }
}
