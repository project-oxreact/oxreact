// SPDX-License-Identifier: MIT

use std::{io, net::SocketAddr, sync::mpsc};

use oxreact_js::{
    document::DocumentTask,
    inspector::{InspectorServer, InspectorTarget, TargetKind},
};

pub(crate) fn parse_address(value: &str) -> Result<SocketAddr, String> {
    let address = if let Ok(port) = value.parse::<u16>() {
        SocketAddr::from(([127, 0, 0, 1], port))
    } else if let Some(port) = value.strip_prefix("localhost:") {
        SocketAddr::from((
            [127, 0, 0, 1],
            port.parse::<u16>().map_err(|_| "invalid inspector port")?,
        ))
    } else {
        value
            .parse()
            .map_err(|_| "expected a port or loopback address:port")?
    };
    if address.ip().is_loopback() {
        Ok(address)
    } else {
        Err("the inspector requires a loopback address".into())
    }
}

pub(crate) struct Inspector {
    server: InspectorServer,
    break_on_start: bool,
}

pub(crate) struct WindowInspector {
    pub target: InspectorTarget,
    pub wait: bool,
}

impl Inspector {
    pub fn bind(address: SocketAddr, break_on_start: bool) -> io::Result<Self> {
        let server = InspectorServer::bind(address)?;
        eprintln!("Inspector listening on http://{}", server.local_addr());
        Ok(Self {
            server,
            break_on_start,
        })
    }

    pub fn window(
        &self,
        primary: bool,
        title: &str,
        url: &url::Url,
        tasks: &mpsc::Sender<DocumentTask>,
        pause: impl Fn(bool) + Send + Sync + 'static,
    ) -> Result<WindowInspector, crate::HostError> {
        let wake = tasks.clone();
        let target = self
            .server
            .registry()
            .register(
                TargetKind::Window,
                title.to_owned(),
                url.to_string(),
                move || {
                    let _ = wake.send(DocumentTask::InspectorReady);
                },
            )
            .map_err(|error| crate::failure("InspectorError", error))?
            .with_pause_listener(pause);
        eprintln!("Open in Chrome: {}", target.frontend_url());
        Ok(WindowInspector {
            target,
            wait: primary && self.break_on_start,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inspector_accepts_only_explicit_loopback_addresses_and_ports() {
        for value in ["0", "localhost:0", "127.0.0.1:0", "[::1]:0"] {
            assert_eq!(parse_address(value).unwrap().port(), 0);
        }
        for value in [
            "",
            "92299",
            "example.org:9229",
            "0.0.0.0:0",
            "[::]:9229",
            "localhost",
        ] {
            assert!(parse_address(value).is_err(), "{value}");
        }
    }
}
