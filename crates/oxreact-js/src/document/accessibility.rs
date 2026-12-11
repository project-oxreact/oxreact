// SPDX-License-Identifier: MIT
use super::*;
use oxreact_types::a11y::{
    A11yActionToken, A11yNode, A11yRequest,
    accesskit::{Action, ActionData, ActionRequest, ScrollHint, ScrollUnit},
};

impl DocumentRunner<'_> {
    pub(super) fn accessibility_request(
        &mut self,
        request: A11yRequest,
    ) -> Result<bool, DocumentError> {
        match request {
            A11yRequest::Activate { epoch } => self.activate_accessibility(epoch),
            A11yRequest::Deactivate { epoch } => self.deactivate_accessibility(epoch),
            A11yRequest::Action {
                epoch,
                request,
                session,
            } if session.is_current() => {
                let (field, selection) = if request.action == Action::SetTextSelection {
                    let Some((field, anchor, focus)) =
                        self.resolve_accessibility_selection(epoch, &request)
                    else {
                        return Ok(false);
                    };
                    (field, Some((anchor, focus)))
                } else {
                    let Some(A11yNode::Dom(field)) =
                        self.resolve_accessibility_action(epoch, &request)
                    else {
                        return Ok(false);
                    };
                    (field, None)
                };
                return self.dispatch_dom_action(field, &request, selection, Some(&session));
            }
            A11yRequest::Action { .. } => {}
        }
        Ok(false)
    }

    /// Publish an assistive edit even while the renderer is waiting to present.
    /// Use the current viewport and flushed layout without advancing rAF or paint.
    pub(super) fn flush_accessibility_actions(&mut self) -> Result<(), DocumentError> {
        self.enter(|scope, realm| realm.layout(scope))?;
        for child in &mut self.children {
            self.isolate
                .enter(child, |scope, realm| realm.layout(scope))?;
        }
        let tick = self.window_viewport.tick;
        let focused = self.active_document()?;
        self.accessibility_checkpoint(&tick, focused)
    }

    /// Dispatch a resolved native action in the live realm that owns its DOM node.
    pub fn dispatch_accessibility_action(
        &mut self,
        target: A11yNode,
        request: &ActionRequest,
    ) -> Result<(), DocumentError> {
        let A11yNode::Dom(target) = target else {
            return Ok(());
        };
        self.dispatch_dom_action(target, request, None, None)
            .map(|_| ())
    }

    fn dispatch_dom_action(
        &mut self,
        target: oxreact_types::DocumentNode,
        request: &ActionRequest,
        selection: Option<(u32, u32)>,
        session: Option<&A11yActionToken>,
    ) -> Result<bool, DocumentError> {
        let method = match (request.action, &request.data) {
            (Action::ScrollIntoView, None | Some(ActionData::ScrollHint(_))) => "scrollIntoView",
            (Action::ScrollUp, None | Some(ActionData::ScrollUnit(_))) => "scrollUp",
            (Action::ScrollDown, None | Some(ActionData::ScrollUnit(_))) => "scrollDown",
            (Action::ScrollLeft, None | Some(ActionData::ScrollUnit(_))) => "scrollLeft",
            (Action::ScrollRight, None | Some(ActionData::ScrollUnit(_))) => "scrollRight",
            (Action::SetScrollOffset, Some(ActionData::SetScrollOffset(p)))
                if p.x.is_finite() && p.y.is_finite() =>
            {
                "setScrollOffset"
            }
            (Action::ScrollToPoint, Some(ActionData::ScrollToPoint(p)))
                if p.x.is_finite() && p.y.is_finite() =>
            {
                "scrollToPoint"
            }
            (Action::Expand, None) => "expand",
            (Action::Collapse, None) => "collapse",
            (Action::ShowContextMenu, None) => "showContextMenu",
            (Action::Increment, None) => "increment",
            (Action::Decrement, None) => "decrement",
            (Action::Click, None) => "click",
            (Action::Focus, None) => "focus",
            (Action::SetTextSelection, Some(ActionData::SetTextSelection(_))) => "setTextSelection",
            (Action::Blur, None) => "blur",
            (Action::SetValue, Some(ActionData::Value(_))) => "setValue",
            (Action::SetValue, Some(ActionData::NumericValue(value))) if value.is_finite() => {
                "setValue"
            }
            (Action::ReplaceSelectedText, Some(ActionData::Value(_))) => "replaceSelectedText",
            _ => return Ok(false),
        };
        let menu = self.live_menu().filter(|(_, id)| *id == target.document);
        let scale = self.window_viewport.tick.viewport.scale;
        let inset = self.bar_height();
        let Some(realm) = std::iter::once(&mut self.realm)
            .chain(&mut self.children)
            .find(|realm| realm.document_id == target.document)
        else {
            return Ok(false);
        };
        let focused = self.isolate.enter(realm, |scope, realm| {
            if !realm.is_active(scope) {
                return Ok(None);
            }
            let input = Local::new(scope, &realm.input);
            let checkpoint = function(scope, input.into(), "checkpoint")?;
            let module = runtime_module(scope, "oxreact-runtime:///accessibility.js")?;
            let dispatch = function(scope, module, "performAccessibility")?;
            let document = Local::new(scope, &realm.document);
            let node = v8::Integer::new_from_unsigned(scope, target.node.raw());
            let method =
                v8::String::new(scope, method).ok_or_else(|| setup("accessibility action"))?;
            let time = v8::Number::new(scope, millis((realm.clock)(), realm.origin));
            let data: Local<v8::Value> = match &request.data {
                Some(ActionData::SetScrollOffset(point) | ActionData::ScrollToPoint(point)) => {
                    let (x, y) = if request.action == Action::ScrollToPoint {
                        let window = oxreact_types::Point {
                            x: (point.x / scale) as f32,
                            y: (point.y / scale) as f32,
                        };
                        let local = with_bridge(scope, |bridge| {
                            bridge.painter.presented_document_point(window)
                        })
                        .or_else(|| {
                            (target.document == oxreact_types::DocumentId::ROOT).then_some(
                                oxreact_types::Point {
                                    x: window.x,
                                    y: window.y - inset,
                                },
                            )
                        });
                        let Some(local) = local else { return Ok(None) };
                        (f64::from(local.x), f64::from(local.y))
                    } else {
                        (point.x, point.y)
                    };
                    let x = v8::Number::new(scope, x);
                    let y = v8::Number::new(scope, y);
                    v8::Array::new_with_elements(scope, &[x.into(), y.into()]).into()
                }
                Some(ActionData::SetTextSelection(_)) => {
                    let Some((anchor, focus)) = selection else {
                        return Ok(None);
                    };
                    let anchor = v8::Integer::new_from_unsigned(scope, anchor);
                    let focus = v8::Integer::new_from_unsigned(scope, focus);
                    v8::Array::new_with_elements(scope, &[anchor.into(), focus.into()]).into()
                }
                Some(ActionData::ScrollHint(hint)) => v8::String::new(
                    scope,
                    match hint {
                        ScrollHint::TopLeft => "topLeft",
                        ScrollHint::TopEdge => "top",
                        ScrollHint::BottomRight => "bottomRight",
                        ScrollHint::BottomEdge => "bottom",
                        ScrollHint::LeftEdge => "left",
                        ScrollHint::RightEdge => "right",
                    },
                )
                .ok_or_else(|| setup("scroll alignment"))?
                .into(),
                Some(ActionData::ScrollUnit(unit)) => v8::String::new(
                    scope,
                    match unit {
                        ScrollUnit::Item => "item",
                        ScrollUnit::Page => "page",
                    },
                )
                .ok_or_else(|| setup("scroll unit"))?
                .into(),
                Some(ActionData::Value(value)) => v8::String::new(scope, value)
                    .ok_or_else(|| setup("accessibility value"))?
                    .into(),
                Some(ActionData::NumericValue(value)) => v8::Number::new(scope, *value).into(),
                _ => v8::undefined(scope).into(),
            };
            let menu_callback = if menu.is_some() {
                let global = scope.get_current_context().global(scope);
                function(scope, global, "__oxreactWindowMenu")?.into()
            } else {
                v8::undefined(scope).into()
            };
            // Resolution can enter V8 and flush layout. Check the native
            // session again here, just before dispatching into application JS.
            if session.is_some_and(|token| !token.is_current()) {
                return Ok(None);
            }
            let applied = call(
                scope,
                dispatch,
                &[
                    document.into(),
                    checkpoint.into(),
                    node.into(),
                    method.into(),
                    time.into(),
                    data,
                    menu_callback,
                ],
            )
            .map_err(js_error)?;
            if realm.is_active(scope) {
                realm.tasks.checkpoint_after_startup(scope);
                realm.request_frame_if_needed(scope);
            }
            Ok(Some(applied.is_true() && realm.is_active(scope)))
        })?;
        // AccessKit only exposes focused state when its native window has focus.
        // Ask for that window after the live target accepts the DOM focus action.
        let Some(focused) = focused else {
            return Ok(false);
        };
        if focused {
            self.with_realm(|scope, _| crate::windows::focus_current(scope));
        }
        if let Some((handle, _)) = menu {
            self.collect_menu_actions(handle)?;
        }
        self.sync_frame_tree();
        self.shutdown.check()?;
        Ok(true)
    }
}
