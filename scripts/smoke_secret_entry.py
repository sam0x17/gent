"""Synthetic private entry through real native MCP, owner IPC and a dedicated PTY."""

import errno
import json
import os
import pty
import select
import signal
import socket
import subprocess
import sys
import tempfile
import termios
import time
import uuid
from contextlib import closing, contextmanager
from pathlib import Path

from mcp_client import Client

TOOL = "gent_secret_request"
MARKER = ("fixture-" + uuid.uuid4().hex).encode()


@contextmanager
def terminal(command):
    pid, fd = pty.fork()
    if not pid:
        os.execv(command[0], command)
    transcript = bytearray()

    def read_until(needle=None):
        deadline = time.monotonic() + 10
        while needle is None or needle not in transcript:
            assert time.monotonic() < deadline, "terminal timeout"
            if not select.select([fd], [], [], 0.2)[0]:
                continue
            try:
                data = os.read(fd, 4096)
            except OSError as exc:
                if exc.errno != errno.EIO:
                    raise
                data = b""
            if not data:
                assert needle is None, "early terminal exit"
                return
            transcript.extend(data)
            assert MARKER not in transcript

    try:
        yield fd, read_until, transcript
    finally:
        os.close(fd)
        if not os.waitpid(pid, os.WNOHANG)[0]:
            try:
                os.kill(pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
            os.waitpid(pid, 0)


def refused(command):
    with terminal(command) as (_, read, output):
        read()
        assert b"Private terminal entry" not in output
        assert output


def codex_fallback(base, home):
    # No multiplexer executables or sockets from the developer's session.
    tools = home / "empty-bin"
    tools.mkdir(mode=0o700)
    command = [
        "env",
        "-i",
        f"HOME={home}",
        f"PATH={tools}",
        *base,
        "mcp",
        "serve",
        "--host",
        "codex",
    ]
    meta = {"threadId": str(uuid.uuid4()), "sessionId": "fixture"}
    with closing(Client(command, client_name="codex-mcp-client")) as client:
        client.call("gent_register", {"provider": "codex", "name": "demo"}, meta=meta)
        args = {"request_id": client.request_id(meta=meta), "purpose": "Demo"}
        first = client.call(TOOL, args, meta=meta)[0]
        assert first["created"] and first["state"] == "pending"
        assert first["command"] == "gent secret enter " + args["request_id"]
        assert first.pop("fallback_reason") == "no_matching_terminal"
        assert client.call(TOOL, args, meta=meta)[0] == dict(first, created=False)
        stored = home / "secret-requests" / args["request_id"]
        assert "fallback_reason" not in json.loads(stored.read_bytes())

    # Inbox-only never attempts to find a terminal, even on the first call.
    meta = {"threadId": str(uuid.uuid4()), "sessionId": "desktop"}
    with closing(Client(command, client_name="codex-mcp-client")) as client:
        client.call("gent_register", {"provider": "codex", "name": "inline"}, meta=meta)
        args = dict(request_id=client.request_id(meta=meta), purpose="Desktop fixture",
                    inbox_only=True, message="Review staging before continuing.",
                    url="https://fixture.example/review?target=one%2Ftwo&mode=test")
        first, result = client.call(TOOL, args, meta=meta)
        assert first["created"] and first["state"] == "pending" and first["inbox_published"]
        assert "fallback_reason" not in first
        path = home / "secret-requests" / args["request_id"]
        record = path.read_text()
        assert set(json.loads(record)) == set(json.loads(stored.read_text()))
        digest = path.with_suffix(".prompt")
        assert digest.stat().st_mode & 0o777 == 0o600 and digest.stat().st_size == 32
        for text in (args["message"], args["url"]):
            assert text not in record and text not in json.dumps(result)
        for change in (dict(url="https://example.com/"), dict(message="Other"), dict(inbox_only=False)):
            client.call(TOOL, dict(args, **change), meta=meta, error=True)
    with closing(Client(command, client_name="codex-mcp-client")) as client:
        assert client.call(TOOL, args, meta=meta)[0] == dict(first, created=False)


def direct(connect, home, enter, inbox_card):
    # Both endpoint roles run on one private node. The network test exercises
    # the same two signed messages across separately enrolled nodes.
    sessions = [str(uuid.uuid4()) for _ in range(3)]
    with (
        closing(connect(sessions[0])) as collector,
        closing(connect(sessions[1])) as recipient,
        closing(connect(sessions[2])) as other,
    ):
        a, b, c = [
            chat.call("gent_register", {"provider": "quip", "name": label})[0]["agent"][
                "id"
            ]
            for chat, label in zip(
                (collector, recipient, other), ("collect", "dest", "unrelated")
            )
        ]
        rid = recipient.request_id()
        prepare = {"request_id": rid, "collector": a, "purpose": "Demo transfer"}
        request = dict(request_id=rid, recipient=b, purpose=prepare["purpose"],
                       inbox_only=True, message="Confirm the test destination.")
        accept = {"request_id": rid}
        collector.call(TOOL, request, error=True)
        collector.call(TOOL, dict(request, recipient=None), error=True)
        recipient.call(
            "gent_secret_prepare", dict(prepare, public_key="invalid"), error=True
        )
        notice, result = recipient.call("gent_secret_prepare", prepare)
        assert notice["state"] == "prepared" and notice["recipient"] == b
        assert "AGE-SECRET-KEY" not in str(result) and "age1" not in str(result)
        assert recipient.call("gent_secret_prepare", prepare)[0]["duplicate"]
        recipient.call("gent_secret_prepare", dict(prepare, collector=c), error=True)
        recipient.call("gent_secret_accept", accept, error=True)
        other.call(TOOL, request, error=True)
        other.call("gent_secret_accept", accept, error=True)
        collector.call(TOOL, dict(request, purpose="wrong"), error=True)
        collector.call(TOOL, dict(request, recipient=c), error=True)
        collector.call("gent_ack", {"message_id": notice["message_id"]})
        actual = collector.call(TOOL, request)[0]
        assert actual["state"] == "pending" and actual["recipient"]["chat_id"] == b
        assert actual["inbox_published"]
        assert not collector.call(TOOL, request)[0]["created"]
        collector.call(
            TOOL, {"request_id": rid, "purpose": request["purpose"]}, error=True
        )
        with terminal(enter) as (fd, read, screen):
            read(b"Paste or type")
            assert (
                b"collect" in screen
                and b"Send to" in screen
                and b"dest" in screen
                and b.encode() in screen
            )
            os.write(fd, b"\x1b[200~" + MARKER + b"\x1b[201~")
            read("••••".encode())
            os.write(fd, b"\r")
            read()
        sent = collector.call(TOOL, request)[0]
        assert sent["state"] == "sent" and "path" not in sent
        assert not (home / "secrets" / rid).exists()
        assert collector.call(TOOL, request)[0] == sent
        card = inbox_card(request, "sent", "waiting")
        refused(enter + [rid])
        collector.call("gent_secret_accept", accept, error=True)
        other.call("gent_secret_accept", accept, error=True)
        receiver = home / "secret-receivers" / rid
        assert receiver.stat().st_mode & 0o777 == 0o600
    with closing(connect(sessions[1])) as resumed:
        installed, result = resumed.call("gent_secret_accept", accept)
        assert installed["state"] == "installed" and installed["acknowledged"]
        assert installed["message_id"] == sent["message_id"]
        assert inbox_card(request, "sent", "acknowledged") == card
        assert "AGE-SECRET-KEY" not in receiver.read_text()
        assert MARKER not in json.dumps(result).encode()
        path = Path(installed["path"])
        assert path.read_bytes() == MARKER and path.stat().st_mode & 0o777 == 0o600
        path.unlink()
        assert resumed.call("gent_secret_accept", accept)[0] == installed
        assert not path.exists()
        resumed.call("gent_secret_prepare", prepare, error=True)


def private_viewer(base, home, connect, client, source, inbox_card):
    """The private Desktop owner endpoint is separate from MCP and Inbox history."""
    tool = "gent_secret_show"
    args = dict(secret_id=source, request_id=client.request_id(), purpose="Staging viewer")
    for invalid in (dict(args, path="file"), dict(args, value="dummy"), dict(args, secret_id=client.request_id())):
        client.call(tool, invalid, error=True)
    with closing(connect(str(uuid.uuid4()))) as other:
        other.call("gent_register", {"provider": "quip", "name": "viewer-other"})
        other.call(tool, args, error=True)

    def status():
        state, result = client.call(tool, args)
        assert MARKER not in json.dumps(result).encode()
        assert not {"path", "public_key", "armor"}.intersection(state)
        return state

    def supply(pipe_input):
        argv = [*base, "--json", "secret", "offer", args["request_id"]]
        original = home / "secrets" / source

        def feed(*extra, data=None, ok=False):
            result = subprocess.run(argv + list(extra), input=data, capture_output=True, timeout=12)
            assert MARKER not in result.stdout + result.stderr
            assert (result.returncode == 0) == ok
            if ok:
                assert json.loads(result.stdout) == dict(state="accepted", request_id=args["request_id"])

        if pipe_input:
            for bad in (b"", b"\0", b"x" * 32769, b"\xff"):
                feed(data=bad)
            feed(data=MARKER, ok=True)
        else:
            link = home / "temporary-link"
            link.symlink_to(original)
            feed("--input", link)
            link.unlink()
            feed("--input", original, ok=True)
        feed(data=MARKER)
        assert original.read_bytes() == MARKER

    def roundtrip(kind):
        nonlocal args
        if kind != "managed":
            args = dict(pipe=True, request_id=client.request_id(), purpose="Local source")
            client.call(tool, dict(args, secret_id=source), error=True)
        offered = status()
        assert offered["created"]
        if kind != "managed":
            assert offered["state"] == "awaiting_source" and not offered["inbox_published"]
            assert offered["command"] == "gent secret offer " + args["request_id"]
            assert status()["state"] == "awaiting_source"
            supply(kind == "pipe")
            offered = status()
        deadline = time.monotonic() + 10
        while offered["state"] in ("starting", "awaiting_source") and time.monotonic() < deadline:
            time.sleep(.1)
            offered = status()
        assert offered["state"] == "pending" and offered["inbox_published"]
        assert not status()["created"]
        client.call(tool, dict(args, purpose="Changed"), error=True)
        mid = inbox_card(args, "pending")
        with tempfile.TemporaryDirectory(dir=home.parent) as tmp:
            root = Path(tmp)
            key, envelope, result = root / "test.key", root / "test.age", root / "opened"
            public = json.loads(subprocess.check_output([*base, "--json", "secret", "keygen", "--identity", key]))["recipient"]

            def view():
                action = dict(action="view", id=mid, public_key=public)
                body = dict(role="owner", credential=(home / "owner.key").read_text().strip(),
                            action=dict(op="secret_entry", action=action))
                with socket.socket(socket.AF_UNIX) as sock:
                    sock.settimeout(5)
                    sock.connect(str(home / "daemon.sock"))
                    sock.sendall(json.dumps(body).encode() + b"\n")
                    with sock.makefile("rb") as response:
                        packet = json.loads(response.readline(100000))
                assert packet["status"] == "ok"
                return (packet["data"] or {}).get("armor")

            deadline = time.monotonic() + 10
            while not (armor := view()):
                assert time.monotonic() < deadline, "missing encrypted reply"
                time.sleep(.1)
            envelope.write_text(armor)
            subprocess.run([*base, "secret", "open", "--identity", key, "--input", envelope, "--out", result],
                           check=True, capture_output=True)
            assert result.read_bytes() == MARKER
            assert view() == armor
            assert inbox_card(args, "installed") == mid
            assert status()["state"] == "offered"

    for kind in ("managed", "pipe", "file"):
        roundtrip(kind)
    assert not list(home.glob(".peek-*"))

    # A declined destination never causes a fallback to an ordinary terminal.
    shell = dict(action="secret_receive", request_id=client.request_id(), purpose="Test pipe",
                 node="no-such-node", command=["/bin/false"], destination="desktop")
    for invalid in (dict(shell, command=["false"]), dict(shell, destination="text"), dict(shell, text="x")):
        client.call("gent_shell", invalid, error=True)
    assert client.call("gent_shell", shell)[0]["created"]
    denied = client.call("gent_shell", shell)[0]
    assert not denied["created"] and denied["state"] == "failed" and denied["last_stage"] == "shell_access"
    client.call("gent_shell", dict(shell, destination="chat"), error=True)
    client.call("gent_shell", dict(shell, request_id=args["request_id"]), error=True)
    print("PASS: private Desktop reply, native MCP isolation, binding and status-only retries")


def exercise(base, home):
    session = str(uuid.uuid4())

    def connect(chat=session):
        return Client(
            [
                "env",
                "QUIP_MCP_SCOPE=chat",
                "QUIP_SESSION_ID=" + chat,
                f"QUIP_HOME={home}",
                f"QUIP_CONFIG_HOME={home}",
                *base,
                "mcp",
                "serve",
                "--host",
                "quip",
            ],
            client_name="quip",
        )

    def inbox_card(req, state, receipt=None):
        messages = json.loads(subprocess.check_output([*base, "--json", "inbox", "list"]))["messages"]
        card, = [m for m in messages if m.get("secret_entry", {}).get("request_id") == req["request_id"]]
        assert card["secret_entry"]["state"] == state and card["chat_tag"]
        assert card["secret_entry"].get("receipt") == receipt
        assert MARKER not in json.dumps(card).encode()
        assert all(k not in card["secret_entry"] for k in ("path", "armor", "public_key"))
        assert card["needs_input"] == (state == "pending")
        if state in ("sent", "installed"):
            assert "••••••••" in card["text"] and card["read"]
        return card["id"]

    enter = base + ["secret", "enter"]
    with closing(connect()) as client:
        info = client.call("gent_register", {"provider": "quip", "name": "fixture"})[0]
        args = {"request_id": client.request_id(), "purpose": "Test API key"}
        for invalid in [
            dict(args, value="dummy"),
            dict(args, inbox_only=1),
            dict(args, message=None),
            dict(args, message="  "),
            dict(args, message="bad\u202e"),
            dict(args, message="a" * 1025),
            dict(args, url=None),
            dict(args, url="http://fixture.example/"),
            dict(args, url="https://user@fixture.example/"),
            dict(args, url="https://fixture.example/ with spaces"),
            dict(args, url="https://fixture.example/" + "a" * 4096),
            dict(args, url="https:///fixture.example/"),
            dict(args, url="file:///test"),
            dict(args, purpose="bad\nlabel"),
            dict(args, request_id=str(uuid.uuid4())),
            dict(args, request_id="00000000-0000-7000-8000-000000000001"),
        ]:
            client.call(TOOL, invalid, error=True)
        req = client.call(TOOL, args)[0]
        assert req["state"] == "pending" and req["version"] == 1 and req["created"]
        pending = inbox_card(args, "pending")
        assert not client.call("gent_user_context")[0]["enrolled"]
        assert "fallback_reason" not in req
        assert (
            req["chat_id"] == info["agent"]["id"]
            and req["node_id"] == info["agent"]["node_id"]
        )
        assert req["registration_generation"] == info["registration_generation"]
        assert req["command"] == "gent secret enter " + args["request_id"]
        assert "path" not in req and "message_id" not in req
        client.call(TOOL, dict(args, purpose="changed"), error=True)
        client.call(TOOL, dict(args, request_id=client.request_id()), error=True)
        with closing(connect(str(uuid.uuid4()))) as other:
            other.call("gent_register", {"provider": "quip", "name": "second-chat"})
            other.call(TOOL, args, error=True)
            second = dict(args, request_id=other.request_id(), purpose="Second purpose")
            other.call(TOOL, second)
            with terminal(enter) as (fd, read, menu):
                read(b"Request (1")
                assert not termios.tcgetattr(fd)[3] & termios.ECHO
                assert all(
                    label in menu
                    for label in (
                        b"second-chat",
                        b"Second purpose",
                        b"fixture",
                        b"Test API key",
                    )
                )
                choice = (
                    b"1\r"
                    if menu.index(b"Second purpose") < menu.index(b"Test API key")
                    else b"2\r"
                )
                os.write(fd, b"9\r")
                read(b"Choose a listed request")
                os.write(fd, b"\x1b")
                read()
                assert b"Private terminal entry" not in menu
            assert client.call(TOOL, args)[0]["state"] == "pending"
            assert other.call(TOOL, second)[0]["state"] == "pending"
            # A stale picker must neither lock out other terminals nor retarget
            # a choice when its request has already been claimed.
            with terminal(enter) as (stale_fd, stale_read, stale_menu):
                stale_read(b"Request (1")
                with terminal(enter) as (fd, read, menu):
                    read(b"Request (1")
                    os.write(fd, choice)
                    read(b"Paste or type")
                    assert b"Second purpose" in menu.split(b"Private terminal entry")[1]
                    os.write(stale_fd, choice)
                    stale_read()
                    assert b"Private terminal entry" not in stale_menu
                    os.write(fd, MARKER + b"\x03")
                    read()
            assert other.call(TOOL, second)[0]["state"] == "cancelled"
            inbox_card(second, "cancelled")
            refused(enter + [second["request_id"]])

    with closing(connect()) as client:
        assert client.call(TOOL, args)[0] == dict(req, created=False)
        command = enter + [
            args["request_id"],
            "--expect-chat",
            req["chat_id"],
            "--expect-generation",
            str(req["registration_generation"]),
            "--expect-node",
            req["node_id"],
        ]
        assert subprocess.run(
            command, input=MARKER, check=False, capture_output=True, timeout=5
        ).returncode
        for flag in ("--expect-node", "--expect-generation", "--expect-chat"):
            bad = command.copy()
            bad[bad.index(flag) + 1] = "999"
            refused(bad)
        with terminal(command) as (fd, read, screen):
            read(b"Paste or type")
            assert b"Test API key" in screen and b"fixture" in screen
            assert not termios.tcgetattr(fd)[3] & termios.ECHO
            refused(command)
            os.write(fd, b"\x1b[200~" + MARKER + b"\r\x1b[201~")
            read(b"Invalid input")
            os.write(fd, b"\x15\x1b[200~" + MARKER + b"\x1b[201~")
            read("••••".encode())
            assert not list((home / "secrets").iterdir())
            os.write(fd, b"\r")
            read()
        done, result = client.call(TOOL, args)
        assert done["state"] == "installed" and done["message_id"]
        assert inbox_card(args, "installed") == pending
        assert not (home / "secret-entry-keys" / args["request_id"]).exists()
        assert MARKER not in json.dumps(result).encode() and "BEGIN AGE" not in str(
            result
        )
        assert client.call(TOOL, args)[0] == done
        refused(command)
        path = Path(done["path"])
        assert path == home / "secrets" / args["request_id"]
        assert path.read_bytes() == MARKER and path.stat().st_mode & 0o777 == 0o600
        assert not client.call("gent_inbox")[0]
        private_viewer(base, home, connect, client, args["request_id"], inbox_card)
        path.unlink()
        assert client.call(TOOL, args)[0] == done and not path.exists()
        # Simulate the original v1 connector's private record without a
        # Desktop publisher or a subsequent MCP poll. A changed registration
        # and a request bound to richer instructions must never be adopted.
        folder = home / "secret-requests"
        original = json.loads((folder / args["request_id"]).read_text())

        def legacy(inline=False, **changes):
            rid = client.request_id()
            seconds = (uuid.UUID(rid).int >> 80) // 1000
            record = dict(original, request_id=rid, expires_at=seconds + 300,
                          state="pending", message_id=None, **changes)
            if inline:
                (folder / (rid + ".prompt")).write_bytes(bytes(32))
            stage = folder / "fixture"
            stage.write_text(json.dumps(record))
            stage.chmod(0o600)
            stage.rename(folder / rid)
            return rid

        stale = legacy(registration_generation=info["registration_generation"] + 1)
        rich = legacy(inline=True)
        rid = legacy()
        deadline = time.monotonic() + 8
        while True:
            messages = json.loads(subprocess.check_output([*base, "--json", "inbox", "list"]))["messages"]
            ids = [m["secret_entry"]["request_id"] for m in messages if m.get("secret_entry")]
            assert stale not in ids and rich not in ids
            if rid in ids:
                break
            assert time.monotonic() < deadline, "legacy publication missing"
            time.sleep(0.1)
        request = dict(args, request_id=rid)
        legacy_card = inbox_card(request, "pending")
        assert client.call(TOOL, request)[0]["created"] is False
        with terminal(enter + [rid]) as (fd, read, _):
            read(b"Paste or type")
            os.write(fd, b"\x03")
            read()
        assert inbox_card(request, "cancelled") == legacy_card
        assert not (home / "secret-entry-keys" / rid).exists()
        for item in (stale, rich, rich + ".prompt"):
            (folder / item).unlink()
        # A closed terminal cannot transfer or reclaim the same request.
        abandoned = dict(args, request_id=client.request_id())
        client.call(TOOL, abandoned)
        with terminal(enter) as (fd, read, _):
            read(b"Paste or type")
            os.write(fd, MARKER)
            read("••••".encode())
        refused(enter + [abandoned["request_id"]])
        assert not list((home / "secrets").iterdir())
    direct(connect, home, enter, inbox_card)
    codex_fallback(base, home)
    for file in home.rglob("*"):
        if file.is_file():
            assert MARKER not in file.read_bytes(), (
                "synthetic value persisted outside output"
            )


def main():
    binary = str(Path(sys.argv[1]).resolve())
    with tempfile.TemporaryDirectory(prefix="gent-entry-") as tmp:
        home = Path(tmp).resolve() / "state"
        base = [binary, "--home", str(home)]
        subprocess.run(
            base + ["cluster", "new", "entry", "--local"],
            check=True,
            capture_output=True,
        )
        with subprocess.Popen(
            base + ["daemon", "run"], stdout=subprocess.DEVNULL
        ) as daemon:
            try:
                deadline = time.monotonic() + 10
                while subprocess.run(
                    base + ["daemon", "status"], check=False, capture_output=True
                ).returncode:
                    assert daemon.poll() is None and time.monotonic() < deadline
                    time.sleep(0.05)
                exercise(base, home)
            finally:
                daemon.terminate()
    print(
        "PASS: native secret entry, receipt, binding, reconnect, single claim, selection, masking, disconnect and direct transfer"
    )


if __name__ == "__main__":
    main()
