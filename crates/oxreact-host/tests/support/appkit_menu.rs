// SPDX-License-Identifier: MIT

//! Exercise the actual AppKit menu on the main queue of the fixture runtime.

use std::{
    thread,
    time::{Duration, Instant},
};

use dispatch2::DispatchQueue;
use objc2_app_kit::{NSApplication, NSEvent, NSEventModifierFlags, NSEventType, NSMenu};
use objc2_foundation::{MainThreadMarker, NSPoint, NSString};
use oxreact_types::native::NativeReply;
use serde_json::{Value, json};

fn snapshot(menu: &NSMenu) -> Value {
    Value::Array(
        menu.itemArray()
            .iter()
            .map(|item| {
                json!({
                    "title": item.title().to_string(),
                    "key": item.keyEquivalent().to_string(),
                    "enabled": item.isEnabled(),
                    "checked": item.state() == 1,
                    "items": item.submenu().map(|submenu| snapshot(&submenu)),
                })
            })
            .collect(),
    )
}

fn wait_on_main(mut perform: impl FnMut(&NSMenu) -> bool + Send) -> bool {
    let deadline = Instant::now() + Duration::from_secs(6);
    while Instant::now() < deadline {
        let mut done = false;
        DispatchQueue::main().exec_sync(|| {
            let app = NSApplication::sharedApplication(MainThreadMarker::new().unwrap());
            if let Some(menu) = app.mainMenu() {
                done = perform(&menu);
            }
        });
        if done {
            return true;
        }
        thread::sleep(Duration::from_millis(20));
    }
    false
}

// Wait for the zero-window app menu before sending a real NSEvent.
fn key_at_zero(key: &str) -> bool {
    wait_on_main(|menu| {
        let Some(sub) = menu.itemAtIndex(0).and_then(|item| item.submenu()) else {
            return false;
        };
        if !sub
            .itemArray()
            .iter()
            .any(|item| item.keyEquivalent().to_string() == key)
        {
            return false;
        }
        let text = NSString::from_str(key);
        let event = NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
            NSEventType::KeyDown, NSPoint::new(0.0, 0.0), NSEventModifierFlags::Command, 0.0, 0, None, &text, &text, false, if key == "q" {12} else {45}
        ).unwrap();
        menu.performKeyEquivalent(&event)
    })
}

/// Occluded windows receive no Metal drawable. Exercise AppKit directly
/// from startup, independently of presentation and the test-control socket.
pub(super) fn run_startup_probe() {
    thread::spawn(|| {
        for key in ["n", "q"] {
            let selected = wait_on_main(|menu| {
                let Some(file) = menu
                    .itemWithTitle(&NSString::from_str("File"))
                    .and_then(|item| item.submenu())
                else {
                    return false;
                };
                let items = file.itemArray();
                let Some(index) = items
                    .iter()
                    .position(|item| item.title().to_string().starts_with("Save"))
                else {
                    return false;
                };
                assert!(items.objectAtIndex(index).keyEquivalent().is_empty());
                assert!(
                    !file
                        .itemWithTitle(&NSString::from_str("Disabled\tCmdOrCtrl+D"))
                        .unwrap()
                        .isEnabled()
                );
                let app = menu.itemAtIndex(0).unwrap().submenu().unwrap();
                let titles: Vec<_> = app
                    .itemArray()
                    .iter()
                    .map(|item| item.title().to_string())
                    .collect();
                for title in [
                    "About runtime-menu-pack",
                    "New Window",
                    "Hide runtime-menu-pack",
                    "Hide Others",
                    "Show All",
                    "Quit runtime-menu-pack",
                ] {
                    assert!(titles.iter().any(|t| t == title), "{titles:?}");
                }
                assert!(
                    app.itemWithTitle(&NSString::from_str("Quit runtime-menu-pack"))
                        .unwrap()
                        .keyEquivalent()
                        .is_empty()
                );
                eprintln!("native-fixture AppKit selected Save");
                file.performActionForItemAtIndex(index as isize);
                true
            });
            if !selected || !key_at_zero(key) {
                eprintln!("native-fixture startup probe failed at Cmd+{key}");
                return;
            }
            eprintln!("native-fixture AppKit performed Cmd+{key}");
        }
    });
}

pub(super) fn invoke(data: &str, reply: NativeReply) {
    let args: Value = serde_json::from_str(data).unwrap();
    DispatchQueue::main().exec_async(move || {
        let app = NSApplication::sharedApplication(MainThreadMarker::new().unwrap());
        let result = app
            .mainMenu()
            .ok_or("no installed NSMenu")
            .and_then(|mut menu| {
                if let Some(key) = args["atZero"].as_str() {
                    let key = key.to_owned();
                    thread::spawn(move || {
                        key_at_zero(&key);
                    });
                } else if let Some(title) = args["focus"].as_str() {
                    let window = app
                        .windows()
                        .iter()
                        .find(|w| w.title().to_string() == title)
                        .ok_or("no window with that title")?;
                    window.makeKeyAndOrderFront(None);
                } else if let Some(path) = args["click"].as_array() {
                    let (last, parents) = path.split_last().ok_or("empty NSMenu path")?;
                    for index in parents {
                        menu = menu
                            .itemAtIndex(index.as_i64().unwrap() as isize)
                            .and_then(|item| item.submenu())
                            .ok_or("missing submenu")?;
                    }
                    let index = last.as_i64().unwrap() as isize;
                    let item = menu.itemAtIndex(index).ok_or("missing menu leaf")?;
                    if !item.isEnabled() {
                        return Err("disabled menu leaf");
                    }
                    menu.performActionForItemAtIndex(index);
                } else {
                    return Ok(snapshot(&menu));
                }
                Ok(json!(true))
            });
        reply(
            result
                .map(|v| v.to_string())
                .map_err(|e| json!(e).to_string()),
        );
    });
}
