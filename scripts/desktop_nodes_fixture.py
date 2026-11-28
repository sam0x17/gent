"""Pair disposable local fixtures over stdio, including a hosted node."""
from pathlib import Path
import json
import socket
import subprocess
import uuid


def enroll_fixture_nodes(binary, home, created, env):
    """Enroll two peers over local stdio and activate a signed host mapping for one."""
    shim = Path(env["HOME"]) / "pairing"
    shim.mkdir()
    ssh = shim / "ssh"
    ssh.write_text('#!/bin/sh\nexec "$FIXTURE_GENT" --home "$FIXTURE_OWNER" cluster pairing-serve\n')
    ssh.chmod(0o700)
    def join(child):
        joined = subprocess.run(
            [binary, "--home", child, "--json", "cluster", "join", created["cluster"]["id"],
             "--via", "fixture", "--name", "fixture-" + child.name],
            env=dict(env, PATH=f'{shim}:{env["PATH"]}', FIXTURE_GENT=str(binary),
                     FIXTURE_OWNER=str(home)), stdout=subprocess.PIPE, check=True, timeout=30)
        return json.loads(joined.stdout)["node"]

    remote = join(home.parent / "remote")
    child = home.parent / "web"
    node = join(child)
    parent = created["node"]

    def owner(action):
        body = {"role": "owner", "credential": (home / "owner.key").read_text().strip(), "action": action}
        with socket.socket(socket.AF_UNIX) as sock:
            sock.settimeout(15)
            sock.connect(str(home / "daemon.sock"))
            sock.sendall(json.dumps(body).encode() + b"\n")
            with sock.makefile("rb") as response:
                result = json.loads(response.readline())
        assert result["status"] == "ok", result
        return result["data"]

    prepared = owner({"op": "prepare_hosted_node", "node_id": node["id"], "home": str(child)})
    assert prepared["prepared"] and prepared["hosted_by"] == parent["id"], prepared
    signed = owner({"op": "configure", "request_id": str(uuid.uuid4()), "edit": {
        "op": "host_node", "node_id": node["id"], "parent": parent["id"]}})
    assert signed["applied"], signed
    return remote, node
