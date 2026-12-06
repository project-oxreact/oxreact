// SPDX-License-Identifier: MIT
//! Retain launches until the page subscribes and the module dispatcher starts.
//! Both recipients see the same order independent of which one is ready first.

use super::activation::{Associations, Launch};
use squark_types::native::{Activation, ActivationSource};
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
};

const CAPACITY: usize = 256;

pub(crate) struct Launches {
    associations: Associations,
    pub(crate) initial: Arc<Activation>,
    backlog: Mutex<Backlog>,
}

struct Backlog {
    last_id: u64,
    page: VecDeque<Arc<Activation>>,
    modules: Option<VecDeque<Arc<Activation>>>,
}

impl Launches {
    pub(crate) fn new(associations: Associations, launch: Launch, modules: bool) -> Self {
        let initial = Arc::new(associations.activation(1, ActivationSource::Initial, launch));
        Self {
            associations,
            backlog: Mutex::new(Backlog {
                last_id: initial.id,
                page: VecDeque::from([initial.clone()]),
                modules: modules.then(|| VecDeque::from([initial.clone()])),
            }),
            initial,
        }
    }

    /// Wake while holding the queue lock. The consumer cannot drain before the
    /// insertion and a closed event loop cannot acknowledge a launch.
    pub(crate) fn submit(&self, launch: Launch, wake: impl FnOnce() -> bool) -> bool {
        let mut backlog = self.backlog.lock().unwrap();
        if backlog.page.len() == CAPACITY
            || backlog
                .modules
                .as_ref()
                .is_some_and(|q| q.len() == CAPACITY)
        {
            return false;
        }
        let Some(id) = backlog.last_id.checked_add(1) else {
            return false;
        };
        if !wake() {
            return false;
        }
        let event = Arc::new(self.associations.activation(
            id,
            ActivationSource::SecondLaunch,
            launch,
        ));
        backlog.last_id = id;
        backlog.page.push_back(event.clone());
        if let Some(modules) = &mut backlog.modules {
            modules.push_back(event);
        }
        true
    }

    pub(crate) fn take_page(&self) -> VecDeque<Arc<Activation>> {
        std::mem::take(&mut self.backlog.lock().unwrap().page)
    }

    pub(crate) fn take_modules(&self) -> VecDeque<Arc<Activation>> {
        self.backlog
            .lock()
            .unwrap()
            .modules
            .as_mut()
            .map(std::mem::take)
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn early_launches_reach_each_recipient_once_in_order() {
        let launch = Launch {
            cwd: std::env::temp_dir(),
            argv: vec!["notes://one".into()],
        };
        let associations =
            serde_json::from_value(serde_json::json!({"urlSchemes":["notes"]})).unwrap();
        let launches = Launches::new(associations, launch.clone(), true);
        assert!(!launches.submit(launch.clone(), || false));
        assert!(launches.submit(launch.clone(), || true));
        let page = launches.take_page();
        assert_eq!(page.iter().map(|a| a.id).collect::<Vec<_>>(), [1, 2]);
        assert_eq!(launches.take_modules(), page);
        assert!(launches.take_modules().is_empty());
        assert!(launches.take_page().is_empty());
        assert_eq!(launches.initial.id, 1);
        for _ in 0..CAPACITY {
            assert!(launches.submit(launch.clone(), || true));
        }
        assert!(!launches.submit(launch, || true));
    }
}
