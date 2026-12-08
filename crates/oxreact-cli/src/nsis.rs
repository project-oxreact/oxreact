// SPDX-License-Identifier: MIT
//! Build the per-user Windows installer from the final personalized PE.
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::config::shell::ShellConfig;
use crate::distribution::{Distribution, WindowsSigning};
use crate::error::CliError;
use crate::icon::{IconSource, ResolvedIcons};
use crate::installer::{FinalArtifact, InstallerOutput};
use crate::pack::RuntimeOutput;

fn io_error(path: &Path, source: io::Error) -> CliError {
    CliError::Io {
        path: path.into(),
        source,
    }
}

fn run(command: &mut Command) -> Result<(), CliError> {
    let tool = command.get_program().to_string_lossy().into_owned();
    let output = command.output().map_err(|source| {
        if source.kind() == io::ErrorKind::NotFound && tool == "makensis" {
            CliError::Usage(
                "install NSIS 3.11 and add makensis to PATH, or pass --no-installer".into(),
            )
        } else {
            io_error(Path::new(&tool), source)
        }
    })?;
    if output.status.success() {
        return Ok(());
    }
    Err(CliError::CommandFailed {
        command: tool,
        detail: format!(
            "{}: {}{}",
            output.status,
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        ),
    })
}

fn signature(settings: &WindowsSigning, file: &Path) -> Vec<Vec<String>> {
    let (Some(cert), Some(url)) = (&settings.thumbprint, &settings.timestamp_url) else {
        return Vec::new();
    };
    let path = file.display().to_string();
    vec![
        [
            "signtool", "sign", "/fd", "SHA256", "/sha1", cert, "/tr", url, "/td", "SHA256", &path,
        ]
        .map(str::to_owned)
        .to_vec(),
        ["signtool", "verify", "/pa", "/all", &path]
            .map(str::to_owned)
            .to_vec(),
    ]
}

fn sign(settings: &WindowsSigning, path: &Path) -> Result<(), CliError> {
    for step in signature(settings, path) {
        run(Command::new(&step[0]).args(&step[1..]))?;
    }
    Ok(())
}

pub(crate) fn commands(settings: &WindowsSigning, installer: bool) -> Vec<Vec<String>> {
    let mut steps = signature(settings, Path::new("app.exe"));
    if installer {
        steps.push(vec![
            "makensis".into(),
            "/NOCONFIG".into(),
            "installer.nsi".into(),
        ]);
        // These two commands run inside makensis via !uninstfinalize.
        steps.extend(signature(settings, Path::new("uninstall.exe")));
        steps.extend(signature(settings, Path::new("package.exe")));
    }
    steps
}

fn reserved(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or(name).to_ascii_uppercase();
    ["CON", "PRN", "AUX", "NUL"].contains(&stem.as_str())
        || (stem
            .strip_prefix("COM")
            .or_else(|| stem.strip_prefix("LPT"))
            .is_some_and(|n| {
                matches!(
                    n,
                    "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
                )
            }))
}

