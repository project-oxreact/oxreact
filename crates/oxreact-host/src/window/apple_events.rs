// SPDX-License-Identifier: MIT
//! Launch Services sends URLs and document lists to the application's Apple
//! Event Manager. Register only these two selectors, alongside winit's delegate.
#![allow(unsafe_code)]

use objc2::{
    DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, rc::Retained, sel,
};
use objc2_app_kit::NSApplicationWillFinishLaunchingNotification;
use objc2_foundation::{
    NSAppleEventDescriptor as Descriptor, NSAppleEventManager, NSNotification,
    NSNotificationCenter, NSObject,
};
use oxreact_types::native::OpenTarget;
use std::cell::Cell;

const GET_URL: u32 = u32::from_be_bytes(*b"GURL");
const CORE: u32 = u32::from_be_bytes(*b"aevt");
const OPEN_DOCUMENTS: u32 = u32::from_be_bytes(*b"odoc");
const DIRECT: u32 = u32::from_be_bytes(*b"----");
const ERROR_NUMBER: u32 = u32::from_be_bytes(*b"errn");

struct State {
    events: Vec<(u32, u32)>,
    installed: Cell<bool>,
    submit: Box<dyn Fn(Vec<OpenTarget>) -> bool>,
}

define_class!(
    // SAFETY: NSObject has no subclass initialization requirements beyond init.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "SQDesktopOpenReceiver"]
    #[ivars = State]
    struct Receiver;

    impl Receiver {
        // SAFETY: NSNotificationCenter passes its notification as the sole argument.
        #[unsafe(method(willFinish:))]
        fn will_finish(&self, _note: &NSNotification) {
            // AppKit installs its own standard handlers while launching. Register
            // here so its document handler cannot replace ours during startup.
            let manager = NSAppleEventManager::sharedAppleEventManager();
            for &(class, id) in &self.ivars().events {
                // SAFETY: Receiver implements this exact two-descriptor selector.
                // The main-thread guard retains this receiver until deregistration.
                unsafe {
                    manager.setEventHandler_andSelector_forEventClass_andEventID(
                        self,
                        sel!(handleOpen:withReplyEvent:),
                        class,
                        id,
                    );
                }
            }
            self.ivars().installed.set(true);
        }

        // SAFETY: This is NSAppleEventManager's documented handler ABI: void
        // return and two borrowed NSAppleEventDescriptor objects. A sender
        // that did not request a reply may supply no reply descriptor.
        #[unsafe(method(handleOpen:withReplyEvent:))]
        fn handle_open(&self, event: &Descriptor, reply: Option<&Descriptor>) {
            let accepted = event.paramDescriptorForKeyword(DIRECT)
                .and_then(|direct| decode(event.eventID(), &direct))
                .is_some_and(|targets| (self.ivars().submit)(targets));
            if !accepted {
                if let Some(reply) = reply {
                    // errAEEventNotHandled, returned to a sender waiting for a reply.
                    let error = Descriptor::descriptorWithInt32(-1708);
                    reply.setParamDescriptor_forKeyword(&error, ERROR_NUMBER);
                }
                eprintln!("oxreact-runtime: desktop open was not accepted");
            }
        }
    }
);

fn decode(id: u32, direct: &Descriptor) -> Option<Vec<OpenTarget>> {
    match id {
        GET_URL => Some(vec![OpenTarget::Url(direct.stringValue()?.to_string())]),
        OPEN_DOCUMENTS if direct.descriptorType() == u32::from_be_bytes(*b"list") => {
            let count = direct.numberOfItems();
            if !(1..=4096).contains(&count) {
                return None;
            }
            // Descriptor indexes start at one; Finder's list order is meaningful.
            (1..=count)
                .map(|index| {
                    let file = direct.descriptorAtIndex(index)?.fileURLValue()?;
                    if !file.isFileURL()
                        || file.host().is_some_and(|host| {
                            let host = host.to_string();
                            !host.is_empty() && !host.eq_ignore_ascii_case("localhost")
                        })
                    {
                        return None;
                    }
                    Some(OpenTarget::File(file.to_file_path()?))
                })
                .collect()
        }
        _ => None,
    }
}

pub(super) struct Handlers {
    receiver: Retained<Receiver>,
}

impl Handlers {
    pub(super) fn install(
        urls: bool,
        documents: bool,
        submit: impl Fn(Vec<OpenTarget>) -> bool + 'static,
    ) -> Option<Self> {
        if !urls && !documents {
            return None;
        }
        let mtm = MainThreadMarker::new().expect("winit event loop on main thread");
        let mut events = Vec::new();
        if urls {
            events.push((GET_URL, GET_URL));
        }
        if documents {
            events.push((CORE, OPEN_DOCUMENTS));
        }
        let receiver = Receiver::alloc(mtm).set_ivars(State {
            submit: Box::new(submit),
            events,
            installed: Cell::new(false),
        });
        // SAFETY: Initialize our allocated NSObject subclass once after setting its ivars.
        let receiver: Retained<Receiver> = unsafe { msg_send![super(receiver), init] };
        let center = NSNotificationCenter::defaultCenter();
        // SAFETY: AppKit posts this lifecycle notification on the main thread.
        // The retained receiver implements the required single-notification selector.
        unsafe {
            center.addObserver_selector_name_object(
                &receiver,
                sel!(willFinish:),
                Some(NSApplicationWillFinishLaunchingNotification),
                None,
            );
        }
        Some(Self { receiver })
    }
}

impl Drop for Handlers {
    fn drop(&mut self) {
        // SAFETY: This receiver is still retained and was registered with the default center.
        unsafe { NSNotificationCenter::defaultCenter().removeObserver(&self.receiver) };
        if self.receiver.ivars().installed.get() {
            let manager = NSAppleEventManager::sharedAppleEventManager();
            for &(class, id) in &self.receiver.ivars().events {
                manager.removeEventHandlerForEventClass_andEventID(class, id);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use objc2_foundation::{NSString, NSURL};
    use std::path::PathBuf;

    #[test]
    fn descriptors_preserve_url_text_and_finder_file_order() {
        let text = "ox-notes://open/one%20two?q=three";
        let url = Descriptor::descriptorWithString(&NSString::from_str(text));
        assert_eq!(
            decode(GET_URL, &url),
            Some(vec![OpenTarget::Url(text.into())])
        );
        assert_eq!(decode(OPEN_DOCUMENTS, &url), None);
        let files = Descriptor::listDescriptor();
        assert_eq!(decode(OPEN_DOCUMENTS, &files), None);
        let paths = [
            PathBuf::from("/tmp/B two.note"),
            PathBuf::from("/tmp/A-雪.note"),
        ];
        for (i, path) in paths.iter().enumerate() {
            let url = NSURL::from_file_path(path).unwrap();
            files
                .insertDescriptor_atIndex(&Descriptor::descriptorWithFileURL(&url), i as isize + 1);
        }
        assert_eq!(
            decode(OPEN_DOCUMENTS, &files),
            Some(paths.map(OpenTarget::File).to_vec())
        );
    }
}
