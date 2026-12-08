// SPDX-License-Identifier: MIT

//! Host input messages crossing into the document realm and their replies.

use std::{
    sync::{Arc, mpsc::Sender},
    time::Instant,
};

use oxreact_types::{
    Point,
    host::{
        DropInput, ImeKind, Input, InputTask, KeyKind, PointerKind, PointerSample, PointerType,
    },
    render::InputCoordinates,
};
use v8::{Function, Local, Object, PinScope, Value};

use crate::{
    bindings::{set, unsigned, with_bridge},
    context_slots::ContextSlots,
    document::{DocumentError, millis},
    task_loop::call,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InputResult {
    pub request: u32,
    pub default_prevented: bool,
}

impl InputResult {
    pub(crate) fn discarded(request: u32) -> Self {
        Self {
            request,
            default_prevented: true,
        }
    }
}

#[derive(Debug)]
pub(crate) struct QueuedInput {
    pub task: InputTask,
    pub coordinates: Option<Arc<dyn InputCoordinates>>,
    pub reply: Option<Sender<Result<InputResult, DocumentError>>>,
    previous_samples: Vec<PointerSample>,
}

impl QueuedInput {
    pub fn new(
        task: InputTask,
        reply: Option<Sender<Result<InputResult, DocumentError>>>,
        coordinates: Option<Arc<dyn InputCoordinates>>,
    ) -> Self {
        Self {
            task,
            reply,
            coordinates,
            previous_samples: Vec::new(),
        }
    }

    pub fn is_deferred_move(&self) -> bool {
        self.reply.is_none()
            && matches!(
                self.task.input,
                Input::Pointer {
                    kind: PointerKind::Move,
                    boundary_update: false,
                    ..
                }
            )
    }

    pub fn finish(&mut self) {
        if !self.previous_samples.is_empty()
            && let Input::Pointer { samples, .. } = &mut self.task.input
        {
            let mut merged = std::mem::take(&mut self.previous_samples);
            merged.extend(std::mem::take(samples).into_vec());
            merged.sort_by_key(|sample| sample.time);
            *samples = merged.into_boxed_slice();
        }
    }

    /// Keep only the newest move across consecutive, compatible messages.
    /// The older samples stay available to getCoalescedEvents().
    pub fn coalesce(&mut self, next: &mut Self) -> bool {
        let same_coordinates = match (&self.coordinates, &next.coordinates) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        };
        if !same_coordinates
            || self.reply.is_some()
            || next.reply.is_some()
            || self.task.document != next.task.document
            || self.task.target != next.task.target
            || self.task.related != next.task.related
            || self.task.modifiers != next.task.modifiers
            || self.task.time > next.task.time
        {
            return false;
        }
        let Input::Pointer {
            kind: PointerKind::Move,
            boundary_update: false,
            id,
            device,
            primary,
            css,
            pressure,
            buttons,
            samples,
            ..
        } = &mut self.task.input
        else {
            return false;
        };
        let Input::Pointer {
            kind: PointerKind::Move,
            boundary_update: false,
            id: next_id,
            device: next_device,
            primary: next_primary,
            buttons: next_buttons,
            ..
        } = &next.task.input
        else {
            return false;
        };
        if (*id, *device, *primary, *buttons)
            != (*next_id, *next_device, *next_primary, *next_buttons)
        {
            return false;
        }
        self.previous_samples
            .extend(std::mem::take(samples).into_vec());
        self.previous_samples.push(PointerSample {
            time: self.task.time,
            css: *css,
            pressure: *pressure,
        });
        std::mem::swap(&mut self.task, &mut next.task);
        true
    }
}

struct Reply {
    request: u32,
    prevented: Option<bool>,
}

pub(crate) fn install(scope: &mut PinScope<'_, '_>, host: Local<'_, Object>) -> Option<()> {
    let callback = Function::new(scope, input_result)?;
    set(scope, host, "inputResult", callback.into())?;
    let checkpoint = Function::new(scope, microtask_checkpoint)?;
    set(scope, host, "microtaskCheckpoint", checkpoint.into())?;
    let drag_image = Function::new(scope, drag_image)?;
    set(scope, host, "dragImage", drag_image.into())?;
    let drag_image_move = Function::new(scope, drag_image_move)?;
    set(scope, host, "dragImageMove", drag_image_move.into())
}

