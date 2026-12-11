// SPDX-License-Identifier: MIT
use oxreact_native::crash;
use std::{ffi::CStr, process};

/// Register process-wide V8 CHECK failures during platform initialization.
pub fn install_fatal_handler() {
    v8::V8::set_fatal_error_handler(|file: &str, line, message: &str| {
        if let Some(reports) = crash::current() {
            let _ = reports.record("v8-fatal", message, Some(&format!("{file}:{line}")));
        }
        eprintln!("V8 fatal error at {file}:{line}: {message}");
        process::abort();
    });
}

pub(crate) fn new_isolate(params: v8::CreateParams) -> v8::OwnedIsolate {
    let mut isolate = v8::Isolate::new(params);
    isolate.set_oom_error_handler(oom);
    isolate
}

extern "C" fn oom(location: *const std::ffi::c_char, details: &v8::OomDetails) {
    let location = if location.is_null() {
        None
    } else {
        // SAFETY: V8 supplies a NUL-terminated C string for the duration of its OOM callback.
        unsafe { CStr::from_ptr(location) }.to_str().ok()
    };
    let message = if details.is_heap_oom {
        "V8 JavaScript heap out of memory"
    } else {
        "V8 process out of memory"
    };
    if let Some(reports) = crash::current() {
        let _ = reports.record("v8-oom", message, location);
    }
    eprintln!("{message}");
    process::abort();
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exhausted_isolate_leaves_a_local_report() {
        const CHILD: &str = "OXREACT_OOM_TEST_DIRECTORY";
        if let Some(dir) = std::env::var_os(CHILD) {
            crash::configure(crash::CrashReports::new(
                Some(dir.into()),
                crash::CrashApp {
                    name: "oom".into(),
                    identifier: "test.oom".into(),
                    version: None,
                },
                std::time::Instant::now(),
            ));
            crate::initialize_test_v8();
            let mut isolate = new_isolate(v8::CreateParams::default().heap_limits(0, 16 << 20));
            v8::scope!(let scope,&mut isolate);
            let context = v8::Context::new(scope, Default::default());
            let scope = &mut v8::ContextScope::new(scope, context);
            let source = v8::String::new(
                scope,
                "const hold = []; for (;;) hold.push(new Array(8192).fill(42));",
            )
            .unwrap();
            let _ = v8::Script::compile(scope, source, None).unwrap().run(scope);
            panic!("heap limit failed");
        }
        let dir = tempfile::tempdir().unwrap();
        let mut child = process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "crash::tests::exhausted_isolate_leaves_a_local_report",
            ])
            .current_dir(dir.path())
            .env(CHILD, dir.path())
            .spawn()
            .unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        let status = loop {
            if let Some(status) = child.try_wait().unwrap() {
                break status;
            }
            if std::time::Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                panic!("V8 OOM deadline");
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        };
        assert!(!status.success());
        #[cfg(unix)]
        {
            use std::os::unix::process::ExitStatusExt;
            assert_eq!(status.signal(), Some(6));
        }
        let store = crash::CrashReports::new(
            Some(dir.path().into()),
            crash::CrashApp {
                name: String::new(),
                identifier: String::new(),
                version: None,
            },
            std::time::Instant::now(),
        );
        let reports = store.pending().unwrap();
        assert_eq!(reports.len(), 1);
        assert_eq!(reports[0].kind, "v8-oom");
    }
}