fn metadata(d: &Distribution, shell: Option<&ShellConfig>) -> Vec<u8> {
    // ReadINIStr removes one pair of surrounding quotes. Keeping user strings
    // in a Unicode data file also keeps them out of the NSIS preprocessor.
    let mut link: String = d
        .display_name
        .chars()
        .take(100)
        .map(|c| if r#"<>:"/\|?*"#.contains(c) { '-' } else { c })
        .collect();
    link.truncate(link.trim_end_matches(['.', ' ']).len());
    if link.is_empty() || reserved(&link) {
        link.insert(0, '_');
    }
    let mut ini = format!(
        "[app]\r\nidentifier={}\r\nname=\"{}\"\r\npublisher=\"{}\"\r\nversion={}\r\nlink=\"{link}\"\r\n",
        d.identity.identifier,
        d.display_name,
        d.publisher.as_deref().unwrap_or(""),
        d.identity.version
    );
    if let Some(s) = shell {
        let mut scheme_set = String::from("[scheme-set]\r\n");
        ini.push_str("[schemes]\r\n");
        for (i, scheme) in s.url_schemes.iter().enumerate() {
            ini.push_str(&format!("{i}={scheme}\r\n"));
            scheme_set.push_str(&format!("{scheme}=1\r\n"));
        }
        let mut extensions = String::from("[extensions]\r\n");
        let mut labels = String::from("[labels]\r\n");
        let mut extension_set = String::from("[extension-set]\r\n");
        for (i, (extension, label)) in s
            .file_associations
            .iter()
            .flat_map(|f| f.extensions.iter().map(|e| (e, &f.name)))
            .enumerate()
        {
            extensions.push_str(&format!("{i}={extension}\r\n"));
            extension_set.push_str(&format!("{extension}=1\r\n"));
            labels.push_str(&format!("{i}=\"{label}\"\r\n"));
        }
        ini.push_str(&extensions);
        ini.push_str(&labels);
        ini.push_str(&scheme_set);
        ini.push_str(&extension_set);
    }
    std::iter::once(0xfeff)
        .chain(ini.encode_utf16())
        .flat_map(u16::to_le_bytes)
        .collect()
}

fn compile(
    work: &Path,
    d: &Distribution,
    shell: Option<&ShellConfig>,
    icons: Option<&ResolvedIcons>,
    settings: &WindowsSigning,
) -> Result<PathBuf, CliError> {
    let write = |name: &str, bytes: &[u8]| {
        let path = work.join(name);
        fs::write(&path, bytes).map_err(|e| io_error(&path, e))
    };
    write("installer.nsi", include_bytes!("nsis/installer.nsi"))?;
    let mut config = format!("!define ID {}\n", d.identity.identifier);
    if reserved(&d.identity.identifier) {
        return Err(CliError::Usage(
            "choose an identifier whose first label is not a reserved Windows device name".into(),
        ));
    }
    if let Some(license) = &d.license_file {
        fs::copy(license, work.join("LICENSE.txt")).map_err(|e| io_error(license, e))?;
        config.push_str("!define APP_LICENSE\n");
    }
    // Only fixed filenames enter the finalizer command. PowerShell passes the
    // certificate selector and URL to SignTool as individual arguments.
    if settings.thumbprint.is_some() {
        config.push_str("!uninstfinalize 'powershell.exe -NoProfile -NonInteractive -ExecutionPolicy RemoteSigned -File sign.ps1 \"%1\"' = 0\n");
        write("sign.ps1", include_bytes!("nsis/sign.ps1"))?;
    }
    write("config.nsh", config.as_bytes())?;
    write("metadata.ini", &metadata(d, shell))?;
    let notices = concat!(
        include_str!("../../../THIRD_PARTY_NOTICES.txt"),
        "\n",
        include_str!("nsis/NOTICE.txt")
    );
    write("THIRD_PARTY_NOTICES.txt", notices.as_bytes())?;
    let ico = icons
        .and_then(|i| i.app_source.as_ref())
        .map(crate::icon::build_ico)
        .transpose()?
        .flatten();
    let ico = match ico {
        Some(i) => i,
        None => crate::icon::build_ico(&IconSource::Png(crate::icon::default_icon_png()?))?
            .expect("built-in PNG has an ICO representation"),
    };
    write("app.ico", &ico)?;
    let mut compiler = Command::new("makensis");
    compiler
        .current_dir(work)
        .arg(if cfg!(windows) {
            "/NOCONFIG"
        } else {
            "-NOCONFIG"
        })
        .arg("installer.nsi");
    if let (Some(cert), Some(url)) = (&settings.thumbprint, &settings.timestamp_url) {
        compiler
            .env("OXREACT_NSIS_CERT", cert)
            .env("OXREACT_NSIS_TIMESTAMP", url);
    }
    run(&mut compiler)?;
    let setup = work.join("package.exe");
    sign(settings, &setup)?;
    Ok(setup)
}

pub(crate) fn build(
    out: &Path,
    combined: &[u8],
    plan: &InstallerOutput,
    d: &Distribution,
    shell: Option<&ShellConfig>,
    icons: Option<&ResolvedIcons>,
    installer: bool,
) -> Result<(RuntimeOutput, Vec<FinalArtifact>), CliError> {
    if !cfg!(windows) || (installer && !plan.host_compatible()) {
        return Err(CliError::Usage("building a Windows installer or signing a Windows app requires Windows and a matching installer architecture; pass --no-installer to cross-pack an unsigned EXE".into()));
    }
    let settings = d.windows_signing.resolved()?;
    let parent = out.parent().unwrap_or(Path::new("."));
    fs::create_dir_all(parent).map_err(|e| io_error(parent, e))?;
    let work = tempfile::tempdir_in(parent).map_err(|e| io_error(parent, e))?;
    let app = work.path().join("app.exe");
    fs::write(&app, combined).map_err(|e| io_error(&app, e))?;
    sign(&settings, &app)?;
    let bytes = fs::metadata(&app).map_err(|e| io_error(&app, e))?.len();
    let staged = if installer {
        let setup = compile(work.path(), d, shell, icons, &settings)?;
        let mut dest = plan.stage()?;
        io::copy(
            &mut fs::File::open(&setup).map_err(|e| io_error(&setup, e))?,
            dest.as_file_mut(),
        )
        .map_err(|e| io_error(dest.path(), e))?;
        Some(dest)
    } else {
        None
    };
    let backup = work.path().join("previous.exe");
    if out.exists() {
        if !out.is_file() {
            return Err(CliError::Usage(format!(
                "{} is not a regular output file",
                out.display()
            )));
        }
        fs::rename(out, &backup).map_err(|e| io_error(out, e))?;
    }
    let mut installed = false;
    let publish = (|| {
        fs::rename(&app, out).map_err(|e| io_error(out, e))?;
        installed = true;
        match staged {
            Some(file) => plan.publish(file, settings.thumbprint.is_some()),
            None => Ok(Vec::new()),
        }
    })();
    let records = match publish {
        Ok(v) => v,
        Err(e) => {
            if (installed && fs::remove_file(out).is_err())
                || (backup.exists() && fs::rename(&backup, out).is_err())
            {
                return Err(CliError::Usage(format!(
                    "{e}; could not restore the output; staging retained at {}",
                    work.keep().display()
                )));
            }
            return Err(e);
        }
    };
    Ok((
        RuntimeOutput {
            path: out.into(),
            executable: out.into(),
            bytes,
        },
        records,
    ))
}
