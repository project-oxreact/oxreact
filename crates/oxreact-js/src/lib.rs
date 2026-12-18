// SPDX-License-Identifier: MIT

//! JavaScript runtime support for Oxreact.

#![allow(unsafe_code)]

mod bindings;
mod bitmap;
mod broadcast;
/// Resources shared by related windows and inherited by their frames and workers.
#[derive(Clone, Default, Debug)]
pub struct AppOrigins {
    pub blobs: BlobRegistry,
    broadcast: broadcast::BroadcastHub,
    storage: storage::StorageAreas,
}
pub mod bootstrap;
mod canvas;
mod clone_value;
mod context_slots;
mod crash;
mod crypto;
pub use crash::install_fatal_handler;
mod css;
mod data;
pub mod document;
mod errors;
mod fonts;
mod idb_coordinator;
mod input;
pub mod inspector;
mod loader;
mod menu;
mod module_cache;
mod native;
mod navigation;
mod network;
mod observer;
mod platform;
pub use oxreact_types::realm;
mod rejections;
mod scroll;
mod shutdown;
mod storage;
mod v8_realm;
mod wasm;
mod windows;
mod worker;
mod xml;

pub mod task_loop;

fn isolate_params() -> v8::CreateParams {
    // V8's scavenger divides the young generation between two semi-spaces
    // and a large-object space. This allows 4 MiB per semi-space.
    v8::CreateParams::default().set_max_young_generation_size_in_bytes(12 * 1024 * 1024)
}

/// Initializes V8 once for every unit test in this crate.
#[cfg(test)]
pub(crate) fn initialize_test_v8() {
    static V8: std::sync::Once = std::sync::Once::new();
    V8.call_once(|| {
        v8::V8::initialize_platform(v8::new_default_platform(0, false).make_shared());
        v8::V8::initialize();
    });
}

pub use canvas::CanvasBackend;
pub use data::{BlobAsset, BlobRegistry};
pub use errors::{
    ErrorRealm, ScriptError, ScriptErrorKind, ScriptErrorObserver, ScriptErrorObservers,
};
pub use loader::ScriptSources;
pub use shutdown::DocumentShutdown;
pub use storage::app_data_directory;
pub use v8_realm::{engine_info, initialize_engine};

#[cfg(test)]
mod tests {
    #[test]
    fn allocation_burst_respects_young_generation_limit() {
        super::initialize_test_v8();
        let params = super::isolate_params();
        assert_eq!(
            params.max_young_generation_size_in_bytes(),
            12 * 1024 * 1024
        );
        let mut isolate = v8::Isolate::new(params);
        v8::scope!(let scope, &mut isolate);
        let context = v8::Context::new(scope, Default::default());
        let scope = &mut v8::ContextScope::new(scope, context);
        let code = v8::String::new(
            scope,
            "
            let batch;
            for (let i = 0; i < 24; i++) {
                batch = Array.from({ length: 32000 }, (_, n) => ({ n }));
            }
            batch[31999].n
        ",
        )
        .unwrap();
        let result = v8::Script::compile(scope, code, None)
            .unwrap()
            .run(scope)
            .unwrap();
        assert_eq!(result.int32_value(scope), Some(31999));

        let spaces: Vec<_> = (0..scope.number_of_heap_spaces())
            .filter_map(|i| scope.get_heap_space_statistics(i))
            .collect();
        let size = |name: &str| {
            spaces
                .iter()
                .find(|s| s.space_name().to_bytes() == name.as_bytes())
                .unwrap()
                .space_size()
        };
        let new_space = size("new_space");
        let large_objects = size("new_large_object_space");
        eprintln!(
            "new_space={new_space} new_large_object_space={large_objects} old_space={}",
            size("old_space")
        );
        assert!((1..=8 * 1024 * 1024).contains(&new_space));
        assert!(new_space + large_objects <= 12 * 1024 * 1024);
    }
}
