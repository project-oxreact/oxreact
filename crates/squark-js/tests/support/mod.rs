// SPDX-License-Identifier: MIT

use std::collections::HashMap;
use std::path::Path;
use std::sync::Once;

pub fn initialize_v8() {
    static INIT: Once = Once::new();
    INIT.call_once(|| {
        v8::V8::set_flags_from_string("--expose-gc");
        v8::V8::initialize_platform(v8::new_default_platform(0, false).make_shared());
        v8::V8::initialize();
    });
}

#[derive(Default)]
struct Modules {
    urls: HashMap<i32, url::Url>,
    definitions: HashMap<url::Url, v8::Global<v8::Module>>,
}

fn compile<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    name: &str,
    source: &str,
) -> v8::Local<'s, v8::Module> {
    let name = v8::String::new(scope, name).unwrap();
    let source = v8::String::new(scope, source).unwrap();
    let origin = v8::ScriptOrigin::new(
        scope,
        name.into(),
        0,
        0,
        false,
        -1,
        None,
        false,
        false,
        true,
        None,
    );
    v8::script_compiler::compile_module(
        scope,
        &mut v8::script_compiler::Source::new(source, Some(&origin)),
    )
    .unwrap()
}

fn resolve<'s>(
    context: v8::Local<'s, v8::Context>,
    specifier: v8::Local<'s, v8::String>,
    _attributes: v8::Local<'s, v8::FixedArray>,
    referrer: v8::Local<'s, v8::Module>,
) -> Option<v8::Local<'s, v8::Module>> {
    // SAFETY: V8 supplied this entered context to its module resolution callback.
    v8::callback_scope!(unsafe scope, context);
    let name = specifier.to_rust_string_lossy(scope);
    let modules = scope.get_slot::<Modules>()?;
    let url = modules.urls.get(&referrer.script_id()?)?.join(&name).ok()?;
    if let Some(existing) = modules.definitions.get(&url).cloned() {
        return Some(v8::Local::new(scope, existing));
    }
    let path = url.to_file_path().ok()?;
    let source = std::fs::read_to_string(&path).unwrap_or_else(|error| {
        panic!(
            "Cannot read {}: {error}. Build @strange-quark/dom before running V8 tests.",
            path.display()
        )
    });
    let module = compile(scope, url.as_str(), &source);
    let global = v8::Global::new(scope, module);
    let modules = scope.get_slot_mut::<Modules>()?;
    modules.urls.insert(module.script_id()?, url.clone());
    modules.definitions.insert(url, global);
    Some(module)
}

pub fn export<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    namespace: v8::Local<'s, v8::Object>,
    name: &str,
) -> v8::Local<'s, v8::Function> {
    let name = v8::String::new(scope, name).unwrap();
    v8::Local::try_from(namespace.get(scope, name.into()).unwrap()).unwrap()
}

pub fn load_dom_fixture<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    name: &str,
    source: &str,
) -> v8::Local<'s, v8::Object> {
    let dist = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packages/@strange-quark/dom/dist");
    let url = url::Url::from_file_path(dist.join(name)).unwrap();
    let fixture = compile(scope, url.as_str(), source);
    let mut modules = Modules::default();
    modules.urls.insert(fixture.script_id().unwrap(), url);
    scope.set_slot(modules);
    assert_eq!(fixture.instantiate_module(scope, resolve), Some(true));
    let evaluated = v8::Local::<v8::Promise>::try_from(fixture.evaluate(scope).unwrap()).unwrap();
    assert_eq!(evaluated.state(), v8::PromiseState::Fulfilled);
    v8::Local::try_from(fixture.get_module_namespace()).unwrap()
}
