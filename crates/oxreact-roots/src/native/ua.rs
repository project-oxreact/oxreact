// SPDX-License-Identifier: MIT
//! The native input controller: the part of oxreact-dom's trusted input
//! handling (`input.ts`, `document.ts`) that a compiled root's document
//! needs once the JavaScript DOM is gone. It follows that code step by
//! step for one primary mouse pointer and the keyboard:
//!
//! - hover and active chains (`:hover`, `:active`) with the DOM's detach
//!   rule, as SET_STATE records;
//! - focus from a pointer press, sequential Tab navigation, the focus
//!   fixup rule, `:focus`, `:focus-visible` and `:focus-within`, as
//!   SET_STATE and FOCUS records;
//! - click synthesis (press and release target, disabled controls) and
//!   keyboard activation of buttons (Enter, Space with `:active`).
//!
//! It does not implement document text selection, drag and drop, pointer
//! capture, touch, the context menu, clipboard commands or scrolling by
//! wheel; `docs/aot-roots.md` lists what each omission means for an app.
//! `tests/aot/roots/react-trace.mjs --input-log` drives oxreact-dom's own
//! controller with the same messages so the two can be compared.

use oxreact_types::journal::{ElementState, FOCUS_BLUR, FOCUS_PREVENT_SCROLL, Opcode};

