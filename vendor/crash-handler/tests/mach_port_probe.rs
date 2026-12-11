// SPDX-License-Identifier: MIT OR Apache-2.0
// The port enumeration and crash callback come from this release's foreign_task test.
#![cfg(target_os = "macos")]
use crash_handler as ch;
use std::sync::atomic::{AtomicBool, Ordering};

pub fn install(invoked: &'static AtomicBool) -> ch::CrashHandler {
    // SAFETY: the callback only records an atomic flag.
    unsafe {
        ch::CrashHandler::attach(ch::make_crash_event(move |_cc: &ch::CrashContext| {
            invoked.store(true, Ordering::SeqCst);
            ch::CrashEventResult::Handled(false)
        }))
        .unwrap()
    }
}

/// Counts the dead names in this task's port space
pub fn port_counts() -> (usize, usize) {
    use mach2::{
        kern_return::{KERN_SUCCESS, kern_return_t},
        mach_types::task_t,
        message::mach_msg_type_number_t,
        port::{MACH_PORT_RIGHT_DEAD_NAME, mach_port_name_t, mach_port_type_t},
        traps::mach_task_self,
        vm::mach_vm_deallocate,
    };

    /// `MACH_PORT_TYPE(MACH_PORT_RIGHT_DEAD_NAME)` from `<mach/port.h>`
    const MACH_PORT_TYPE_DEAD_NAME: mach_port_type_t = 1 << (MACH_PORT_RIGHT_DEAD_NAME + 16);

    unsafe extern "C" {
        /// Returns the names and types of all rights in the task's port space,
        /// in arrays allocated in the task that must be deallocated by the caller
        fn mach_port_names(
            task: task_t,
            names: *mut *mut mach_port_name_t,
            names_count: *mut mach_msg_type_number_t,
            types: *mut *mut mach_port_type_t,
            types_count: *mut mach_msg_type_number_t,
        ) -> kern_return_t;
    }

    // SAFETY: syscalls
    unsafe {
        let mut names = std::ptr::null_mut();
        let mut names_count = 0;
        let mut types = std::ptr::null_mut();
        let mut types_count = 0;

        assert_eq!(
            mach_port_names(
                mach_task_self(),
                &mut names,
                &mut names_count,
                &mut types,
                &mut types_count,
            ),
            KERN_SUCCESS
        );

        let dead = std::slice::from_raw_parts(types, types_count as usize)
            .iter()
            .filter(|ty| **ty & MACH_PORT_TYPE_DEAD_NAME != 0)
            .count();

        mach_vm_deallocate(
            mach_task_self(),
            names as _,
            (names_count as usize * size_of::<mach_port_name_t>()) as _,
        );
        mach_vm_deallocate(
            mach_task_self(),
            types as _,
            (types_count as usize * size_of::<mach_port_type_t>()) as _,
        );

        (names_count as usize, dead)
    }
}
