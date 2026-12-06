// SPDX-License-Identifier: MIT
//! Gives memory that glibc's allocator has freed but kept back to the system.
//!
//! The runtime's peak resident memory is dominated by memory that was freed and
//! never returned. A GPU driver compiling shaders, V8 and the layout threads
//! each allocate from their own malloc arena, and a freed block in the middle
//! of an arena stays resident. After an empty driver shader cache the arenas
//! held about 190 MiB of free memory three seconds after launch; on a warm
//! cache they held 10 to 50 MiB at the peak. `malloc_trim` returns those pages,
//! and a cap on the number of arenas keeps threads from fragmenting more of
//! them.
//!
//! Only glibc has these calls. On every other target [`SUPPORTED`] is false,
//! [`configure_arenas`] does nothing and [`release_free_memory`] reports that it
//! released nothing, so the rest of the host does not care.

#![allow(unsafe_code)]

use std::time::{Duration, Instant};

/// Whether this target's allocator can give freed memory back on request.
pub(crate) const SUPPORTED: bool = cfg!(all(target_os = "linux", target_env = "gnu"));

/// Arenas glibc may create. Its default is eight per core, so a 20-thread
/// machine can end up with 160; the runtime's busy allocators are the document
/// thread, the render thread, the layout pool and the driver's compiler threads.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
const ARENA_MAX: i32 = 4;

/// No input for this long before the allocator is trimmed.
const IDLE: Duration = Duration::from_secs(1);
/// Least time between two trims.
const MIN_INTERVAL: Duration = Duration::from_secs(2);

#[cfg(all(target_os = "linux", target_env = "gnu"))]
mod glibc {
    use std::ffi::c_int;

    /// `M_ARENA_MAX` from `<malloc.h>`.
    pub(super) const M_ARENA_MAX: c_int = -8;

    // SAFETY: these are glibc's own declarations from `<malloc.h>`; the
    // signatures match, and both symbols exist in every glibc that std links.
    unsafe extern "C" {
        pub(super) fn mallopt(param: c_int, value: c_int) -> c_int;
        pub(super) fn malloc_trim(pad: usize) -> c_int;
    }
}

/// Whether the user already chose an arena limit, with `MALLOC_ARENA_MAX` or a
/// `glibc.malloc.arena_max` entry in `GLIBC_TUNABLES`.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
fn arena_limit_chosen(
    arena_max: Option<&std::ffi::OsStr>,
    tunables: Option<&std::ffi::OsStr>,
) -> bool {
    arena_max.is_some()
        || tunables.is_some_and(|tunables| {
            tunables
                .to_string_lossy()
                .split(':')
                .any(|entry| entry.split('=').next() == Some("glibc.malloc.arena_max"))
        })
}

/// Caps the number of malloc arenas, unless the user already chose a limit with
/// `MALLOC_ARENA_MAX` or `GLIBC_TUNABLES`. Call before the runtime starts its
/// threads.
pub(crate) fn configure_arenas() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    if !arena_limit_chosen(
        std::env::var_os("MALLOC_ARENA_MAX").as_deref(),
        std::env::var_os("GLIBC_TUNABLES").as_deref(),
    ) {
        // SAFETY: `mallopt` only changes allocator tunables. It is
        // thread-safe, takes plain integers and cannot invalidate any
        // allocation; a rejected value is reported through the return value.
        let _accepted = unsafe { glibc::mallopt(glibc::M_ARENA_MAX, ARENA_MAX) };
    }
}

/// Returns freed memory in every arena to the system. Reports whether any pages
/// were released (always false where [`SUPPORTED`] is false).
pub(crate) fn release_free_memory() -> bool {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    {
        // SAFETY: `malloc_trim` is thread-safe: it takes each arena's lock in
        // turn and releases only whole pages inside free chunks, so no live
        // allocation changes. The argument is the pad to keep, 0 for none.
        unsafe { glibc::malloc_trim(0) != 0 }
    }
    #[cfg(not(all(target_os = "linux", target_env = "gnu")))]
    {
        false
    }
}

/// Decides when to trim: once the runtime has gone a second without input, has
/// done something since the last trim, and at least two seconds have passed
/// since that trim. A trim therefore never lands in the middle of typing, a
/// drag or a scroll, and an idle app is not trimmed again and again.
#[derive(Debug)]
pub(crate) struct Trimmer {
    last_input: Instant,
    last_trim: Option<Instant>,
    /// Something ran since the last trim, so there may be memory to return.
    dirty: bool,
    release: fn() -> bool,
}

