// SPDX-License-Identifier: MIT
//! Only pack verification may run while the window thread sets up its GPU
//! and controls. Keep the renderer on that thread and reuse the document
//! thread for verification, including its normal stack and shutdown path.

use super::{Result, message};
use std::{sync::mpsc, thread};

type Worker = thread::JoinHandle<Result<()>>;

struct Pending<T> {
    ready: Option<mpsc::Sender<T>>,
    worker: Option<Worker>,
}

impl<T> Drop for Pending<T> {
    fn drop(&mut self) {
        // Initialization can return an error or unwind. Disconnect before
        // joining so even a worker that has finished verification can exit.
        drop(self.ready.take());
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

struct Notify<F: Fn()>(F);

impl<F: Fn()> Drop for Notify<F> {
    fn drop(&mut self) {
        (self.0)();
    }
}

pub(super) fn start<Verified, Local, Ready: Send + 'static>(
    verify: impl FnOnce() -> Result<Verified> + Send + 'static,
    initialize: impl FnOnce() -> Result<(Local, Ready)>,
    stopped: impl Fn() + Send + 'static,
    run: impl FnOnce(Verified, Ready) -> Result<()> + Send + 'static,
) -> Result<(Worker, Local)> {
    let (ready, setup) = mpsc::channel();
    let worker = thread::Builder::new()
        .name("compact-document".into())
        .stack_size(16 << 20)
        .spawn(move || {
            // Wake the event loop even on a verification error or panic.
            let _notify = Notify(stopped);
            let verified = verify();
            let Ok(settings) = setup.recv() else {
                return Ok(());
            };
            run(verified?, settings)
        })
        .map_err(message)?;
    let mut pending = Pending {
        ready: Some(ready),
        worker: Some(worker),
    };
    let (local, settings) = initialize()?;
    pending
        .ready
        .take()
        .unwrap()
        .send(settings)
        .map_err(|_| "document thread panicked")?;
    Ok((pending.worker.take().unwrap(), local))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{panic::catch_unwind, rc::Rc, time::Duration};

    const LIMIT: Duration = Duration::from_secs(5);

    #[test]
    fn verification_overlaps_initialization_but_run_waits_for_both() {
        let (verifying, started) = mpsc::channel();
        let (initializing, proceed) = mpsc::channel();
        let (verified, finished) = mpsc::channel();
        let (ran, observed) = mpsc::channel();
        let (stopped, done) = mpsc::channel();
        let caller = thread::current().id();
        let (worker, local) = start(
            move || {
                verifying.send(()).unwrap();
                proceed.recv_timeout(LIMIT).unwrap();
                verified.send(()).unwrap();
                Ok(Rc::new(thread::current().id()))
            },
            || {
                started.recv_timeout(LIMIT).unwrap();
                initializing.send(()).unwrap();
                finished.recv_timeout(LIMIT).unwrap();
                assert!(observed.try_recv().is_err());
                Ok((Rc::new(thread::current().id()), 42))
            },
            move || stopped.send(()).unwrap(),
            move |origin, settings| {
                assert_ne!(*origin, caller);
                assert_eq!(*origin, thread::current().id());
                ran.send(settings).unwrap();
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(*local, caller);
        assert_eq!(observed.recv_timeout(LIMIT).unwrap(), 42);
        done.recv_timeout(LIMIT).unwrap();
        worker.join().unwrap().unwrap();
    }

    #[test]
    fn initialization_failure_or_unwind_cancels_and_joins() {
        for unwind in [false, true] {
            let (stopped, done) = mpsc::channel();
            let (ran, observed) = mpsc::channel();
            let result = catch_unwind(move || {
                start(
                    || Ok(()),
                    || -> Result<((), ())> {
                        assert!(!unwind, "initialization panicked");
                        Err("control setup failed".into())
                    },
                    move || stopped.send(()).unwrap(),
                    move |(), ()| {
                        ran.send(()).unwrap();
                        Ok(())
                    },
                )
            });
            if unwind {
                assert!(result.is_err());
            } else {
                assert_eq!(result.unwrap().unwrap_err(), "control setup failed");
            }
            assert_eq!(done.try_recv(), Ok(()));
            assert_eq!(observed.try_recv(), Err(mpsc::TryRecvError::Disconnected));
        }
    }

    #[test]
    fn trust_failure_wakes_loop_without_running_document() {
        let (stopped, done) = mpsc::channel();
        let (worker, ()) = start(
            || Err("malformed pack".into()),
            || Ok(((), ())),
            move || stopped.send(()).unwrap(),
            |(), ()| panic!("untrusted document ran"),
        )
        .unwrap();
        done.recv_timeout(LIMIT).unwrap();
        assert_eq!(worker.join().unwrap().unwrap_err(), "malformed pack");
    }

    #[test]
    fn verifier_panic_after_handoff_wakes_loop() {
        let (release, wait) = mpsc::channel();
        let (stopped, done) = mpsc::channel();
        let (worker, ()) = start(
            move || {
                wait.recv_timeout(LIMIT).unwrap();
                panic!("verification panicked")
            },
            || Ok(((), ())),
            move || stopped.send(()).unwrap(),
            |(), ()| panic!("untrusted document ran"),
        )
        .unwrap();
        release.send(()).unwrap();
        done.recv_timeout(LIMIT).unwrap();
        assert!(worker.join().is_err());
    }
}
