"""A native MCP request answered in the real Desktop window with synthetic input."""
from contextlib import closing
import json
from pathlib import Path
import subprocess
import uuid

import pyatspi

from desktop_webkit_fixture import click, find, pointer_click, wait_for
from mcp_client import Client


def exercise_private_entry(process, cli, home, env):
    command = ["env", "QUIP_MCP_SCOPE=chat", f"QUIP_SESSION_ID={uuid.uuid4()}",
               f"QUIP_HOME={home}", f"QUIP_CONFIG_HOME={home}", *cli, "mcp", "serve", "--host", "quip"]

    def prompt():
        wait_for(process, lambda: find(None, args["message"], showing=False), "signed instructions")
        wait_for(process, lambda: find(pyatspi.ROLE_LINK, "fixture.example", showing=False), "reviewable HTTPS link")
        field = wait_for(process, lambda: find(pyatspi.ROLE_PASSWORD_TEXT, "Private value"), "masked entry")
        assert field.queryComponent().grabFocus()
        # WebKit can expose the placeholder through AT-SPI on an empty field.
        assert field.queryText().getText(0, -1) in ("", "Private value")
        return field

    def card():
        data = subprocess.check_output([*cli, "--json", "inbox", "list"], env=env, timeout=15)
        assert args["url"].encode() not in data and args["message"].encode() not in data
        entry, = [m for m in json.loads(data)["messages"] if m.get("secret_entry")]
        assert entry["secret_entry"]["request_id"] == args["request_id"]
        return entry

    with closing(Client(command, client_name="quip")) as client:
        client.call("gent_register", {"name": "Private fixture", "provider": "quip"})
        args = dict(request_id=client.request_id(), purpose="Disposable fixture", inbox_only=True,
                    message="Review the staging service before continuing.",
                    url="https://fixture.example/review?site=test&mode=preview")
        requested = client.call("gent_secret_request", args)[0]
        assert requested["state"] == "pending" and requested["inbox_published"]
        first = card()
        assert first["needs_input"] and first["chat_tag"]
        assert not client.call("gent_user_context")[0]["enrolled"]
        field = prompt()
        subprocess.run(["xdotool", "type", "discard"], check=True)
        wait_for(process, lambda: field.queryText().characterCount == 7, "discardable input")
        click(process, pyatspi.ROLE_PUSH_BUTTON, "Clear", exact=True)
        wait_for(process, lambda: field.queryText().getText(0, -1) in ("", "Private value"), "cleared entry")
        field = prompt()
        sample = "fixture" + uuid.uuid4().hex[:12]
        subprocess.run(["xdotool", "type", sample], check=True)
        wait_for(process, lambda: field.queryText().characterCount == len(sample), "masked input")
        assert sample not in field.queryText().getText(0, -1)
        # Use a physical mouse press. Accessibility activation skips focus transfer.
        submit = wait_for(process, lambda: find(pyatspi.ROLE_PUSH_BUTTON, "Send secret", exact=True),
                          "Send secret button")
        pointer_click(submit)
        wait_for(process, lambda: not find(pyatspi.ROLE_PASSWORD_TEXT, "Private value"),
                 "private input closed")
        wait_for(process, lambda: find(None, "•••••••• · Received by " + requested["node_name"], showing=False),
                 "masked destination receipt")
        status, result = client.call("gent_secret_request", args)
        assert status["state"] == "installed" and sample not in json.dumps(result)
        path = Path(status["path"])
        assert path == home / "secrets" / args["request_id"]
        assert path.stat().st_mode & 0o777 == 0o600 and path.read_text() == sample
        final = card()
        assert first["id"] == final["id"] and not final["needs_input"] and final["read"]
        assert sample not in json.dumps(final) and not client.call("gent_inbox")[0]
        show = dict(secret_id=args["request_id"], request_id=client.request_id(), purpose="View fixture")
        reply, result = client.call("gent_secret_show", show)
        assert reply["created"] and sample not in json.dumps(result)
        click(process, pyatspi.ROLE_PUSH_BUTTON, "Reveal", exact=True, scroll=True)
        def displayed():
            text = find(None, "Revealed secret", exact=True)
            return text and "Text" in text.get_interfaces() and text.queryText().getText(0, -1) == sample
        wait_for(process, displayed, "native private viewer opened on the selected Desktop")
        path.unlink()
        click(process, pyatspi.ROLE_PUSH_BUTTON, "Hide", exact=True)
        wait_for(process, lambda: not displayed(), "private viewer masked again")
        click(process, pyatspi.ROLE_PUSH_BUTTON, "Done", exact=True)
        status, result = client.call("gent_secret_show", show)
        assert status["state"] == "offered" and not status["created"] and sample not in json.dumps(result)
        data = subprocess.check_output([*cli, "--json", "inbox", "list"], env=env, timeout=15)
        assert sample.encode() not in data and b"AGE ENCRYPTED" not in data
        print("PASS inline Desktop entry, clearing, file delivery and masked Inbox history", flush=True)
