// SPDX-License-Identifier: MIT

use std::sync::Arc;

use accesskit::{ActionData, ActionRequest};
use oxreact_compact::CompactDocument;
use oxreact_compositor::{HitSnapshots, ScrollOffsets};
use oxreact_types::{DocumentId, NodeId, Point, host::DeltaMode};
use serde_json::{Value, json};
use winit::{
    event::{Ime, MouseButton, MouseScrollDelta, WindowEvent},
    keyboard::{Key, KeyLocation, ModifiersState, NamedKey, PhysicalKey},
};

use super::Result;

/// Dispatch through the DOM's trusted input controller, including mouse
/// compatibility events, capture, focus and default actions.
pub(super) struct Input {
    hits: Arc<HitSnapshots>,
    scroll: Arc<ScrollOffsets>,
    modifiers: ModifiersState,
    position: Point,
    buttons: u16,
    composing: bool,
    pointer_document: Option<DocumentId>,
    pointer_id: i32,
    request: u32,
    #[cfg(all(feature = "developer-tools", target_os = "linux"))]
    pub received: Option<std::time::Instant>,
    #[cfg(all(feature = "developer-tools", target_os = "linux"))]
    pub samples: Vec<super::control::Sample>,
    #[cfg(all(feature = "developer-tools", target_os = "linux"))]
    pub menu: Option<std::rc::Rc<std::cell::RefCell<super::control::menu::Commands>>>,
}

impl Input {
    pub fn new(hits: Arc<HitSnapshots>, scroll: Arc<ScrollOffsets>) -> Self {
        Self {
            hits,
            scroll,
            modifiers: ModifiersState::empty(),
            position: Point::default(),
            buttons: 0,
            composing: false,
            pointer_document: None,
            pointer_id: 1,
            request: 0,
            #[cfg(all(feature = "developer-tools", target_os = "linux"))]
            received: None,
            #[cfg(all(feature = "developer-tools", target_os = "linux"))]
            samples: vec![],
            #[cfg(all(feature = "developer-tools", target_os = "linux"))]
            menu: None,
        }
    }

    pub(super) fn reconcile(&mut self, doc: &CompactDocument) -> Result<()> {
        if let Some(snapshot) = self.hits.latest()
            && let Some(id) = doc.reconcile_mouse(&snapshot)?
        {
            self.pointer_document = Some(id);
        }
        Ok(())
    }

    fn send(
        &mut self,
        doc: &CompactDocument,
        kind: &'static str,
        document: DocumentId,
        target: NodeId,
        mut fields: Value,
    ) -> Result<bool> {
        self.request = self.request.wrapping_add(1);
        fields["altKey"] = self.modifiers.alt_key().into();
        fields["ctrlKey"] = self.modifiers.control_key().into();
        fields["metaKey"] = self.modifiers.super_key().into();
        fields["shiftKey"] = self.modifiers.shift_key().into();
        match kind {
            "pointermove" | "pointerdown" | "pointerup" => {
                doc.record_mouse(self.position, document.node(target), &fields);
            }
            "pointercancel" => doc.clear_mouse(),
            _ => {}
        }
        let message = json!({
            "id": self.request, "target": target.raw(), "related": 0, "type": kind,
            "cancelable": true, "fields": fields,
        });
        #[cfg(all(feature = "developer-tools", target_os = "linux"))]
        if let Some(received) = self.received {
            self.samples.push(super::control::Sample {
                request: self.request,
                kind,
                received,
                dispatched: std::time::Instant::now(),
                after_tick: doc.bridge().tick().sequence,
            });
        }
        let result = doc.eval_in(
            document,
            &format!("__oxreact.dispatchInput({{...{message},time:performance.now()}})"),
        )?;
        doc.pump()?;
        let prevented: bool = result
            .parse()
            .map_err(|_| format!("invalid {kind} dispatch result {result:?}"))?;
        // The focused frame gets first refusal. Only an uncancelled key
        // can select a command from this window's live template.
        #[cfg(all(feature = "developer-tools", target_os = "linux"))]
        if !prevented
            && kind == "keydown"
            && !self.composing
            && let Some(menu) = &self.menu
            && let Some(code) = fields["code"].as_str()
        {
            let command = menu.borrow().key(code, self.modifiers);
            if let Some(id) = command {
                super::control::menu::activate(doc, &id)?;
            }
        }
        Ok(prevented)
    }

