// SPDX-License-Identifier: MIT

//! `oxreact dev --react-devtools`: the prelude that connects React DevTools'
//! backend, from the app's own `react-devtools-core`, to a standalone
//! `react-devtools` frontend.
//!
//! Nothing from `react-devtools-core` is shipped or vendored. The backend is
//! read from the app's `node_modules` when the flag is given, and the prelude
//! exists only in the dev pack that `oxreact dev` writes.

use std::{
    env, fs,
    net::{IpAddr, Ipv6Addr},
    path::{Path, PathBuf},
};

use crate::error::CliError;
use crate::pack::Prelude;

/// The major version of `react-devtools-core` this was tested with. The
/// frontend (`react-devtools`) must be the same version as the backend.
pub const TESTED_MAJOR: u64 = 8;

/// Where the standalone frontend listens by default.
pub const DEFAULT_PORT: u16 = 8097;

/// Where the backend connects.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Endpoint {
    /// A host name, an IPv4 address or an IPv6 address in brackets.
    pub host: String,
    pub port: u16,
}

impl Endpoint {
    /// Parses what follows `--react-devtools=`: empty for the default,
    /// `PORT`, `HOST` or `HOST:PORT` (`[::1]:8097` for IPv6).
    pub fn parse(value: &str) -> Result<Self, CliError> {
        let value = value.trim();
        let bad = |why: &str| {
            CliError::Usage(format!(
                "invalid --react-devtools value {value:?}: {why} (use HOST:PORT, for example 127.0.0.1:8097)"
            ))
        };
        let (host, port) = if value.is_empty() {
            (None, None)
        } else if let Some(rest) = value.strip_prefix('[') {
            let (address, after) = rest
                .split_once(']')
                .ok_or_else(|| bad("missing ] in the IPv6 address"))?;
            address
                .parse::<Ipv6Addr>()
                .map_err(|_| bad("not an IPv6 address"))?;
            let port = match after {
                "" => None,
                after => Some(
                    after
                        .strip_prefix(':')
                        .ok_or_else(|| bad("expected :PORT after ]"))?,
                ),
            };
            (Some(format!("[{address}]")), port)
        } else if value.bytes().all(|byte| byte.is_ascii_digit()) {
            (None, Some(value))
        } else if let Some((host, port)) = value.rsplit_once(':') {
            (Some(host.to_owned()), Some(port))
        } else {
            (Some(value.to_owned()), None)
        };
        let host = host.unwrap_or_else(|| "127.0.0.1".to_owned());
        if host.starts_with('[') {
            // Already checked as an IPv6 address.
        } else if host.contains([':', '[', ']']) {
            return Err(bad(
                "expected one HOST:PORT (an IPv6 address goes in brackets, as in [::1]:8097)",
            ));
        } else if !is_host_name(&host) {
            return Err(bad("the host is not a host name or an IPv4 address"));
        }
        let port = match port {
            None => DEFAULT_PORT,
            Some(port) => match port.parse::<u16>() {
                Ok(port) if port != 0 => port,
                _ => return Err(bad("the port must be 1 to 65535")),
            },
        };
        Ok(Self { host, port })
    }

    /// Whether the frontend is on this machine. The frontend can read and
    /// edit the app's state, so a host anywhere else is a decision the user
    /// made by writing it down.
    pub fn is_loopback(&self) -> bool {
        let host = self.host.trim_start_matches('[').trim_end_matches(']');
        host.eq_ignore_ascii_case("localhost")
            || host
                .parse::<IpAddr>()
                .is_ok_and(|address| address.is_loopback())
    }

    /// The origin `network.allow` names, which the page's `WebSocket` needs.
    pub fn origin(&self) -> String {
        format!("ws://{}:{}", self.host, self.port)
    }
}

/// Whether `host` is an IPv4 address or a name made of dot-separated labels of
/// letters, digits and hyphens that neither start nor end with a hyphen.
fn is_host_name(host: &str) -> bool {
    let labels: Vec<&str> = host.split('.').collect();
    let well_formed = labels.iter().all(|label| {
        (1..=63).contains(&label.len())
            && label
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
            && !label.starts_with('-')
            && !label.ends_with('-')
    });
    // A name never ends in digits alone: that would be an IPv4 address.
    let numeric = labels
        .last()
        .is_some_and(|label| label.bytes().all(|byte| byte.is_ascii_digit()));
    well_formed && (!numeric || host.parse::<std::net::Ipv4Addr>().is_ok())
}

