#!/usr/bin/env python3
"""Exercise board-scoped CLI publication against a disposable test-entitlements daemon."""
import hashlib
import json
from pathlib import Path
import signal
import subprocess
import sys
import tempfile
import time

from mcp_client import Client


def main(binary):
    with tempfile.TemporaryDirectory(prefix="gent-board-", dir="/tmp") as directory:
        root = Path(directory)
        home = root / "node"
        base = [str(Path(binary).resolve()), "--home", str(home)]

        def cli(*args, ok=True):
            result = subprocess.run([*base, "--json", *map(str, args)], capture_output=True, text=True)
            if not ok:
                assert result.returncode != 0, "unexpected grant acceptance"
                return
            result.check_returncode()
            return json.loads(result.stdout)

        node = cli("cluster", "new", "fixture", "--local")["node"]["id"]
        (home / "test-entitlement").write_text(node)
        daemon = subprocess.Popen([*base, "daemon", "run"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        clients = []
        try:
            deadline = time.monotonic() + 15
            while not (home / "daemon.sock").exists():
                assert daemon.poll() is None and time.monotonic() < deadline
                time.sleep(.05)
            boards = []
            for name in ["publisher", "other"]:
                chat = Client([*base, "mcp", "serve", "--binding", str(root / (name + ".key"))])
                clients.append(chat)
                board = chat.call("gent_register", {"name": name, "provider": "fixture"})[0]["agent"]["id"]
                chat.call("gent_dashboard_publish", {"title": name, "expected_revision": 0, "html": "<p>first</p>"})
                boards.append(board)
            board, other = boards
            key = root / "private" / "board.json"
            def grant(*args, ok=True):
                return cli("dashboard", *args, ok=ok)
            def issue(path, expected):
                return grant("grant", board, "--expected-revision", expected, "--out", path)
            first = issue(key, 1)
            assert first["revision"] == 2 and issue(key, 1) == first
            assert key.stat().st_mode & 0o777 == 0o600
            assert key.parent.stat().st_mode & 0o077 == 0
            source = root / "update.html"
            html = "<main>résultats</main>" * 1700
            source.write_bytes(html.encode())
            def update(revision, ok=True):
                return grant("update", board, "--grant", key, "--expected-revision", revision, "--html-file", source, ok=ok)
            # The scheduled process can work with no owner credential file.
            (home / "owner.key").rename(root / "owner.saved")
            assert grant("get", board, "--grant", key)["title"] == "publisher"
            second = update(2)
            assert second["revision"] == 3 and second["sha256"] == hashlib.sha256(html.encode()).hexdigest()
            assert update(2) == second
            source.write_text("stale")
            update(2, ok=False)
            grant("get", other, "--grant", key, ok=False)
            key.chmod(0o644)
            grant("get", board, "--grant", key, ok=False)
            key.chmod(0o600)
            assert grant("get", board, "--grant", key)["html"] == html
            (root / "owner.saved").rename(home / "owner.key")
            existing = root / "reports"
            existing.mkdir()
            existing.chmod(0o755)
            rotated = existing / "rotated.json"
            assert issue(rotated, 3)["revision"] == 4
            assert existing.stat().st_mode & 0o777 == 0o755
            assert rotated.stat().st_mode & 0o777 == 0o600
            grant("get", board, "--grant", key, ok=False)
            assert grant("get", board, "--grant", rotated)["sha256"] == second["sha256"]
            assert grant("revoke", board, "--expected-revision", 4)["revision"] == 5
            grant("get", board, "--grant", rotated, ok=False)
            issue(key, 5)
            chat = clients[0]
            chat.call("gent_dashboard_delete", {"expected_revision": 6})
            chat.call("gent_dashboard_publish", {"title": "replacement", "expected_revision": 7, "html": "fresh"})
            grant("get", board, "--grant", key, ok=False)
            print("PASS: local CLI issue, ownerless get/update, retry, conflict, scope, permissions, rotation, revoke and deletion")
        finally:
            for chat in clients:
                chat.close()
            daemon.send_signal(signal.SIGINT)
            daemon.wait(timeout=15)


if __name__ == "__main__":
    main(sys.argv[1])