    #[cfg(all(feature = "developer-tools", target_os = "linux"))]
    pub fn inject(&mut self, doc: &CompactDocument, method: &str, p: &Value) -> Result<()> {
        let bits = p["modifiers"].as_u64().unwrap_or(0);
        self.modifiers = ModifiersState::empty();
        self.modifiers.set(ModifiersState::SHIFT, bits & 1 != 0);
        self.modifiers.set(ModifiersState::CONTROL, bits & 2 != 0);
        self.modifiers.set(ModifiersState::ALT, bits & 4 != 0);
        self.modifiers.set(ModifiersState::SUPER, bits & 8 != 0);
        let kind = p["kind"].as_str().unwrap_or("");
        let number = |key: &str| {
            p[key]
                .as_f64()
                .ok_or_else(|| format!("missing number {key}"))
        };
        match method {
            "input.pointer" => {
                self.pointer_id =
                    serde_json::from_value(p.get("pointerId").cloned().unwrap_or(json!(1)))
                        .map_err(super::message)?;
                self.position = Point {
                    x: number("x")? as f32,
                    y: number("y")? as f32,
                };
                self.buttons =
                    serde_json::from_value(p["buttons"].clone()).map_err(super::message)?;
                let event = match kind {
                    "move" => "pointermove",
                    "down" => "pointerdown",
                    "up" => "pointerup",
                    "cancel" => "pointercancel",
                    _ => return Err("invalid pointer event".into()),
                };
                let button = serde_json::from_value(p["button"].clone()).map_err(super::message)?;
                self.pointer_with_count(doc, event, button, p["clickCount"].as_u64())?;
            }
            "input.wheel" => self.wheel(
                doc,
                Point {
                    x: number("x")? as f32,
                    y: number("y")? as f32,
                },
                [number("dx")?, number("dy")?],
                DeltaMode::Pixel,
            )?,
            "input.key" => {
                let event = match kind {
                    "down" => "keydown",
                    "up" => "keyup",
                    _ => return Err("invalid key event".into()),
                };
                self.send(doc,event,doc.focused_document()?,NodeId::NONE,json!({"key":p["key"],"code":p["code"],"location":0,"repeat":false,"isComposing":self.composing}))?;
            }
            "input.ime" => {
                let text = p["text"].as_str().unwrap_or_default().to_owned();
                let ime = match kind {
                    "preedit" => Ime::Preedit(
                        text,
                        serde_json::from_value(p["cursor"].clone()).map_err(super::message)?,
                    ),
                    "commit" => Ime::Commit(text),
                    "end" => Ime::Disabled,
                    _ => return Err("invalid ime event".into()),
                };
                self.window(doc, WindowEvent::Ime(ime), 1.0)?;
            }
            _ => return Err("unsupported input".into()),
        }
        Ok(())
    }

    fn pointer(
        &mut self,
        doc: &CompactDocument,
        kind: &'static str,
        button: i16,
    ) -> Result<NodeId> {
        self.pointer_with_count(doc, kind, button, None)
    }
    fn pointer_with_count(
        &mut self,
        doc: &CompactDocument,
        kind: &'static str,
        button: i16,
        count: Option<u64>,
    ) -> Result<NodeId> {
        let snapshot = self.hits.latest();
        let hit = snapshot
            .as_ref()
            .and_then(|s| oxreact_paint::hit_test(s, self.position));
        let (mut document, mut point, mut target) = hit
            .map_or((DocumentId::ROOT, self.position, NodeId::NONE), |hit| {
                (hit.document, hit.local, hit.target)
            });
        // A document may capture a pointer even as it leaves its iframe.
        // Never dispatch an old node number in a replacement document.
        if let Some(previous) = self.pointer_document
            && previous != document
            && doc.bridge().document(previous).is_some()
            && let Some(local) = snapshot
                .as_ref()
                .and_then(|s| s.document_point(previous, self.position))
        {
            if doc.eval_in(
                previous,
                &format!("__oxreact.capturesPointer({})", self.pointer_id),
            )? == "true"
            {
                document = previous;
                point = local;
                target = NodeId::NONE;
            } else {
                self.send(
                    doc,
                    "pointermove",
                    previous,
                    NodeId::NONE,
                    self.pointer_fields(local, -1),
                )?;
            }
        }
        if doc.bridge().document(document).is_none() {
            self.pointer_document = None;
            return Ok(NodeId::NONE);
        }
        self.pointer_document = Some(document);
        let mut fields = self.pointer_fields(point, button);
        if let Some(n) = count {
            fields["clickCount"] = n.into();
        }
        self.send(doc, kind, document, target, fields)?;
        Ok(target)
    }