/// The backend found in an app's `node_modules`.
#[derive(Debug)]
pub struct Backend {
    pub source: String,
    pub version: String,
    pub path: PathBuf,
}

const INSTALL_HINT: &str = "install it with: npm i -D react-devtools-core@8";

/// Finds `react-devtools-core` the way Node would: through `node_modules`
/// from the app, the working directory and the `oxreact` binary's directory.
pub fn find_backend(app_dir: &Path) -> Result<Backend, CliError> {
    let mut starts = vec![app_dir.to_path_buf()];
    if let Ok(cwd) = env::current_dir() {
        starts.push(cwd);
    }
    if let Ok(exe) = env::current_exe()
        && let Some(dir) = exe.parent()
    {
        starts.push(dir.to_path_buf());
    }
    let package = starts
        .iter()
        .flat_map(|start| start.ancestors())
        .map(|ancestor| ancestor.join("node_modules/react-devtools-core"))
        .find(|package| package.join("dist/backend.js").is_file())
        .ok_or_else(|| {
            CliError::Usage(format!(
                "--react-devtools needs react-devtools-core, which was not found from {}; {INSTALL_HINT}",
                app_dir.display()
            ))
        })?;
    let path = package.join("dist/backend.js");
    let source = fs::read_to_string(&path).map_err(|source| CliError::Io {
        path: path.clone(),
        source,
    })?;
    let version = fs::read_to_string(package.join("package.json"))
        .ok()
        .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
        .and_then(|json| json["version"].as_str().map(str::to_owned))
        .unwrap_or_default();
    Ok(Backend {
        source,
        version,
        path,
    })
}

impl Backend {
    /// A note for the user when the backend is not the tested major version.
    pub fn version_warning(&self) -> Option<String> {
        let major = self.version.split('.').next()?.parse::<u64>().ok();
        (major != Some(TESTED_MAJOR)).then(|| {
            format!(
                "oxreact dev: react-devtools-core {} was found; --react-devtools is tested with {TESTED_MAJOR}.x \
                 ({INSTALL_HINT}). The frontend (react-devtools) must be the same version as the backend.",
                if self.version.is_empty() { "of an unknown version" } else { &self.version },
            )
        })
    }
}

/// The prelude's source, with `{{VERSION}}`, `{{BACKEND}}` and `{{CONNECT}}` to fill.
pub const TEMPLATE: &str = include_str!("react_devtools_prelude.js");

