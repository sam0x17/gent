#!/usr/bin/env python3
"""Exercise board-scoped CLI publication against a disposable test-entitlements daemon."""
import argparse
import hashlib
import json
from pathlib import Path
import signal
import subprocess
import tempfile
import time
from uuid import uuid4

from mcp_client import Client


def migrate_with_publisher_connected(chat, cli, root, foreign_grant, document):
    board = chat.call("gent_register", {"name": "legacy", "provider": "fixture"})[0]["agent"]["id"]
    buttons = [
        {"id": "inspect", "label": "Inspect", "kind": "button", "value": "Report failures."},
        {"id": "rerun", "label": "Run again", "kind": "button", "value": "Rerun the last batch."},
    ]
    layout = {"title": "Legacy report", "widgets": [
        buttons[0], {"id": "phase", "label": "Phase", "kind": "text", "value": "Ready"}, buttons[1],
    ]}
    key = root / "private" / "legacy.json"
    source = root / "initial.html"
    source.write_bytes(document)
    new_key = key.parent / "another.json"

    def migrate(revision, *, target=board, out=key, ok=True):
        return cli("dashboard", "grant", target, "--expected-revision", revision,
                   "--initial-html", source, "--out", out, ok=ok)

    def publisher_read():
        return chat.call("gent_dashboard_get", {})[0]

    def get(*, ok=True):
        return cli("dashboard", "get", board, "--grant", key, ok=ok)

    chat.call("gent_dashboard_define", {"expected_revision": 0, "board": layout})
    chat.call("gent_dashboard_update", {"expected_revision": 1, "values": {"phase": "Done"}})
    legacy = publisher_read()
    for bad in [b"", b"X" * 65_537, b"\xff"]:
        source.write_bytes(bad)
        migrate(2, ok=False)
        assert not key.exists()
    source.write_bytes(document)
    migrate(2, target=uuid4(), out=root / "private" / "missing.json", ok=False)
    migrate(2, out=foreign_grant, ok=False)
    migrate(1, ok=False)
    prepared = key.read_bytes()
    get(ok=False)
    assert publisher_read() == legacy

    receipt = migrate(2)
    sha = hashlib.sha256(document).hexdigest()
    assert receipt["agent"] == board and receipt["revision"] == 3 and receipt["sha256"] == sha
    assert migrate(2) == receipt and key.read_bytes() == prepared
    assert key.stat().st_mode & 0o777 == 0o600
    migrate(3, ok=False)
    migrate(2, out=new_key, ok=False)
    cli("dashboard", "get", board, "--grant", new_key, ok=False)
    accepted = get()
    assert accepted["revision"] == 3 and accepted["title"] == layout["title"]
    assert accepted["html"].encode() == document
    source.write_text("<article>collector update</article>")
    migrate(2, ok=False)
    assert get() == accepted
    updated = cli("dashboard", "update", board, "--expected-revision", 3,
                  "--html-file", source, "--grant", key)
    state = publisher_read()
    assert state["revision"] == updated["revision"] == 4
    assert state["board"]["title"] == layout["title"] and state["board"]["html"] == source.read_text()
    assert state["board"]["actions"] == [
        {"id": b["id"], "label": b["label"], "message": b["value"]} for b in buttons
    ]
    cli("dashboard", "revoke", board, "--expected-revision", 4)
    source.write_bytes(document)
    migrate(2, ok=False)
    get(ok=False)
    print(f"PASS: connected legacy publisher, owner migration, collector update; "
          f"{len(document)} bytes, sha256={sha}, revision 2 -> 3 -> 4")


def main(binary, legacy_binary, document):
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
            legacy = [str(Path(legacy_binary).resolve()), "--home", str(home)] if legacy_binary else base
            publisher = Client([*legacy, "mcp", "serve", "--binding", str(root / "legacy.key")])
            clients.append(publisher)
            if legacy_binary:
                tools = publisher.rpc("tools/list", {})["result"]["tools"]
                names = {tool["name"] for tool in tools if tool["name"].startswith("gent_dashboard_")}
                assert "gent_dashboard_publish" not in names and "gent_dashboard_define" in names
                print(f"Legacy MCP advertises {len(names)} dashboard tools")
            migrate_with_publisher_connected(publisher, cli, root, key, document)
            print("PASS: local CLI issue, ownerless get/update, retry, conflict, scope, permissions, rotation, revoke and deletion")
        finally:
            for chat in clients:
                chat.close()
            daemon.send_signal(signal.SIGINT)
            daemon.wait(timeout=15)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", help="candidate test-entitlements CLI")
    parser.add_argument("--legacy-binary", help="older CLI that exposes the legacy MCP dashboard tools")
    parser.add_argument("--initial-html", type=Path, help="optional private UTF-8 fixture, 1–65536 bytes")
    args = parser.parse_args()
    document = args.initial_html.read_bytes() if args.initial_html else b"<main>" + "é".encode() * 32_761 + b"</main>!"
    main(args.binary, args.legacy_binary, document)