    fn pointer_fields(&self, point: Point, button: i16) -> Value {
        json!({
            "x":point.x,"y":point.y,"button":button,"buttons":self.buttons,
            "pointerId":self.pointer_id,"pointerType":"mouse","isPrimary":true,"samples":[],
            "pressure":if self.buttons == 0 {0.0} else {0.5},"boundaryUpdate":false,
        })
    }

    fn button(&mut self, doc: &CompactDocument, button: MouseButton, pressed: bool) -> Result<()> {
        let (button, mask) = match button {
            MouseButton::Left => (0, 1),
            MouseButton::Middle => (1, 4),
            MouseButton::Right => (2, 2),
            MouseButton::Back => (3, 8),
            MouseButton::Forward => (4, 16),
            MouseButton::Other(_) => return Ok(()),
        };
        if pressed {
            self.buttons |= mask;
        } else {
            self.buttons &= !mask;
        }
        self.pointer(
            doc,
            if pressed { "pointerdown" } else { "pointerup" },
            button,
        )?;
        Ok(())
    }

    #[cfg(feature = "developer-tools")]
    pub fn press(&mut self, doc: &CompactDocument, point: Point) -> Result<()> {
        self.position = point;
        if self.pointer(doc, "pointermove", -1)?.is_none() {
            return Err(format!("no hit at {point:?}"));
        }
        self.button(doc, MouseButton::Left, true)
    }

    pub fn move_to(&mut self, doc: &CompactDocument, point: Point) -> Result<()> {
        self.position = point;
        self.pointer(doc, "pointermove", -1)?;
        Ok(())
    }

    #[cfg(feature = "developer-tools")]
    pub fn release(&mut self, doc: &CompactDocument) -> Result<()> {
        self.button(doc, MouseButton::Left, false)
    }

    pub fn wheel(
        &mut self,
        doc: &CompactDocument,
        point: Point,
        delta: [f64; 2],
        mode: DeltaMode,
    ) -> Result<()> {
        let Some(snapshot) = self.hits.latest() else {
            return Ok(());
        };
        let Some(hit) = oxreact_paint::hit_test(&snapshot, point) else {
            return Ok(());
        };
        if doc.bridge().document(hit.document).is_none() {
            return Ok(());
        }
        let fields = json!({
            "x":hit.local.x, "y":hit.local.y, "deltaX":delta[0], "deltaY":delta[1], "deltaZ":0,
            "deltaMode":mode as u8,
        });
        if !self.send(doc, "wheel", hit.document, hit.target, fields)? {
            self.scroll.wheel(&snapshot, &hit.scroll_chain, delta, mode);
        }
        Ok(())
    }