/// The classic script that goes first in the dev document's `<head>`.
///
/// The backend is a UMD bundle; it runs inside a function with its own
/// `module` and `exports` so it leaves no `ReactDevToolsBackend` on `window`.
/// `@oxreact/dom` may already have installed a minimal hook for the
/// forced-layout detector, marked `__oxreactHook`. This takes that hook's
/// `inject` listeners, removes it so the real hook installs, and calls the
/// listeners after the real `inject`, so the detector still sees every
/// renderer.
pub fn prelude(endpoint: &Endpoint, backend: &Backend) -> Prelude {
    let source = backend
        .source
        .lines()
        .filter(|line| !line.starts_with("//# sourceMappingURL="))
        .collect::<Vec<_>>()
        .join("\n");
    let connect = serde_json::json!({ "host": endpoint.host, "port": endpoint.port });
    let script = TEMPLATE
        .replace("{{VERSION}}", &backend.version)
        .replace("{{CONNECT}}", &connect.to_string())
        // Last, so nothing in the backend can be taken for a placeholder.
        .replace("{{BACKEND}}", &source);
    Prelude {
        path: "/__oxreact/react-devtools.js".to_owned(),
        source: script.into_bytes(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parsed(value: &str) -> Endpoint {
        Endpoint::parse(value).unwrap()
    }

    #[test]
    fn the_flag_value_names_a_port_a_host_or_both() {
        let local = |port| Endpoint {
            host: "127.0.0.1".into(),
            port,
        };
        assert_eq!(parsed(""), local(8097));
        assert_eq!(parsed("8098"), local(8098));
        assert_eq!(
            parsed("localhost"),
            Endpoint {
                host: "localhost".into(),
                port: 8097
            }
        );
        assert_eq!(
            parsed("devbox.local:9000"),
            Endpoint {
                host: "devbox.local".into(),
                port: 9000
            }
        );
        assert_eq!(
            parsed("[::1]:8099"),
            Endpoint {
                host: "[::1]".into(),
                port: 8099
            }
        );
        assert_eq!(parsed("[::1]").origin(), "ws://[::1]:8097");
    }

    #[test]
    fn a_bad_value_names_what_is_wrong() {
        for bad in [
            "0",
            "70000",
            "host:x",
            "[::1",
            "[nope]:1",
            "a b",
            "a/b:1",
            ":8097",
            // More than one colon outside brackets is not HOST:PORT.
            "127.0.0.1:8097:42",
            "::1",
            "::1:8097",
            "a:b:8097",
            // Brackets belong to IPv6 addresses alone.
            "[127.0.0.1]:8097",
            "host]:1",
            "[host:1",
            // Host names are dot-separated labels of letters, digits and hyphens.
            "a..b:1",
            ".local:1",
            "-a.example:1",
            "a-.example:1",
            "999.1.1.1:1",
            "1.2.3:1",
        ] {
            let error = Endpoint::parse(bad).unwrap_err().to_string();
            assert!(error.contains("--react-devtools"), "{bad}: {error}");
        }
    }

    #[test]
    fn only_this_machine_counts_as_loopback() {
        for local in [
            "",
            "localhost:1",
            "127.0.0.1:1",
            "127.9.9.9",
            "[::1]:1",
            "LOCALHOST",
        ] {
            assert!(parsed(local).is_loopback(), "{local}");
        }
        for remote in ["0.0.0.0:1", "192.168.1.2", "devbox.local", "[::]:1"] {
            assert!(!parsed(remote).is_loopback(), "{remote}");
        }
    }

    fn backend(source: &str, version: &str) -> Backend {
        Backend {
            source: source.into(),
            version: version.into(),
            path: "backend.js".into(),
        }
    }

    #[test]
    fn the_prelude_wraps_the_backend_and_connects_to_the_endpoint() {
        let prelude = prelude(
            &parsed("127.0.0.1:8123"),
            &backend(
                "module.exports = { initialize() {}, connectToDevTools() {} };\n//# sourceMappingURL=backend.js.map",
                "8.0.0",
            ),
        );
        let script = String::from_utf8(prelude.source).unwrap();
        assert!(script.contains("// React DevTools backend (8.0.0)"));
        assert!(script.contains("var module = { exports: {} };"));
        assert!(
            script.contains("backend.connectToDevTools({\"host\":\"127.0.0.1\",\"port\":8123});")
        );
        assert!(
            !script.contains("sourceMappingURL"),
            "the map is not shipped"
        );
        // The hand-off with `@oxreact/dom`'s marked hook comes before `initialize`.
        assert!(
            script.find("__oxreactHook").unwrap() < script.find("backend.initialize()").unwrap()
        );
    }

    #[test]
    fn another_major_version_is_a_warning_not_an_error() {
        assert!(backend("", "8.2.1").version_warning().is_none());
        let old = backend("", "7.0.1").version_warning().unwrap();
        assert!(
            old.contains("7.0.1") && old.contains("npm i -D react-devtools-core@8"),
            "{old}"
        );
        assert!(
            backend("", "")
                .version_warning()
                .unwrap()
                .contains("unknown version")
        );
    }

    #[test]
    fn a_missing_package_says_how_to_install_it() {
        let dir = std::env::temp_dir().join(format!("oxreact-rd-none-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        // The test's own checkout may have the package hoisted above the
        // temporary directory, so only assert on the message when it is absent.
        if let Err(error) = find_backend(&dir) {
            assert!(error.to_string().contains("npm i -D react-devtools-core@8"));
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn the_package_is_found_from_the_app_upwards() {
        let dir = std::env::temp_dir().join(format!("oxreact-rd-found-{}", std::process::id()));
        let package = dir.join("node_modules/react-devtools-core");
        fs::create_dir_all(package.join("dist")).unwrap();
        fs::write(package.join("dist/backend.js"), "module.exports = {};").unwrap();
        fs::write(package.join("package.json"), r#"{"version":"8.0.0"}"#).unwrap();
        let app = dir.join("apps/demo");
        fs::create_dir_all(&app).unwrap();
        let found = find_backend(&app).unwrap();
        assert_eq!(found.version, "8.0.0");
        assert_eq!(found.source, "module.exports = {};");
        fs::remove_dir_all(dir).unwrap();
    }
}
