"""Run the packaged Tauri presenter in a disposable logged-in Mac account."""
import argparse
import json
import os
import platform
from pathlib import Path
from queue import Empty, Queue
import subprocess
import sys
import tempfile
from threading import Thread
import time

from bundle import build_tray


def expect(messages, wanted, process, timeout=20):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        try:
            line = messages.get(timeout=max(0, deadline - time.monotonic()))
        except Empty:
            break
        if not line:
            raise RuntimeError(f"presenter exited while waiting for {wanted}: {process.poll()}")
        text = line.strip()
        if text == wanted or (text.startswith("{") and json.loads(text).get("op") == wanted):
            return
    raise RuntimeError(f"timed out waiting for {wanted}")


def check_mode(app, mode):
    binary = app / "Contents/MacOS/GentDesktop"
    icon = app / "Contents/Resources/Inkling.icns"
    with subprocess.Popen([binary, icon, mode, "--notification-diagnostics"], stdin=subprocess.PIPE,
                          stdout=subprocess.PIPE, text=True, bufsize=1) as presenter:
        messages = Queue()

        def read():
            for line in presenter.stdout:
                messages.put(line)
            messages.put("")

        Thread(target=read, daemon=True).start()
        try:
            expect(messages, "gent-desktop-ready", presenter)
            if mode == "setup":
                expect(messages, "cluster", presenter)
            elif mode == "window":
                expect(messages, "dashboard", presenter)
            else:
                expect(messages, "refresh", presenter)
                # Open the running tray bundle via Finder's Launch Services path.
                subprocess.run(["/usr/bin/open", "-a", app], check=True, timeout=10)
                expect(messages, "dashboard", presenter)
            presenter.stdin.close()
            if presenter.wait(timeout=10):
                raise RuntimeError(f"{mode}: presenter failed on EOF")
            print(f"{mode}: rendered page requested; supervisor EOF closed the presenter", flush=True)
        finally:
            if presenter.poll() is None:
                presenter.kill()


def check_tray_stall(app, scratch):
    sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
    from desktop_tray_stall_fixture import exercise

    probe = scratch / "tray-probe"
    subprocess.run(["xcrun", "swiftc", "-O", "-target", f"{platform.machine()}-apple-macos14.0",
                    Path(__file__).with_name("tray_probe.swift"),
                    "-o", probe], check=True)
    observer = scratch / "tray-renderer.dylib"
    pid_file = scratch / "renderer.pid"
    subprocess.run(["xcrun", "clang", "-dynamiclib", "-fobjc-arc", "-framework", "AppKit",
                    "-framework", "WebKit", Path(__file__).with_name("tray_renderer.m"),
                    "-o", observer], check=True)
    env = dict(os.environ, DYLD_INSERT_LIBRARIES=str(observer), GENT_FIXTURE_RENDERER_FILE=str(pid_file))
    binary = app / "Contents/MacOS/GentDesktop"
    icon = app / "Contents/Resources/Inkling.icns"
    with subprocess.Popen([binary, icon, "tray"], stdin=subprocess.PIPE, env=env,
                          stdout=subprocess.PIPE, text=True) as presenter:
        def native(action, *args, required=False):
            status = subprocess.run([probe, str(presenter.pid), action, *args], timeout=4)
            if required or status.returncode != 1:
                status.check_returncode()
            return status.returncode == 0

        def renderer():
            pid = int(pid_file.read_text())
            assert "WebKit.WebContent" in subprocess.check_output(["ps", "-p", str(pid), "-o", "comm="], text=True)
            return pid

        def pixels():
            reply = subprocess.run([probe, str(presenter.pid), "pixels"], capture_output=True, text=True, timeout=4)
            return int(reply.stdout) if reply.returncode == 0 else -1

        try:
            deadline = time.monotonic() + 15
            while not native("ready"):
                if presenter.poll() is not None or time.monotonic() >= deadline:
                    raise RuntimeError("Aqua status item did not appear")
                time.sleep(.1)
            badge = Path(str(pid_file) + ".badge")
            for count, label in [(7, "7"), (105, "99+"), (0, "")]:
                presenter.stdin.write(json.dumps({"dock_badge": count}) + "\n")
                presenter.stdin.flush()
                deadline = time.monotonic() + 5
                while not badge.exists() or badge.read_text() != label:
                    if presenter.poll() is not None or time.monotonic() >= deadline:
                        raise RuntimeError("Hidden app did not update the Dock badge")
                    time.sleep(.1)
            exercise(presenter, lambda: native("activate", required=True), lambda: native("panel"),
                     lambda: native("menu"), lambda text: native("has", text),
                     lambda: native("escape", required=True), cover=(renderer, pixels))
        finally:
            presenter.stdin.close()
            try:
                presenter.wait(timeout=8)
            except subprocess.TimeoutExpired:
                presenter.kill()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--app", type=Path, help="existing candidate Gent.app; otherwise build it")
    parser.add_argument("--tray-stall", action="store_true",
                        help="exercise delayed tray replies in an Accessibility-enabled disposable GUI login")
    args = parser.parse_args()
    if sys.platform != "darwin":
        parser.error("run in a disposable macOS Aqua login")
    if subprocess.run(["/usr/bin/pgrep", "-x", "GentDesktop"], capture_output=True).returncode == 0:
        parser.error("use a disposable login without an existing Gent Desktop")
    source = args.app.resolve() if args.app else build_tray().parents[2]
    with tempfile.TemporaryDirectory(prefix="gent-desktop-aqua-") as scratch:
        app = Path(scratch) / "Gent.app"
        subprocess.run(["/usr/bin/ditto", source, app], check=True)
        subprocess.run(["/usr/bin/codesign", "--verify", "--strict",
                        "-R=identifier link.gent.notifications", app], check=True)
        subprocess.run([app / "Contents/MacOS/GentDesktop", "--gent-revision"], check=True)
        if args.tray_stall:
            check_tray_stall(app, Path(scratch))
        else:
            for mode in ("setup", "window", "tray"):
                check_mode(app, mode)


if __name__ == "__main__":
    main()
