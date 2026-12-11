// SPDX-License-Identifier: MIT
use super::*;
use oxreact_types::a11y::{
    A11yNode,
    accesskit::{Action, ActionRequest},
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
            (Action::Click, None) => "click",
            (Action::Focus, None) => "focus",
            (Action::Blur, None) => "blur",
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
            call(scope, dispatch, &[node.into(), method.into(), time.into()]).map_err(js_error)?;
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
