// SPDX-License-Identifier: MIT
//! Retain launches until the page subscribes and the module dispatcher starts.
//! Both recipients see the same order independent of which one is ready first.

use super::activation::{Associations, Launch};
use oxreact_types::native::{Activation, ActivationSource};
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
};

const CAPACITY: usize = 256;

pub(crate) struct Launches {
    associations: Associations,
    backlog: Mutex<Backlog>,
}

struct Backlog {
    initial: Arc<Activation>,
    initial_observed: bool,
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
                initial,
                initial_observed: false,
            }),
        }
    }

    pub(crate) fn initial(&self) -> Arc<Activation> {
        let mut backlog = self.backlog.lock().unwrap();
        backlog.initial_observed = true;
        backlog.initial.clone()
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn apple_event_types(&self) -> (bool, bool) {
        self.associations.apple_event_types()
    }

    #[cfg(any(test, target_os = "macos"))]
    pub(crate) fn desktop_open(
        &self,
        targets: Vec<oxreact_types::native::OpenTarget>,
        wake: impl FnOnce() -> bool,
    ) -> bool {
        let targets: Vec<_> = targets
            .into_iter()
            .filter(|target| self.associations.accepts_desktop(target))
            .collect();
        if targets.is_empty() {
            return false;
        }
        self.enqueue(
            Activation {
                id: 0,
                source: ActivationSource::Desktop,
                argv: Vec::new(),
                cwd: None,
                targets,
            },
            wake,
        )
    }

    pub(crate) fn submit(&self, launch: Launch, wake: impl FnOnce() -> bool) -> bool {
        self.enqueue(
            self.associations
                .activation(0, ActivationSource::SecondLaunch, launch),
            wake,
        )
    }

    /// Wake while holding the queue lock. A consumer cannot drain before the
    /// insertion, and a closed event loop cannot acknowledge an open.
    fn enqueue(&self, mut event: Activation, wake: impl FnOnce() -> bool) -> bool {
        let mut backlog = self.backlog.lock().unwrap();
        if event.source == ActivationSource::Desktop
            && !backlog.initial_observed
            && backlog.initial.argv.is_empty()
            && backlog.initial.targets.is_empty()
        {
            // Launch Services supplies the initial open separately from argv.
            // Publish it under the startup ID to both waiting recipients.
            if !wake() {
                return false;
            }
            let mut initial = (*backlog.initial).clone();
            initial.targets = event.targets;
            let initial = Arc::new(initial);
            backlog
                .page
                .front_mut()
                .expect("unobserved initial launch")
                .event = initial.clone();
            if let Some(modules) = &mut backlog.modules {
                *modules.front_mut().expect("unobserved initial launch") = initial.clone();
            }
            backlog.initial = initial;
            return true;
        }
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
        event.id = id;
        let event = Arc::new(event);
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
                "oxreact-runtime: expired page replay of activation {} after native handling",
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
        let mut backlog = self.backlog.lock().unwrap();
        backlog.initial_observed = true;
        backlog.page.drain(..).map(|copy| copy.event).collect()
    }

    pub(crate) fn take_modules(&self) -> VecDeque<Arc<Activation>> {
        let mut backlog = self.backlog.lock().unwrap();
        backlog.initial_observed = true;
        backlog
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
        assert_eq!(launches.initial().id, 1);
        for _ in 0..CAPACITY {
            assert!(launches.submit(launch.clone(), || true));
        }
        assert!(!launches.submit(launch, || true));
    }
    #[test]
    fn desktop_opens_preserve_the_initial_id_and_do_not_become_second_launches() {
        use oxreact_types::native::OpenTarget;
        let shell = serde_json::from_value(serde_json::json!({"urlSchemes":["notes"]})).unwrap();
        let empty = Launch {
            argv: vec![],
            cwd: std::env::temp_dir(),
        };
        let queue = Launches::new(shell, empty.clone(), true);
        let url = OpenTarget::Url("notes://document".into());
        assert!(!queue.desktop_open(
            vec![OpenTarget::Url("other://document".into())],
            || panic!()
        ));
        assert!(!queue.desktop_open(vec![url.clone()], || false));
        assert!(queue.desktop_open(vec![url.clone()], || true));
        let initial = queue.initial();
        assert_eq!(initial.source, ActivationSource::Initial);
        assert_eq!(initial.targets, std::slice::from_ref(&url));
        assert_eq!(initial.id, 1);
        assert!(queue.desktop_open(vec![url], || true));
        assert!(queue.submit(empty, || true));
        let events = queue.take_page();
        assert_eq!(events, queue.take_modules());
        assert_eq!(events.len(), 3);
        assert_eq!(events[0], initial);
        assert_eq!(events[1].id, 2);
        assert_eq!(events[1].source, ActivationSource::Desktop);
        assert!(events[1].argv.is_empty() && events[1].cwd.is_none());
        assert_eq!(events[2].source, ActivationSource::SecondLaunch);
        assert_eq!(queue.initial(), initial);
    }

    #[test]
    fn opening_after_a_plain_start_keeps_the_published_initial_snapshot() {
        use oxreact_types::native::OpenTarget;
        let shell = serde_json::from_value(
            serde_json::json!({"fileAssociations":[{"extensions":["note"]}]}),
        )
        .unwrap();
        let dir = std::env::temp_dir();
        let queue = Launches::new(
            shell,
            Launch {
                argv: vec![],
                cwd: dir.clone(),
            },
            false,
        );
        let initial = queue.initial();
        let good = OpenTarget::File(dir.join("doc.NoTe"));
        assert!(queue.desktop_open(
            vec![OpenTarget::File(dir.join("unknown.txt")), good.clone()],
            || true
        ));
        let events = queue.take_page();
        assert_eq!(initial.targets.len(), 0);
        assert_eq!(events[1].targets, [good]);
        assert_eq!(queue.initial(), initial);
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
