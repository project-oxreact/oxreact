// SPDX-License-Identifier: MIT

use std::{
    collections::BTreeMap,
    ffi::OsString,
    sync::{Arc, Weak},
};

use oxreact_types::{
    host::{ActivationReceiver, AppWindowId},
    native::{NativeDispatcher, ShellEvent},
};
use serde_json::Value;
use winit::event_loop::EventLoopProxy;

use super::{Event, WindowRegistry, WindowState};
use crate::shell::instance::{self, Election, Primary};
use crate::{
    HostError, failure,
    shell::{
        activation::{Associations, Launch},
        launches::Launches,
    },
};

#[derive(Default)]
pub(super) struct DesktopLaunches {
    pub(super) launches: Option<Arc<Launches>>,
    observers: BTreeMap<AppWindowId, Weak<ActivationReceiver>>,
    pub(super) modules_ready: bool,
    #[cfg(target_os = "macos")]
    apple_events: Option<super::apple_events::Handlers>,
    owner: Option<Primary>,
    server: Option<instance::Server>,
}

impl DesktopLaunches {
    /// None means another instance accepted the launch. No window, renderer or
    /// JS engine is needed in that process.
    pub(super) fn start(
        manifest: Option<&Value>,
        argv: Vec<OsString>,
        has_modules: bool,
        isolated: bool,
    ) -> Result<Option<Self>, HostError> {
        let shell: Associations = manifest
            .and_then(|m| m.get("shell"))
            .cloned()
            .map(serde_json::from_value)
            .transpose()
            .map_err(|e| failure("PackError", e))?
            .unwrap_or_default();
        if !shell.single_instance {
            if !argv.is_empty() {
                return Err(failure(
                    "LaunchError",
                    "this app does not handle desktop launches",
                ));
            }
            return Ok(Some(Self::default()));
        }
        let launch = Launch {
            argv,
            cwd: std::env::current_dir().map_err(|e| failure("LaunchError", e))?,
        };
        let mut result = Self::default();
        if !isolated {
            let identity = instance_identity(manifest.unwrap())?;
            match instance::elect(&identity, &launch).map_err(|e| failure("LaunchError", e))? {
                Election::Forwarded => return Ok(None),
                Election::Primary(owner) => result.owner = Some(owner),
            }
        }
        result.launches = Some(Arc::new(Launches::new(shell, launch, has_modules)));
        Ok(Some(result))
    }

    pub(super) fn listen(&mut self, proxy: EventLoopProxy<Event>) -> Result<(), HostError> {
        if let Some(owner) = self.owner.take() {
            let launches = self.launches.as_ref().unwrap().clone();
            #[cfg(target_os = "macos")]
            {
                let (urls, documents) = launches.apple_event_types();
                let queue = launches.clone();
                let events = proxy.clone();
                self.apple_events =
                    super::apple_events::Handlers::install(urls, documents, move |targets| {
                        queue.desktop_open(targets, || {
                            events.send_event(Event::DeliverActivations).is_ok()
                        })
                    });
            }
            self.server = Some(
                owner
                    .serve(move |launch| {
                        launches.submit(launch, || {
                            proxy.send_event(Event::DeliverActivations).is_ok()
                        })
                    })
                    .map_err(|e| failure("LaunchError", e))?,
            );
        }
        Ok(())
    }

    pub(super) fn watch(&mut self, id: AppWindowId, observer: Weak<ActivationReceiver>) {
        self.observers.insert(id, observer);
    }

    pub(super) fn deliver(
        &mut self,
        windows: &WindowRegistry<WindowState>,
        native: Option<&dyn NativeDispatcher>,
    ) {
        let Some(launches) = &self.launches else {
            return;
        };
        self.observers.retain(|id, observer| {
            windows.lookup(Some(*id)).is_ok() && observer.strong_count() != 0
        });
        if let Some(observer) = self.observers.values().find_map(Weak::upgrade) {
            for event in launches.take_page() {
                observer(event);
            }
        }
        if self.modules_ready
            && let Some(dispatcher) = native
        {
            for event in launches.take_modules() {
                if dispatcher.shell_event(&ShellEvent::Activation((*event).clone())) {
                    launches.module_handled(event.id);
                }
            }
        }
    }
}

fn instance_identity(manifest: &Value) -> Result<String, HostError> {
    let (namespace, key) = if manifest.get("dev").is_some() {
        ("dev", "/dev/project")
    } else {
        ("app", "/distribution/identifier")
    };
    let id = manifest
        .pointer(key)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| failure("PackError", format!("single-instance manifest lacks {key}")))?;
    Ok(format!("{namespace}\0{id}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn checkout_and_distribution_identity_are_independent_of_display_names() {
        let app = json!({"app_name":"A", "distribution":{"identifier":"org.example.notes"}});
        let id = instance_identity(&app).unwrap();
        let mut renamed = app.clone();
        renamed["app_name"] = json!("B");
        assert_eq!(instance_identity(&renamed).unwrap(), id);
        renamed["dev"] = json!({"project":"file:///checkout/notes/"});
        assert_ne!(instance_identity(&renamed).unwrap(), id);
        renamed["dev"] = json!({});
        assert!(instance_identity(&renamed).is_err());
    }
}
