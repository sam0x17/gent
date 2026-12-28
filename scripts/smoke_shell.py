"""Exercise foreground Gent Shell input against a disposable daemon socket."""

import fcntl
import json
import os
import pty
import select
import signal
import socket
import struct
import subprocess
import sys
import tempfile
import termios
import time
from pathlib import Path


def foreground():
    os.setsid()
    fcntl.ioctl(0, termios.TIOCSCTTY, 0)


def resize(master, rows, cols):
    fcntl.ioctl(master, termios.TIOCSWINSZ, struct.pack("HHHH", rows, cols, 0, 0))


def receive(terminal, expected):
    output = b""
    deadline = time.monotonic() + 5
    while expected not in output:
        remaining = deadline - time.monotonic()
        assert remaining > 0 and select.select([terminal], [], [], remaining)[0], output
        output += os.read(terminal, 4096)
    return output


def nonblocking(fd):
    return fcntl.fcntl(fd, fcntl.F_GETFL) & os.O_NONBLOCK


def run_child(argv):
    # Keep the controlling session alive until after restoration is checked.
    # macOS revokes the terminal when its session leader exits.
    original = termios.tcgetattr(0)
    flags = nonblocking(0)
    subprocess.run(argv, check=True, timeout=15)
    assert termios.tcgetattr(0) == original
    assert nonblocking(0) == flags


def session(binary, home, listener, master, slave):
    resize(master, 24, 80)
    flags = nonblocking(slave)
    proc = subprocess.Popen(
        [sys.executable, __file__, "--child", binary, "--home", home, "shell", "--no-agent", "fixture"],
        stdin=slave, stdout=slave, stderr=slave, preexec_fn=foreground,
    )
    try:
        peer, _ = listener.accept()
        with peer:
            peer.settimeout(5)
            with peer.makefile("rb") as source:
                line = source.readline(4096)
                assert line.startswith(b"gent-tunnel/1 ")
                request = json.loads(line.split(b" ", 1)[1])
                assert request["action"] == {"op": "open", "rows": 24, "cols": 80}
                peer.sendall(b'{"status":"ok","data":{"route":{"path":"fixture"}}}\n')
                assert source.read(1) == b"\x01"
                # The connection banner alone is insufficient. On macOS the
                # first asynchronous read on /dev/tty used to fail with EINVAL.
                peer.sendall(b"\x00\x06ready>")
                assert b"Gent Shell" in receive(master, b"ready>")
                assert not termios.tcgetattr(slave)[3] & (termios.ECHO | termios.ICANON)
                assert nonblocking(slave) == flags
                os.write(master, b"x")
                assert source.read(3) == b"\x00\x01x"
                resize(master, 31, 97)
                assert source.read(6) == struct.pack(">HHH", 0, 31, 97)
                peer.sendall(b"\x00\x02ok" + bytes(6))
                receive(master, b"ok")
                assert proc.wait(timeout=5) == 0
    finally:
        if proc.poll() is None:
            os.killpg(proc.pid, signal.SIGKILL)
            proc.wait()


def main(binary):
    with tempfile.TemporaryDirectory(prefix="gent-tty-") as home:
        (Path(home) / "owner.key").write_text("a" * 64)
        (Path(home) / "owner.key").chmod(0o600)
        with socket.socket(socket.AF_UNIX) as listener:
            listener.bind(str(Path(home) / "daemon.sock"))
            listener.listen(1)
            listener.settimeout(5)
            for retired in (["tunnel"], ["permission", "tunnel"]):
                result = subprocess.run(
                    [binary, "--home", home, *retired, "--help"], capture_output=True
                )
                assert result.returncode == 2, retired
            master, slave = pty.openpty()
            try:
                session(binary, home, listener, master, slave)
            finally:
                os.close(master)
                os.close(slave)
    print("Gent Shell foreground input, output, resize and terminal restoration passed")


if __name__ == "__main__":
    if sys.argv[1] == "--child":
        run_child(sys.argv[2:])
    else:
        main(sys.argv[1])
