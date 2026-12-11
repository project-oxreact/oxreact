// SPDX-License-Identifier: MIT
//! The crashing process only hands the OS context to its already connected monitor.

pub(super) struct Event(pub minidumper::Client);

// SAFETY: The client and connection are constructed before handler installation.
// On Linux request_dump sends the borrowed context with stack I/O vectors and
// waits for a fixed-size acknowledgement with a kernel timeout. It does not allocate or acquire an
// app lock. The monitor owns all file, symbol and report work. On macOS the
// crash handler suspends the other threads and sends the context via Mach IPC.
#[allow(unsafe_code)]
unsafe impl crash_handler::CrashEvent for Event {
    fn on_crash(&self, context: &crash_handler::CrashContext) -> crash_handler::CrashEventResult {
        crash_handler::CrashEventResult::Handled(self.0.request_dump(context).is_ok())
    }
}
