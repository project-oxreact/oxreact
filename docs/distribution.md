# Building a desktop app for distribution
<!-- SPDX-License-Identifier: MIT -->

Run `npx oxreact build` in the app project. The default build disables the
test-control endpoint, the runtime pack argument, and the external-opener
command override. These defaults apply when an app links its own Rust
modules as well as when it uses the prebuilt npm runtime. If you provide
`--runtime`, use an unmodified runtime template from the matching CLI
version.

For a test that drives the built executable, give the test copy its own
output path:

```sh
npx oxreact build --no-installer --developer-hooks --out target/test-app
```

The same opt-in is available as `build.developerHooks` in a test-specific
config. A normal `oxreact dev` session already accepts the development
options. The [configuration reference](configuration.md#build) lists the
build settings.

## Planning release outputs

Run `npx oxreact build --dry-run` to see the installer destination for the
resolved app name, version and runtime. The `installers/` directory beside
the app output is reserved for installers. When it lies in the web build
directory, the packer skips it on subsequent builds. A universal macOS
runtime has one planned DMG for both architectures. See the
[distribution settings](configuration.md#distribution) for identity and
version defaults.

### Building in CI

Use a native runner for each target architecture, install the app's locked
npm dependencies with `npm ci`, then run `npx --no-install oxreact build --dry-run`
and `npx --no-install oxreact build` in the app project. Archive the file
at the dry run's `path` after the build succeeds.

| Runner | Before the build | Verify the finished artifact |
| --- | --- | --- |
| Linux x64 or arm64 | Install the matching Oxreact npm binary package with the app's dependencies. | Run the AppImage with `--appimage-extract` in an empty directory and compare `squashfs-root/AppRun` to the standalone executable. |
| macOS | Install the Xcode command-line tools. For a publisher build, provision the signing identity and notary profile described below. | Run `hdiutil verify` on the DMG and `codesign --verify --deep --strict` on the app. Validate both tickets for a notarized build. |
| Windows x64 or arm64 | Put NSIS 3.11 on PATH. For a publisher build, provision the SDK, certificate and timestamp service described below. | In a disposable current-user profile, run setup with `/S`, verify the installed app and uninstaller with SignTool, and uninstall with `/S`. |

The project's signed installer check (`scripts/check-windows-installer.ps1`)
runs only on disposable GitHub Actions runners. It temporarily adds a test
certificate to the machine trust store and removes it during cleanup.

## Linux AppImage

On Linux x86-64 and arm64, `npx oxreact build` produces the runnable and a
type-2 AppImage for the matching architecture. For example, an app named
`notes` at version `1.2.0` on x86-64 produces
`dist/installers/notes-1.2.0-x86_64.AppImage`. Distribute that one file.
If a download loses its executable bit, restore it with `chmod +x`.

The Linux npm package includes the launcher. The CLI checks its architecture
and pinned SHA-256 before assembling the image. From a source checkout, run
`scripts/build-linux-tools.sh` and use `target/dist/oxreact`. The CLI writes
the gzip SquashFS itself. Pass `--no-installer` for a runnable-only build,
including when cross-packing a Linux executable.

### Launching and updating

The launcher mounts a private, read-only AppDir using the system FUSE helper.
If mounting is unavailable, it extracts into a fresh private directory in
`$XDG_RUNTIME_DIR`, or the system temporary directory when unset. To force
extraction, run `./notes.AppImage --appimage-extract-and-run`. If the
temporary filesystem prohibits execution, install fuse3 or set `TMPDIR`
to an executable filesystem. The AppDir is removed after the app exits,
including after a fatal signal.

The process keeps its PID, standard streams, exit status and argument list,
including the operand tail after `--`. `ARGV0` holds the original invocation
name. `APPDIR` points to the temporary AppDir and `APPIMAGE` to the absolute
outer image path. The [updater](updater.md) replaces the file at
`APPIMAGE`. Repeated
launches of a single-instance app use the distribution identifier in its
manifest, so different temporary mount paths resolve to the same instance.

On an Intel Core Ultra 7 265KF Linux desktop, sealed Excalidraw took a
median **177 ms** from exec to first presented frame when launched directly,
**372 ms** mounted and **342 ms** with fresh extraction. The measured
overheads were **195 ms** and **165 ms** respectively. Each median covers
five interleaved launches with the artifact's file pages evicted before
each run. The OS and graphics stack were already running. To repeat the
measurement in the [Linux x64 packaging report](../tests/results/excalidraw/packaging-linux-x64-installer.json) on a Linux desktop, run
`python3 tests/excalidraw/appimage-startup.py <packed-executable> <AppImage>`.

### Optional desktop integration

The image contains a desktop entry, a 256-pixel hicolor icon and the MIME
definitions declared by the app. Desktop installation is manual. For an
app with the identifier `org.example.Notes`, place the image at a stable
path such as `$HOME/Applications/Notes.AppImage`. From an empty working
directory, run these commands for the current user.

```sh
image="$HOME/Applications/Notes.AppImage"
data="${XDG_DATA_HOME:-$HOME/.local/share}"
id=org.example.Notes
"$image" --appimage-extract
install -Dm644 "squashfs-root/$id.png" "$data/icons/hicolor/256x256/apps/$id.png"
desktop-file-install --dir="$data/applications" \
  --set-key=Exec --set-value="\"$image\" -- %U" "squashfs-root/$id.desktop"
if test -f "squashfs-root/usr/share/mime/packages/$id.xml"; then
  install -Dm644 "squashfs-root/usr/share/mime/packages/$id.xml" "$data/mime/packages/$id.xml"
  update-mime-database "$data/mime"
fi
update-desktop-database "$data/applications"
```

The desktop entry advertises the configured file types and URL schemes.
Users choose their preferred handler in desktop settings. To remove the
integration, delete the installed `$id.desktop`, `$id.png` and, if present,
`$id.xml` at the paths above, then refresh the same databases. The extracted
`squashfs-root` can be discarded after installation.

### Verifying a publisher signature

A publisher can create a detached OpenPGP signature with
`gpg --local-user "$FINGERPRINT" --armor --detach-sign Notes.AppImage`.
Distribute the resulting `.asc` alongside the image. Recipients can verify
the download with `gpg --verify Notes.AppImage.asc Notes.AppImage` and
compare the signing fingerprint with the publisher's independently obtained
fingerprint.

## Windows per-user installer

Install the Unicode NSIS 3.11 compiler and put its `makensis.exe` directory
on PATH. Run `npx oxreact build` on Windows with a matching x64 or arm64
runtime. For example, version `1.2.0` of an app named `notes` on x64
produces `dist/notes.exe` and `dist/installers/notes-1.2.0-x86_64-setup.exe`.
The compiler runs on the build machine. The user only needs the setup EXE.
Use `--no-installer` for an executable-only build. [NSIS 3.11 download](https://sourceforge.net/projects/nsis/files/NSIS%203/3.11/)

Setup installs into `%LOCALAPPDATA%\Programs\<distribution.identifier>`.
It creates a Start-menu shortcut for the current user and an entry in
Installed apps. The installer sets the shortcut's `System.AppUserModel.ID` to
the distribution identifier. The app uses that shortcut for desktop
notifications. Declared file types appear in *Open with*. Available URL
schemes register a quoted command that passes the operand after `--`. Windows keeps
the user's chosen default handlers. [Microsoft desktop toast guidance](https://learn.microsoft.com/en-us/windows/win32/shell/quickstart-sending-desktop-toast)

Keep the identifier stable across releases. The [updater](updater.md) can run the new
installer with `/S /WAITPID=<decimal-pid> /RELAUNCH`. Setup waits up to
15 seconds for the specified process to exit. A successful silent upgrade
starts the installed app only when requested with `/RELAUNCH`. Exit code
0 means success, 32 means the installed app is in use, 1460 means the wait
timed out, and 1618 means another setup or uninstall is running. A failed
replacement restores the previous payload. The uninstaller also accepts
`/S`. Per-user app data survives upgrade and uninstall.

### Authenticode signing

With the Windows SDK's `signtool.exe` on PATH, set the SHA-1 thumbprint of
a code-signing certificate in the current user's certificate store and
an HTTPS RFC 3161 timestamp service supported by your publisher.

```powershell
$env:OXREACT_WINDOWS_SIGN_THUMBPRINT = '<40 hexadecimal digits>'
$env:OXREACT_WINDOWS_TIMESTAMP_URL = 'https://timestamp.example.com/rfc3161'
npx oxreact build --dry-run
npx oxreact build
```

The CLI signs the sealed app with SHA-256. NSIS signs and verifies its
uninstaller before embedding it. The CLI signs and verifies the final
setup EXE before publishing its path and byte count to the updater. An
unsigned local build uses the same installer layout. To verify a release,
run `signtool verify /pa /all <file>` on the setup, installed
`current\app.exe` and `current\uninstall.exe`. Use
`npx oxreact inspect --dump-pack <installed-app.exe> --json` to inspect the
signed app's pack. [Microsoft SignTool reference](https://learn.microsoft.com/en-us/windows/win32/seccrypto/signtool)

On Linux and macOS, cross-pack a Windows runtime with `--no-installer`.
The external `osslsigncode` tool can sign and verify a finished PE,
including using a hardware key through a supported provider. To distribute
a signed installer, sign all three executables in the order above.
[osslsigncode](https://github.com/mtrojnar/osslsigncode)

## macOS disk images

On a matching Mac, `npx oxreact build` writes the runnable `.app` and a
compressed, read-only DMG. A build named `notes` at version `1.2.0` on
Apple silicon produces `dist/notes.app` and
`dist/installers/notes-1.2.0-aarch64.dmg`. Users open the image, drag the
app to Applications and eject the volume. A universal runtime produces
one universal DMG for both architectures.

For local testing the CLI signs the app ad hoc. For distribution, set a
Developer ID Application identity and the name of a Keychain profile
provisioned with `xcrun notarytool store-credentials`. The signing keys
and notary credentials stay in the Keychain.

```sh
export OXREACT_MAC_SIGN_IDENTITY='Developer ID Application: Example Company (TEAMID)'
export OXREACT_MAC_NOTARY_PROFILE='ox-release'
npx oxreact build --dry-run
npx oxreact build
```

The dry run lists the commands and output paths without contacting Apple.
The build signs the app with hardened runtime and the JIT entitlement
used by V8. With a notary profile, it submits an archive of the signed
app, waits for acceptance and staples the app before building the image.
It then signs the DMG, submits it separately, staples the ticket and
verifies the final image. The updater can archive the sibling `.app`
with its own ticket. Each submission waits up to 30 minutes.
[Apple’s notarization workflow](https://developer.apple.com/documentation/security/customizing-the-notarization-workflow)

On Intel and Apple silicon the signed executable has one entitlement,
`com.apple.security.cs.allow-jit`. A universal app uses it on both slices.
Use an arm64 or universal build for Apple silicon. In testing, the Intel
runtime trapped under Rosetta with this entitlement, while the native
Intel and arm64 runtimes rendered successfully.

Verify a publisher release from the terminal with the following commands.

```sh
app=dist/notes.app
image=dist/installers/notes-1.2.0-aarch64.dmg
codesign --verify --deep --strict "$app"
codesign --verify --strict "$image"
xcrun stapler validate "$app"
xcrun stapler validate "$image"
hdiutil verify "$image"
spctl --assess --type execute --verbose "$app"
```

## Ad-hoc signing a macOS bundle

A macOS build signs the completed bundle with Apple's `codesign` after
setting the executable's hook policy and writing the pack, icon and
Info.plist. To cross-pack on Linux or Windows, install the external
`rcodesign` executable and put it on PATH. With Cargo installed, run
`cargo install --locked apple-codesign`. Supply a matching macOS
runtime for the target architecture:

```sh
npx oxreact build --no-installer --runtime /path/to/darwin/oxreact-runtime --out dist/MyApp
```

This produces `dist/MyApp.app` with an ad-hoc signature. Transfer the
bundle with a tool that preserves executable permissions. If a Windows
transfer dropped the executable bit, run
`chmod +x dist/MyApp.app/Contents/MacOS/MyApp` on the Mac. Verify the
signature there before launching:

```sh
codesign --verify --strict --verbose=2 dist/MyApp.app
open dist/MyApp.app
```

An ad-hoc signature seals the contents for local testing. Distribution to
users through Gatekeeper requires a Developer ID signature and notarization.

## Measuring an Excalidraw installer

In an Oxreact checkout with the Excalidraw web output built, run
`node tests/excalidraw/src/packaging.mjs --skip-app-build --installer`.
Set `OXREACT_BIN` to the matching CLI first. On Linux, build it with
`scripts/build-linux-tools.sh` and use `target/dist/oxreact`. On a Linux
desktop with FUSE, set `OXREACT_WINDOW_TESTS=1` to record five cold-file
first-frame samples each for the executable, mounted image and extraction
fallback. On Windows, use `--windows-install` in a disposable user profile
to measure a fresh silent installation and remove it afterwards.

The report in `tests/results/excalidraw/packaging-<platform>-<arch>-installer.json`
records the packed-app and installer download sizes independently. The
150 MiB release limit applies to the packed app. Installed and temporary
payload sizes count logical file bytes, excluding filesystem metadata,
system caches and installer engine overhead. Windows temporary payload is
the expanded app staged before setup moves it into place. Linux reports
mount and extraction separately.
