// SPDX-License-Identifier: MIT
//! Isolated experiment. Reads trusted JS test source, never a pack or bytecode.
#[cfg(feature = "datetime")]
mod datetime;
#[path = "../../../../crates/oxreact-compact/src/decimal.rs"]
mod decimal;

use rquickjs::{CatchResultExt, Context, Ctx, Function, Module, Object, Runtime};
use std::io::{self, Read};
use std::time::{Duration, Instant};

fn install<'js>(ctx: &Ctx<'js>) -> rquickjs::Result<()> {
    let host = Object::new(ctx.clone())?;
    decimal::install(ctx, &host)?;
    #[cfg(feature = "datetime")]
    datetime::install(ctx, &host)?;
    let load = |name: &str, source: &str, export: &str| {
        let (module, ready) = Module::declare(ctx.clone(), name, source)?.eval()?;
        ready.finish::<()>()?;
        module
            .get::<_, Function>(export)?
            .call::<_, ()>((ctx.globals(), host.clone()))
    };
    load(
        "decimal.js",
        include_str!("../../../../crates/oxreact-compact/src/decimal.js"),
        "installDecimal",
    )?;
    #[cfg(feature = "datetime")]
    load(
        "datetime.js",
        include_str!("datetime.js"),
        "installDateTime",
    )?;
    Ok(())
}

fn run(source: &str) -> Result<String, String> {
    let runtime = Runtime::new().map_err(|e| e.to_string())?;
    runtime.set_memory_limit(32 << 20);
    let start = Instant::now();
    runtime.set_interrupt_handler(Some(Box::new(move || {
        start.elapsed() > Duration::from_secs(10)
    })));
    let context = Context::full(&runtime).map_err(|e| e.to_string())?;
    context.with(|ctx| {
        install(&ctx)
            .and_then(|()| ctx.eval(source))
            .catch(&ctx)
            .map_err(|e| e.to_string())
    })
}

fn main() -> Result<(), String> {
    let mut js = String::new();
    io::stdin()
        .take(1 << 20)
        .read_to_string(&mut js)
        .map_err(|e| e.to_string())?;
    if js.is_empty() || js.len() == 1 << 20 {
        return Err("expected a trusted test script under 1 MiB on stdin".into());
    }
    println!("{}", run(&js)?);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn isolated_capabilities() {
        assert_eq!(
            run("new Intl.NumberFormat('de-DE').format(1234)").unwrap(),
            "1.234"
        );
        let kind = if cfg!(feature = "datetime") {
            "function"
        } else {
            "undefined"
        };
        assert_eq!(run("typeof Intl.DateTimeFormat").unwrap(), kind);
    }

    #[cfg(feature = "datetime")]
    #[test]
    fn retained_formatters_do_not_share_state() {
        for _ in 0..3 {
            let s = run(r#"
                const a = Intl.DateTimeFormat("en-US", { timeZone: "UTC", dateStyle: "long" }).format;
                const b = new Intl.DateTimeFormat("de-DE", { timeZone: "utc", dateStyle: "long" }).format;
                [a(0), b(-1), a(new Date(0))].join("|")
            "#).unwrap();
            assert_eq!(s, "January 1, 1970|31. Dezember 1969|January 1, 1970");
        }
    }
}
