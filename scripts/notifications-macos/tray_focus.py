"""Physical first-input regression for the mini panel in a disposable Aqua session."""
import json
from pathlib import Path
import platform
import subprocess
import time
from uuid import UUID

PEER_WINDOW = "Gent fixture foreground window"
TRAY_WINDOWS = {"Gent Dashboards", "Loading dashboards…"}
AGENT = "88dbadd3-bd5a-4c5a-9eb2-d585b0cbb547"


def check(executable, connection, line_before, scratch):
    writer, reader, launcher = connection
    pid = int(subprocess.check_output(["pgrep", "-x", "GentDesktop"], text=True))
    binary = subprocess.check_output(["ps", "-ww", "-p", str(pid), "-o", "comm="], text=True).strip()
    assert Path(binary).samefile(executable), "Launch Services opened a different presenter"
    probe = scratch / "tray-probe"
    subprocess.run(["xcrun", "swiftc", "-O", "-target", f"{platform.machine()}-apple-macos14.0",
                    Path(__file__).with_name("tray_probe.swift"), "-o", probe], check=True)

    def native(action, *args, required=True):
        result = subprocess.run([probe, str(pid), action, *args], capture_output=True, text=True, timeout=4)
        if required or result.returncode != 1:
            result.check_returncode()
        return result

    def state():
        return json.loads(native("focus").stdout)

    def wait(check, description, timeout=4):
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            if check():
                return
            time.sleep(.025)
        raise AssertionError(f"{description}: {state()}")

    def message(op):
        deadline = time.monotonic() + 4
        while True:
            try:
                line = line_before(reader, launcher, deadline)
            except RuntimeError as error:
                raise AssertionError(f"Waiting for supervisor op {op}: {state()}") from error
            if line.startswith(b"{"):
                record = json.loads(line)
                if record.get("op") == op:
                    return record

    def reply(ticket):
        rows = [{"agent": AGENT, "revision": 1, "chat": "QA", "board": {
            "title": "Focus fixture", "html": f"<h1>Snapshot {ticket}</h1>"}}]
        writer.write(json.dumps({"page": "tray_dashboard", "request_id": ticket, "rows": rows}).encode() + b"\n")

    def rendered(ticket):
        wait(lambda: native("has", f"Snapshot {ticket}", required=False).returncode == 0,
             "board from the current request")

    def owns(current, owner, titles):
        return current["front"] == owner == current["focus"] and current["window"] in titles

    with subprocess.Popen([probe, "--foreground-window"]) as peer:
        def peer_focus():
            return owns(state(), peer.pid, {PEER_WINDOW})

        def click_peer():
            native("click-peer", str(peer.pid))
            wait(peer_focus, "physical click must focus the other window")

        def open_panel(scenario, *, ready=False):
            click_peer()
            start = time.monotonic()
            native("activate")
            ticket = str(UUID(message("tray_dashboard_open")["request_id"]))
            if ready:
                reply(ticket)
            current = state()
            print(f"{scenario}: first post-click sample at {time.monotonic() - start:.3f}s "
                  f"gent={pid} peer={peer.pid} {current}", flush=True)
            assert current["panel"] and owns(current, pid, TRAY_WINDOWS), f"{scenario}: {current}"
            if ready:
                rendered(ticket)
            return ticket

        def closed():
            return not state()["panel"]

        try:
            wait(lambda: native("ready", required=False).returncode == 0, "status item")
            wait(peer_focus, "foreground fixture window")
            delayed = open_panel("delayed Escape")
            native("escape")
            wait(closed, "first Escape must dismiss before snapshot")
            reply(delayed)

            open_panel("ready Space", ready=True)
            button = state()
            assert owns(button, pid, TRAY_WINDOWS) and button["label"] == "Close dashboard panel", button
            native("space")
            wait(closed, "first Space must activate focused Close")

            delayed = open_panel("delayed snapshot and physical refresh")
            end = time.monotonic() + 1
            while time.monotonic() < end:
                current = state()
                assert current["panel"] and owns(current, pid, TRAY_WINDOWS), current
            reply(delayed)
            rendered(delayed)
            native("click-button", "Request dashboard update")
            refresh = message("tray_dashboard_refresh")
            assert refresh.get("agent") == AGENT and refresh.get("revision") == 1, refresh
            native("activate")
            wait(closed, "second status-item click must close")
            time.sleep(.25)
            assert closed(), "mouse up reopened the panel"

            late = open_panel("reopen and click-away")
            click_peer()
            wait(closed, "click-away must dismiss before reply")
            reply(late)
            end = time.monotonic() + 1
            while time.monotonic() < end:
                current = state()
                assert not current["panel"] and owns(current, peer.pid, {PEER_WINDOW}), current
            print("First Escape, Space, dashboard click, status toggle and late reply passed", flush=True)

            click_peer()
            gesture = json.loads(native("hold-release-escape").stdout)
            print(f"Held primary click and immediate first Escape: {gesture}", flush=True)
            message("tray_dashboard_open")
            wait(closed, "Escape just after releasing the status item must dismiss")
            assert not gesture["held"]["panel"], "mini opened while the status item was still pressed"
            assert owns(gesture["held"], peer.pid, {PEER_WINDOW}), gesture
            assert gesture["released"]["panel"] and owns(gesture["released"], pid, TRAY_WINDOWS), gesture
        finally:
            peer.terminate()
