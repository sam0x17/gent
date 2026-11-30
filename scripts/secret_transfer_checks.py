"""Deliver standard age armor to authorized MCP peers using disposable keys only."""

import hmac
import json
import os
from pathlib import Path
import secrets
import stat
import subprocess
import tempfile
import time


def exercise(base, sender, recipient, wrong_recipient):
    with tempfile.TemporaryDirectory(prefix="gent-secret-") as directory:
        root = Path(directory).resolve()
        canary = secrets.token_urlsafe(48).encode("ascii")

        def cli(*args, denied=False):
            process = subprocess.run([*base, "--json", "secret", *args], capture_output=True,
                                     stdin=subprocess.DEVNULL, timeout=15)
            # Never include command output in an assertion or exception.
            assert canary not in process.stdout + process.stderr
            assert b"AGE-SECRET-KEY-" not in process.stdout + process.stderr
            assert (process.returncode != 0) == denied, f"unexpected result from secret {args[0]}"
            if denied:
                assert b"wrong identity" in process.stderr
                return None
            return json.loads(process.stdout)

        key, other_key = root / "recipient.key", root / "other.key"
        public = cli("keygen", "--identity", key)["recipient"]
        assert cli("keygen", "--identity", other_key)["recipient"] != public
        source, sealed = root / "input", root / "envelope.age"
        with os.fdopen(os.open(source, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600), "wb") as f:
            f.write(canary)
        assert cli("seal", "--recipient", public, "--input", source, "--out", sealed) == {"state": "sealed"}
        armor = sealed.read_bytes()
        assert armor.startswith(b"-----BEGIN AGE ENCRYPTED FILE-----\n")
        assert canary not in armor and b"AGE-SECRET-KEY-" not in armor

        def deliver(peer, **payload):
            peer_id = peer.call("gent_identity")[0]["agent"]["id"]
            request = dict(request_id=sender.request_id(), recipient=peer_id, **payload)
            sent = sender.call("gent_send_non_blocking", request)[0]["message_id"]
            retried = sender.call("gent_send_non_blocking", request)[0]
            assert retried["duplicate"] and retried["message_id"] == sent
            deadline = time.monotonic() + 30
            while time.monotonic() < deadline:
                inbox = peer.call("gent_inbox")[0]
                if inbox:
                    assert [m["id"] for m in inbox] == [sent], "expected exactly one delivery"
                    return inbox[0]
                time.sleep(0.1)
            raise AssertionError("handoff delivery timed out")

        # The hosted connector's common denominator is an ordinary text send.
        received = deliver(recipient, text=armor.decode("ascii"))
        incoming = root / "received.age"
        incoming.write_bytes(received["text"].encode("ascii"))
        opened = root / "opened"
        assert cli("open", "--identity", key, "--input", incoming, "--out", opened) == {"state": "opened"}
        assert opened.is_file() and stat.S_IMODE(opened.stat().st_mode) == 0o600
        assert hmac.compare_digest(opened.read_bytes(), canary), "opened content differs"
        recipient.call("gent_ack", {"message_id": received["id"]})
        assert recipient.call("gent_inbox")[0] == []

        # Give the other peer legitimate access to the same bytes as a native file.
        path = Path(sender.call("gent_file_paths")[0]["import_directory"]) / "sealed.age"
        path.write_bytes(armor)
        imported = sender.call("gent_file_import", {"request_id": sender.request_id(),
                               "name": path.name, "media_type": "application/octet-stream"})[0]["file"]
        received = deliver(wrong_recipient, text="", file_ids=[imported["id"]])
        file_id = received["attachments"][0]["id"]
        deadline = time.monotonic() + 30
        while wrong_recipient.call("gent_file_status", {"file_id": file_id})[0]["state"] != "ready":
            assert time.monotonic() < deadline, "encrypted attachment did not become ready"
            time.sleep(0.1)
        exported = Path(wrong_recipient.call("gent_file_export", {"file_id": file_id})[0]["path"])
        assert exported.read_bytes() == armor
        rejected = root / "rejected"
        cli("open", "--identity", other_key, "--input", exported, "--out", rejected, denied=True)
        assert not rejected.exists()
        wrong_recipient.call("gent_ack", {"message_id": received["id"]})
        assert wrong_recipient.call("gent_inbox")[0] == []
