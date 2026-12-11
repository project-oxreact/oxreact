# SPDX-License-Identifier: MIT
"""AT-SPI smoke test for a normally packed app on a Linux desktop.

Build target/debug/oxreact and oxreact-runtime first, then run
OXREACT_WINDOW_TESTS=1 python tests/a11y/platform/linux.py
Use --chromium for the reference browser, --x11 to exercise X11, or
--events to check selection, focus notifications, live updates and window teardown.
Use --dist to pack the stripped target/dist/oxreact-runtime.
"""
import argparse
from contextlib import contextmanager, ExitStack
import os
from pathlib import Path
import shutil
import signal
import subprocess
import sys
import tempfile
import time


HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
FIXTURE = HERE / "fixture"


def wait_for(description, read):
    deadline = time.monotonic() + 10
    while time.monotonic() < deadline:
        result = read()
        if result:
            return result
        time.sleep(0.05)
    raise AssertionError(f"timed out waiting for {description}")


@contextmanager
def running(args, env):
    # The browser spawns renderers and the AT-SPI launcher spawns a bus.
    # Clean up descendants even if their parent has already exited.
    process = subprocess.Popen(args, env=env, start_new_session=True)
    try:
        yield process
    finally:
        try:
            os.killpg(process.pid, signal.SIGTERM)
            process.wait(timeout=2)
        except (ProcessLookupError, subprocess.TimeoutExpired):
            pass
        try:
            os.killpg(process.pid, signal.SIGKILL)
        except ProcessLookupError:
            pass
        process.wait(timeout=3)


def bus_call(address, destination, object_path, method, *args):
    result = subprocess.run(
        ["gdbus", "call", "--address", address, "--dest", destination,
         "--object-path", object_path, "--method", method, *args],
        capture_output=True, text=True, timeout=3,
    )
    return result.stdout.strip() if result.returncode == 0 else None


def bus_ready(address):
    return bus_call(address, "org.freedesktop.DBus", "/org/freedesktop/DBus",
                    "org.freedesktop.DBus.GetId")


def service_ready(address, name):
    return bus_call(address, "org.freedesktop.DBus", "/org/freedesktop/DBus",
                    "org.freedesktop.DBus.NameHasOwner", name) == "(true,)"


def service_tool(name):
    return shutil.which(name) or next(
        (str(p) for directory in ("/usr/lib", "/usr/libexec", "/usr/lib/at-spi2-core")
         if (p := Path(directory, name)).is_file()), None)


def read_application(pid, read):
    from gi.repository import Atspi, Gio, GLib

    desktop = Atspi.get_desktop(0)
    try:
        for i in range(desktop.get_child_count()):
            app = desktop.get_child_at_index(i)
            if app and app.get_process_id() == pid:
                return read(app)
    except GLib.Error as error:
        # libatspi can return the vanished object's path as its entire error.
        missing = error.domain == "atspi_error" and error.code == 1 and (
            error.message.startswith("/org/a11y/atspi/accessible/") or error.message == "defunct")
        if not missing and not error.matches(Gio.dbus_error_quark(), Gio.DBusError.UNKNOWN_OBJECT):
            raise
        desktop.clear_cache()
    return None


