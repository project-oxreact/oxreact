// SPDX-License-Identifier: MIT
use super::*;
use crate::{
    bytecode::{Bytecode, declare_builtin},
    modules::{BOOT, PackLoader, PackResolver},
};
use oxreact_assets::Pack;
#[path = "test_pack.rs"]
mod test_pack;
use rquickjs::{
    CatchResultExt, Context, Runtime,
    loader::{ImportAttributes, Loader},
};
use std::{sync::Arc, time::Instant};

// An unreferenced app module with the exact source of a built-in. Its
// pack URL must require its own local compilation even on the lazy path.
fn app_pack(substitute_builtin: bool) -> Arc<Pack> {
    let entry = lookup("oxreact-runtime:///decimal.js").unwrap();
    let dir = tempfile::tempdir().unwrap();
    let mut files = test_pack::Files::new();
    for (path, bytes) in [
        ("index.html", b"<body>".as_slice()),
        ("decimal.js", entry.source),
    ] {
        let file = dir.path().join(path);
        std::fs::write(&file, bytes).unwrap();
        files.insert(format!("/{path}"), bytes.to_vec());
    }
    for (path, mut bytes) in oxreact_bytecode::precompile(dir.path(), "index.html").unwrap() {
        if substitute_builtin {
            if path == format::MANIFEST {
                let mut doc: format::Manifest = serde_json::from_slice(&bytes).unwrap();
                assert!(doc.entry_modules.is_empty());
                assert_eq!(doc.modules.len(), 1);
                doc.modules[0].bytecode_bytes = entry.bytes.len() as u64;
                doc.modules[0].bytecode_sha256 = format::digest(entry.bytes);
                bytes = serde_json::to_vec(&doc).unwrap();
            } else {
                bytes = entry.bytes.to_vec();
            }
        }
        files.insert(path, bytes);
    }
    Arc::new(test_pack::pack(&files))
}

#[test]
fn genuine_builtin_in_lazy_app_record_fails_even_with_correct_hash() {
    if HOST != TARGET {
        assert!(Bytecode::from_pack(&app_pack(false)).is_err());
        return;
    }
    let before = format::COMPILATIONS.get();
    assert!(!Bytecode::from_pack(&app_pack(false)).unwrap().is_empty());
    let err = Bytecode::from_pack(&app_pack(true)).unwrap_err();
    assert!(
        err.contains("differs from local compilation of /decimal.js"),
        "{err}"
    );
    assert_eq!(format::COMPILATIONS.get(), before + 2);
}

fn loaders() -> (Arc<Pack>, impl Fn() -> PackLoader) {
    let pack = app_pack(false);
    let bytecode = if HOST == TARGET {
        Bytecode::from_pack(&pack).unwrap()
    } else {
        Bytecode::default()
    };
    (pack.clone(), move || PackLoader {
        pack: pack.clone(),
        bytecode: bytecode.clone(),
    })
}

// Replay the former checked path for the timing diagnostic.
struct Recompile;

impl Loader for Recompile {
    fn load<'js>(
        &mut self,
        ctx: &Ctx<'js>,
        name: &str,
        _: Option<ImportAttributes<'js>>,
    ) -> rquickjs::Result<Module<'js>> {
        let entry = lookup(name).unwrap();
        let module = declare_builtin(ctx, name, entry.source, entry.bytes)?;
        module.meta()?.set("url", name)?;
        Ok(module)
    }
}