fn finite_f32(scope: &mut PinScope<'_, '_>, value: Local<'_, Value>) -> Option<f32> {
    let number = value.number_value(scope)?;
    number.is_finite().then_some(number as f32)
}

fn drag_image(
    scope: &mut PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments,
    _: v8::ReturnValue,
) {
    let Some(raw_id) = unsigned(args.get(0)) else {
        return;
    };
    let (Some(hx), Some(hy), Some(px), Some(py)) = (
        finite_f32(scope, args.get(1)),
        finite_f32(scope, args.get(2)),
        finite_f32(scope, args.get(3)),
        finite_f32(scope, args.get(4)),
    ) else {
        return;
    };
    with_bridge(scope, |bridge| {
        bridge.set_drag_image(raw_id, Point { x: hx, y: hy }, Point { x: px, y: py });
    });
}

fn drag_image_move(
    scope: &mut PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments,
    _: v8::ReturnValue,
) {
    let (Some(px), Some(py)) = (
        finite_f32(scope, args.get(0)),
        finite_f32(scope, args.get(1)),
    ) else {
        return;
    };
    with_bridge(scope, |bridge| {
        bridge.move_drag_image(Point { x: px, y: py });
    });
}

/// oxreact-dom calls this after each listener of host input, when the only
/// script on the stack is its own dispatch, as a browser's event loop runs
/// microtasks after each such callback. A checkpoint already in progress
/// makes this a no-op.
fn microtask_checkpoint(
    scope: &mut PinScope<'_, '_>,
    _: v8::FunctionCallbackArguments,
    _: v8::ReturnValue,
) {
    scope.perform_microtask_checkpoint();
}

