# SPDX-License-Identifier: MIT
"""Exercise Finder's cold/warm opens and a secondary process in a signed app."""
import json
import os
from pathlib import Path
import plistlib
import signal
import sys
import subprocess
import tempfile
import time
import uuid


def run(*args, **kwargs):
    return subprocess.run(args, check=True, timeout=30, **kwargs)


def wait_for(check):
    end = time.monotonic() + 12
    while time.monotonic() < end:
        if result := check():
            return result
        time.sleep(0.05)
    raise AssertionError("timed out waiting for " + check.__name__)


def run_fixture(root, binaries, fixture_runtime=None):
    suffix = uuid.uuid4().hex[:12]
    scheme = "sq-open-" + suffix
    extension = "sq" + suffix
    identifier = "org.strange-quark.open-test-" + suffix
    web = root / "web"
    web.mkdir()
    (root / "squark.config.json").write_text(json.dumps({
        "name": "open-test", "distribution": {"identifier": identifier},
        "native": {"modules": ["fixture"] if fixture_runtime else []},
        "shell": {"urlSchemes": [scheme], "fileAssociations": [
            {"name": "SQ document", "extensions": [extension], "mimeType": "application/x-" + extension}
        ]}
    }))
    (web / "index.html").write_text("""<!doctype html><title>SQ Open test</title><script>
const api = globalThis[Symbol.for("strange-quark.native")];
const log = (kind, event) => console.log("SQ_OPEN " + JSON.stringify([kind, event]));
const appkit = args => api.invoke("fixture", "appkit", args);
api.activation.onOpen(async event => {
    log("open", event);
    if (event.targets.some(t => t.url?.endsWith("://menu"))) await appkit({click: [1, 0]});
    if (event.targets.some(t => t.url?.endsWith("://finish"))) {
        if (!api.modules.includes("fixture")) { api.window.exit(0); return; }
        const bar = await appkit({});
        const quit = bar[0].items.findIndex(item => item.title.startsWith("Quit "));
        await appkit({click: [0, quit]});
    }
});
api.singleInstance.onSecondLaunch(event => log("second", event));
api.activation.getInitial().then(event => log("initial", event));
api.window.setMenu([{label: "Document", submenu: [{id: "sample", label: "Sample"}]}]);
</script>""")
    out = root / "OpenTest"
    env = dict(os.environ)
    for key in ("SQUARK_MAC_SIGN_IDENTITY", "SQUARK_MAC_NOTARY_PROFILE"):
        env.pop(key, None)
    run(binaries / "squark", "build", root, "--skip-app-build", "--dist", web,
        "--no-installer", "--out", out, "--runtime", fixture_runtime or binaries / "squark-runtime", env=env)
    app = out.with_suffix(".app")
    info = plistlib.loads((app / "Contents/Info.plist").read_bytes())
    exe = app / "Contents/MacOS" / info["CFBundleExecutable"]
    log_path = root / "launch.log"
    lsregister = "/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister"

    def pids():
        lines = run("ps", "-ax", "-o", "pid=,comm=", capture_output=True, text=True).stdout.splitlines()
        return [int(line.split(None, 1)[0]) for line in lines if len(line.split(None, 1)) == 2
                and Path(line.split(None, 1)[1]).resolve() == exe.resolve()]

    def records(kind):
        lines = log_path.read_text(errors="replace").splitlines()
        data = [json.loads(line.split("SQ_OPEN ", 1)[1]) for line in lines if "SQ_OPEN " in line]
        return [e for k, e in data if k == kind]

    urls = [{"kind": "url", "url": scheme + "://cold/path%20one"}]
    files = [root / ("B two." + extension), root / ("A-雪." + extension)]
    for f in files:
        f.touch()
    docs = [{"kind": "file", "path": str(f)} for f in files]
    try:
        for cold, warm in ((urls, docs), (docs, urls)):
            log_path.write_text("")
            def launch(targets, cold_start=False):
                options = ["--env", "SQUARK_CONSOLE=1", "--stderr", str(log_path)] if cold_start else []
                if cold_start and fixture_runtime:
                    options += ["--env", "SQUARK_NATIVE_FIXTURE_CHILD=1", "--env", "SQUARK_APPKIT_ACTIVATION_PROBE=1"]
                args = ["-u", targets[0]["url"]] if "url" in targets[0] else [t["path"] for t in targets]
                run("open", *options, "-a", app, *args)
            launch(cold, True)
            initial = wait_for(lambda: records("initial"))[0]
            opened = wait_for(lambda: records("open"))[0]
            assert initial == opened and opened["targets"] == cold, (initial, opened)
            assert initial["source"] == "initial", initial
            primary = pids()
            assert len(primary) == 1, primary
            launch(warm)
            wait_for(lambda: len(records("open")) == 2)
            event = records("open")[1]
            assert event["source"] == "desktop" and event["targets"] == warm, event
            assert event["id"] != initial["id"] and event["cwd"] is None, event
            run(exe, "--", files[0].name, cwd=root, env=dict(env, SQUARK_NATIVE_FIXTURE_CHILD="1"))
            second = wait_for(lambda: records("second"))[0]
            assert second["source"] == "secondLaunch" and second["targets"] == docs[:1], second
            assert records("open") == [initial, event, second] and pids() == primary
            if fixture_runtime:
                notes = log_path.read_text()
                for entry in (initial, event, second):
                    assert notes.count("native-fixture activation " + entry["id"] + "\n") == 1, notes
                launch([{"url": scheme + "://menu"}])
                wait_for(lambda: "native-fixture menu 1 sample" in log_path.read_text())
            launch([{"url": scheme + "://finish"}])
            wait_for(lambda: not pids())
            if fixture_runtime:
                assert "native-fixture exit 1" in log_path.read_text()
                print("AppKit document selection and application Quit passed")
            print("passed cold", cold[0]["kind"], "warm", warm[0]["kind"], "and second-process handoff")
    except Exception:
        print(log_path.read_text(errors="replace"), flush=True)
        raise
    finally:
        for pid in pids():
            os.kill(pid, signal.SIGTERM)
        subprocess.run([lsregister, "-u", str(app)], timeout=10, check=False)


if __name__ == "__main__":
    binaries = Path(os.environ.get("CARGO_TARGET_DIR", "target")).resolve() / "debug"
    fixture_runtime = None
    if "--with-menus" in sys.argv:
        result = subprocess.run(["cargo", "test", "--locked", "-p", "squark-host", "--test", "native_windows",
                                 "--no-run", "--message-format=json"], stdout=subprocess.PIPE, text=True, timeout=600, check=True)
        fixture_runtime = next(Path(record["executable"]) for record in map(json.loads, result.stdout.splitlines())
                               if record.get("executable") and record["target"]["name"] == "native_windows")
    with tempfile.TemporaryDirectory(prefix="sq-launch-") as directory:
        run_fixture(Path(directory).resolve(), binaries, fixture_runtime)
