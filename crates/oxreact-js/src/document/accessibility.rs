// SPDX-License-Identifier: MIT
use super::*;
use oxreact_types::a11y::{
    A11yNode,
    accesskit::{Action, ActionData, ActionRequest},
};

impl DocumentRunner<'_> {
    /// Dispatch a resolved native action in the live realm that owns its DOM node.
    pub fn dispatch_accessibility_action(
        &mut self,
        target: A11yNode,
        request: &ActionRequest,
    ) -> Result<(), DocumentError> {
        let A11yNode::Dom(target) = target else {
            return Ok(());
        };
        let method = match (request.action, &request.data) {
            (Action::Expand, None) => "expand",
            (Action::Collapse, None) => "collapse",
            (Action::ShowContextMenu, None) => "showContextMenu",
            (Action::Increment, None) => "increment",
            (Action::Decrement, None) => "decrement",
            (Action::Click, None) => "click",
            (Action::Focus, None) => "focus",
            (Action::Blur, None) => "blur",
            (Action::SetValue, Some(ActionData::Value(_))) => "setValue",
            (Action::SetValue, Some(ActionData::NumericValue(value))) if value.is_finite() => {
                "setValue"
            }
            (Action::ReplaceSelectedText, Some(ActionData::Value(_))) => "replaceSelectedText",
            _ => return Ok(()),
        };
        let Some(realm) = std::iter::once(&mut self.realm)
            .chain(&mut self.children)
            .find(|realm| realm.document_id == target.document)
        else {
            return Ok(());
        };
        self.isolate.enter(realm, |scope, realm| {
            if !realm.is_active(scope) {
                return Ok(());
            }
            let input = Local::new(scope, &realm.input);
            let dispatch = function(scope, input.into(), "performAccessibility")?;
            let node = v8::Integer::new_from_unsigned(scope, target.node.raw());
            let method =
                v8::String::new(scope, method).ok_or_else(|| setup("accessibility action"))?;
            let time = v8::Number::new(scope, millis((realm.clock)(), realm.origin));
            let data: Local<v8::Value> = match &request.data {
                Some(ActionData::Value(value)) => v8::String::new(scope, value)
                    .ok_or_else(|| setup("accessibility value"))?
                    .into(),
                Some(ActionData::NumericValue(value)) => v8::Number::new(scope, *value).into(),
                _ => v8::undefined(scope).into(),
            };
            call(
                scope,
                dispatch,
                &[node.into(), method.into(), time.into(), data],
            )
            .map_err(js_error)?;
            if realm.is_active(scope) {
                realm.tasks.checkpoint_after_startup(scope);
                realm.request_frame_if_needed(scope);
            }
            Ok(())
        })?;
        self.sync_frame_tree();
        self.shutdown.check()
    }
}