fn input_result(
    scope: &mut PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments,
    _: v8::ReturnValue,
) {
    let (Ok(request), Ok(prevented)) = (
        Local::<v8::Uint32>::try_from(args.get(0)),
        Local::<v8::Boolean>::try_from(args.get(1)),
    ) else {
        return;
    };
    if let Some(reply) = scope.context_slot_mut::<Reply>()
        && reply.request == request.value()
        && reply.prevented.is_none()
    {
        reply.prevented = Some(prevented.is_true());
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DropHoverPhase {
    Combined,
    Enter,
    Over,
}

pub(crate) fn dispatch<'s>(
    scope: &mut PinScope<'s, '_>,
    dispatcher: Local<'s, Function>,
    task: &InputTask,
    cancelable: bool,
    origin: Instant,
    coordinates: Option<&dyn InputCoordinates>,
    drop_phase: DropHoverPhase,
) -> Result<InputResult, DocumentError> {
    let request = task.request;
    let message = encode(scope, task, cancelable, origin, coordinates, drop_phase)
        .ok_or_else(|| DocumentError::Setup("could not encode host input".into()))?;
    scope.set_context_slot(Reply {
        request,
        prevented: None,
    });
    let result = call(scope, dispatcher, &[message.into()]);
    let reply = scope.remove_context_slot::<Reply>();
    result.map_err(|error| DocumentError::JavaScript(error.to_string()))?;
    let default_prevented = reply
        .and_then(|reply| reply.prevented)
        .ok_or_else(|| DocumentError::JavaScript("host input did not return inputResult".into()))?;
    Ok(InputResult {
        request,
        default_prevented,
    })
}

pub(crate) fn position(input: &Input) -> Option<Point> {
    match input {
        Input::Pointer { css, .. }
        | Input::Wheel { css, .. }
        | Input::Drop(
            DropInput::Hover { css, .. } | DropInput::Leave { css } | DropInput::Drop { css, .. },
        ) => Some(*css),
        Input::Key { .. } | Input::Ime { .. } => None,
    }
}

fn encode<'s>(
    scope: &mut PinScope<'s, '_>,
    task: &InputTask,
    cancelable: bool,
    origin: Instant,
    coordinates: Option<&dyn InputCoordinates>,
    drop_phase: DropHoverPhase,
) -> Option<Local<'s, Object>> {
    let msg = Object::new(scope);
    numbers(
        scope,
        msg,
        [
            ("id", task.request.into()),
            ("target", task.target.raw().into()),
            ("related", task.related.raw().into()),
            ("time", millis(task.time, origin)),
        ],
    )?;
    boolean(scope, msg, "cancelable", cancelable)?;

    let fields = Object::new(scope);
    for (name, value) in [
        ("altKey", task.modifiers.alt),
        ("ctrlKey", task.modifiers.ctrl),
        ("metaKey", task.modifiers.meta),
        ("shiftKey", task.modifiers.shift),
    ] {
        boolean(scope, fields, name, value)?;
    }
    let position = |scope: &mut PinScope, object: Local<Object>, window: Point| {
        let local = match coordinates {
            Some(view) => view.document_point(task.document, window)?,
            None => window,
        };
        numbers(
            scope,
            object,
            [
                ("x", local.x.into()),
                ("y", local.y.into()),
                ("screenX", window.x.into()),
                ("screenY", window.y.into()),
            ],
        )
    };
    let kind = match &task.input {
        Input::Pointer {
            kind,
            boundary_update,
            scrollbar,
            click_count,
            id,
            device,
            primary,
            css,
            pressure,
            button,
            buttons,
            samples,
            ..
        } => {
            position(scope, fields, *css)?;
            numbers(
                scope,
                fields,
                [
                    ("pointerId", (*id).into()),
                    ("pressure", (*pressure).into()),
                    ("button", (*button).into()),
                    ("buttons", (*buttons).into()),
                ],
            )?;
            string(
                scope,
                fields,
                "pointerType",
                match device {
                    PointerType::Mouse => "mouse",
                    PointerType::Pen => "pen",
                    PointerType::Touch => "touch",
                },
            )?;
            boolean(scope, fields, "isPrimary", *primary)?;
            boolean(scope, fields, "boundaryUpdate", *boundary_update)?;
            boolean(scope, fields, "scrollbar", *scrollbar)?;
            if let Some(click_count) = click_count {
                numbers(scope, fields, [("clickCount", f64::from(*click_count))])?;
            }
            let samples = samples
                .iter()
                .map(|sample| {
                    let object = Object::new(scope);
                    position(scope, object, sample.css)?;
                    numbers(
                        scope,
                        object,
                        [
                            ("pressure", sample.pressure.into()),
                            ("time", millis(sample.time, origin)),
                        ],
                    )?;
                    Some(Local::<Value>::from(object))
                })
                .collect::<Option<Vec<_>>>()?;
            let samples = v8::Array::new_with_elements(scope, &samples);
            set(scope, fields, "samples", samples.into())?;
            match kind {
                PointerKind::Down => "pointerdown",
                PointerKind::Up => "pointerup",
                PointerKind::Move => "pointermove",
                PointerKind::Cancel => "pointercancel",
            }
        }
        Input::Wheel { css, delta, mode } => {
            position(scope, fields, *css)?;
            numbers(
                scope,
                fields,
                [
                    ("deltaX", delta[0]),
                    ("deltaY", delta[1]),
                    ("deltaZ", delta[2]),
                    ("deltaMode", (*mode as u8).into()),
                ],
            )?;
            "wheel"
        }
        Input::Key {
            kind,
            key,
            code,
            location,
            repeat,
            composing,
        } => {
            string(scope, fields, "key", key)?;
            string(scope, fields, "code", code)?;
            numbers(scope, fields, [("location", (*location).into())])?;
            boolean(scope, fields, "repeat", *repeat)?;
            boolean(scope, fields, "isComposing", *composing)?;
            match kind {
                KeyKind::Down => "keydown",
                KeyKind::Up => "keyup",
            }
        }
        Input::Ime {
            kind,
            text,
            selection_utf16,
        } => {
            string(
                scope,
                fields,
                "kind",
                match kind {
                    ImeKind::Start => "start",
                    ImeKind::Update => "update",
                    ImeKind::Commit => "commit",
                    ImeKind::End => "end",
                },
            )?;
            string(scope, fields, "text", text)?;
            let selection = match selection_utf16 {
                Some([start, end]) => {
                    let start = v8::Integer::new_from_unsigned(scope, *start);
                    let end = v8::Integer::new_from_unsigned(scope, *end);
                    v8::Array::new_with_elements(scope, &[start.into(), end.into()]).into()
                }
                None => v8::null(scope).into(),
            };
            set(scope, fields, "selection", selection)?;
            "ime"
        }
        Input::Drop(drop) => {
            match drop {
                DropInput::Hover { css, mimes } => {
                    let kind = match drop_phase {
                        DropHoverPhase::Combined => "hover",
                        DropHoverPhase::Enter => "enter",
                        DropHoverPhase::Over => "over",
                    };
                    string(scope, fields, "kind", kind)?;
                    position(scope, fields, *css)?;
                    let items = mimes
                        .iter()
                        .map(|mime| v8::String::new(scope, mime).map(Local::<Value>::from))
                        .collect::<Option<Vec<_>>>()?;
                    let mimes = v8::Array::new_with_elements(scope, &items);
                    set(scope, fields, "mimes", mimes.into())?;
                }
                DropInput::Leave { css } => {
                    string(scope, fields, "kind", "leave")?;
                    position(scope, fields, *css)?;
                }
                DropInput::Drop { css, files } => {
                    string(scope, fields, "kind", "drop")?;
                    position(scope, fields, *css)?;
                    let items = files
                        .iter()
                        .map(|handle| crate::platform::file(scope, handle))
                        .collect::<Option<Vec<_>>>()?;
                    let files = v8::Array::new_with_elements(scope, &items);
                    set(scope, fields, "files", files.into())?;
                }
            }
            "drop"
        }
    };
    string(scope, msg, "type", kind)?;
    set(scope, msg, "fields", fields.into())?;
    Some(msg)
}

