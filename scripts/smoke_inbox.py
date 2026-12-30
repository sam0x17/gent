#!/usr/bin/env python3
"""Prove the owner and agent APIs against a disposable Gent node."""

import json
import socket
import subprocess
import sys
import tempfile
import time
from pathlib import Path

from mcp_client import Client


def run(binary, browser=None):
    with tempfile.TemporaryDirectory(prefix="gent-inbox-") as root:
        home = Path(root) / "state"
        base = [str(binary), "--home", str(home)]

        def cli(*args):
            proc = subprocess.run(base + ["--json", *args], capture_output=True, text=True)
            assert proc.returncode == 0, proc.stdout + proc.stderr
            return json.loads(proc.stdout)

        cli("cluster", "new", "proof", "--local")
        daemon = subprocess.Popen(base + ["daemon", "run"], stdout=subprocess.DEVNULL)
        clients = []

        def chat(name):
            client = Client(base + ["mcp", "serve", "--binding", str(home / "bindings" / name)])
            clients.append(client)
            return client, client.call("gent_register", {"name": name, "provider": "agents"})[0]["agent"][
                "id"
            ]

        try:
            deadline = time.monotonic() + 15
            while not (home / "daemon.sock").exists():
                assert daemon.poll() is None and time.monotonic() < deadline
                time.sleep(0.05)
            assert not cli("inbox", "profile")["saved"]
            owner = cli("inbox", "profile", "--username", "test-owner", "--display-name", "Test Owner")
            assert owner == dict(username="test-owner", display_name="Test Owner", saved=True, has_photo=False)
            assert cli("inbox", "profile") == owner
            assert cli("inbox", "profile", "--display-name", "")["display_name"] is None
            a, aid = chat("Builder")
            profile = a.call("gent_update_profile", {"icon": "git-branch", "color": "amber"})[0]
            assert profile["agent"]["id"] == aid
            b, _ = chat("QA")

            def post(client, text, fields=None, **kwargs):
                args = dict(
                    text=text,
                    question=fields is not None,
                    fields=fields or [],
                    request_id=client.request_id(),
                    **kwargs,
                )
                return client.call("gent_user_post", args)[0]

            assert not a.call("gent_user_context")[0]["enrolled"]
            create_tag = "gent_user_tag_create"
            tools = {t["name"]: t for t in a.rpc("tools/list", {})["result"]["tools"]}
            appearance = tools["gent_update_profile"]["inputSchema"]["properties"]
            assert set(appearance) == {"icon", "color"}
            for tool in ("gent_register", "gent_rename"):
                props = tools[tool]["inputSchema"]["properties"]
                assert all(props[field] == choices for field, choices in appearance.items())
            schema = tools[create_tag]["inputSchema"]
            assert schema["required"] == ["name"]
            assert set(schema["properties"]) == {"name", "description", "color"}
            assert not schema["additionalProperties"] and "gent_user_tag_delete" not in tools
            a.call(create_tag, {"name": "not-enrolled"}, error=True)
            question = [dict(id="go", label="Run tests?", kind="yes_no")]
            hidden = post(b, "Run tests?", question)
            assert hidden["held"] and not cli("inbox")["messages"]
            cli("inbox", "catch-all", "on")
            b.call(create_tag, {"name": "catch-all-only"}, error=True)
            assert cli("inbox", "list", "--pending")["messages"][0]["id"] == hidden["message_id"]
            cli("inbox", "catch-all", "off")
            b.call("gent_user_resolve", {"message_id": hidden["message_id"]})
            assert not cli("inbox", "list", "--pending")["messages"]
            cli("inbox", "tag", "Work", "--description", "Builds", "--questions", "quiet")
            cli("inbox", "chat", aid, "--tag", "Work", "--prompt", "Report progress")
            ctx = a.call("gent_user_context")[0]
            assert ctx["prompt"] == "Report progress" and ctx["tags"] == ["work"]
            b.call(create_tag, {"name": "not-my-chat", "chat": aid}, error=True)
            a.call(create_tag, {"name": "alerts", "updates": "notify"}, error=True)
            a.call(create_tag, {"name": "builder"}, error=True)
            a.call(create_tag, {"name": "bad--slug"}, error=True)
            assert a.call(create_tag, {"name": "#Incidents", "description": "Outages", "color": "orange"})[0] == {
                "name": "incidents", "created": True,
            }
            assert a.call(create_tag, {"name": "incidents", "color": "red"})[0] == {
                "name": "incidents", "created": False,
            }
            assert a.call(create_tag, {"name": "work"})[0]["created"] is False
            settings = cli("inbox", "settings")
            assert set(settings["tags"]) == {"general", "incidents", "work"}
            assert settings["tags"]["incidents"]["color"] == "orange"
            assert settings["tags"]["work"]["questions"] == "quiet"
            ctx = a.call("gent_user_context")[0]
            assert ctx["tags"] == ["work"]
            assert ctx["chat_tag"] == "builder" and ctx["available_tags"]["incidents"] == "Outages"
            # Emulate the running Desktop. A real MCP post must wake it
            # without a revision poll or any message data on the socket.
            desktop = home / "desktop.sock"
            with socket.socket(socket.AF_UNIX, socket.SOCK_DGRAM) as listener:
                listener.bind(str(desktop))
                listener.settimeout(2)
                start = time.monotonic()
                incident = post(a, "Service restored.", tags=["#incidents"])
                assert listener.recv(256) == b"inbox"
                print(f"Local MCP post and Desktop signal in {(time.monotonic() - start) * 1000:.1f} ms")
            desktop.unlink()
            update = post(a, "First build finished. See #incidents and /docs#incidents.")
            items = cli("inbox", "list", "--tag", "#incidents")["messages"]
            assert [i["id"] for i in items] == [incident["message_id"]]
            assert set(items[0]["tags"]) == {"work", "incidents"}
            assert items[0]["chat_tag"] == "builder"
            cli("inbox", "chat", aid, "--chat-tag", "build-bot", "--color", "violet")
            ctx = a.call("gent_user_context")[0]
            assert ctx["enrolled"] and not ctx["tags"] and ctx["chat_tag"] == "build-bot"
            items = cli("inbox", "list", "--tag", "#build-bot")["messages"]
            assert len(items) == 2 and all(i["name"] == "Builder" for i in items)
            assert not cli("inbox", "list", "--tag", "builder")["messages"]
            cli("inbox", "chat", aid, "--chat-tag", "builder", "--color", "cyan", "--tag", "work")
            first = post(a, "Run tests?", question)
            second = post(a, "Which build?", [], reply_to=first["message_id"])
            assert second["thread"] == first["thread"]
            assert len(a.call("gent_user_context")[0]["pending"]) == 2
            assert "pending" not in b.call("gent_user_context")[0]
            b.call("gent_user_resolve", {"message_id": second["message_id"]}, error=True)
            a.call("gent_user_resolve", {"message_id": second["message_id"]})
            assert len(a.call("gent_user_context")[0]["pending"]) == 1
            assert not cli("inbox", "list", "--pending")["messages"][0]["notify"]
            cli("inbox", "retag", second["message_id"], "--tag", "General")
            assert len(cli("inbox", "list", "--tag", "General")["messages"]) == 2
            before = cli("inbox", "settings")
            start = time.monotonic()
            handled = cli("inbox", "handle", first["message_id"])
            elapsed = (time.monotonic() - start) * 1000
            after = cli("inbox", "settings")
            assert handled["handled"] and handled["change"] == dict(
                inbox=before["inbox"], before=before["handling_revision"], after=after["handling_revision"]
            )
            assert after["handling_revision"] > before["handling_revision"]
            print(f"Local Handled CLI receipt in {elapsed:.1f} ms")
            assert not cli("inbox", "list", "--pending")["messages"]
            undo = cli("inbox", "unhandle", first["message_id"])
            assert not undo["handled"] and undo["change"]["before"] == handled["change"]["after"]
            assert not cli("inbox", "list", "--pending")["messages"][0]["read"]
            cli("inbox", "read", first["message_id"])
            assert cli("inbox", "list", "--pending")["messages"][0]["read"]
            cli("inbox", "unread", first["message_id"])
            assert not cli("inbox", "list", "--pending")["messages"][0]["read"]
            req = a.request_id()
            args = ["--request-id", req, "inbox", "reply", first["message_id"], "--answers", '{"go":false}']
            sent = cli(*args)
            assert cli(*args)["duplicate"] and sent["message_id"]
            assert "pending" not in a.call("gent_user_context")[0]
            received = a.call("gent_inbox")[0]
            assert len(received) == 1 and received[0]["text"].endswith("No")
            a.call("gent_ack", {"message_id": sent["message_id"]})
            follow = post(a, "Skipping tests.", reply_to=sent["message_id"])
            assert follow["thread"] == first["thread"]
            assert cli("inbox")["messages"][0]["notify"]
            fields = [
                dict(id="build", label="Build report", kind="file", accept=[".txt"]),
                dict(id="platforms", label="Platforms", kind="multiple", options=["Mac", "Linux"]),
                dict(id="run", label="Rerun?", kind="yes_no"),
                dict(id="target", label="Where?", kind="single", options=["Dev", "Prod"]),
                dict(id="count", label="Builders", kind="number", min=1, max=6, unit="workers"),
                dict(id="when", label="Start", kind="date_time"),
                dict(id="notes", label="Notes", kind="text"),
            ]
            form = post(a, "Choose a test plan.", fields)
            report = home / "report.txt"
            report.write_text("Test results")
            answers = dict(
                platforms=["Mac", "Linux"],
                run=False,
                target="Dev",
                count=2,
                when="2027-12-22T13:45 UTC",
                notes="Ready",
            )
            args = [
                "--request-id",
                a.request_id(),
                "inbox",
                "reply",
                form["message_id"],
                "--answers",
                json.dumps(answers),
                "--file",
                "build=" + str(report),
            ]
            cli(*args)
            assert cli(*args)["duplicate"]
            message = a.call("gent_inbox")[0][0]
            assert "2 workers" in message["text"] and "Rerun? — No" in message["text"]
            assert message["attachments"][0]["name"] == "report.txt" and str(home) not in message["text"]
            assert a.call("gent_file_status", {"file_id": message["attachments"][0]["id"]})[0]
            cli("inbox", "chat", aid, "--clear")
            cli("inbox", "reply", update["message_id"], "Tell me more")
            assert not a.call("gent_user_context")[0]["enrolled"]
            a.call(create_tag, {"name": "disconnected"}, error=True)
            if browser:
                cli("inbox", "chat", aid, "--tag", "General")
                post(
                    a,
                    "Review build files.",
                    [
                        fields[0],
                        dict(
                            id="images",
                            label="Screenshots",
                            kind="file",
                            accept=["image/png"],
                            multiple=True,
                        ),
                        fields[2],
                    ],
                )
                post(a, "Run tests?", question)
                browser(base, home, a, b)
            print("Gent Inbox CLI and MCP proof passed")
        finally:
            for c in clients:
                c.close()
            daemon.terminate()
            daemon.wait(timeout=15)