impl Trimmer {
    pub(crate) fn new(now: Instant) -> Self {
        Self::with(now, release_free_memory)
    }

    fn with(now: Instant, release: fn() -> bool) -> Self {
        Self {
            last_input: now,
            last_trim: None,
            dirty: SUPPORTED,
            release,
        }
    }

    /// Input from the user: a trim waits for it to stop.
    pub(crate) fn input(&mut self, now: Instant) {
        self.last_input = now;
        self.dirty = SUPPORTED;
    }

    /// Anything else the event loop handled (frames, tasks, messages).
    pub(crate) fn activity(&mut self) {
        self.dirty = SUPPORTED;
    }

    /// Trims if due. Returns when to wake up for the next trim, or `None` when
    /// there is nothing to wait for.
    pub(crate) fn poll(&mut self, now: Instant) -> Option<Instant> {
        if !self.dirty {
            return None;
        }
        let mut due = self.last_input + IDLE;
        if let Some(last) = self.last_trim {
            due = due.max(last + MIN_INTERVAL);
        }
        if now < due {
            return Some(due);
        }
        (self.release)();
        self.last_trim = Some(now);
        self.dirty = false;
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn secs(start: Instant, s: u64) -> Instant {
        start + Duration::from_secs(s)
    }

    #[test]
    fn releasing_is_a_no_op_off_glibc() {
        configure_arenas();
        if !SUPPORTED {
            assert!(!release_free_memory());
            let start = Instant::now();
            let mut trimmer = Trimmer::new(start);
            trimmer.input(start);
            trimmer.activity();
            assert_eq!(trimmer.poll(secs(start, 60)), None);
        }
    }

    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    #[test]
    fn a_user_chosen_arena_limit_is_left_alone() {
        use std::ffi::OsStr;
        assert!(!arena_limit_chosen(None, None));
        assert!(arena_limit_chosen(Some(OsStr::new("2")), None));
        assert!(arena_limit_chosen(
            None,
            Some(OsStr::new(
                "glibc.malloc.tcache_count=0:glibc.malloc.arena_max=2"
            ))
        ));
        assert!(!arena_limit_chosen(
            None,
            Some(OsStr::new(
                "glibc.malloc.arena_test=2:glibc.malloc.tcache_count=0"
            ))
        ));
    }

    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    #[test]
    fn glibc_gives_back_a_freed_block() {
        // A large allocation is mmapped and returned directly, so churn many
        // small ones, free every other one and check the call runs and reports.
        let blocks: Vec<Vec<u8>> = (0..20_000).map(|i| vec![i as u8; 4096]).collect();
        let kept: Vec<_> = blocks.into_iter().step_by(2).collect();
        assert!(release_free_memory());
        drop(kept);
    }

    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    #[test]
    fn waits_for_input_to_stop_and_spaces_trims() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        static RELEASES: AtomicUsize = AtomicUsize::new(0);

        fn counted() -> bool {
            RELEASES.fetch_add(1, Ordering::SeqCst);
            true
        }

        let before = RELEASES.load(Ordering::SeqCst);
        let start = Instant::now();
        let mut trimmer = Trimmer::with(start, counted);
        // Input at 0.5 s pushes the first trim to 1.5 s.
        trimmer.input(start + Duration::from_millis(500));
        assert_eq!(
            trimmer.poll(secs(start, 1)),
            Some(start + Duration::from_millis(1500))
        );
        assert_eq!(RELEASES.load(Ordering::SeqCst), before);
        assert_eq!(trimmer.poll(start + Duration::from_millis(1500)), None);
        assert_eq!(RELEASES.load(Ordering::SeqCst), before + 1);
        // Nothing happened since: no wake-up and no second trim.
        assert_eq!(trimmer.poll(secs(start, 30)), None);
        assert_eq!(RELEASES.load(Ordering::SeqCst), before + 1);
        // Activity at 10 s with no input trims once it is a second since input
        // and two since the last trim; both already hold.
        trimmer.activity();
        assert_eq!(trimmer.poll(secs(start, 10)), None);
        assert_eq!(RELEASES.load(Ordering::SeqCst), before + 2);
        // Activity right after a trim waits out the two-second spacing.
        trimmer.activity();
        assert_eq!(trimmer.poll(secs(start, 11)), Some(secs(start, 12)));
        assert_eq!(RELEASES.load(Ordering::SeqCst), before + 2);
    }
}
