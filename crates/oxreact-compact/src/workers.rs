// SPDX-License-Identifier: MIT
//! Opt-in dedicated workers. A document only holds channels, thread handles
//! and stop flags. Each QuickJS runtime is created and dropped on its thread.
//!
//! Set `OXREACT_COMPACT_WORKERS=1` before opening a document. The existing
//! DOM Worker installs only when the host exposes workerStart. The document
//! consumes a single packet per turn, alternating with timers and other
//! tasks. Worker threads sleep on channel receives until a timer, incoming
//! message, network wakeup or stop. Termination interrupts executing JS and
//! retires the thread. Document shutdown signals all workers before joining.
//!
//! Module workers and dynamic imports share immutable, locally verified
//! bytecode with the document. Every thread has its own module registry.
//! Classic scripts and runtime-generated entries use source. The message
//! codec transports tagged data graphs and copies transferred ArrayBuffers
//! before detaching them. Shared memory, MessagePort transfer, creation of
//! subworkers and a shared Blob URL registry remain unsupported.
//!
//! Run `cargo test -p oxreact-compact --test workers` to exercise the
//! document and worker event loops with both source and bytecode packs.

mod realm;

use crate::bytecode::Bytecode;
use oxreact_assets::Pack;
use rquickjs::{Array, Ctx, Exception, Function, Module, Object, Result};
use std::{
    cell::RefCell,
    collections::HashMap,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc::{self, Receiver, Sender},
    },
    thread::{self, JoinHandle},
};

const MAX_WORKERS: usize = 64;
const QUEUE_BYTES: usize = 64 << 20;

// Account for queued messages (including messages held by a pending
// top-level await) across both directions. Never block a producer on JS.
struct Message {
    text: String,
    budget: Arc<AtomicUsize>,
}

impl Message {
    fn take(&mut self) -> String {
        self.budget.fetch_sub(self.text.len(), Ordering::Relaxed);
        std::mem::take(&mut self.text)
    }

    fn new(ctx: &Ctx<'_>, text: String, budget: &Arc<AtomicUsize>) -> Result<Self> {
        budget
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |used| {
                used.checked_add(text.len() + 128)
                    .filter(|n| *n <= QUEUE_BYTES)
            })
            .map_err(|_| Exception::throw_range(ctx, "worker message queue limit exceeded"))?;
        Ok(Self {
            text,
            budget: budget.clone(),
        })
    }
}

impl Drop for Message {
    fn drop(&mut self) {
        self.budget
            .fetch_sub(self.text.len() + 128, Ordering::Relaxed);
    }
}

enum Command {
    Message(Message),
    Wake,
    Stop,
}

// Reserve queue bytes until delivery even for errors. Conversion into a
// WorkerReport releases those reservations only on the receiving thread.
enum Report {
    Message(Message),
    Error(Message, Message, u32, u32),
    Failed,
    Closed,
}

pub(crate) type ErrorObserver = Arc<dyn Fn(&oxreact_types::realm::ScriptErrorReport) + Send + Sync>;

#[derive(Clone)]
struct Outbox {
    observer: ErrorObserver,
    id: u32,
    sender: Sender<(u32, Report)>,
    budget: Arc<AtomicUsize>,
}

impl Outbox {
    fn send(&self, report: Report) {
        let _ = self.sender.send((self.id, report));
    }
}

struct Handle {
    stop: Arc<AtomicBool>,
    inbox: Sender<Command>,
    thread: JoinHandle<()>,
}

impl Handle {
    fn stop(self) -> JoinHandle<()> {
        self.stop.store(true, Ordering::Release);
        let _ = self.inbox.send(Command::Stop);
        self.thread
    }
}

struct Manager {
    observer: ErrorObserver,
    pack: Arc<Pack>,
    code: Bytecode,
    active: HashMap<u32, Handle>,
    retiring: Vec<JoinHandle<()>>,
    budget: Arc<AtomicUsize>,
    tx: Sender<(u32, Report)>,
    rx: Receiver<(u32, Report)>,
    pending: Option<(u32, Report)>,
    closed: bool,
}

