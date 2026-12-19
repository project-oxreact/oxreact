// SPDX-License-Identifier: MIT
//! Keep platform I/O off both the event loop and the document thread.
use oxreact_compact::bridge::{Bridge, Platform, Reply};
use oxreact_desktop::{ClipboardMode, FileDialogMode, handle};
use oxreact_types::host::{HostError, HostRequest};
use std::{sync::mpsc, thread};

type Job = (HostRequest, Reply);

pub(super) struct SystemServices {
    sender: mpsc::Sender<Option<Job>>,
    worker: Option<thread::JoinHandle<()>>,
}

impl SystemServices {
    pub(super) fn start() -> Result<Self, String> {
        Self::spawn(ClipboardMode::System, FileDialogMode::System)
    }

    fn spawn(clipboard: ClipboardMode, dialogs: FileDialogMode) -> Result<Self, String> {
        let (sender, receiver) = mpsc::channel::<Option<Job>>();
        let worker = thread::Builder::new()
            .name("desktop-services".into())
            .spawn(move || {
                let mut clipboard = clipboard.backend();
                let mut dialogs = dialogs.backend();
                while let Ok(Some((request, reply))) = receiver.recv() {
                    let (_, outcome) = handle(request, &mut *clipboard, &mut *dialogs);
                    reply(outcome);
                }
            })
            .map_err(super::message)?;
        Ok(Self {
            sender,
            worker: Some(worker),
        })
    }

    pub(super) fn install(&self, bridge: &Bridge, window: impl Fn(HostRequest, Reply) + 'static) {
        let sender = self.sender.clone();
        bridge.set_platform(
            Platform {
                clipboard: true,
                files: true,
                open_external: true,
                window: true,
                fullscreen: true,
            },
            move |request, reply| match request {
                HostRequest::Fullscreen { .. } | HostRequest::Window { .. } => {
                    window(request, reply)
                }
                _ => dispatch(&sender, request, reply),
            },
        );
    }
}

fn dispatch(sender: &mpsc::Sender<Option<Job>>, request: HostRequest, reply: Reply) {
    if let Err(mpsc::SendError(Some((_, reply)))) = sender.send(Some((request, reply))) {
        reply(Err(HostError {
            name: "AbortError".into(),
            message: "desktop services closed".into(),
        }));
    }
}

impl Drop for SystemServices {
    fn drop(&mut self) {
        let _ = self.sender.send(None);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxreact_types::host::HostValue;
    use std::time::Duration;

    #[test]
    fn services_preserve_request_order_and_reject_after_shutdown() {
        let services = SystemServices::spawn(
            ClipboardMode::Memory(Default::default()),
            FileDialogMode::Queued(Default::default()),
        )
        .unwrap();
        let queue = services.sender.clone();
        let (tx, results) = mpsc::channel();
        let submit = |request| {
            let tx = tx.clone();
            dispatch(
                &queue,
                request,
                Box::new(move |result| tx.send(result).unwrap()),
            );
        };
        submit(HostRequest::ClipboardRead { id: 1 });
        submit(HostRequest::OpenExternal {
            id: 2,
            url: "file:///tmp/test".into(),
        });
        drop(services);
        submit(HostRequest::ClipboardRead { id: 3 });
        let next = || results.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(matches!(next(), Ok(HostValue::Clipboard(items)) if items.is_empty()));
        assert!(next().is_err());
        assert!(matches!(next(), Err(error) if error.name == "AbortError"));
    }
}
