#!/usr/bin/env python3
"""Disposable Gent and Quip migration. Use the test-entitlements build.
No inference, production profiles, live SSH, service registration or credential copying.
"""

import json
import re
import shutil
import subprocess as sp
import sys
import tempfile
import time
from contextlib import ExitStack
from pathlib import Path

from mcp_client import Client

b = Path(sys.argv[1]).resolve()
q = Path(shutil.which("quip")).resolve()


def proof(root, stack):
    src = root / "one"
    dst = root / "two"
    project = src / "project with space"
    dest = dst / "copy ' project"
    other = src / "skip"
    shim = root / "bin"
    for folder in [src, dst, project, other, shim, project / ".git", project / "empty"]:
        folder.mkdir(mode=0o700)
    (project / "dirty").write_text("changes")
    (project / "link").symlink_to("dirty")
    (project / ".git" / "example").write_text("git")
    (shim / "gent").symlink_to(b)
    (shim / "quip").symlink_to(q)
    ssh = shim / "ssh"
    ssh.write_text("""#!/usr/bin/env python3
import os,sys
from pathlib import Path
host,cmd=sys.argv[-2:]
assert host in ('one','two')
home=str(Path(__file__).parent.parent/host)
os.environ.update(HOME=home,QUIP_HOME=home+'/.quip',QUIP_CONFIG_HOME=home+'/.quip')
os.chdir(home)
if Path("drop-receipt").exists() and cmd.endswith("migration-receive"):
    import subprocess,json
    with subprocess.Popen(['/bin/sh','-c',cmd],stdout=subprocess.PIPE) as receiver:
        while True:
            header=receiver.stdout.read(4)
            if not header:break
            body=receiver.stdout.read(int.from_bytes(header,'big'))
            if "Done" in json.loads(body):
                Path("drop-receipt").unlink()
                break
            sys.stdout.buffer.write(header+body)
            sys.stdout.buffer.flush()
    sys.exit(0)
os.execl('/bin/sh','sh','-c',cmd)
""")
    ssh.chmod(0o700)

    def env(home):
        return {
            "HOME": str(home),
            "QUIP_HOME": str(home / ".quip"),
            "QUIP_CONFIG_HOME": str(home / ".quip"),
            "PATH": str(shim) + ":/usr/bin:/bin",
            "TMPDIR": str(root),
        }

    def call(home, *args, check=True):
        p = sp.run(
            list(map(str, args)),
            env=env(home),
            cwd=home,
            capture_output=True,
            text=True,
            timeout=50,
            check=False,
        )
        if not check:
            return p
        assert not p.returncode, (args[1:3], p.stderr[:700])
        return json.loads(p.stdout) if p.stdout.startswith(("{", "[")) else p.stdout

    def start(home, exe, sock):
        if exe == b:
            import tomllib

            (home / ".gent/test-entitlement").write_text(
                tomllib.loads((home / ".gent/config.toml").read_text())["node"]["id"]
            )
        err = stack.enter_context((home / (exe.name + ".err")).open("w+"))
        command = [exe, "daemon", "run"]
        if exe == q:
            # MCP status requires a configured endpoint, even without any turns.
            command.extend(
                [
                    "--endpoint",
                    "http://127.0.0.1:1/v1/chat/completions",
                    "--model",
                    "offline",
                ]
            )
        p = sp.Popen(
            command,
            cwd=home,
            env=env(home),
            stdin=sp.DEVNULL,
            stdout=sp.DEVNULL,
            stderr=err,
        )

        def stop():
            p.terminate()
            try:
                p.wait(4)
            except sp.TimeoutExpired:
                p.kill()
                p.wait()

        stack.callback(stop)
        for _ in range(250):
            if (home / sock).exists():
                return
            if p.poll() is not None:
                break
            time.sleep(0.04)
        err.seek(0)
        raise RuntimeError(err.read()[:500])

    def gent(home, *args):
        return call(home, b, "--json", *args)

    cluster = gent(src, "cluster", "new", "proof", "--local")["cluster"]["id"]
    with (src / ".gent/config.toml").open("a") as f:
        f.write(
            '\n[relay]\nendpoint = "https://127.0.0.1:1"\ncredential_file = "relay.key"\n'
        )
    r = src / ".gent/relay.key"
    r.write_text("1" * 64)
    r.chmod(0o600)
    start(src, b, ".gent/daemon.sock")
    gent(dst, "cluster", "join", cluster, "--via", "one", "--name", "two")
    start(dst, b, ".gent/daemon.sock")
    print("paired")

    def generic(home, binding):
        cli = Client(
            [
                "env",
                "-i",
                *[f"{k}={v}" for k, v in env(home).items()],
                str(b),
                "mcp",
                "serve",
                "--binding",
                str(binding),
            ]
        )
        stack.callback(cli.close)
        return cli

    # The project may have no Quip installation on either end.
    manual = generic(src, src / "manual.key")
    registered = manual.call("gent_register", {"provider": "test", "name": "manual"})[
        0
    ]["agent"]
    manual.close()
    (dst / "drop-receipt").touch()
    lost = call(
        src,
        b,
        "move",
        "manual",
        "two",
        "~/other",
        "--source-dir",
        str(other),
        check=False,
    )
    assert lost.returncode and "--resume" in lost.stderr
    manual_receipt = gent(src, "move", "manual", "two", "--resume")
    assert manual_receipt["quip_sessions"] == 0
    assert Path(manual_receipt["directory"]) == dst / "other"
    manual = generic(dst, manual_receipt["binding"])
    assert manual.call("gent_identity")[0]["agent"]["id"] == registered["id"]
    manual.close()
    print("PASS manual binding and move alias without Quip")
    for home in (src, dst):
        start(home, q, ".quip/daemon.sock")
        gent(home, "integration", "install", "quip")
        call(home, q, "mcp", "enable", "gent")
        live = gent(home, "integration", "status", "quip", "--live")["runtime"]
        assert live["inspected"] and live["mcp"]["enabled"]
    print("PASS Quip live MCP status on both nodes")

    def create(name, cwd):
        call(src, q, "session", "new", "--cwd", cwd, "--name", name)
        return next(
            r["id"]
            for r in call(src, q, "session", "list")["data"]
            if r["name"] == name
        )

    def client(home, session):
        c = Client(
            [
                "env",
                "-i",
                *[f"{k}={v}" for k, v in env(home).items()],
                f"QUIP_SESSION_ID={session}",
                "QUIP_MCP_SCOPE=chat",
                str(b),
                "mcp",
                "serve",
                "--host",
                "quip",
            ],
            client_name="quip",
        )
        stack.callback(c.close)
        return c

    a = create("builder", project)
    sibling = create("second", project)
    create("unrelated", other)
    for sid, body in [(a, "Selected conversation"), (sibling, "Second conversation")]:
        call(src, q, "session", "append", sid, body)
    c = client(src, a)
    identity = c.call(
        "gent_register", {"provider": "quip", "name": "builder", "icon": "monitor"}
    )[0]["agent"]
    c2 = client(src, sibling)
    id2 = c2.call("gent_register", {"provider": "quip", "name": "second"})[0]["agent"][
        "id"
    ]
    c.close()
    print("registered", identity["name"])
    cmd = ["migrate", identity["name"], "two", str(dest)]
    report = gent(src, *cmd, "--dry-run")
    assert report["quip_sessions"] == 2 and not dest.exists(), report
    dest.mkdir()
    (dest / "marker").write_text("untouched")
    conflict = call(src, b, *cmd, check=False)
    assert (
        conflict.returncode
        and "already exists" in conflict.stderr
        and (dest / "marker").read_text() == "untouched"
    ), conflict.stderr
    (dest / "marker").unlink()
    dest.rmdir()
    print("dry-run and collision passed")
    # Lose the acknowledgement after activation. Resume must not copy or import twice.
    (dst / "drop-receipt").touch()
    first = call(src, b, *cmd, check=False)
    transfer = re.search(r"--resume ([a-f0-9-]+)", first.stderr)
    assert first.returncode and transfer, first.stderr
    receipt = gent(src, "migrate", identity["id"], "two", "--resume", transfer.group(1))
    assert receipt["chat_id"] == identity["id"] and receipt["quip_sessions"] == 2, (
        receipt
    )
    assert (dest / "link").is_symlink() and (dest / "link").read_text() == "changes"
    assert (dest / "empty").is_dir() and (dest / ".git/example").read_text() == "git"
    sessions = call(dst, q, "session", "list")["data"]
    assert len(sessions) == 2 and all(row["cwd"] == str(dest) for row in sessions)
    histories = [
        json.dumps(call(dst, q, "session", "history", s["id"])) for s in sessions
    ]
    assert all(
        sum(text in h for h in histories) == 1
        for text in ("Selected conversation", "Second conversation")
    )
    print(
        "PASS receipt loss, resume, both conversation histories and destination directories"
    )
    found = 0
    for s in sessions:
        cc = client(dst, s["id"])
        result = cc.rpc("tools/call", {"name": "gent_identity", "arguments": {}})
        if result.get("result", {}).get("isError") or "error" in result:
            continue
        got = cc.call("gent_identity")[0]["agent"]
        assert got["id"] == identity["id"] and got["icon"] == "monitor"
        found += 1
        cc.close()
    assert found == 1 and c2.call("gent_identity")[0]["agent"]["id"] == id2
    print(
        "PASS selected conversation retained its original Gent identity, source sibling unaffected"
    )

    # This time initiate from the other node. Only its SSH helper performs the copy.
    returned = gent(
        src, "migrate", identity["id"], "one", "~/returned", "--source-ssh", "two"
    )
    assert returned["generation"] == receipt["generation"] + 1
    assert returned["quip_sessions"] == 2
    assert (src / "returned" / "dirty").read_text() == "changes"
    assert (dest / "dirty").read_text() == (project / "dirty").read_text()
    print(
        "PASS second handoff from a remote source and preservation of both original trees"
    )


with tempfile.TemporaryDirectory(prefix="gm-") as temp, ExitStack() as stack:
    proof(Path(temp), stack)
