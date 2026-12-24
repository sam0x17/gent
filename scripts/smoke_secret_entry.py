"""Synthetic private entry through real native MCP, owner IPC and a dedicated PTY."""

import errno
import json
import os
import pty
import select
import signal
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

    enter = base + ["secret", "enter"]
    with closing(connect()) as client:
        info = client.call("gent_register", {"provider": "quip", "name": "fixture"})[0]
        args = {"request_id": client.request_id(), "purpose": "Test API key"}
        for invalid in [
            dict(args, value="dummy"),
            dict(args, purpose="bad\nlabel"),
            dict(args, request_id=str(uuid.uuid4())),
            dict(args, request_id="00000000-0000-7000-8000-000000000001"),
        ]:
            client.call(TOOL, invalid, error=True)
        req = client.call(TOOL, args)[0]
        assert req["state"] == "pending" and req["version"] == 1 and req["created"]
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
        assert MARKER not in json.dumps(result).encode() and "BEGIN AGE" not in str(
            result
        )
        assert client.call(TOOL, args)[0] == done
        refused(command)
        path = Path(done["path"])
        assert path == home / "secrets" / args["request_id"]
        assert path.read_bytes() == MARKER and path.stat().st_mode & 0o777 == 0o600
        assert not client.call("gent_inbox")[0]
        path.unlink()
        assert client.call(TOOL, args)[0] == done and not path.exists()
        # A closed terminal cannot transfer or reclaim the same request.
        abandoned = dict(args, request_id=client.request_id())
        client.call(TOOL, abandoned)
        with terminal(enter) as (fd, read, _):
            read(b"Paste or type")
            os.write(fd, MARKER)
            read("••••".encode())
        refused(enter + [abandoned["request_id"]])
        assert not list((home / "secrets").iterdir())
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
        "PASS: native secret entry, receipt, binding, reconnect, single claim, masking and disconnect"
    )


if __name__ == "__main__":
    main()