fn numbers(
    scope: &mut PinScope<'_, '_>,
    object: Local<'_, Object>,
    entries: impl IntoIterator<Item = (&'static str, f64)>,
) -> Option<()> {
    for (key, value) in entries {
        let value = v8::Number::new(scope, value);
        set(scope, object, key, value.into())?;
    }
    Some(())
}

fn boolean(
    scope: &mut PinScope<'_, '_>,
    object: Local<'_, Object>,
    key: &str,
    value: bool,
) -> Option<()> {
    let value = v8::Boolean::new(scope, value);
    set(scope, object, key, value.into())
}

fn string(
    scope: &mut PinScope<'_, '_>,
    object: Local<'_, Object>,
    key: &str,
    value: &str,
) -> Option<()> {
    let value = v8::String::new(scope, value)?;
    set(scope, object, key, value.into())
}

#[cfg(test)]
mod tests {
    use oxreact_types::{NodeId, Point, host::Modifiers};

    use super::*;

    #[test]
    fn click_count_reaches_v8_input_fields_as_an_optional_number() {
        crate::initialize_test_v8();
        let origin = Instant::now();
        let task = |click_count| InputTask {
            document: oxreact_types::DocumentId::ROOT,
            request: 1,
            target: NodeId::NONE,
            related: NodeId::NONE,
            time: origin,
            modifiers: Modifiers::default(),
            input: Input::Pointer {
                kind: PointerKind::Up,
                boundary_update: false,
                scrollbar: false,
                click_count,
                id: 1,
                device: PointerType::Mouse,
                primary: true,
                css: Point { x: 1.0, y: 2.0 },
                pressure: 0.0,
                button: 0,
                buttons: 0,
                samples: Box::new([]),
            },
        };

        let isolate = &mut v8::Isolate::new(Default::default());
        v8::scope!(let scope, isolate);
        let context = v8::Context::new(scope, Default::default());
        let scope = &mut v8::ContextScope::new(scope, context);
        let fields_name = v8::String::new(scope, "fields").unwrap();
        let click_count_name = v8::String::new(scope, "clickCount").unwrap();

        for (click_count, expected) in [(Some(2), Some(2.0)), (None, None)] {
            let encoded = encode(
                scope,
                &task(click_count),
                true,
                origin,
                None,
                DropHoverPhase::Combined,
            )
            .unwrap();
            let fields =
                v8::Local::<Object>::try_from(encoded.get(scope, fields_name.into()).unwrap())
                    .unwrap();
            let value = fields.get(scope, click_count_name.into()).unwrap();
            if let Some(expected) = expected {
                assert!(value.is_number());
                assert_eq!(value.number_value(scope), Some(expected));
            } else {
                assert!(value.is_undefined());
            }
        }
    }

    #[test]
    fn drop_inputs_encode_hover_leave_and_files_for_v8() {
        use oxreact_types::host::FileHandle;
        use std::sync::Arc;

        crate::initialize_test_v8();
        let origin = Instant::now();
        let make = |input| InputTask {
            document: oxreact_types::DocumentId::ROOT,
            request: 7,
            target: NodeId::new(3, 0).unwrap(),
            related: NodeId::NONE,
            time: origin,
            modifiers: Modifiers::default(),
            input,
        };

        let isolate = &mut v8::Isolate::new(Default::default());
        v8::scope!(let scope, isolate);
        let context = v8::Context::new(scope, Default::default());
        let scope = &mut v8::ContextScope::new(scope, context);

        fn get_str(scope: &mut PinScope<'_, '_>, obj: Local<'_, Object>, key: &str) -> String {
            let key = v8::String::new(scope, key).unwrap();
            obj.get(scope, key.into())
                .unwrap()
                .to_rust_string_lossy(scope)
        }
        fn get_obj<'s>(
            scope: &mut PinScope<'s, '_>,
            obj: Local<'s, Object>,
            key: &str,
        ) -> Local<'s, Object> {
            let key = v8::String::new(scope, key).unwrap();
            Local::<Object>::try_from(obj.get(scope, key.into()).unwrap()).unwrap()
        }

        let hover = encode(
            scope,
            &make(Input::Drop(DropInput::Hover {
                css: Point { x: 12.0, y: 34.0 },
                mimes: Box::new(["text/plain".into(), "image/png".into()]),
            })),
            true,
            origin,
            None,
            DropHoverPhase::Combined,
        )
        .unwrap();
        assert_eq!(get_str(scope, hover, "type"), "drop");
        let fields = get_obj(scope, hover, "fields");
        assert_eq!(get_str(scope, fields, "kind"), "hover");
        let mimes_key = v8::String::new(scope, "mimes").unwrap();
        let mimes =
            Local::<v8::Array>::try_from(fields.get(scope, mimes_key.into()).unwrap()).unwrap();
        assert_eq!(mimes.length(), 2);
        assert_eq!(
            mimes
                .get_index(scope, 0)
                .unwrap()
                .to_rust_string_lossy(scope),
            "text/plain"
        );

        let leave = encode(
            scope,
            &make(Input::Drop(DropInput::Leave {
                css: Point { x: 12.0, y: 34.0 },
            })),
            true,
            origin,
            None,
            DropHoverPhase::Combined,
        )
        .unwrap();
        let leave_fields = get_obj(scope, leave, "fields");
        assert_eq!(get_str(scope, leave_fields, "kind"), "leave");

        let drop_msg = encode(
            scope,
            &make(Input::Drop(DropInput::Drop {
                css: Point { x: 15.0, y: 25.0 },
                files: Box::new([FileHandle {
                    name: "hello.txt".into(),
                    mime: "text/plain".into(),
                    last_modified_ms: 999,
                    bytes: Arc::from(&b"abc"[..]),
                }]),
            })),
            true,
            origin,
            None,
            DropHoverPhase::Combined,
        )
        .unwrap();
        let fields = get_obj(scope, drop_msg, "fields");
        assert_eq!(get_str(scope, fields, "kind"), "drop");
        let files_key = v8::String::new(scope, "files").unwrap();
        let files =
            Local::<v8::Array>::try_from(fields.get(scope, files_key.into()).unwrap()).unwrap();
        assert_eq!(files.length(), 1);
        let entry = Local::<v8::Array>::try_from(files.get_index(scope, 0).unwrap()).unwrap();
        assert_eq!(
            entry
                .get_index(scope, 0)
                .unwrap()
                .to_rust_string_lossy(scope),
            "hello.txt"
        );
        assert_eq!(
            entry
                .get_index(scope, 1)
                .unwrap()
                .to_rust_string_lossy(scope),
            "text/plain"
        );
        assert_eq!(
            entry.get_index(scope, 2).unwrap().number_value(scope),
            Some(999.0)
        );
        let bytes = Local::<v8::Uint8Array>::try_from(entry.get_index(scope, 3).unwrap()).unwrap();
        assert_eq!(bytes.byte_length(), 3);
    }
}
