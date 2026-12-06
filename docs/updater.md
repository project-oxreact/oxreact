# Application updates

A Strange Quark app can update itself. The app's `squark.config` names a URL
that serves a small JSON manifest and holds the public half of a signing key.
The manifest lists, for each platform, where to download the new release and
a signature. The app downloads a release only to verify it, and replaces
itself only after the signature checks out.

Any static HTTPS host works: GitHub Releases, S3 or R2 behind a CDN,
Cloudflare Pages, your own server. The host is untrusted. A release is
trusted because it carries a signature made with your private key, never
because of where it came from.

Updates are signed with ML-DSA-65 (FIPS 204), a post-quantum signature
scheme. Keys and signatures are written `ml-dsa-65:<base64>`, so another
scheme can be added later without changing the format.

This guide covers [setting it up](#setting-it-up), the
[JavaScript](#javascript), [Tauri](#tauri-apps) and [Rust](#rust-native-modules)
APIs, [how each platform applies an update](#how-an-update-is-applied), and
the [security model](#security-model).

## Setting it up

### 1. Generate a signing key

```sh
squark update keygen --out ~/.config/my-app/release.key --pub-out release.pub
```

`keygen` writes the private seed with mode `0600` and prints where it wrote it.
Keep it out of the repository: `keygen` refuses to write inside a project
directory or any git work tree unless you pass `--force`. Anyone holding the
private key can ship an update to every installed copy of your app, so treat
it like a code-signing certificate. If you lose it and have no other listed
key, installed apps can never be updated again, because the keys in their pack
are the only ones they accept.

`release.pub` holds the public key. It is safe to commit.

**Make a second key now.** Run `keygen` again for a backup key, keep its private
half offline (a hardware token, or a sealed copy somewhere other than your CI),
and ship both public keys from the first release. An installed app only learns
about a new key from an update that a key it already accepts has signed, so a
backup that is added after the primary is lost or stolen cannot help the apps
that are already out there. See [rotating keys](#rotating-keys).

### 2. Configure the app

```ts
// squark.config.ts
import { defineConfig } from "strange-quark";

export default defineConfig({
  distribution: { identifier: "org.example.notes", version: "1.0.0" },
  updater: {
    endpoint: "https://updates.example.org/notes/latest.json",
    publicKeys: [
      "ml-dsa-65:…", // the primary key: the contents of release.pub
      "ml-dsa-65:…", // the offline backup key
    ],
  },
});
```

`publicKeys` lists one to four keys, and a release is accepted when any one of
them verifies its signature. An app with a single key can write
`publicKey: "ml-dsa-65:…"` instead; give one of the two, never both.

`squark build` and `squark pack` check the section and bake it into the pack:
the endpoint must be `https://` without embedded credentials, and every key
must decode as an ML-DSA-65 public key. An empty list, a key listed twice, a
fifth key, and a malformed key each fail the build. Four keys is room for a
primary, an offline backup, and two more while a key is being retired; every
key you accept is one more secret that, if stolen, can sign an update, so the
list is kept short. Pages cannot change the endpoint or the keys. The private
keys are never accepted in the config and never enter the pack.

An app without an `updater` section has no updater: `updater` is `undefined`
in the page, and the Tauri commands reject.

### 3. Build, sign and publish a release

Build with a version higher than the one users have, and write the build's
artifact records:

```sh
squark build --artifacts-json build/artifacts.json
```

Sign every artifact the build produced:

```sh
SQUARK_UPDATER_PRIVATE_KEY="$(cat ~/.config/my-app/release.key)" \
  squark update sign --from-artifacts build/artifacts.json
```

For each record, `sign` takes the application identifier, version and target
from the build and writes a `<file>.sig.json` fragment next to the update file:

| Platform | Update file | Target |
| --- | --- | --- |
| Linux | the AppImage | `linux-x86_64`, `linux-aarch64` |
| macOS | a `.app.tar.gz` of the signed `.app` (made for you) | `darwin-aarch64`, `darwin-x86_64` |
| Windows | the NSIS setup program | `windows-x86_64`, `windows-aarch64` |

A universal macOS build is one archive signed once per target, because each
signature names its target; its fragments are named
`<archive>.darwin-aarch64.sig.json` and `<archive>.darwin-x86_64.sig.json`. The key comes from `--key <file>` or from
`SQUARK_UPDATER_PRIVATE_KEY`; it is never a command-line value, so it cannot
show up in `ps`.

Each CI job can sign its own platform's artifacts. Only the final step needs
the fragments, not the private key:

```sh
squark update manifest --version 1.1.0 --notes-file CHANGES.txt \
  --entry https://example.org/dl/Notes-1.1.0-x86_64.AppImage=Notes-1.1.0-x86_64.AppImage.sig.json \
  --entry https://example.org/dl/Notes-1.1.0.app.tar.gz=Notes-1.1.0.app.tar.gz.darwin-aarch64.sig.json \
  --out latest.json
```

`manifest` checks that every URL is `https://`, that all entries agree on the
version and that targets are unique. Upload `latest.json` to the endpoint
last: the manifest going live is what releases the update.

A manifest holds one signature per platform, so nothing about it changes when
an app accepts several keys: sign with whichever key you hold.

The manifest looks like this:

```json
{
  "version": "1.1.0",
  "pubDate": "2026-12-15T00:00:00Z",
  "notes": "Bug fixes and performance improvements.",
  "platforms": {
    "linux-x86_64": {
      "url": "https://example.org/dl/Notes-1.1.0-x86_64.AppImage",
      "sha256": "<64 lowercase hex characters>",
      "size": 98765432,
      "signature": "ml-dsa-65:<base64>"
    }
  }
}
```

`notes` and `pubDate` are not signed. Show them as plain text, never as HTML.

The other `squark update` commands: `archive <app.app> --out <file>` makes the
macOS archive without signing it, and `sign <file> --app <identifier>
--version <semver> --target <target>` signs one file by hand.

## JavaScript

When the pack configures an updater, the page gets `updater` on the native API:

```js
const native = globalThis[Symbol.for("strange-quark.native")];

const update = await native.updater?.check();
if (update) {
  console.log(`${update.currentVersion} → ${update.version}`, update.notes);
  await update.downloadAndInstall(
    event => {
      if (event.event === "progress") console.log(event.downloaded, "of", event.total);
    },
    { relaunch: true },
  );
}
```

- `check({ timeoutMs, headers })` resolves to an update, or `null` when the
  app is current. Extra headers go to the manifest's own origin and are
  dropped when a redirect leaves it.
- `update.download(onProgress)` downloads and verifies the release without
  touching the installed app. Progress events are `started` (with
  `contentLength` when known), `progress` (`chunkLength`, `downloaded`,
  `total`) and `finished`.
- `update.install({ relaunch })` replaces the app with the verified download
  and, unless `relaunch` is `false`, starts the new version and exits. It
  rejects if nothing was downloaded.
- `update.downloadAndInstall(onProgress, { relaunch })` does both.
- `update.close()` discards a downloaded release.

Failures reject with an error whose `name` says what went wrong:
`ManifestError`, `SignatureError`, `HashMismatch`, `SizeMismatch`,
`SizeExceeded`, `DowngradeError`, `UnsupportedTarget`, `NotSupported`,
`PermissionDenied`, `ArchiveError`, `NetworkError`, `IoError` or `StateError`.

## Tauri apps

An app that uses `@tauri-apps/plugin-updater` works unchanged. The shim maps
`check`, `download`, `install` and `downloadAndInstall` onto the same updater,
with Tauri's `Started`, `Progress` and `Finished` events. As in Tauri, `install`
does not restart the app; call `relaunch()` from `@tauri-apps/plugin-process`
afterwards.

The key is not part of the plugin's JavaScript API. Tauri's own `pubkey` in
`tauri.conf.json` is a different signature scheme and is not read: set
`updater.publicKeys` in `squark.config` instead.

The shim rejects what would let a page override the signed manifest:
`allowDowngrades`, `target` and `proxy` in `check`, and custom `headers` in
`download`.

## Rust native modules

```rust
let updater = app.updater();
if let Some(update) = updater.check().await? {
    update.download_and_install(|progress| { /* … */ }, true).await?;
}
```

`check_with(UpdaterCheckOptions { headers, timeout_ms })` takes a timeout and
headers. `update.download(on_progress)` and `update.install(relaunch)` run
the steps separately, and `update.close()` discards a download. Without an
updater section in the config, every call returns `UpdaterError::Unsupported`;
other failures carry the error `name` listed above.

## How an update is applied

| Platform | What is replaced | Needs |
| --- | --- | --- |
| Linux | The AppImage at `$APPIMAGE`, which the AppImage launcher sets, or the running executable when the app isn't started from an AppImage. The new file is written next to it, flushed, and renamed over it, keeping the mode. | The file's directory is writable. |
| macOS | The running `.app` bundle. The archive is unpacked next to it, checked, and swapped in with the old bundle kept until the new one is in place. | The app's parent directory is writable, as in `~/Applications`. |
| Windows | The per-user NSIS installer is run with `/S /WAITPID=<pid>` while the app exits; it replaces the install and restarts the app when asked. | A per-user install. |

If the install location isn't writable, `install` rejects with
`PermissionDenied`. The updater never asks for administrator rights. If a swap
fails part-way, the previous version is put back.

On macOS the archive is unpacked defensively: absolute paths, `..`, device
files, hard links and symlinks that point outside the bundle are refused, as
is an archive of more than 1 GiB or 50,000 entries, or one that doesn't hold
exactly one `.app` with an `Info.plist`. When the running app has a Developer
ID signature, the new bundle must also pass `codesign --verify --deep --strict`
and carry the same Team ID.

## Security model

**What the signature covers.** The key signs one text payload per target:
the application identifier, the target, the version, the exact size and the
SHA-256 of the file. The signature is made in the FIPS 204 context
`strange-quark-updater-v1`. So a valid signature cannot be moved to another
app, platform, version or file.

**What the client checks, in order.** It fetches the manifest (at most
256 KiB), picks the entry for its own target, and requires the manifest
version to be strictly newer than the running version under SemVer 2.0.0.
It streams the file (at most 512 MiB) into a private staging file while
hashing it, and requires the exact signed size and SHA-256, then verifies the
signature over the payload. Only then can `install` run, and only against that
staged file. On any failure the staged file is deleted.

| An attacker who… | can | cannot |
| --- | --- | --- |
| controls the manifest host or the file host | withhold updates; show a different `notes` or `pubDate`, which are not signed | get any file installed that your key did not sign for this app, target and version; roll an app back; make the app download more than the signed size |
| sits on the network | block or delay updates | read or alter a download without detection: connections need a valid certificate chain, every redirect must stay on `https://`, and even a downloaded file is rejected unless it matches the signature |
| replays an old signed release | nothing: the version must be newer than the running one | |
| holds the private key | sign anything | — protect the key |

The updater uses its own HTTPS transport, separate from the page's
`network.allow`, so a release host and its CDN redirects don't have to be
listed there and pages cannot reach them through `fetch`. A request follows
at most 10 redirects, stalls for at most 30 seconds, and takes at most 10
minutes in total.

### Rotating keys

Each copy of the app accepts exactly the keys in the pack it was built from.
To retire a key you still hold, ship a release signed with one of the keys the
installed apps accept, whose config lists the new set. For example, with the
primary `A` and the offline backup `B` installed everywhere, release 1.4 is
signed with `A` and lists `[A, B, C]`; once most users have 1.4, release 1.5 is
signed with `C` and lists `[B, C]`.

If a key is **stolen**, there is nothing to revoke. Every installed copy keeps
accepting that key until it installs an update that no longer lists it, and
whoever holds the key can sign an update in that window, including one that
keeps the key in the list. The backup key is for losing a key, not for undoing
a theft. Having several keys also means several secrets to protect: an
attacker needs only one of them.

### Not covered

- A stolen private key: see above. There is no revocation in 0.5.
- A compromised build machine that signs malicious code.
- An app that never installs another update: it keeps its original keys.