/// What the controller reads and writes. The host implements it over its
/// document mirror, layout engine and root runtime.
pub trait Dom {
    fn parent(&self, id: u32) -> Option<u32>;
    fn children(&self, id: u32) -> Vec<u32>;
    /// The element's local name; None for other nodes.
    fn tag(&self, id: u32) -> Option<&str>;
    fn attr(&self, id: u32, name: &str) -> Option<&str>;
    fn connected(&self, id: u32) -> bool;
    /// The document node.
    fn document(&self) -> u32;
    /// A computed style value from the layout engine.
    fn computed(&mut self, id: u32, property: &str) -> String;
    /// Appends a record to the journal.
    fn record(&mut self, op: Opcode, a: u32, b: u32, c: u32);
    /// Dispatches a trusted `click` at the element: React's handlers run
    /// and the root renders. The DOM reflects the render when this returns.
    fn click(&mut self, target: u32) -> Result<(), String>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PointerKind {
    Move,
    Down,
    Up,
    Cancel,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Modifiers {
    #[serde(default)]
    pub shift: bool,
    #[serde(default)]
    pub ctrl: bool,
    #[serde(default)]
    pub alt: bool,
    #[serde(default)]
    pub meta: bool,
}

#[derive(Debug, Default)]
struct Pointer {
    hover: Vec<u32>,
    active: Vec<u32>,
    down: Option<u32>,
    buttons: u16,
}

#[derive(Debug, Default)]
pub struct Ua {
    pointer: Option<Pointer>,
    space: Vec<u32>,
    focused: Option<u32>,
    focus_visible: bool,
    focus_chain: Vec<u32>,
    keyboard_modality: bool,
}

const HOVER: u32 = ElementState::HOVER.bits();
const ACTIVE: u32 = ElementState::ACTIVE.bits();
const FOCUS: u32 = ElementState::FOCUS.bits();
const FOCUS_VISIBLE: u32 = ElementState::FOCUS_VISIBLE.bits();
const FOCUS_WITHIN: u32 = ElementState::FOCUS_WITHIN.bits();

/// The element and its ancestors (`elementChain`).
pub fn element_chain(dom: &dyn Dom, target: Option<u32>) -> Vec<u32> {
    let mut chain = Vec::new();
    let mut node = target;
    while let Some(id) = node {
        if dom.tag(id).is_some() {
            chain.push(id);
        }
        node = dom.parent(id);
    }
    chain
}

/// `disabledControl`: a disabled form control. A program's only form
/// control is `button`; documents from the pack may hold others.
pub fn disabled_control(dom: &dyn Dom, id: u32) -> bool {
    matches!(
        dom.tag(id),
        Some("button" | "input" | "select" | "textarea")
    ) && (dom.attr(id, "disabled").is_some() || in_disabled_fieldset(dom, id))
}

fn in_disabled_fieldset(dom: &dyn Dom, id: u32) -> bool {
    let mut parent = dom.parent(id);
    while let Some(p) = parent {
        if dom.tag(p) == Some("fieldset") && dom.attr(p, "disabled").is_some() {
            let legend = dom
                .children(p)
                .into_iter()
                .find(|c| dom.tag(*c) == Some("legend"));
            if !legend.is_some_and(|l| contains(dom, l, id)) {
                return true;
            }
        }
        parent = dom.parent(p);
    }
    false
}

fn contains(dom: &dyn Dom, ancestor: u32, mut node: u32) -> bool {
    loop {
        if node == ancestor {
            return true;
        }
        match dom.parent(node) {
            Some(p) => node = p,
            None => return false,
        }
    }
}

/// `tabindexAttribute`.
fn tabindex(dom: &dyn Dom, id: u32) -> Option<i32> {
    let text = dom.attr(id, "tabindex")?.trim();
    let bytes = text.as_bytes();
    let digits = match bytes.first()? {
        b'+' | b'-' => &bytes[1..],
        _ => bytes,
    };
    if !digits.first()?.is_ascii_digit() {
        return None;
    }
    let end = digits.iter().take_while(|b| b.is_ascii_digit()).count();
    let magnitude: i64 = std::str::from_utf8(&digits[..end])
        .ok()?
        .parse::<i64>()
        .unwrap_or(i64::MAX);
    let value = if bytes[0] == b'-' {
        -magnitude
    } else {
        magnitude
    };
    // parseInt(…, 10) | 0
    Some(value as i32)
}

fn natural_tab_index(dom: &dyn Dom, id: u32) -> i32 {
    match dom.tag(id) {
        Some("button" | "input" | "select" | "textarea" | "iframe") => 0,
        Some("a" | "area") if dom.attr(id, "href").is_some() => 0,
        _ => -1,
    }
}

fn displayed(dom: &mut dyn Dom, id: u32) -> bool {
    let mut node = Some(id);
    while let Some(n) = node {
        if dom.tag(n).is_some()
            && (dom.attr(n, "hidden").is_some()
                || dom.attr(n, "inert").is_some()
                || dom.computed(n, "display") == "none")
        {
            return false;
        }
        node = dom.parent(n);
    }
    true
}

/// `focusable` for the documents the native host runs: no dialogs, frames,
/// shadow trees or editing hosts (the host rejects a document with any).
pub fn focusable(dom: &mut dyn Dom, id: u32) -> bool {
    if !dom.connected(id) || disabled_control(dom, id) {
        return false;
    }
    if dom.tag(id) == Some("input") && dom.attr(id, "type") == Some("hidden") {
        return false;
    }
    if tabindex(dom, id).is_none() && natural_tab_index(dom, id) < 0 {
        return false;
    }
    displayed(dom, id)
        && !matches!(
            dom.computed(id, "visibility").as_str(),
            "hidden" | "collapse"
        )
}

impl Ua {
    pub fn focused(&self) -> Option<u32> {
        self.focused
    }

    pub fn hovered(&self) -> Option<u32> {
        self.pointer.as_ref().and_then(|p| p.hover.first().copied())
    }

    fn active_chain(&self) -> Vec<u32> {
        let mut out: Vec<u32> = Vec::new();
        for id in self
            .pointer
            .iter()
            .flat_map(|p| p.active.iter())
            .chain(self.space.iter())
        {
            if !out.contains(id) {
                out.push(*id);
            }
        }
        out
    }

    fn hover_chain(&self) -> Vec<u32> {
        self.pointer
            .as_ref()
            .map(|p| p.hover.clone())
            .unwrap_or_default()
    }

    fn change_chain(dom: &mut dyn Dom, previous: &[u32], next: &[u32], mask: u32) {
        for e in previous {
            if !next.contains(e) {
                dom.record(Opcode::SetState, *e, 0, mask);
            }
        }
        for e in next {
            if !previous.contains(e) {
                dom.record(Opcode::SetState, *e, mask, mask);
            }
        }
    }

    fn set_hover(&mut self, dom: &mut dyn Dom, target: Option<u32>) {
        let pointer = self.pointer.get_or_insert_with(Pointer::default);
        if pointer.hover.first().copied() == target {
            return;
        }
        let previous = pointer.hover.clone();
        pointer.hover = element_chain(dom, target);
        let next = pointer.hover.clone();
        Self::change_chain(dom, &previous, &next, HOVER);
    }

    fn set_active(&mut self, dom: &mut dyn Dom, target: Option<u32>) {
        let previous = self.active_chain();
        let chain = element_chain(dom, target);
        self.pointer.get_or_insert_with(Pointer::default).active = chain;
        let next = self.active_chain();
        Self::change_chain(dom, &previous, &next, ACTIVE);
    }

    fn set_space(&mut self, dom: &mut dyn Dom, target: Option<u32>) {
        let previous = self.active_chain();
        self.space = element_chain(dom, target);
        let next = self.active_chain();
        Self::change_chain(dom, &previous, &next, ACTIVE);
    }

    /// `onInputDetach`: a chain whose first element left the document is
    /// emptied, and its states cleared, as the DOM does at removal.
    pub fn detached(&mut self, dom: &mut dyn Dom) {
        let hover = self.hover_chain();
        let active = self.active_chain();
        if self.space.first().is_some_and(|e| !dom.connected(*e)) {
            self.space.clear();
        }
        if let Some(pointer) = &mut self.pointer {
            if pointer.hover.first().is_some_and(|e| !dom.connected(*e)) {
                pointer.hover.clear();
            }
            if pointer.down.is_some_and(|e| !dom.connected(e)) {
                pointer.down = None;
                pointer.active.clear();
            }
        }
        let (next_hover, next_active) = (self.hover_chain(), self.active_chain());
        Self::change_chain(dom, &hover, &next_hover, HOVER);
        Self::change_chain(dom, &active, &next_active, ACTIVE);
        // The removing steps: a removed focused element loses focus
        // silently (no blur record), and the focus-within chain empties.
        if let Some(f) = self.focused
            && !dom.connected(f)
        {
            self.focused = None;
            dom.record(Opcode::SetState, f, 0, FOCUS | FOCUS_VISIBLE);
            let chain = std::mem::take(&mut self.focus_chain);
            Self::change_chain(dom, &chain, &[], FOCUS_WITHIN);
        }
    }

    fn click(&mut self, dom: &mut dyn Dom, target: u32) -> Result<(), String> {
        dom.click(target)?;
        self.detached(dom);
        Ok(())
    }

    /// One primary mouse pointer message (`dispatchPointer` without
    /// capture, drag, touch, scrollbars or text selection). `hit` is the
    /// painter's hit-test result, a node in the last presented frame.
    pub fn pointer(
        &mut self,
        dom: &mut dyn Dom,
        kind: PointerKind,
        hit: Option<u32>,
        button: i16,
        buttons: u16,
    ) -> Result<(), String> {
        // connectedInputTarget, then the element for a text hit.
        let connected = hit.filter(|h| dom.connected(*h));
        let stale = hit.is_some() && connected.is_none();
        let hit = connected.map(|h| {
            if dom.tag(h).is_some() {
                h
            } else {
                dom.parent(h).unwrap_or(h)
            }
        });
        if self.pointer.is_none() {
            if stale || matches!(kind, PointerKind::Cancel | PointerKind::Up) {
                return Ok(());
            }
            self.pointer = Some(Pointer::default());
        }
        if stale && matches!(kind, PointerKind::Move | PointerKind::Down) {
            return Ok(());
        }
        let pressed = kind == PointerKind::Down;
        let released = matches!(kind, PointerKind::Up | PointerKind::Cancel);
        if pressed {
            self.keyboard_modality = false;
        }
        if let Some(p) = &mut self.pointer {
            p.buttons = buttons;
        }
        if kind != PointerKind::Cancel {
            self.set_hover(dom, hit);
        }
        let target = hit;
        if pressed && button == 0 {
            if let Some(p) = &mut self.pointer {
                p.down = target;
            }
            self.set_active(dom, target);
        } else if released {
            self.set_active(dom, None);
        }
        let disabled = target.is_some_and(|t| {
            element_chain(dom, Some(t))
                .iter()
                .any(|e| disabled_control(dom, *e))
        });
        // A mousedown no listener can cancel: focus moves with the press.
        if pressed
            && button == 0
            && !disabled
            && let Some(t) = target
        {
            self.focus_from_pointer(dom, t);
        }
        if released {
            let down = self.pointer.as_ref().and_then(|p| p.down);
            if kind == PointerKind::Up
                && button == 0
                && !disabled
                && let (Some(t), Some(d)) = (target, down)
                && dom.connected(t)
                && dom.connected(d)
            {
                let click = element_chain(dom, Some(t))
                    .into_iter()
                    .find(|node| contains(dom, *node, d));
                if let Some(c) = click
                    && !element_chain(dom, Some(c))
                        .iter()
                        .any(|e| disabled_control(dom, *e))
                {
                    self.click(dom, c)?;
                }
            }
            if let Some(p) = &mut self.pointer {
                p.down = None;
            }
            let after = if kind == PointerKind::Cancel {
                None
            } else {
                hit.filter(|h| dom.connected(*h))
            };
            self.set_hover(dom, after);
        }
        if let Some(p) = &self.pointer
            && p.hover.is_empty()
            && p.buttons == 0
        {
            self.pointer = None;
        }
        Ok(())
    }

    /// A boundary update: the host re-hit-tested a stationary pointer
    /// after a presentation and found a different node under it, because
    /// the content moved. As in `dispatchPointer` with `boundaryUpdate`,
    /// only the hover chain changes: no press, focus or click.
    pub fn boundary(&mut self, dom: &mut dyn Dom, hit: Option<u32>) {
        let connected = hit.filter(|h| dom.connected(*h));
        let stale = hit.is_some() && connected.is_none();
        let hit = connected.map(|h| {
            if dom.tag(h).is_some() {
                h
            } else {
                dom.parent(h).unwrap_or(h)
            }
        });
        if stale {
            return;
        }
        if self.pointer.is_none() {
            self.pointer = Some(Pointer::default());
        }
        self.set_hover(dom, hit);
        if let Some(p) = &self.pointer
            && p.hover.is_empty()
            && p.buttons == 0
        {
            self.pointer = None;
        }
    }

    fn focus_from_pointer(&mut self, dom: &mut dyn Dom, target: u32) {
        let path = element_chain(dom, Some(target));
        if path.iter().any(|e| disabled_control(dom, *e)) {
            return;
        }
        let next = path.into_iter().find(|e| focusable(dom, *e));
        self.focus(dom, next, false);
    }

    /// `focus(document, next, preventScroll)` without frames.
    pub fn focus(&mut self, dom: &mut dyn Dom, next: Option<u32>, prevent_scroll: bool) {
        if let Some(n) = next
            && !focusable(dom, n)
        {
            return;
        }
        let previous = self.focused;
        if previous == next {
            return;
        }
        if let Some(p) = previous {
            self.focused = None;
            dom.record(Opcode::SetState, p, 0, FOCUS | FOCUS_VISIBLE);
            dom.record(Opcode::Focus, p, FOCUS_BLUR, 0);
        }
        if let Some(n) = next {
            self.focused = Some(n);
            // No text controls or editing hosts in the documents it runs.
            self.focus_visible = self.keyboard_modality;
            let mask = FOCUS | if self.focus_visible { FOCUS_VISIBLE } else { 0 };
            dom.record(Opcode::SetState, n, mask, mask);
            let flags = if prevent_scroll {
                FOCUS_PREVENT_SCROLL
            } else {
                0
            };
            dom.record(Opcode::Focus, n, flags, 0);
        }
        let chain = element_chain(dom, self.focused);
        let previous_chain = std::mem::take(&mut self.focus_chain);
        Self::change_chain(dom, &previous_chain, &chain, FOCUS_WITHIN);
        self.focus_chain = chain;
    }

    /// HTML's focus fixup rule, run after each rendering update.
    pub fn focus_fixup(&mut self, dom: &mut dyn Dom) -> bool {
        match self.focused {
            Some(f) if !focusable(dom, f) => {
                self.focus(dom, None, true);
                true
            }
            _ => false,
        }
    }

    fn note_keyboard_modality(&mut self, dom: &mut dyn Dom) {
        self.keyboard_modality = true;
        if let Some(f) = self.focused
            && !self.focus_visible
        {
            self.focus_visible = true;
            dom.record(Opcode::SetState, f, FOCUS_VISIBLE, FOCUS_VISIBLE);
        }
    }

    fn body(dom: &dyn Dom) -> Option<u32> {
        let html = dom
            .children(dom.document())
            .into_iter()
            .find(|c| dom.tag(*c).is_some())?;
        dom.children(html)
            .into_iter()
            .find(|c| dom.tag(*c) == Some("body"))
            .or(Some(html))
    }

    /// One key message (`InputController.keyboard` and `keyboardDefault`
    /// for a document with no text controls, editing hosts or popovers).
    pub fn key(
        &mut self,
        dom: &mut dyn Dom,
        down: bool,
        key: &str,
        modifiers: Modifiers,
    ) -> Result<(), String> {
        let target = self.focused.or_else(|| Self::body(dom));
        let previous_space = self.space.first().copied();
        if !down && key == " " {
            self.set_space(dom, None);
        }
        let any_modifier = modifiers.alt || modifiers.ctrl || modifiers.meta;
        if down && !any_modifier && !matches!(key, "Shift" | "Control" | "Alt" | "Meta") {
            self.note_keyboard_modality(dom);
        }
        let button = target.is_some_and(|t| dom.tag(t) == Some("button"));
        if key == " " && button {
            let t = target.expect("button");
            if down
                && !any_modifier
                && self.focused == Some(t)
                && dom.connected(t)
                && !disabled_control(dom, t)
            {
                self.set_space(dom, Some(t));
            }
            if !down && target != previous_space {
                return Ok(());
            }
        }
        let Some(target) = target else {
            return Ok(());
        };
        // keyboardDefault. Escape closes nothing here; clipboard and
        // select-all commands need a document selection, which the native
        // host does not keep.
        let text = !any_modifier && key.chars().count() == 1 && !key.chars().any(char::is_control);
        if any_modifier && !text {
            return Ok(());
        }
        if !any_modifier && down && key == "Tab" {
            self.move_tab_focus(dom, modifiers.shift);
            return Ok(());
        }
        let current = self.focused.or_else(|| Self::body(dom));
        if current != Some(target) || !dom.connected(target) || disabled_control(dom, target) {
            return Ok(());
        }
        if !any_modifier && button && (down && key == "Enter" || !down && key == " ") {
            self.click(dom, target)?;
        }
        Ok(())
    }

    /// Elements in tree order below `root`.
    fn tree_order(dom: &dyn Dom, root: u32) -> Vec<u32> {
        let mut out = Vec::new();
        let mut pending: Vec<u32> = dom.children(root).into_iter().rev().collect();
        while let Some(n) = pending.pop() {
            if dom.tag(n).is_some() {
                out.push(n);
            }
            pending.extend(dom.children(n).into_iter().rev());
        }
        out
    }

    /// `navigationOrder` for a document without scope owners.
    fn navigation_order(dom: &mut dyn Dom) -> Vec<u32> {
        let mut candidates: Vec<(u32, i32)> = Vec::new();
        for e in Self::tree_order(dom, dom.document()) {
            let attribute = tabindex(dom, e);
            let stop = attribute.is_none_or(|a| a >= 0) && focusable(dom, e);
            if stop {
                candidates.push((e, attribute.unwrap_or(0)));
            }
        }
        // (a.index || Infinity) - (b.index || Infinity), stable.
        candidates.sort_by_key(|(_, index)| {
            if *index == 0 {
                i64::MAX
            } else {
                i64::from(*index)
            }
        });
        candidates.into_iter().map(|(e, _)| e).collect()
    }

    fn move_tab_focus(&mut self, dom: &mut dyn Dom, backwards: bool) {
        let stops = Self::navigation_order(dom);
        let previous = self.focused;
        let step: i64 = if backwards { -1 } else { 1 };
        let index = previous.and_then(|p| stops.iter().position(|s| *s == p));
        let next = match (index, previous) {
            (None, Some(p)) => {
                let traversal = Self::tree_order(dom, dom.document());
                let position = traversal
                    .iter()
                    .position(|t| *t == p)
                    .map_or(-1, |i| i as i64);
                let mut natural: Vec<u32> = stops
                    .iter()
                    .copied()
                    .filter(|s| tabindex(dom, *s).unwrap_or(0) == 0)
                    .collect();
                if backwards {
                    natural.reverse();
                }
                let found = natural.into_iter().find(|n| {
                    let at = traversal
                        .iter()
                        .position(|t| t == n)
                        .map_or(-1, |i| i as i64);
                    (at - position) * step > 0
                });
                match found {
                    None if backwards => stops
                        .iter()
                        .copied()
                        .rfind(|s| tabindex(dom, *s).unwrap_or(natural_tab_index(dom, *s)) > 0),
                    other => other,
                }
            }
            (None, None) => {
                if backwards {
                    stops.last().copied()
                } else {
                    stops.first().copied()
                }
            }
            (Some(i), _) => {
                let n = i as i64 + step;
                (n >= 0).then(|| stops.get(n as usize).copied()).flatten()
            }
        };
        self.note_keyboard_modality(dom);
        self.focus(dom, next, false);
    }
}
