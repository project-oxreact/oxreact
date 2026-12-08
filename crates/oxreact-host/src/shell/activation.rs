// SPDX-License-Identifier: MIT
//! Classify launch operands without opening them. The launching process supplies
//! its working directory, since the primary instance may have a different one.

use oxreact_types::native::{Activation, ActivationSource, OpenTarget as Target};
use serde::{Deserialize, Serialize};
use std::{
    ffi::OsString,
    path::{Path, PathBuf},
};
use url::Url;

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct Associations {
    url_schemes: Vec<String>,
    file_associations: Vec<FileAssociation>,
    pub(crate) single_instance: bool,
}

#[derive(Debug, Deserialize)]
struct FileAssociation {
    extensions: Vec<String>,
}

/// Native strings also preserve Unix filename bytes and unpaired Windows surrogates over IPC.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub(crate) struct Launch {
    pub(crate) argv: Vec<OsString>,
    #[serde(with = "native_path")]
    pub(crate) cwd: PathBuf,
}

mod native_path {
    use super::*;
    use serde::{Deserializer, Serializer};

    pub(super) fn serialize<S: Serializer>(path: &Path, serializer: S) -> Result<S::Ok, S::Error> {
        path.as_os_str().serialize(serializer)
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<PathBuf, D::Error> {
        OsString::deserialize(deserializer).map(PathBuf::from)
    }
}

impl Associations {
    pub(crate) fn activation(
        &self,
        id: u64,
        source: ActivationSource,
        launch: Launch,
    ) -> Activation {
        let targets = self.targets(&launch);
        Activation {
            id,
            source,
            targets,
            argv: launch.argv,
            cwd: Some(launch.cwd),
        }
    }

    pub(crate) fn targets(&self, launch: &Launch) -> Vec<Target> {
        launch
            .argv
            .iter()
            .filter_map(|arg| self.classify(Path::new(arg), &launch.cwd))
            .collect()
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn apple_event_types(&self) -> (bool, bool) {
        (
            !self.url_schemes.is_empty(),
            !self.file_associations.is_empty(),
        )
    }

    #[cfg(any(test, target_os = "macos"))]
    pub(crate) fn accepts_desktop(&self, target: &Target) -> bool {
        match target {
            Target::Url(text) => {
                Url::parse(text).is_ok_and(|url| self.url_schemes.iter().any(|s| s == url.scheme()))
            }
            Target::File(path) => self.accepts_file(path),
        }
    }

    fn classify(&self, operand: &Path, cwd: &Path) -> Option<Target> {
        if operand.as_os_str().is_empty() {
            return None;
        }
        // Native absolute paths, including Windows drive and UNC paths, take
        // precedence over URL parsing. Relative operands resolve at the sender.
        if operand.is_absolute() {
            return self.file(operand.to_owned());
        }
        if let Some(text) = operand.to_str()
            && let Ok(url) = Url::parse(text)
        {
            if url.scheme() == "file" {
                if url
                    .host_str()
                    .is_some_and(|host| !host.eq_ignore_ascii_case("localhost"))
                {
                    return None;
                }
                return self.file(url.to_file_path().ok()?);
            }
            return self
                .url_schemes
                .iter()
                .any(|s| s == url.scheme())
                .then(|| Target::Url(text.to_owned()));
        }
        self.file(cwd.join(operand))
    }

    fn file(&self, path: PathBuf) -> Option<Target> {
        self.accepts_file(&path).then_some(Target::File(path))
    }

    fn accepts_file(&self, path: &Path) -> bool {
        let Some(ext) = path.extension().and_then(|ext| ext.to_str()) else {
            return false;
        };
        path.is_absolute()
            && self
                .file_associations
                .iter()
                .flat_map(|ty| &ty.extensions)
                .any(|expected| expected.eq_ignore_ascii_case(ext))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn associations() -> Associations {
        serde_json::from_value(json!({
            "urlSchemes": ["notes"],
            "fileAssociations": [{"extensions":["note"]}],
            "singleInstance":true
        }))
        .unwrap()
    }

    #[test]
    fn launch_targets_follow_the_sender_and_preserve_order_and_escapes() {
        let cwd = std::env::temp_dir();
        let file = cwd.join("launch with spaces.note");
        let url = Url::from_file_path(&file).unwrap();
        let deep = "NoTeS://open/a%2Fb?name=a%20b";
        let launch = Launch {
            argv: [
                "",
                "plain",
                "--test-control",
                "foreign://host/b.note",
                "file://elsewhere/a.note",
                deep,
                "-draft.NoTe",
                url.as_str(),
                deep,
            ]
            .map(OsString::from)
            .into(),
            cwd: cwd.clone(),
        };
        let associations = associations();
        assert!(associations.single_instance);
        assert_eq!(
            associations.targets(&launch),
            [
                Target::Url(deep.into()),
                Target::File(cwd.join("-draft.NoTe")),
                Target::File(file),
                Target::Url(deep.into())
            ]
        );
        assert!(Associations::default().targets(&launch).is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn native_strings_round_trip_without_replacing_filename_bytes() {
        use std::os::unix::ffi::OsStringExt;
        let name = OsString::from_vec(b"draft-\xff.note".to_vec());
        let launch = Launch {
            cwd: Path::new("/work").join(&name),
            argv: vec![name.clone()],
        };
        let bytes = serde_json::to_vec(&launch).unwrap();
        let decoded: Launch = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(decoded, launch);
        assert_eq!(
            associations().targets(&decoded),
            [Target::File(decoded.cwd.join(name))]
        );
    }

    #[cfg(windows)]
    #[test]
    fn windows_drive_and_unc_operands_remain_native_paths() {
        let launch = Launch {
            cwd: PathBuf::from(r"C:\work"),
            argv: [r"C:\one.note", r"\\server\share\two.NOTE"]
                .map(OsString::from)
                .into(),
        };
        assert_eq!(
            associations().targets(&launch),
            launch
                .argv
                .iter()
                .map(|arg| Target::File(PathBuf::from(arg)))
                .collect::<Vec<_>>()
        );
    }
}