def inspect_window(pid, *, events, chromium):
    import gi
    gi.require_version("Atspi", "2.0")
    from gi.repository import Atspi, GLib

    context = GLib.MainContext.default()
    def observe(description, read):
        def poll():
            while context.pending():
                context.iteration(False)
            return read()
        return wait_for(description, poll)

    app = observe("the launched process on AT-SPI", lambda: read_application(pid, lambda root: root))

    def find_node(role, name, root=None):
        if root is None:
            return read_application(pid, lambda root: find_node(role, name, root))
        pending = [root]
        while pending:
            node = pending.pop()
            if node.get_role() == role and node.get_name() == name:
                return node
            pending.extend(child for i in range(node.get_child_count())
                           if (child := node.get_child_at_index(i)))
        return None

    observe("the named heading", lambda: find_node(Atspi.Role.HEADING, "Native accessibility"))
    button = observe("the counter", lambda: find_node(Atspi.Role.PUSH_BUTTON, "Count 0"))
    def activate(node):
        assert Atspi.Action.do_action(node, 0), "default action failed"

    def focus(node):
        assert Atspi.Component.grab_focus(node), "GrabFocus failed"
        observe("document focus", lambda: node.get_state_set().contains(Atspi.StateType.FOCUSED))

    if not events:
        focus(button)
        activate(button)
        observe("one DOM activation", lambda: find_node(Atspi.Role.PUSH_BUTTON, "Count 1"))
        print("PASS: AT-SPI exposed the heading and button, focused the button and activated it once")
        return

    focused = []
    messages = []
    def record(event, *_):
        if event.type == "object:state-changed:focused" and event.detail1:
            focused.append(event.source)
        elif event.type == message_event and isinstance(event.any_data, str):
            messages.append(event.any_data)

    # Chromium 159 sends text insertion on the live region; AccessKit's Unix
    # adapter emits the AT-SPI Announcement signal for a changed live name.
    message_event = "object:text-changed:insert" if chromium else "object:announcement"
    listener = Atspi.EventListener.new(record)
    with ExitStack() as subscriptions:
        for kind in ("object:state-changed:focused", message_event):
            assert listener.register_with_app(kind, [], app), f"cannot subscribe to {kind}"
            subscriptions.callback(listener.deregister, kind)
        notes = observe("Notes", lambda: find_node(Atspi.Role.ENTRY, "Notes"))
        # AT-SPI counts Unicode scalars. The DOM readback includes the second
        # UTF-16 code unit of the emoji and the line break in the textarea.
        assert Atspi.Text.set_selection(notes, 0, 1, 5), "SetSelection failed"
        observe("DOM range and trusted select event", lambda: find_node(
            Atspi.Role.PANEL, "Notes selection 1 6 forward"))
        observe("selection focus", lambda: notes.get_state_set().contains(Atspi.StateType.FOCUSED))
        observe("native selection and caret", lambda: Atspi.Text.get_n_selections(notes) == 1
                and Atspi.Text.get_caret_offset(notes) == 5)
        # GetText and the DOM include the newline. Chromium 159 converts the
        # offsets twice in GetSelection, counting the emoji's surrogate pair twice.
        assert Atspi.Text.get_text(notes, 1, 5) == "😀e\u0301\n"
        selected = Atspi.Text.get_selection(notes, 0)
        assert (selected.start_offset, selected.end_offset) == (1, 4 if chromium else 5)
        assert Atspi.Text.set_caret_offset(notes, 2), "SetCaretOffset failed"
        observe("collapsed DOM range", lambda: find_node(Atspi.Role.PANEL, "Notes selection 3 3 forward"))
        observe("native caret", lambda: Atspi.Text.get_caret_offset(notes) == 2
                and Atspi.Text.get_n_selections(notes) == 0)
        field = observe("Display name", lambda: find_node(Atspi.Role.ENTRY, "Display name"))
        focus(field)
        observe("field focus signal", lambda: field in focused)
        # AccessKit maps SetTextContents to the same SetValue action as UIA.
        # Chromium 159's ATK text field does not implement EditableText.
        if not chromium or "EditableText" in field.get_interfaces():
            assert Atspi.EditableText.set_text_contents(field, "Robin"), "SetTextContents failed"
            observe("edited field value", lambda: Atspi.Text.get_text(field, 0, -1) == "Robin")
        focused.clear()
        focus(button)
        observe("button focus signal", lambda: button in focused)
        activate(button)
        observe("live counter update", lambda: "Count updated to 1" in messages)
        opener = observe("second-window opener", lambda: find_node(Atspi.Role.PUSH_BUTTON, "Open second window"))
        def top_window(node):
            while (parent := node.get_parent()) and parent != app:
                node = parent
            assert parent == app, "fixture control does not belong to the launched application"
            return node

        primary = top_window(opener)
        activate(opener)
        close = observe("second window", lambda: find_node(Atspi.Role.PUSH_BUTTON, "Close second window"))
        second = top_window(close)
        assert second != primary and find_node(Atspi.Role.HEADING, "Second window", second)
        def window_gone(window):
            return read_application(pid, lambda root: all(
                root.get_child_at_index(i) != window for i in range(root.get_child_count())))

        activate(close)
        observe("second window to disappear", lambda: window_gone(second))
        # AccessKit may hold the old provider object past window destruction.
        # Open the same document again so a mistakenly reused close action has an observable effect.
        activate(opener)
        reopened_close = observe("reopened window", lambda: find_node(Atspi.Role.PUSH_BUTTON, "Close second window"))
        reopened = top_window(reopened_close)
        assert reopened != second and reopened_close != close
        try:
            Atspi.Action.do_action(close, 0)
        except GLib.Error:
            pass
        # Chromium can acknowledge DoAction on a defunct object. A fresh focus
        # event on the replacement confirms the old close never targeted it.
        focused.clear()
        focus(reopened_close)
        observe("focus on replacement after stale close", lambda: reopened_close in focused)
        activate(reopened_close)
        observe("reopened window to close", lambda: window_gone(reopened))
        surviving = observe("original window", lambda: find_node(Atspi.Role.PUSH_BUTTON, "Count 1"))
        focus(surviving)
        activate(surviving)
        observe("original window after child close", lambda: "Count updated to 2" in messages)
        assert messages.count("Count updated to 1") == messages.count("Count updated to 2") == 1, messages
    print("PASS: text selection and caret, focus signals, two live updates, child teardown and surviving window activation")


