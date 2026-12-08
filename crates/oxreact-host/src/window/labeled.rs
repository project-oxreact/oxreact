// SPDX-License-Identifier: MIT

//! App-facing window commands. Look up the label and apply the operation in
//! the same event-loop turn so that label reuse cannot redirect queued work.

use oxreact_types::native::{NativeReply, ShellError, ShellValue};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{ActiveEventLoop, App, AppWindowId, OpenReply, WindowOp, WindowOptions};

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "camelCase", deny_unknown_fields)]
pub(super) enum Command {
    List,
    Create {
        label: String,
        title: Option<String>,
        url: Option<String>,
        width: Option<u32>,
        height: Option<u32>,
        resizable: Option<bool>,
    },
    Emit {
        label: Option<String>,
        event: String,
        payload: Value,
    },
    Window {
        label: String,
        action: Action,
    },
    WindowState {
        label: String,
        action: StateAction,
        #[serde(default)]
        flags: Option<u8>,
    },
    WindowStateSaveAll,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) enum StateAction {
    Save,
    Restore,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) enum Action {
    Title,
    SetTitle(String),
    SetZoom(f64),
    Focus,
    Close,
    Destroy,
}

fn shell_error(error: ShellError) -> String {
    match error {
        ShellError::Unsupported => "window state is not enabled".into(),
        ShellError::Failed(message) => message,
    }
}

impl App {
    pub(super) fn labeled_window(
        &mut self,
        events: &ActiveEventLoop,
        source: AppWindowId,
        command: Command,
        reply: NativeReply,
    ) {
        if self.windows.lookup(Some(source)).is_err() {
            reply(Err(json!("calling window closed").to_string()));
            return;
        }
        let result = match command {
            Command::Create {
                label,
                title,
                url,
                width,
                height,
                resizable,
            } => {
                let options = WindowOptions {
                    label: Some(label),
                    title,
                    url,
                    width,
                    height,
                    resizable,
                };
                self.open(
                    events,
                    options,
                    OpenReply::Native(Box::new(move |result| {
                        reply(
                            result
                                .map(|_| "null".into())
                                .map_err(|e| json!(e).to_string()),
                        );
                    })),
                );
                return;
            }
            Command::List => json!(
                self.windows
                    .ordered()
                    .iter()
                    .map(|(_, window)| window.label())
                    .collect::<Vec<_>>()
            ),
            Command::Emit {
                label,
                event,
                payload,
            } => {
                let payload = payload.to_string();
                for (_, window) in self.windows.ordered() {
                    if label.as_ref().is_none_or(|label| label == window.label()) {
                        window.emit(&event, &payload);
                    }
                }
                Value::Null
            }
            Command::WindowStateSaveAll => {
                let mut failure = None;
                let addresses: Vec<_> = self
                    .windows
                    .ordered()
                    .into_iter()
                    .map(|(address, _)| *address)
                    .collect();
                for address in addresses {
                    if let Some(window) = self.windows.get_mut(address)
                        && let Err(error) = window.save_state_request()
                    {
                        failure = Some(error);
                    }
                }
                match failure {
                    Some(error) => reply(Err(shell_error(error))),
                    None => reply(Ok("null".into())),
                }
                return;
            }
            Command::WindowState {
                label,
                action,
                flags,
            } => {
                let Some(address) = self
                    .windows
                    .ordered()
                    .into_iter()
                    .find(|(_, window)| window.label() == label)
                    .map(|(address, _)| *address)
                else {
                    reply(Err(
                        json!(format!("unknown window label {label:?}")).to_string()
                    ));
                    return;
                };
                let Some(window) = self.windows.get_mut(address) else {
                    reply(Err(json!("calling window closed").to_string()));
                    return;
                };
                let result = match action {
                    StateAction::Save => window.save_state_request(),
                    StateAction::Restore => window.restore_state_request(
                        events,
                        flags
                            .map(crate::window_state::RestoreMask::new)
                            .unwrap_or(crate::window_state::RestoreMask::ALL),
                    ),
                };
                match result {
                    Ok(ShellValue::Done) => reply(Ok("null".into())),
                    Ok(_) => reply(Err(json!("unexpected window state reply").to_string())),
                    Err(error) => reply(Err(shell_error(error))),
                }
                return;
            }
            Command::Window { label, action } => {
                let Some(address) = self
                    .windows
                    .ordered()
                    .into_iter()
                    .find(|(_, w)| w.label() == label)
                    .map(|(address, _)| *address)
                else {
                    reply(Err(
                        json!(format!("unknown window label {label:?}")).to_string()
                    ));
                    return;
                };
                let window = self.windows.get_mut(address).unwrap();
                match action {
                    Action::Title => {
                        reply(Ok(json!(window.title()).to_string()));
                        return;
                    }
                    Action::SetTitle(title) => window.window_op(events, WindowOp::SetTitle(title)),
                    Action::SetZoom(zoom) if zoom > 0.0 => {
                        window.window_op(events, WindowOp::SetZoom(zoom))
                    }
                    Action::SetZoom(_) => {
                        reply(Err(json!("zoom must be positive").to_string()));
                        return;
                    }
                    Action::Focus => window.focus(),
                    Action::Close => {
                        self.request_close(address);
                    }
                    Action::Destroy => self.close(address),
                }
                Value::Null
            }
        };
        reply(Ok(result.to_string()));
    }
}