#[test]
fn emitted_table_matches_local_compilation_and_loads_without_compiling() {
    if HOST != TARGET {
        assert!(TABLE.iter().all(|entry| entry.bytes.is_empty()));
        assert!(check_table().is_err());
        return;
    }
    check_table().unwrap();
    assert_eq!(COMPILER, oxreact_bytecode::dom::COMPILER_TARGET);
    for name in [
        BOOT,
        "oxreact-runtime:///index.js",
        "oxreact-runtime:///worker-global.js",
        "oxreact-runtime:///related-realms.js",
        "oxreact-runtime:///decimal.js",
    ] {
        assert!(lookup(name).is_some(), "{name}");
    }
    for entry in TABLE {
        let local = format::compile(entry.name, entry.source).unwrap();
        assert!(
            local.bytes == entry.bytes,
            "compiled image differs for {}",
            entry.name
        );
        for import in local.imports {
            let url = url::Url::parse(entry.name).unwrap().join(&import).unwrap();
            assert!(
                lookup(url.as_str()).is_some(),
                "{} imports {url}",
                entry.name
            );
        }
    }
    let (pack, loader) = loaders();
    let count = format::COMPILATIONS.get();
    for _ in 0..2 {
        let runtime = Runtime::new().unwrap();
        runtime.set_loader(PackResolver(pack.clone()), loader());
        Context::full(&runtime).unwrap().with(|ctx| {
            for entry in TABLE {
                let module = loader().load(&ctx, entry.name, None).catch(&ctx).unwrap();
                assert_eq!(module.name::<String>().unwrap(), entry.name);
            }
        });
    }
    assert_eq!(format::COMPILATIONS.get(), count);
    eprintln!(
        "{} built-ins, {} source bytes, {} bytecode bytes",
        TABLE.len(),
        TABLE.iter().map(|e| e.source.len()).sum::<usize>(),
        TABLE.iter().map(|e| e.bytes.len()).sum::<usize>()
    );
}

#[test]
fn caller_slices_and_aliases_cannot_select_native_images() {
    let entry = lookup(BOOT).unwrap();
    let runtime = Runtime::new().unwrap();
    let (pack, loader) = loaders();
    runtime.set_loader(PackResolver(pack), loader());
    Context::full(&runtime).unwrap().with(|ctx| {
        use rquickjs::loader::Resolver;
        let mut resolver = PackResolver(loader().pack);
        assert_eq!(resolver.resolve(&ctx, BOOT, BOOT, None).unwrap(), BOOT);
        for alias in [
            "oxreact-runtime:///../compact.js",
            "oxreact-runtime://host/compact.js",
            "oxreact-runtime:/compact.js",
            "oxreact-runtime:////compact.js",
            "oxreact-runtime:///./compact.js",
            "oxreact-runtime:///%63ompact.js",
            "oxreact-runtime:///compact.js?copy",
            "oxreact-runtime:///compact.js#copy",
            "oxreact-runtime:///compact.js\0",
            "oxreact-runtime:///COMPACT.js",
            "OXREACT-RUNTIME:///compact.js",
            "/compact.js",
            "http://oxreact.invalid/compact.js",
        ] {
            assert!(
                resolver.resolve(&ctx, BOOT, alias, None).is_err(),
                "{alias}"
            );
            if alias.to_ascii_lowercase().starts_with("oxreact-runtime:") {
                assert!(crate::modules::app_url(alias).is_err(), "{alias}");
                assert!(loader().load(&ctx, alias, None).is_err(), "{alias}");
            }
            assert!(lookup(alias).is_none(), "{alias}");
            assert!(declare(&ctx, alias).is_err(), "{alias}");
        }
        assert!(crate::modules::app_url(BOOT).is_err());
        assert!(
            Bytecode::default()
                .declare(&ctx, BOOT, entry.source)
                .is_err()
        );
        if HOST == TARGET {
            let before = format::COMPILATIONS.get();
            // Even identical 'static slices passed through the public API
            // must recompile. The URL alone never grants trust.
            declare_builtin(&ctx, BOOT, entry.source, entry.bytes)
                .catch(&ctx)
                .unwrap();
            assert_eq!(format::COMPILATIONS.get(), before + 1);
            let mut corrupt = entry.bytes.to_vec();
            *corrupt.last_mut().unwrap() ^= 1;
            assert!(declare_builtin(&ctx, BOOT, entry.source, &corrupt).is_err());
            assert!(declare_builtin(&ctx, BOOT, b"throw 1", entry.bytes).is_err());
            assert!(
                declare_builtin(
                    &ctx,
                    "oxreact-runtime:///copy.js",
                    entry.source,
                    entry.bytes
                )
                .is_err()
            );
        }
    });
}