impl Manager {
    fn new(pack: Arc<Pack>, code: Bytecode, observer: ErrorObserver) -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            observer,
            pack,
            code,
            tx,
            rx,
            active: HashMap::new(),
            retiring: Vec::new(),
            budget: Arc::default(),
            pending: None,
            closed: false,
        }
    }

    fn start(&mut self, ctx: &Ctx<'_>, id: u32, options: realm::Options) -> Result<()> {
        self.reap();
        if self.closed
            || self.active.contains_key(&id)
            || self.active.len() + self.retiring.len() >= MAX_WORKERS
        {
            return Err(Exception::throw_range(
                ctx,
                "worker unavailable or limit exceeded",
            ));
        }
        let out = Outbox {
            observer: self.observer.clone(),
            id,
            sender: self.tx.clone(),
            budget: self.budget.clone(),
        };
        let (inbox, rx) = mpsc::channel();
        let wake = inbox.clone();
        let stop = Arc::<AtomicBool>::default();
        let interrupt = stop.clone();
        let pack = self.pack.clone();
        let code = self.code.clone();
        let thread = thread::Builder::new()
            .name(format!("oxreact-worker-{id}"))
            .stack_size(4 << 20)
            .spawn(move || {
                let result = realm::run(
                    options,
                    pack,
                    code,
                    out.clone(),
                    rx,
                    wake,
                    interrupt.clone(),
                );
                if let Err(error) = result
                    && !interrupt.load(Ordering::Acquire)
                {
                    eprintln!("compact worker: {error}");
                    out.send(Report::Failed);
                }
                out.send(Report::Closed);
            })
            .map_err(|e| Exception::throw_message(ctx, &e.to_string()))?;
        self.active.insert(
            id,
            Handle {
                inbox,
                stop,
                thread,
            },
        );
        Ok(())
    }

    fn terminate(&mut self, id: u32) {
        if let Some(handle) = self.active.remove(&id) {
            self.retiring.push(handle.stop());
        }
    }

    fn reap(&mut self) {
        for i in (0..self.retiring.len()).rev() {
            if self.retiring[i].is_finished() {
                let _ = self.retiring.swap_remove(i).join();
            }
        }
    }

    fn shutdown(&mut self) {
        self.closed = true;
        self.retiring
            .extend(self.active.drain().map(|(_, handle)| handle.stop()));
        for thread in self.retiring.drain(..) {
            let _ = thread.join();
        }
    }

    fn next(&mut self) -> Option<(u32, Report)> {
        self.reap();
        self.pending.take().or_else(|| self.rx.try_recv().ok())
    }

    fn wake(&mut self) -> Option<u32> {
        self.pending = self.next();
        if self.pending.is_some() {
            Some(0)
        } else if self.active.is_empty() && self.retiring.is_empty() {
            None
        } else {
            // Same fallback as the reference host without a wake callback.
            Some(10)
        }
    }
}

impl Drop for Manager {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn next<'js>(ctx: Ctx<'js>, state: &RefCell<Manager>) -> Result<Option<Array<'js>>> {
    let Some((id, report)) = state.borrow_mut().next() else {
        return Ok(None);
    };
    let packet = Array::new(ctx.clone())?;
    packet.set(0, id)?;
    use oxreact_types::realm::{Located, WorkerReport};
    let report = match report {
        Report::Message(message) => WorkerReport::Message(message),
        Report::Error(mut text, mut file, line, column) => {
            let location = Located {
                message: text.take(),
                filename: file.take(),
                line,
                column,
            };
            WorkerReport::Error(location)
        }
        Report::Failed => WorkerReport::Failed,
        Report::Closed => WorkerReport::Closed,
    };
    packet.set(1, report.kind())?;
    match report {
        WorkerReport::Message(message) => packet.set(2, message.text.as_str())?,
        WorkerReport::Error(error) => {
            let details = Array::new(ctx)?;
            details.set(0, error.message)?;
            details.set(1, error.filename)?;
            details.set(2, error.line)?;
            details.set(3, error.column)?;
            packet.set(2, details)?;
        }
        WorkerReport::Failed => {}
        WorkerReport::Closed => state.borrow_mut().terminate(id),
    }
    Ok(Some(packet))
}

pub(crate) fn install<'js>(
    ctx: &Ctx<'js>,
    host: &Object<'js>,
    pack: Arc<Pack>,
    bytecode: Bytecode,
    observer: ErrorObserver,
) -> Result<()> {
    if std::env::var_os("OXREACT_COMPACT_WORKERS").is_none_or(|v| v != "1") {
        return Ok(());
    }
    let manager = Rc::new(RefCell::new(Manager::new(pack, bytecode, observer)));
    let state = manager.clone();
    let start = Function::new(
        ctx.clone(),
        move |ctx: Ctx<'js>,
              id: u32,
              url: String,
              module: bool,
              name: String,
              blob: Option<String>| {
            state.borrow_mut().start(
                &ctx,
                id,
                realm::Options {
                    url,
                    module,
                    name,
                    blob,
                },
            )
        },
    )?;
    let state = manager.clone();
    let post = Function::new(
        ctx.clone(),
        move |ctx: Ctx<'js>, id: u32, text: String| -> Result<()> {
            let state = state.borrow();
            if let Some(handle) = state.active.get(&id) {
                let message = Message::new(&ctx, text, &state.budget)?;
                let _ = handle.inbox.send(Command::Message(message));
            }
            Ok(())
        },
    )?;
    let state = manager.clone();
    host.set(
        "workerTerminate",
        Function::new(ctx.clone(), move |id: u32| state.borrow_mut().terminate(id))?,
    )?;
    let state = manager.clone();
    host.set(
        "workerShutdown",
        Function::new(ctx.clone(), move || state.borrow_mut().shutdown())?,
    )?;
    let state = manager.clone();
    host.set(
        "workerWake",
        Function::new(ctx.clone(), move || state.borrow_mut().wake())?,
    )?;
    let receive = Function::new(ctx.clone(), move |ctx: Ctx<'js>| next(ctx, &manager))?;
    let (module, promise) = Module::declare(
        ctx.clone(),
        "oxreact-runtime:///worker-host.js",
        concat!(
            include_str!("workers/codec.js"),
            include_str!("workers/page.js")
        ),
    )?
    .eval()?;
    promise.finish::<()>()?;
    module
        .get::<_, Function>("connect")?
        .call((host.clone(), start, post, receive))
}
