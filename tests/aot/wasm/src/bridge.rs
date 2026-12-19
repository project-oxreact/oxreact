// SPDX-License-Identifier: MIT
use rquickjs::{
    Array, Coerced, Ctx, Exception, Function, Object, Result, TypedArray, Value,
    function::{Constructor, Rest},
};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};
use wasmi::{
    Caller, Config, EnforcedLimits, Engine, ExternType, Func, Instance, Module, Store, StoreLimits,
    StoreLimitsBuilder, Val, ValType,
};

const FUEL: u64 = 100_000;
const MAX_MODULE_BYTES: usize = 64 << 10;

// Only populated while starting an instance or calling an export. The JS
// wrapper owns the callbacks between calls so QuickJS can trace their cycles.
struct State<'js> {
    limits: StoreLimits,
    imports: Option<Array<'js>>,
    pending: Option<rquickjs::Error>,
}

// Keep a JavaScript exception raised by an import intact. Only interpreter
// failures become WebAssembly.RuntimeError.
fn trap(ctx: &Ctx<'_>, message: &str) -> rquickjs::Error {
    let value = ctx
        .globals()
        .get::<_, Object>("WebAssembly")
        .and_then(|api| api.get::<_, Constructor>("RuntimeError"))
        .and_then(|ctor| ctor.construct::<_, Object>((message,)));
    match value {
        Ok(error) => ctx.throw(error.into_value()),
        Err(error) => error,
    }
}

fn charge(ctx: &Ctx<'_>, count: &Cell<u32>) -> Result<()> {
    if count.get() >= 32 {
        return Err(Exception::throw_range(ctx, "realm quota exhausted"));
    }
    count.set(count.get() + 1);
    Ok(())
}

pub fn install<'js>(ctx: &Ctx<'js>) -> Result<()> {
    let mut config = Config::default();
    config
        .consume_fuel(true)
        .enforced_limits(EnforcedLimits::strict())
        .wasm_multi_memory(false)
        .set_max_stack_height(64 << 10)
        .set_max_recursion_depth(64);
    let engine = Engine::new(&config);
    let modules = Cell::new(0);
    let instances = Rc::new(Cell::new(0));
    let compile = Function::new(
        ctx.clone(),
        move |ctx: Ctx<'js>, bytes: TypedArray<'js, u8>| {
            let size = bytes
                .as_raw()
                .ok_or_else(|| Exception::throw_type(&ctx, "detached buffer"))?
                .len();
            if size > MAX_MODULE_BYTES {
                return Err(Exception::throw_range(&ctx, "module exceeds 64 KiB"));
            }
            charge(&ctx, &modules)?;
            // Copy via checked property reads, never alias a JS-owned buffer.
            let bytes = (0..size)
                .map(|i| bytes.as_object().get::<_, u8>(i as u32))
                .collect::<Result<Vec<_>>>()?;
            let module = Module::new(&engine, bytes)
                .map_err(|e| Exception::throw_message(&ctx, &e.to_string()))?;
            let names = Array::new(ctx.clone())?;
            for (i, import) in module.imports().enumerate() {
                if !matches!(import.ty(), ExternType::Func(t) if t.params() == [ValType::I32] && t.results() == [ValType::I32])
                {
                    return Err(Exception::throw_type(
                        &ctx,
                        "only i32 -> i32 imports supported",
                    ));
                }
                names.set(i, vec![import.module(), import.name()])?;
            }
            for export in module.exports() {
                if !matches!(export.ty(), ExternType::Func(t)
                if t.params().iter().all(|p| *p == ValType::I32)
                && (t.results().is_empty() || t.results() == [ValType::I32]))
                {
                    return Err(Exception::throw_type(
                        &ctx,
                        "only i32 function exports supported",
                    ));
                }
            }
            let instances = instances.clone();
            let factory =
                Function::new(ctx.clone(), move |ctx: Ctx<'js>, callbacks: Array<'js>| {
                    charge(&ctx, &instances)?;
                    instantiate(&ctx, &module, callbacks)
                })?;
            factory.set("imports", names)?;
            Ok(factory)
        },
    )?;
    let install: Function = ctx.eval(include_str!("api.js"))?;
    install.call((compile,))
}

fn instantiate<'js>(ctx: &Ctx<'js>, module: &Module, callbacks: Array<'js>) -> Result<Object<'js>> {
    let limits = StoreLimitsBuilder::new()
        .instances(1)
        .memories(1)
        .memory_size(1 << 20)
        .tables(1)
        .table_elements(1024)
        .build();
    let mut store = Store::new(
        module.engine(),
        State {
            limits,
            imports: Some(callbacks),
            pending: None,
        },
    );
    store.limiter(|s| &mut s.limits);
    store
        .set_fuel(FUEL)
        .map_err(|e| trap(ctx, &e.to_string()))?;
    let imports: Vec<_> = module
        .imports()
        .enumerate()
        .map(|(i, _)| {
            Func::wrap(
                &mut store,
                move |mut caller: Caller<'_, State<'js>>, arg: i32| {
                    let state = caller.data_mut();
                    let list = state
                        .imports
                        .as_ref()
                        .ok_or_else(|| wasmi::Error::new("no active call"))?;
                    list.get::<Function>(i)
                        .and_then(|f| f.call::<_, Coerced<i32>>((arg,)))
                        .map(|value| value.0)
                        .map_err(|e| {
                            state.pending = Some(e);
                            wasmi::Error::new("JS callback threw")
                        })
                },
            )
            .into()
        })
        .collect();
    let instance = Instance::new(&mut store, module, &imports);
    store.data_mut().imports = None;
    let instance = instance.map_err(|e| {
        store
            .data_mut()
            .pending
            .take()
            .unwrap_or_else(|| trap(ctx, &e.to_string()))
    })?;
    let exports = Object::new_proto(ctx.clone(), None)?;
    let store = Rc::new(RefCell::new(store));
    for export in module.exports() {
        let name = export.name();
        let func = instance
            .get_func(&*store.borrow(), name)
            .ok_or_else(|| Exception::throw_type(ctx, "missing export"))?;
        let ty = func.ty(&*store.borrow());
        let arity = ty.params().len();
        let results = ty.results().len();
        let shared = store.clone();
        let call = Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>, imports: Array<'js>, args: Rest<i32>| -> Result<Value<'js>> {
                let mut store = shared
                    .try_borrow_mut()
                    .map_err(|_| trap(&ctx, "reentrant call"))?;
                let inputs: Vec<_> = args.0.into_iter().map(Val::I32).collect();
                let mut outputs = [Val::I32(0)];
                store
                    .set_fuel(FUEL)
                    .map_err(|e| Exception::throw_message(&ctx, &e.to_string()))?;
                store.data_mut().imports = Some(imports);
                let status = func.call(&mut *store, &inputs, &mut outputs[..results]);
                store.data_mut().imports = None;
                status.map_err(|e| {
                    store
                        .data_mut()
                        .pending
                        .take()
                        .unwrap_or_else(|| trap(&ctx, &e.to_string()))
                })?;
                Ok(match outputs[0] {
                    Val::I32(n) if results == 1 => Value::new_int(ctx, n),
                    _ => Value::new_undefined(ctx),
                })
            },
        )?;
        call.set("arity", arity)?;
        exports.set(name, call)?;
    }
    Ok(exports)
}
