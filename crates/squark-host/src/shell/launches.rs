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
    page: VecDeque<PageCopy>,
    modules: Option<VecDeque<Arc<Activation>>>,
}

struct PageCopy {
    event: Arc<Activation>,
    handled_by_module: bool,
}

impl Launches {
    pub(crate) fn new(associations: Associations, launch: Launch, modules: bool) -> Self {
        let initial = Arc::new(associations.activation(1, ActivationSource::Initial, launch));
        Self {
            associations,
            backlog: Mutex::new(Backlog {
                last_id: initial.id,
                page: VecDeque::from([PageCopy {
                    event: initial.clone(),
                    handled_by_module: false,
                }]),
                modules: modules.then(|| VecDeque::from([initial.clone()])),
            }),
            initial,
        }
    }

    /// Wake while holding the queue lock. The consumer cannot drain before the
    /// insertion and a closed event loop cannot acknowledge a launch.
    pub(crate) fn submit(&self, launch: Launch, wake: impl FnOnce() -> bool) -> bool {
        let mut backlog = self.backlog.lock().unwrap();
        if backlog
            .modules
            .as_ref()
            .is_some_and(|q| q.len() == CAPACITY)
        {
            return false;
        }
        let expire = if backlog.page.len() == CAPACITY {
            let Some(index) = backlog.page.iter().position(|copy| copy.handled_by_module) else {
                return false;
            };
            Some(index)
        } else {
            None
        };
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
        let expired = expire.and_then(|index| backlog.page.remove(index));
        backlog.page.push_back(PageCopy {
            event: event.clone(),
            handled_by_module: false,
        });
        if let Some(modules) = &mut backlog.modules {
            modules.push_back(event);
        }
        drop(backlog);
        if let Some(copy) = expired {
            eprintln!(
                "squark-runtime: expired page replay of activation {} after native handling",
                copy.event.id
            );
        }
        true
    }

    pub(crate) fn module_handled(&self, id: u64) {
        let mut backlog = self.backlog.lock().unwrap();
        if let Some(copy) = backlog.page.iter_mut().find(|copy| copy.event.id == id) {
            copy.handled_by_module = true;
        }
    }

    pub(crate) fn take_page(&self) -> VecDeque<Arc<Activation>> {
        self.backlog
            .lock()
            .unwrap()
            .page
            .drain(..)
            .map(|copy| copy.event)
            .collect()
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
    #[test]
    fn overflow_expires_only_the_oldest_successfully_handled_copy() {
        let launch = Launch {
            cwd: std::env::temp_dir(),
            argv: vec![],
        };
        let queue = Launches::new(Associations::default(), launch.clone(), true);
        for _ in 1..CAPACITY {
            assert!(queue.submit(launch.clone(), || true));
        }
        // Dispatching without an interested handler leaves every copy protected.
        assert_eq!(queue.take_modules().len(), CAPACITY);
        assert!(!queue.submit(launch.clone(), || panic!("no space")));
        queue.module_handled(4);
        queue.module_handled(2);
        assert!(!queue.submit(launch.clone(), || false));
        assert!(queue.submit(launch.clone(), || true));
        let ids: Vec<_> = queue.take_page().into_iter().map(|a| a.id).collect();
        let expected: Vec<_> = (1..=CAPACITY as u64 + 1).filter(|id| *id != 2).collect();
        assert_eq!(ids, expected);
        assert_eq!(
            queue.take_modules().front().unwrap().id,
            CAPACITY as u64 + 1
        );
    }
}
