"""Exercise the native mini panel with its supervisor snapshot held on a pipe."""
import json
import os
from queue import Queue
import signal
import subprocess
from threading import Thread
import time
from uuid import UUID


def exercise(process, activate, panel, menu, has_text, escape, *, cover=None):
    requests = Queue()

    def collect():
        for line in process.stdout:
            if line.startswith("{"):
                message = json.loads(line)
                if message.get("op") in ("tray_dashboard_open", "tray_dashboard"):
                    requests.put(message)

    Thread(target=collect, daemon=True).start()

    def wait(check, label, timeout=4):
        end = time.monotonic() + timeout
        while time.monotonic() < end:
            assert process.poll() is None, f"Presenter exited before {label}"
            if check():
                return
            time.sleep(.05)
        raise AssertionError(f"Timed out waiting for {label}")

    def holds(check, seconds, label):
        end = time.monotonic() + seconds
        while time.monotonic() < end:
            assert process.poll() is None and check(), label
            time.sleep(.05)

    def open_request():
        start = time.monotonic()
        activate()
        message = requests.get(timeout=4)
        assert message["op"] == "tray_dashboard_open", message
        return start, str(UUID(message["request_id"]))

    def reply(request_id, heading=None, *, painted=False, **fields):
        rows = []
        if heading:
            html = f"<h1>{heading}</h1>"
            if painted:
                html += "<style>body{background:#f317ab}div{height:300px}</style><div></div>"
            rows.append({"agent": "88dbadd3-bd5a-4c5a-9eb2-d585b0cbb547", "revision": 1,
                         "chat": "Tray fixture", "board": {"title": "Fixture board",
                         "html": html}})
        print(json.dumps({"page": "tray_dashboard", "request_id": request_id, "rows": rows, **fields}),
              file=process.stdin, flush=True)

    def loading():
        return panel() and (has_text("Loading dashboards…") or has_text("Still loading dashboards…"))

    def closed():
        return not panel() and not menu()

    start, first = open_request()
    wait(loading, "mapped tray with visible loading text before first reply")
    print(f"Cold tray visible and loading in {time.monotonic() - start:.3f}s", flush=True)
    # Cross both historical five-second deadlines without answering a single read.
    holds(loading, 11, "lost loading panel while the first reply was held")
    assert requests.empty(), "another dashboard read replaced the unanswered first request"
    reply(first, "First released snapshot")
    wait(lambda: panel() and has_text("First released snapshot"), "rendered first board")
    assert not loading(), "loading status survived the successful reply"
    print(f"Original reply filled the panel after {time.monotonic() - start:.3f}s", flush=True)
    escape()
    wait(closed, "first panel dismissed")

    _, cancelled = open_request()
    assert cancelled != first
    wait(loading, "loading on reopen")
    assert not has_text("First released snapshot"), "previous content visible on reopen"
    activate()
    wait(closed, "cancelled pending open")
    reply(cancelled, "Late cancelled board")
    holds(closed, .5, "late reply reopened a cancelled panel")

    _, current = open_request()
    assert current not in (cancelled, first)
    wait(loading, "replacement open")
    reply(cancelled)
    holds(lambda: loading() and not menu(), .5, "old empty reply dismissed replacement")
    reply(current)
    wait(lambda: menu() and not panel(), "native menu for current empty snapshot")
    escape()
    wait(closed, "empty fallback dismissed")

    _, unpaid = open_request()
    wait(loading, "loading before entitlement response")
    reply(unpaid, "Ineligible board", pro_required=True)
    wait(lambda: menu() and not panel(), "native menu for non-Pro response")
    escape()
    wait(closed, "non-Pro fallback dismissed")
    print("Reopen, cancel, late replies, empty and non-Pro fallback passed", flush=True)

    if cover:
        renderer, marker_pixels = cover
        _, painted = open_request()
        reply(painted, "Painted fixture", painted=True)
        wait(lambda: panel() and marker_pixels() > 1000, "painted #f317ab fixture board")
        pid = renderer()
        os.kill(pid, signal.SIGSTOP)
        try:
            wait(lambda: subprocess.check_output(["ps", "-p", str(pid), "-o", "state="],
                                                 text=True).lstrip().startswith("T"), "stopped tray renderer")
            activate()
            wait(lambda: not panel(), "native dismissal while clear acknowledgment is blocked")
            _, pending = open_request()
            wait(panel, "rapid reopen before renderer can clear")
            holds(lambda: panel() and marker_pixels() == 0, .65, "old board pixels exposed on reopen")
            escape()
            wait(lambda: not panel(), "native Escape while renderer is frozen", timeout=2)
            reply(pending, "Cancelled frozen board")
        finally:
            os.kill(pid, signal.SIGCONT)
        holds(closed, .5, "late reply or renderer acknowledgment reopened tray")
        _, fresh = open_request()
        reply(fresh, "Fresh board after resume")
        wait(lambda: panel() and has_text("Fresh board after resume"), "fresh board after renderer resumed")
        print("Frozen-renderer rapid reopen, stale pixels, native Escape and recovery passed", flush=True)


def exercise_linux(binary, icon, env, home):
    from contextlib import closing
    import pyatspi
    from gi.repository import GLib
    from desktop_tray_fixture import TrayHost
    from desktop_webkit_fixture import find, visible_windows

    def has_text(label):
        try:
            close = find(pyatspi.ROLE_PUSH_BUTTON, "Close dashboard panel", exact=True)
            if close is None:
                return False
            document = pyatspi.findAncestor(close, lambda item: item.getRole() == pyatspi.ROLE_DOCUMENT_WEB)
            return document is not None and find(None, label, root=document, exact=True)
        except GLib.Error as error:
            # WebKit can retire this accessible between discovery and traversal.
            if error.domain == "atspi_error" and "Object does not exist" in error.message:
                return False
            raise

    with closing(TrayHost(home / "desktop.sock")) as tray:
        with subprocess.Popen([binary, icon, "tray"], env=env, stdin=subprocess.PIPE,
                              stdout=subprocess.PIPE, text=True) as process:
            try:
                tray.item()
                exercise(process, lambda: tray.activate(32, 22),
                         lambda: visible_windows("Gent Dashboards") or visible_windows("Loading dashboards…"),
                         lambda: find(pyatspi.ROLE_MENU_ITEM, "Quit Gent Desktop", exact=True),
                         has_text,
                         lambda: subprocess.run(["xdotool", "key", "Escape"], check=True))
            finally:
                process.stdin.close()
                try:
                    process.wait(timeout=8)
                except subprocess.TimeoutExpired:
                    process.kill()