#[test]
fn rejects_mismatched_compiler_target_and_descriptor() {
    for (compiler, host, target) in [
        ("wrong", TARGET, TARGET),
        (TARGET, "wrong", TARGET),
        (TARGET, TARGET, "wrong"),
        ("wrong", "wrong", "wrong"),
        ("", "", ""),
    ] {
        assert!(validate(compiler, host, target, DESCRIPTOR, TABLE).is_err());
    }
    if HOST != TARGET {
        return;
    }
    let descriptor = format::descriptor();
    for key in descriptor.as_object().unwrap().keys() {
        let mut wrong = descriptor.clone();
        let value = &mut wrong[key];
        *value = match &*value {
            serde_json::Value::Bool(b) => (!b).into(),
            serde_json::Value::Number(n) => (n.as_u64().unwrap() + 1).into(),
            serde_json::Value::String(s) => format!("{s}-other").into(),
            _ => panic!("unexpected descriptor field"),
        };
        assert!(
            validate(COMPILER, HOST, TARGET, &wrong.to_string(), TABLE).is_err(),
            "{key}"
        );
    }
    assert!(validate(COMPILER, HOST, TARGET, "{}", TABLE).is_err());
}

#[test]
fn rejects_corrupt_or_swapped_build_outputs_before_deserialization() {
    if HOST != TARGET {
        return;
    }
    let check = |entries: &[Entry<'_>]| validate(COMPILER, HOST, TARGET, DESCRIPTOR, entries);
    assert!(check(&[]).is_err());
    assert!(check(&[TABLE[0], TABLE[0]]).is_err());
    assert!(check(&[TABLE[1], TABLE[0]]).is_err());
    for (i, &entry) in TABLE.iter().enumerate() {
        let other = TABLE[(i + 1) % TABLE.len()];
        let mut corrupted = entry.bytes.to_vec();
        *corrupted.last_mut().unwrap() ^= 1;
        for bad in [
            Entry {
                bytes: &corrupted,
                ..entry
            },
            Entry {
                bytes: &entry.bytes[..entry.bytes.len() - 1],
                ..entry
            },
            Entry {
                bytes: &[],
                ..entry
            },
            Entry {
                bytes: other.bytes,
                ..entry
            },
            Entry {
                name: other.name,
                ..entry
            },
            Entry {
                source: b"replaced",
                ..entry
            },
            Entry {
                binding: other.binding,
                ..entry
            },
        ] {
            assert!(check(&[bad]).is_err(), "{}", entry.name);
        }
    }
    // Even a correctly recomputed checksum must not bless a noncanonical
    // URL or another bytecode format. No mutated table enters the VM.
    let mut alias = TABLE[0];
    alias.name = "oxreact-runtime:///a/../compact.js";
    alias.binding = seal::binding(alias.name, alias.source, alias.bytes);
    assert!(check(&[alias]).is_err());
    let mut wrong_version = TABLE[0];
    wrong_version.bytes = &[0];
    wrong_version.binding = seal::binding(
        wrong_version.name,
        wrong_version.source,
        wrong_version.bytes,
    );
    assert!(check(&[wrong_version]).is_err());
}

#[test]
#[ignore = "timing diagnostic for native builds"]
fn measure_boot_graph() {
    assert_eq!(HOST, TARGET);
    check_table().unwrap();
    let (pack, loader) = loaders();
    let run = |native: bool| {
        let runtime = Runtime::new().unwrap();
        if native {
            runtime.set_loader(PackResolver(pack.clone()), loader());
        } else {
            runtime.set_loader(PackResolver(pack.clone()), Recompile);
        }
        Context::full(&runtime).unwrap().with(|ctx| {
            let before = format::COMPILATIONS.get();
            let start = Instant::now();
            // Include one complete integrity scan per simulated process,
            // even though the real runtime shares it across all its realms.
            if native {
                validate(COMPILER, HOST, TARGET, DESCRIPTOR, TABLE).unwrap();
            }
            let checked = start.elapsed();
            let module = if native {
                loader().load(&ctx, BOOT, None)
            } else {
                Recompile.load(&ctx, BOOT, None)
            }
            .catch(&ctx)
            .unwrap();
            module
                .eval()
                .catch(&ctx)
                .unwrap()
                .1
                .finish::<()>()
                .catch(&ctx)
                .unwrap();
            let elapsed = start.elapsed();
            let count = format::COMPILATIONS.get() - before;
            if native {
                assert_eq!(count, 0);
            } else {
                assert!(count > 1);
            }
            (elapsed.as_micros(), checked.as_micros(), count)
        })
    };
    for i in 0..12 {
        let (old, new) = if i % 2 == 0 {
            (run(false), run(true))
        } else {
            let new = run(true);
            (run(false), new)
        };
        eprintln!(
            "DOM_PAIR recompile_us={} native_us={} scan_us={} compiles={}/{}",
            old.0, new.0, new.1, old.2, new.2
        );
    }
}
