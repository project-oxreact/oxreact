// SPDX-License-Identifier: MIT
use std::sync::mpsc::Sender;

use oxreact_js::document::DocumentTask;
use oxreact_types::engine::{MediaState, ScrollbarProfile};

#[cfg(not(target_os = "macos"))]
pub(crate) fn profile() -> ScrollbarProfile {
    ScrollbarProfile::default()
}

#[cfg(target_os = "macos")]
pub(crate) fn profile() -> ScrollbarProfile {
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSScroller, NSScrollerStyle};
    use objc2_foundation::{NSUserDefaults, ns_string};
    use oxreact_types::engine::ScrollbarTheme;

    let theme = MainThreadMarker::new().map_or(ScrollbarTheme::MacOverlay, |main| {
        if NSScroller::preferredScrollerStyle(main) == NSScrollerStyle::Overlay {
            ScrollbarTheme::MacOverlay
        } else {
            ScrollbarTheme::MacLegacy
        }
    });
    ScrollbarProfile {
        theme,
        jump_on_track_click: NSUserDefaults::standardUserDefaults()
            .boolForKey(ns_string!("AppleScrollerPagingBehavior")),
    }
}

pub(crate) fn refresh(last: &mut MediaState, current: MediaState, tasks: &Sender<DocumentTask>) {
    if *last != current {
        *last = current;
        let _ = tasks.send(DocumentTask::Media(current));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxreact_types::engine::ScrollbarTheme;
    use std::sync::mpsc;

    #[test]
    fn scrollbar_preferences_reach_each_window_once() {
        let overlay = MediaState {
            scrollbars: ScrollbarProfile {
                theme: ScrollbarTheme::MacOverlay,
                jump_on_track_click: false,
            },
            ..Default::default()
        };
        let mut legacy = overlay;
        legacy.scrollbars.theme = ScrollbarTheme::MacLegacy;
        legacy.scrollbars.jump_on_track_click = true;
        let (mut first, mut second) = (overlay, overlay);
        let (first_tasks, a) = mpsc::channel();
        let (second_tasks, b) = mpsc::channel();
        refresh(&mut first, legacy, &first_tasks);
        refresh(&mut first, legacy, &first_tasks);
        assert!(matches!(a.try_recv(), Ok(DocumentTask::Media(media)) if media == legacy));
        assert!(a.try_recv().is_err() && b.try_recv().is_err());
        refresh(&mut second, legacy, &second_tasks);
        assert!(matches!(b.try_recv(), Ok(DocumentTask::Media(media)) if media == legacy));
    }
}
