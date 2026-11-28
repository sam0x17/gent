"""Run the packaged Tauri presenter in a disposable logged-in Mac account."""
import argparse
import json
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


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--app", type=Path, help="existing candidate Gent.app; otherwise build it")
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
        for mode in ("setup", "window", "tray"):
            check_mode(app, mode)


if __name__ == "__main__":
    main()
