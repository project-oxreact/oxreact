// SPDX-License-Identifier: MIT
//! One isolated realm per process. Both variants read the same async JS body.
use rquickjs::{CatchResultExt, Context, Ctx, Function, Promise, Runtime};
use std::io::{self, Read};
use std::time::{Duration, Instant};

#[cfg(feature = "interpreter")]
mod bridge;

fn run(ctx: Ctx<'_>, script: &str, start: Instant) -> rquickjs::Result<String> {
    ctx.globals().set(
        "nowNs",
        Function::new(ctx.clone(), move || start.elapsed().as_nanos() as f64)?,
    )?;
    ctx.globals()
        .set("nativeAdd", Function::new(ctx.clone(), i32::wrapping_add)?)?;
    #[cfg(feature = "interpreter")]
    bridge::install(&ctx)?;
    let task: Promise = ctx.eval(format!("(async () => {{\n{script}\n}})()"))?;
    task.finish()
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut script = String::new();
    io::stdin().take(262145).read_to_string(&mut script)?;
    if script.len() > 262144 {
        return Err("probe script exceeds 256 KiB".into());
    }
    let start = Instant::now();
    let runtime = Runtime::new()?;
    runtime.set_memory_limit(32 << 20);
    runtime.set_max_stack_size(512 << 10);
    runtime.set_interrupt_handler(Some(Box::new(move || {
        start.elapsed() > Duration::from_secs(5)
    })));
    let context = Context::full(&runtime)?;
    let output = context.with(|ctx| {
        run(ctx.clone(), &script, start)
            .catch(&ctx)
            .map_err(|err| err.to_string())
    })?;
    println!("{output}");
    Ok(())
}