def run(args, tmp, launcher, registry):
    if args.chromium:
        browser = subprocess.check_output(
            ["node", "scripts/chromium-path.mjs", "--path"], cwd=ROOT, text=True, timeout=5).strip()
        command = [browser, "--ozone-platform=" + ("wayland" if args.wayland else "x11"),
                   "--no-sandbox", "--disable-gpu", "--no-first-run",
                   "--force-renderer-accessibility=complete", "--password-store=basic",
                   f"--user-data-dir={tmp}/chrome", "--app=" + (FIXTURE / "web/index.html").as_uri()]
    else:
        app = tmp / "accessibility-fixture"
        runtime = ROOT / "target" / ("dist" if args.dist else "debug") / "oxreact-runtime"
        subprocess.run([ROOT / "target/debug/oxreact", "build", "--no-installer",
                        "--runtime", runtime,
                        "--config", FIXTURE / "oxreact.config.json", "--out", app, FIXTURE],
                       check=True, timeout=90)
        endpoint = tmp / "test-control"
        sealed = subprocess.run([app, "--test-control", endpoint], capture_output=True, text=True, timeout=10)
        assert sealed.returncode == 1 and "--test-control disabled" in sealed.stderr, sealed.stderr
        assert not endpoint.exists(), "the packaged app opened a test-control socket"
        command = [app]

    # The session daemon has no activation directories. Only the explicit
    # launcher and registry below can populate this disposable session.
    config = tmp / "session.conf"
    config.write_text("""<busconfig><type>session</type><listen>unix:tmpdir=/tmp</listen><auth>EXTERNAL</auth>
      <policy context="default"><allow send_destination="*"/><allow own="*"/>
      <allow receive_sender="*"/></policy></busconfig>""")
    address = f"unix:path={tmp}/session"
    env = dict(os.environ, XDG_RUNTIME_DIR=str(tmp), XDG_CONFIG_HOME=str(tmp / "config"),
               XDG_DATA_HOME=str(tmp / "data"), XDG_CACHE_HOME=str(tmp / "cache"),
               DBUS_SESSION_BUS_ADDRESS=address, GSETTINGS_BACKEND="memory", GIO_USE_VFS="local")
    for key in ("DISPLAY", "WAYLAND_DISPLAY", "AT_SPI_BUS_ADDRESS", "DBUS_STARTER_ADDRESS",
                "DBUS_STARTER_BUS_TYPE"):
        env.pop(key, None)
    with ExitStack() as children:
        children.enter_context(running(["dbus-daemon", f"--config-file={config}", "--nofork",
                                        "--nopidfile", f"--address={address}"], env))
        wait_for("the private session bus", lambda: bus_ready(address))
        children.enter_context(running([launcher], env))
        wait_for("the private AT-SPI launcher", lambda: service_ready(address, "org.a11y.Bus"))
        # Parse the single string returned by GetAddress with GLib so escaped
        # characters in socket names retain their D-Bus meaning.
        from gi.repository import GLib
        reply = wait_for("the private AT-SPI address", lambda: bus_call(
            address, "org.a11y.Bus", "/org/a11y/bus", "org.a11y.Bus.GetAddress"))
        at_bus, = GLib.Variant.parse(GLib.VariantType.new("(s)"), reply, None, None).unpack()
        if not at_bus.startswith(f"unix:path={tmp}/"):
            raise RuntimeError(f"AT-SPI returned a socket outside the private directory: {at_bus}")
        assert bus_call(address, "org.a11y.Bus", "/org/a11y/bus",
                        "org.freedesktop.DBus.Properties.Set", "org.a11y.Status", "IsEnabled", "<true>")
        env["AT_SPI_BUS_ADDRESS"] = at_bus
        children.enter_context(running([registry], env))
        wait_for("the private registry", lambda: service_ready(at_bus, "org.a11y.atspi.Registry"))
        if args.wayland:
            env["WAYLAND_DISPLAY"] = str(args.wayland)
        else:
            env["DISPLAY"] = os.environ["DISPLAY"]
        app = children.enter_context(running(command, env))
        inspector = [sys.executable, __file__, "--inspect-pid", str(app.pid)]
        if args.events:
            inspector.append("--events")
        if args.chromium:
            inspector.append("--chromium")
        subprocess.run(inspector, check=True, env=env, timeout=65 if args.events else 35)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    target = parser.add_mutually_exclusive_group()
    target.add_argument("--chromium", action="store_true")
    target.add_argument("--dist", action="store_true", help="use the stripped shipping runtime")
    parser.add_argument("--x11", action="store_true")
    parser.add_argument("--events", action="store_true", help="also check text selection, notifications and closing a second window")
    parser.add_argument("--inspect-pid", type=int, help=argparse.SUPPRESS)
    args = parser.parse_args()
    if sys.platform != "linux" or os.environ.get("OXREACT_WINDOW_TESTS") != "1":
        print("SKIP: requires Linux and OXREACT_WINDOW_TESTS=1")
        return
    if args.inspect_pid is not None:
        inspect_window(args.inspect_pid, events=args.events, chromium=args.chromium)
        return
    wayland = os.environ.get("WAYLAND_DISPLAY")
    args.wayland = Path(os.environ.get("XDG_RUNTIME_DIR", "/"), wayland) if wayland and not args.x11 else None
    if args.wayland and not args.wayland.is_socket():
        args.wayland = None
    if not args.wayland and not os.environ.get("DISPLAY"):
        print("SKIP: no display")
        return
    launcher, registry = map(service_tool, ("at-spi-bus-launcher", "at-spi2-registryd"))
    if not all((launcher, registry, shutil.which("dbus-daemon"), shutil.which("gdbus"))):
        print("SKIP: AT-SPI or D-Bus tools unavailable")
        return
    address = os.environ.get("DBUS_SESSION_BUS_ADDRESS")
    if not address or not bus_ready(address):
        print("SKIP: no working desktop session bus")
        return
    try:
        import gi
        gi.require_version("Atspi", "2.0")
    except (ImportError, ValueError):
        print("SKIP: Python GI AT-SPI bindings unavailable")
        return
    with tempfile.TemporaryDirectory(prefix="ox-atspi-") as tmp:
        run(args, Path(tmp), launcher, registry)


if __name__ == "__main__":
    main()
