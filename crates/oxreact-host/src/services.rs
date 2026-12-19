// SPDX-License-Identifier: MIT
use oxreact_desktop::{ClipboardBackend, FileDialogBackend, handle};
pub(crate) use oxreact_desktop::{
    ClipboardMode, FileDialogKind, FileDialogMode, FileDialogQueue, MemoryClipboard, guess_mime,
    open_external_url, read_file,
};
use oxreact_js::document::DocumentTask;
use oxreact_types::host::{HostError, HostRequest, HostValue};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread::{self, JoinHandle},
};

use crate::{failure, native::WindowSink};

pub(crate) struct HostService {
    requests: Option<mpsc::Sender<HostRequest>>,
    worker: Option<JoinHandle<()>>,
}

impl HostService {
    pub(crate) fn start(
        tasks: mpsc::Sender<DocumentTask>,
        clipboard: ClipboardMode,
        file_dialogs: FileDialogMode,
        fullscreen: FullscreenMode,
        window: WindowSink,
    ) -> Result<Self, HostError> {
        Self::start_with_updater(tasks, clipboard, file_dialogs, fullscreen, window, None)
    }

    pub(crate) fn start_with_updater(
        tasks: mpsc::Sender<DocumentTask>,
        clipboard: ClipboardMode,
        file_dialogs: FileDialogMode,
        fullscreen: FullscreenMode,
        window: WindowSink,
        updater: Option<Arc<crate::updater::UpdaterService>>,
    ) -> Result<Self, HostError> {
        let (sender, receiver) = mpsc::channel();
        let worker = thread::Builder::new()
            .name("oxreact-host-services".into())
            .spawn(move || {
                serve(
                    receiver,
                    tasks,
                    clipboard.backend(),
                    file_dialogs.backend(),
                    fullscreen,
                    window,
                    updater,
                )
            })
            .map_err(|error| failure("ThreadError", error))?;
        Ok(Self {
            requests: Some(sender),
            worker: Some(worker),
        })
    }

    pub(crate) fn sender(&self) -> mpsc::Sender<HostRequest> {
        self.requests.as_ref().unwrap().clone()
    }
}

impl Drop for HostService {
    fn drop(&mut self) {
        drop(self.requests.take());
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

/// The fullscreen state of a run without a real window (headless or test
/// control), shared with test control so drivers can read and change it.
#[derive(Clone, Default)]
pub(crate) struct RecordedFullscreen(Arc<AtomicBool>);

impl RecordedFullscreen {
    pub(crate) fn get(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }

    /// Sets the state, returning the previous one.
    pub(crate) fn set(&self, fullscreen: bool) -> bool {
        self.0.swap(fullscreen, Ordering::AcqRel)
    }
}

/// Forwards a fullscreen request to the window's event loop, which applies it
/// and replies. Returns false when the event loop has closed.
pub(crate) type ForwardFullscreen = Box<dyn Fn(u32, bool) -> bool + Send>;

pub(crate) enum FullscreenMode {
    Recorded(RecordedFullscreen),
    Window(ForwardFullscreen),
}

fn serve(
    requests: mpsc::Receiver<HostRequest>,
    tasks: mpsc::Sender<DocumentTask>,
    mut clipboard: Box<dyn ClipboardBackend>,
    mut file_dialogs: Box<dyn FileDialogBackend>,
    fullscreen: FullscreenMode,
    window: WindowSink,
    updater: Option<Arc<crate::updater::UpdaterService>>,
) {
    while let Ok(request) = requests.recv() {
        let (request, result) = match (request, &fullscreen) {
            (HostRequest::Window { id, op }, _) => {
                // The event loop applies it; the page does not wait for the
                // window system.
                if window(op) {
                    (id, Ok(HostValue::Done))
                } else {
                    (id, Err(failure("WindowError", "the window has closed")))
                }
            }
            (HostRequest::Updater { id, request }, _) => {
                crate::updater::dispatch(
                    updater.clone(),
                    id,
                    request,
                    tasks.clone(),
                    window.clone(),
                );
                continue;
            }
            (HostRequest::Fullscreen { id, enter }, FullscreenMode::Window(forward)) => {
                // The winit window lives on the event-loop thread, which replies.
                if forward(id, enter) {
                    continue;
                }
                (id, Err(failure("WindowError", "the window has closed")))
            }
            (HostRequest::Fullscreen { id, enter }, FullscreenMode::Recorded(state)) => {
                state.set(enter);
                (id, Ok(HostValue::Done))
            }
            (request, _) => handle(request, clipboard.as_mut(), file_dialogs.as_mut()),
        };
        if tasks
            .send(DocumentTask::HostReply { request, result })
            .is_err()
        {
            break;
        }
    }
}
