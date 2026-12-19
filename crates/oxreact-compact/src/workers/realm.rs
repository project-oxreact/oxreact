// SPDX-License-Identifier: MIT
//! Worker-owned VM. All waits are interruptible by the command channel.
//! No JS handles cross the thread boundary.

use super::{Bytecode, Command, Message, Outbox, Pack, Report};
use crate::{
    Rejections,
    bridge::Bridge,
    drain, hook,
    modules::{self, PackLoader, PackResolver},
};
use oxreact_types::realm::{CHECKPOINT_ROUNDS, Jobs, ScriptErrorRealm};
use rquickjs::{
    CatchResultExt, Context, Ctx, Error, Function, Module, Object, Result, Runtime,
    context::EvalOptions, loader::Loader,
};
use std::{
    cell::Cell,
    collections::VecDeque,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{Receiver, RecvTimeoutError, Sender},
    },
    time::{Duration, Instant},
};
use url::{Position, Url};

pub(super) struct Options {
    pub url: String,
    pub name: String,
    pub module: bool,
    pub blob: Option<String>,
}

fn read(pack: &Arc<Pack>, href: &str) -> Result<Option<String>> {
    if href.starts_with("data:") {
        let Ok(data) = data_url::DataUrl::process(href) else {
            return Ok(None);
        };
        let mime = data.mime_type().to_string();
        if !matches!(
            mime.split(';').next(),
            Some(
                "text/javascript"
                    | "application/javascript"
                    | "text/ecmascript"
                    | "application/ecmascript"
            )
        ) {
            return Ok(None);
        }
        return Ok(data
            .decode_to_vec()
            .ok()
            .map(|(bytes, _)| String::from_utf8_lossy(&bytes).into_owned()));
    }
    let url = modules::app_url(href)?;
    use oxreact_types::realm::ModuleHost;
    PackResolver(pack.clone())
        .fetch(&url)
        .map(Some)
        .map_err(|error| Error::new_loading_message(href, error.to_string()))
}

fn classic(ctx: Ctx<'_>, source: String, url: String) -> Result<()> {
    let mut options = EvalOptions::default();
    options.filename = Some(url);
    options.strict = false;
    ctx.eval_with_options(source, options)
}

fn start<'js>(
    ctx: &Ctx<'js>,
    loader: &mut PackLoader,
    hooks: &Object<'js>,
    options: Options,
) -> Result<()> {
    let Options {
        url, module, blob, ..
    } = options;
    let parsed = Url::parse(&url).map_err(|_| Error::new_loading(&url))?;
    let source = match parsed.scheme() {
        "blob" if parsed.origin() == Url::parse(modules::DOCUMENT).unwrap().origin() => {
            Some(blob.ok_or_else(|| Error::new_loading(&url))?)
        }
        "data" => Some(read(&loader.pack, &url)?.ok_or_else(|| Error::new_loading(&url))?),
        _ => {
            modules::app_url(&url)?;
            None
        }
    };
    if module {
        let entry = if let Some(source) = source {
            let module = Module::declare(ctx.clone(), url.clone(), source)?;
            module.meta()?.set("url", url)?;
            module
        } else {
            loader.load(ctx, &parsed[Position::BeforePath..], None)?
        };
        let (_, promise) = entry.eval()?;
        hook(hooks, "entry")?.call((promise,))
    } else {
        let source = match source {
            Some(source) => source,
            None => read(&loader.pack, &url)?.ok_or_else(|| Error::new_loading(&url))?,
        };
        report(ctx, hooks, classic(ctx.clone(), source, url))
    }
}

fn report<'js>(ctx: &Ctx<'js>, hooks: &Object<'js>, result: Result<()>) -> Result<()> {
    match result {
        Err(Error::Exception) => hook(hooks, "error")?.call((ctx.catch(),)),
        result => result,
    }
}

fn checkpoint<'js>(
    ctx: &Ctx<'js>,
    hooks: &Object<'js>,
    queue: &Rejections,
    sink: &crate::contract::ErrorSink,
    stop: &Arc<AtomicBool>,
) -> Result<()> {
    for _ in 0..CHECKPOINT_ROUNDS {
        if stop.load(Ordering::Acquire) {
            break;
        }
        if let Err(err) = drain(ctx) {
            report(ctx, hooks, Err(err))?;
            continue;
        }
        if !queue.ready() {
            break;
        }
        let mut realm = crate::contract::Realm::new(
            ctx.clone(),
            crate::contract::Stop::from(stop.clone()),
            queue.clone(),
            ScriptErrorRealm::Worker,
        )
        .with_dispatcher(hook(hooks, "rejection")?)
        .with_sink(sink.clone());
        realm.notify_rejections();
    }
    Ok(())
}

struct Control {
    sink: crate::contract::ErrorSink,
    inbox: Receiver<Command>,
    stop: Arc<AtomicBool>,
    closed: Rc<Cell<bool>>,
    rejections: Rejections,
}

impl Control {
    fn running(&self) -> bool {
        !self.stop.load(Ordering::Acquire) && !self.closed.get()
    }

