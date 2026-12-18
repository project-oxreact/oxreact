// SPDX-License-Identifier: MIT

use std::sync::Arc;

use accesskit::{ActionData, ActionRequest};
use oxreact_compact::CompactDocument;
use oxreact_compositor::{HitSnapshots, ScrollOffsets};
use oxreact_types::{NodeId, Point, host::DeltaMode};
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
    request: u32,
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
            request: 0,
        }
    }

    fn send(
        &mut self,
        doc: &CompactDocument,
        kind: &str,
        target: NodeId,
        mut fields: Value,
    ) -> Result<bool> {
        self.request = self.request.wrapping_add(1);
        fields["altKey"] = self.modifiers.alt_key().into();
        fields["ctrlKey"] = self.modifiers.control_key().into();
        fields["metaKey"] = self.modifiers.super_key().into();
        fields["shiftKey"] = self.modifiers.shift_key().into();
        let message = json!({
            "id": self.request, "target": target.raw(), "related": 0, "type": kind,
            "cancelable": true, "fields": fields,
        });
        let result = doc.eval(&format!(
            "__oxreact.dispatchInput({{...{message},time:performance.now()}})"
        ))?;
        doc.pump()?;
        result
            .parse()
            .map_err(|_| format!("invalid {kind} dispatch result {result:?}"))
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
                self.send(doc,event,NodeId::NONE,json!({"key":p["key"],"code":p["code"],"location":0,"repeat":false,"isComposing":self.composing}))?;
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

    fn pointer(&mut self, doc: &CompactDocument, kind: &str, button: i16) -> Result<NodeId> {
        self.pointer_with_count(doc, kind, button, None)
    }
    fn pointer_with_count(
        &mut self,
        doc: &CompactDocument,
        kind: &str,
        button: i16,
        count: Option<u64>,
    ) -> Result<NodeId> {
        let point = self.position;
        let target = self
            .hits
            .latest()
            .and_then(|snapshot| oxreact_paint::hit_test(&snapshot, point))
            .map_or(NodeId::NONE, |hit| hit.target);
        let mut fields = json!({
            "x":point.x, "y":point.y, "button":button, "buttons":self.buttons,
            "pointerId":1, "pointerType":"mouse", "isPrimary":true, "samples":[],
            "pressure":if self.buttons == 0 {0.0} else {0.5}, "boundaryUpdate":false,
        });
        if let Some(n) = count {
            fields["clickCount"] = n.into()
        }
        self.send(doc, kind, target, fields)?;
        Ok(target)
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
        let fields = json!({
            "x":point.x, "y":point.y, "deltaX":delta[0], "deltaY":delta[1], "deltaZ":0,
            "deltaMode":mode as u8,
        });
        if !self.send(doc, "wheel", hit.target, fields)? {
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
                self.send(doc, kind, NodeId::NONE, json!({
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
        let Some(id) = doc.bridge().accessibility_target(request.target_node) else {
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
            Some(ActionData::SetTextSelection(_) | ActionData::CustomAction(_)) => return Ok(()),
            _ => Value::Null,
        };
        doc.eval(&format!(
            "__oxreact.performAccessibility({}, {action:?}, performance.now(), {data})",
            id.raw()
        ))?;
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