    pub fn window(&mut self, doc: &CompactDocument, event: WindowEvent, scale: f64) -> Result<()> {
        match event {
            WindowEvent::ModifiersChanged(modifiers) => self.modifiers = modifiers.state(),
            WindowEvent::CursorMoved { position, .. } => {
                let p = position.to_logical::<f32>(scale);
                self.move_to(doc, Point { x: p.x, y: p.y })?;
            }
            WindowEvent::CursorLeft { .. } if self.buttons == 0 => {
                self.move_to(doc, Point { x: -1., y: -1. })?;
                doc.clear_mouse();
            }
            WindowEvent::MouseInput { state, button, .. } => {
                self.button(doc, button, state.is_pressed())?
            }
            WindowEvent::MouseWheel { delta, .. } => {
                let (delta, mode) = match delta {
                    MouseScrollDelta::LineDelta(x, y) => {
                        ([-f64::from(x), -f64::from(y)], DeltaMode::Line)
                    }
                    MouseScrollDelta::PixelDelta(p) => {
                        ([-p.x / scale, -p.y / scale], DeltaMode::Pixel)
                    }
                };
                self.wheel(doc, self.position, delta, mode)?;
            }
            WindowEvent::KeyboardInput {
                event,
                is_synthetic: false,
                ..
            } => {
                let key = match event.logical_key {
                    Key::Character(text) => text.to_string(),
                    Key::Named(NamedKey::Space) => " ".into(),
                    Key::Named(key) => format!("{key:?}"),
                    Key::Dead(_) => "Dead".into(),
                    Key::Unidentified(_) => "Unidentified".into(),
                };
                let code = match event.physical_key {
                    PhysicalKey::Code(code) => format!("{code:?}"),
                    _ => "Unidentified".into(),
                };
                let location = match event.location {
                    KeyLocation::Standard => 0,
                    KeyLocation::Left => 1,
                    KeyLocation::Right => 2,
                    KeyLocation::Numpad => 3,
                };
                let kind = if event.state.is_pressed() {
                    "keydown"
                } else {
                    "keyup"
                };
                self.send(doc, kind,doc.focused_document()?, NodeId::NONE, json!({
                    "key":key, "code":code, "location":location, "repeat":event.repeat, "isComposing":self.composing,
                }))?;
            }
            WindowEvent::Ime(ime) => {
                let (kind, text, selection) = match ime {
                    Ime::Preedit(text, range) => {
                        let selection =
                            range.and_then(|(start, end)| utf16_range(&text, start, end));
                        self.composing = !text.is_empty();
                        ("update", text, selection)
                    }
                    Ime::Commit(text) => {
                        self.composing = false;
                        ("commit", text, None)
                    }
                    Ime::Disabled => {
                        self.composing = false;
                        ("end", String::new(), None)
                    }
                    Ime::Enabled => return Ok(()),
                };
                self.send(
                    doc,
                    "ime",
                    doc.focused_document()?,
                    NodeId::NONE,
                    json!({"kind":kind,"text":text,"selection":selection}),
                )?;
            }
            WindowEvent::Focused(false) => {
                self.modifiers = ModifiersState::empty();
                if self.buttons != 0 {
                    self.buttons = 0;
                    self.pointer(doc, "pointercancel", -1)?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    pub fn action(&self, doc: &CompactDocument, request: ActionRequest) -> Result<()> {
        if request.target_tree != accesskit::TreeId::ROOT {
            return Ok(());
        }
        let Some(id) = doc.bridge().accessibility_node(request.target_node) else {
            return Ok(());
        };
        let mut action = format!("{:?}", request.action);
        action[..1].make_ascii_lowercase();
        let data = match request.data {
            Some(ActionData::Value(value)) => json!(value),
            Some(ActionData::NumericValue(value)) => json!(value),
            Some(ActionData::SetScrollOffset(p)) => json!([p.x, p.y]),
            Some(ActionData::ScrollToPoint(p)) => {
                let scale = doc.bridge().tick().viewport.scale;
                json!([p.x / scale, p.y / scale])
            }
            Some(ActionData::SetTextSelection(selection)) => {
                let Some(offsets) = doc
                    .bridge()
                    .accessibility_selection(request.target_node, &selection)
                else {
                    return Ok(());
                };
                json!(offsets)
            }
            Some(ActionData::CustomAction(_)) => return Ok(()),
            _ => Value::Null,
        };
        doc.eval_in(
            id.document,
            &format!(
                "__oxreact.performAccessibility({}, {action:?}, performance.now(), {data})",
                id.node.raw()
            ),
        )?;
        doc.pump()
    }
}

fn utf16_range(text: &str, start: usize, end: usize) -> Option<[usize; 2]> {
    Some([
        text.get(..start)?.encode_utf16().count(),
        text.get(..end)?.encode_utf16().count(),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ime_offsets_are_utf16_and_never_split_a_code_point() {
        assert_eq!(utf16_range("é😀!", 2, 6), Some([1, 3]));
        assert_eq!(utf16_range("é😀!", 2, 4), None);
    }
}