    fn drive<'js>(&self, ctx: &Ctx<'js>, hooks: &Object<'js>) -> Result<()> {
        let mut pending = VecDeque::<Message>::new();
        let network = hook(hooks, "network")?;
        let task = hook(hooks, "task")?;
        let message = hook(hooks, "message")?;
        let ready = hook(hooks, "ready")?;
        let wake = hook(hooks, "wake")?;
        let checkpoint = || checkpoint(ctx, hooks, &self.rejections, &self.sink, &self.stop);
        checkpoint()?;
        while self.running() {
            if !pending.is_empty() && ready.call::<_, bool>(())? {
                let item = pending.pop_front().unwrap();
                report(ctx, hooks, message.call((item.text.as_str(),)))?;
                checkpoint()?;
                if !self.running() {
                    break;
                }
            }
            report(ctx, hooks, task.call(()))?;
            checkpoint()?;
            if !self.running() {
                break;
            }
            let delay = if !pending.is_empty() && ready.call::<_, bool>(())? {
                Some(0.)
            } else {
                wake.call::<_, Option<f64>>(())?
            };
            let command = if let Some(ms) = delay {
                let wait = Duration::try_from_secs_f64(ms / 1000.).unwrap_or(Duration::ZERO);
                match self.inbox.recv_timeout(wait) {
                    Ok(command) => command,
                    Err(RecvTimeoutError::Timeout) => continue,
                    Err(RecvTimeoutError::Disconnected) => break,
                }
            } else {
                let Ok(command) = self.inbox.recv() else {
                    break;
                };
                command
            };
            match command {
                Command::Stop => break,
                Command::Message(item) => pending.push_back(item),
                Command::Wake => network.call::<_, ()>(())?,
            }
        }
        Ok(())
    }
}

fn services<'js>(
    ctx: &Ctx<'js>,
    pack: Arc<Pack>,
    out: Outbox,
    closed: Rc<Cell<bool>>,
    wake: Sender<Command>,
) -> Result<Object<'js>> {
    // Keep service state private to this thread. Remove the document binding
    // before running the trusted worker bootstrap and any application code.
    let bridge = Bridge::new(pack.clone(), 1, 1, 1.)
        .map_err(|e| rquickjs::Exception::throw_message(ctx, &e))?;
    bridge.set_waker(move || {
        let _ = wake.send(Command::Wake);
    });
    bridge.install(ctx)?;
    let host: Object = ctx.globals().get("__oxreact")?;
    ctx.globals().remove("__oxreact")?;
    let observer = out.observer.clone();
    crate::contract::install_error_reporting(
        ctx,
        &host,
        ScriptErrorRealm::Worker,
        Rc::new(move |report| observer(report)),
    )?;
    let origin = Instant::now();
    host.set(
        "now",
        Function::new(ctx.clone(), move || origin.elapsed().as_secs_f64() * 1000.)?,
    )?;
    host.set(
        "hardwareConcurrency",
        std::thread::available_parallelism().map_or(1, usize::from),
    )?;
    host.set(
        "consoleWrite",
        Function::new(ctx.clone(), |level: String, text: String| {
            eprintln!("[worker {level}] {text}")
        })?,
    )?;
    host.set(
        "workerClose",
        Function::new(ctx.clone(), move || closed.set(true))?,
    )?;
    let sender = out.clone();
    host.set(
        "send",
        Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>, text: String| -> Result<()> {
                sender.send(Report::Message(Message::new(&ctx, text, &sender.budget)?));
                Ok(())
            },
        )?,
    )?;
    host.set(
        "notify",
        Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>,
                  text: String,
                  file: String,
                  line: u32,
                  column: u32|
                  -> Result<()> {
                out.send(Report::Error(
                    Message::new(&ctx, text, &out.budget)?,
                    Message::new(&ctx, file, &out.budget)?,
                    line,
                    column,
                ));
                Ok(())
            },
        )?,
    )?;
    host.set(
        "load",
        Function::new(ctx.clone(), move |href: String| match read(&pack, &href) {
            Ok(source) => source.map(|text| vec![href, text]),
            Err(error) => {
                eprintln!("compact importScripts {href}: {error}");
                None
            }
        })?,
    )?;
    host.set("runClassicScript", Function::new(ctx.clone(), classic)?)?;
    Ok(host)
}

pub(super) fn run(
    options: Options,
    pack: Arc<Pack>,
    code: Bytecode,
    out: Outbox,
    inbox: Receiver<Command>,
    wake: Sender<Command>,
    stop: Arc<AtomicBool>,
) -> std::result::Result<(), String> {
    let runtime = Runtime::new().map_err(|e| e.to_string())?;
    runtime.set_memory_limit(256 << 20);
    runtime.set_loader(
        PackResolver(pack.clone()),
        PackLoader {
            pack: pack.clone(),
            bytecode: code.clone(),
        },
    );
    crate::contract::Stop::from(stop.clone()).install(&runtime, || false);
    let rejections = Rejections::install(&runtime);
    let observer = out.observer.clone();
    let control = Control {
        sink: Rc::new(move |report| observer(report)),
        inbox,
        stop,
        rejections,
        closed: Rc::default(),
    };
    let context = Context::full(&runtime).map_err(|e| e.to_string())?;
    context.with(|ctx| {
        let run = || -> Result<()> {
            if !control.running() {
                return Ok(());
            }
            let host = services(&ctx, pack.clone(), out, control.closed.clone(), wake)?;
            let (module, ready) = Module::declare(
                ctx.clone(),
                "oxreact-runtime:///worker-boot.js",
                concat!(include_str!("codec.js"), include_str!("global.js")),
            )?
            .eval()?;
            ready.finish::<()>()?;
            let hooks: Object = module.get::<_, Function>("boot")?.call((
                host,
                options.url.as_str(),
                options.name.as_str(),
                options.module,
            ))?;
            start(
                &ctx,
                &mut PackLoader {
                    pack,
                    bytecode: code,
                },
                &hooks,
                options,
            )?;
            control.drive(&ctx, &hooks)
        };
        run().catch(&ctx).map_err(|e| e.to_string())
    })
}
