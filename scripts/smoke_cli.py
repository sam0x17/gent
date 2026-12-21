#!/usr/bin/env python3
"""Check human output, JSON compatibility and terminal-only progress locally."""

import errno
import fcntl
import json
import os
import pty
import selectors
import shutil
import signal
import subprocess
import sys
import tempfile
import time
from pathlib import Path


def main():
    os.umask(0o077)
    binary = Path(sys.argv[1]).resolve()
    with tempfile.TemporaryDirectory(
        prefix="gent-ui-", dir=os.environ.get("TMPDIR", "/tmp")
    ) as directory:
        root = Path(directory)
        cargo = root / "cargo"
        (cargo / "bin").mkdir(parents=True)
        installed = cargo / "bin/gent"
        shutil.copy2(binary, installed)
        installed.chmod(0o755)
        shim = root / "git"
        shim.write_text(
            f"#!{sys.executable}\nimport os, sys, time\ntime.sleep(0.5)\n"
            + "if os.environ.get('GENT_PROOF_SSH_ONLY') and any(v.startswith('https://') for v in sys.argv): sys.exit(1)\n"
            + 'print("'
            + "a" * 40
            + '\\trefs/tags/stable")\n'
        )
        shim.chmod(0o700)
        env = dict(
            os.environ,
            CARGO_HOME=str(cargo),
            PATH=str(root) + os.pathsep + os.environ["PATH"],
            TERM="xterm-256color",
        )
        env.pop("NO_COLOR", None)
        base = [str(installed), "--home", str(root / "state")]
        subprocess.run(
            base + ["cluster", "new", "cli-proof", "--local"],
            check=True,
            capture_output=True,
            env=env,
        )

        def run(args, terminal=False, extra=None):
            settings = dict(env, **(extra or {}))
            if not terminal:
                result = subprocess.run(
                    base + args,
                    capture_output=True,
                    env=settings,
                    text=True,
                    check=False,
                    timeout=15,
                )
                assert result.returncode == 0, result.stderr
                assert "\x1b" not in result.stdout + result.stderr
                return result.stdout
            master, slave = pty.openpty()
            process = subprocess.Popen(
                base + args,
                stdin=subprocess.DEVNULL,
                stdout=slave,
                stderr=slave,
                env=settings,
            )
            os.close(slave)
            output = bytearray()
            try:
                while True:
                    try:
                        chunk = os.read(master, 4096)
                    except OSError as error:
                        if error.errno == errno.EIO:
                            break
                        raise
                    if not chunk:
                        break
                    output.extend(chunk)
                assert process.wait(timeout=15) == 0
            finally:
                os.close(master)
                if process.poll() is None:
                    process.kill()
                    process.wait()
            return output.decode()

        human = run(["update", "check"])
        assert "gent  Updates" in human and "Update available" in human
        assert not human.lstrip().startswith("{")
        raw = run(["update", "check", "--json"])
        verbose = run(["--verbose", "update", "check"])
        assert json.loads(raw) == json.loads(verbose)
        assert json.loads(raw)["repository"].startswith("https://")
        fallback = json.loads(
            run(["--json", "update", "check"], extra={"GENT_PROOF_SSH_ONLY": "1"})
        )
        assert fallback["repository"].startswith("ssh://")
        assert fallback["blessed_commit"] == json.loads(raw)["blessed_commit"]
        both = run(["--json", "--verbose", "update", "check"])
        assert both == raw
        animated = run(["update", "check"], terminal=True)
        assert "\x1b[2K" in animated and "Checking GitHub stable" in animated
        assert any(frame in animated for frame in "⡀⡄⡆⣆⣦⣶⣿")
        for flags in (["--json"], ["--verbose"]):
            response = run([*flags, "update", "check"], terminal=True)
            assert "\x1b" not in response
            assert json.loads(response) == json.loads(raw)
        dumb = run(["update", "check"], terminal=True, extra={"TERM": "dumb"})
        assert "\x1b" not in dumb
        no_color = run(["update", "check"], terminal=True, extra={"NO_COLOR": "1"})
        assert "\x1b[36m" not in no_color and "\x1b[1;36m" not in no_color
        assert "\x1b[2K" in no_color
        desktop = cargo / ".gent-updates/target/shared/desktop-target/release"
        desktop.mkdir(parents=True)
        with (cargo / ".gent-updates/update.lock").open("a+b") as lock:
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
            assert json.loads(run(["update", "status", "--json"]))["update_in_progress"]
            busy = subprocess.run(base + ["clean"], capture_output=True, env=env, timeout=5)
            assert busy.returncode and b"another Gent update" in busy.stderr and desktop.is_dir()
            master, slave = pty.openpty()
            waiter = subprocess.Popen(
                base + ["update"],
                stdin=subprocess.DEVNULL,
                stdout=slave,
                stderr=slave,
                env=env,
            )
            os.close(slave)
            observed = bytearray()
            try:
                with selectors.DefaultSelector() as selector:
                    selector.register(master, selectors.EVENT_READ)
                    deadline = time.monotonic() + 10
                    while b"Waiting for running update" not in observed:
                        assert waiter.poll() is None, observed
                        assert time.monotonic() < deadline, observed
                        if selector.select(timeout=0.1):
                            observed.extend(os.read(master, 4096))
                waiter.send_signal(signal.SIGINT)
                assert waiter.wait(timeout=10) != 0
                assert json.loads(run(["update", "status", "--json"]))["update_in_progress"]
            finally:
                if waiter.poll() is None:
                    waiter.kill()
                    waiter.wait()
                os.close(master)
            fcntl.flock(lock, fcntl.LOCK_UN)
        assert (cargo / ".gent-updates/update.lock").exists()
        assert json.loads(run(["--json", "clean"]))["retained_target_bytes"] == 0
        assert not desktop.exists()
        after = json.loads(run(["update", "status", "--json"]))
        assert not after["update_in_progress"] and after["cache_max_bytes"] == 5_000_000_000
        assert after["last_cache_cleanup"]["retained_target_bytes"] == 0
        print(
            "PASS readable output, JSON/verbose equivalence, progress, pipes, TERM=dumb, NO_COLOR, HTTPS/SSH discovery and cancellable update waiting"
        )


if __name__ == "__main__":
    main()