def check_browser(base, home, sender, qa):
    """Optional extended proof with playwright-core on NODE_PATH and CHROME set."""
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        port = sock.getsockname()[1]
    key = home / "inbox.key"
    server = subprocess.Popen(base + ["inbox", "serve", "--port", str(port), "--token-file", str(key)])
    try:
        deadline = time.monotonic() + 10
        while not key.is_file() or not key.stat().st_size:
            assert server.poll() is None and time.monotonic() < deadline
            time.sleep(0.05)
        script = Path(__file__).resolve().with_name("inbox_browser.mjs")
        tools = sender.rpc("tools/list", {})["result"]["tools"]
        profile = next(t for t in tools if t["name"] == "gent_update_profile")
        icons = profile["inputSchema"]["properties"]["icon"]["enum"]
        # The Chats page uses the owner directory. The Inbox picker has a
        # separate projection so new traffic cannot invalidate its controls.
        rows = json.loads(subprocess.check_output([*base, "--json", "chats"], timeout=10))
        volumes = {row["id"]: row["gent_volume"] for row in rows if "gent_volume" in row}
        subprocess.run(
            ["node", script, str(port), key, json.dumps(icons), json.dumps(volumes)],
            cwd=script.parent.parent, check=True, timeout=90,
        )
        history = json.loads(subprocess.check_output(
            [*base, "--json", "inbox", "list"], timeout=10,
        ))["messages"]
        for client in (sender, qa):
            identity = client.call("gent_identity")[0]
            own = {m["id"] for m in history if m["chat"] == identity["agent"]["id"] and not m["user"]}
            feedback = client.call("gent_user_context")[0].get("message_feedback", {})
            if client is sender:
                assert feedback["reply_expected"] is False
                assert any(item.get("reaction") == "👍" for item in feedback["items"])
            assert all(item["message_id"] in own for item in feedback.get("items", []))
            assert feedback == identity.get("user_inbox", {}).get("message_feedback", {})
        items = sender.call("gent_inbox")[0]
        assert sum(m["text"].endswith("\nNo") for m in items) == 1
        assert any(len(m.get("attachments", [])) == 2 for m in items)
        second = qa.call("gent_inbox")[0]
        for inbox in (items, second):
            broadcast, = [m for m in inbox if m["text"].endswith("Room check")]
            assert broadcast["attachments"][0]["name"] == "room.txt"
        assert sum(m["text"].endswith("Private QA check") for m in second) == 1
        assert not any("Private QA check" in m["text"] for m in items)
        assert sum(m["text"].endswith("Only for Builder") for m in items) == 1
        assert not any("Only for Builder" in m["text"] for m in second)
        direct, = [m for m in second if m["text"] == "Directory question"]
        assert direct["attachments"][0]["name"] == "direct.txt"
        assert not any("Directory question" in m["text"] for m in items)
        assert not qa.call("gent_user_context")[0]["enrolled"]
        args = {"message_id": direct["id"], "request_id": qa.request_id(), "text": "QA answer"}
        reply = qa.call("gent_reply", args)[0]
        assert qa.call("gent_reply", args)[0]["message_id"] == reply["message_id"]
        rows = json.loads(subprocess.check_output(
            [*base, "--json", "inbox", "list", "--tag", "#qa"], timeout=10,
        ))["messages"]
        answer, = [m for m in rows if m["text"] == "QA answer"]
        assert answer["thread"] == direct["id"] and answer["notify"] and answer["chat_tag"] == "qa"
        assert not qa.call("gent_user_context")[0]["enrolled"]
        # Only the next unanswered request is visible to a native chat.
        # Advance the fixture queue to verify each send, including the one
        # deleted from the owner view after its successful retry.
        assert sum(m["text"].endswith("Different chat") for m in items) == 1
        assert not any(m["text"].endswith("Different chat") for m in second)
        for text in (
            "Slow first", "Fast second", "Rejected once", "Attachment for QA",
            "Accepted before receipt", "After lost receipt",
        ):
            assert not any(m["text"] == text for m in items)
            request, = [m for m in qa.call("gent_inbox")[0] if m.get("relay")]
            assert request["text"] == text
            if text == "Attachment for QA":
                assert request["attachments"][0]["name"] == "waiting.txt"
            qa.call("gent_reply", {
                "message_id": request["id"], "request_id": qa.request_id(), "text": "Received",
            })
        rich, = [m for m in qa.call("gent_inbox")[0] if m.get("relay")]
        assert rich["text"].startswith("## Release check\n**Build finished**")
        assert [f["name"] for f in rich["attachments"]] == ["report.txt", "capture.png"]
        qa.call("gent_reply", {
            "message_id": rich["id"], "request_id": qa.request_id(), "text": "Received",
        })
        assert not any(m.get("relay") for m in qa.call("gent_inbox")[0])
        print("Native gent_reply appeared once in the unenrolled chat’s tag")
    finally:
        server.terminate()
        server.wait(timeout=5)


if __name__ == "__main__":
    run(Path(sys.argv[1]).resolve(), check_browser if "--browser" in sys.argv[2:] else None)
