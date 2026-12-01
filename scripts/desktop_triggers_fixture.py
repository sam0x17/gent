"""Run the compiled presenter against scripted supervisor replies in a disposable Xvfb session."""
import json
import os
from pathlib import Path
import queue
import subprocess
import sys
import tempfile
import threading

import pyatspi
from desktop_webkit_fixture import click, find, wait_for


def exercise(process):
    local, remote, agent = [f"00000000-0000-4000-8000-{n:012d}" for n in (1, 2, 3)]
    machines = [{"id": local, "name": "Laptop", "status": "local"},
                {"id": remote, "name": "Worker", "status": "unknown"}]
    chat = {"id": agent, "name": "Reviewer", "provider": "codex", "supports_new_chat": True}
    other = {"id": "other", "name": "Generic MCP", "provider": "custom", "supports_new_chat": False}
    calls = queue.Queue()

    def collect():
        for line in process.stdout:
            if line.startswith("{"):
                message = json.loads(line)
                if message.get("op") in ("triggers", "set_wake_trigger", "remove_wake_trigger"):
                    calls.put(message)
    threading.Thread(target=collect, daemon=True).start()

    def expect(wanted):
        received = calls.get(timeout=8)
        assert received == wanted, (received, wanted)

    def reply(node, **fields):
        process.stdin.write(json.dumps({"page": "triggers", "machines": machines, "node": node, **fields}) + "\n")
        process.stdin.flush()

    def control(role, name):
        exact = role not in (pyatspi.ROLE_COMBO_BOX, pyatspi.ROLE_ENTRY)
        return wait_for(process, lambda: find(role, name, exact=exact, showing=False), name, timeout=8)

    def button(name):
        click(process, pyatspi.ROLE_PUSH_BUTTON, name, exact=True, scroll=True)

    def select(name, key):
        item = control(pyatspi.ROLE_COMBO_BOX, name)
        item.queryComponent().scrollTo(pyatspi.SCROLL_ANYWHERE)
        assert item.queryComponent().grabFocus()
        subprocess.run(["xdotool", "key", key], check=True)

    def type_text(label, text):
        entry = control(pyatspi.ROLE_ENTRY, label)
        entry.queryComponent().scrollTo(pyatspi.SCROLL_ANYWHERE)
        assert entry.queryComponent().grabFocus()
        subprocess.run(["xdotool", "key", "ctrl+a"], check=True)
        subprocess.run(["xdotool", "type", text], check=True)
        wait_for(process, lambda: entry.queryText().getText(0, -1) == text, label + " contents", timeout=5)

    click(process, pyatspi.ROLE_PAGE_TAB, "Triggers", exact=True)
    expect({"op": "triggers", "node": None})
    reply(local, jobs=[], chats=[])
    control(pyatspi.ROLE_PARAGRAPH, "No triggers on this machine.")
    assert not control(pyatspi.ROLE_PUSH_BUTTON, "Create trigger").getState().contains(pyatspi.STATE_ENABLED)
    select("Machine", "End")
    expect({"op": "triggers", "node": remote})
    reply(remote, error="Trigger host offline.")
    control(None, "Trigger host offline.")
    assert not find(None, "No triggers on this machine.", exact=True)
    button("Refresh current page")
    expect({"op": "triggers", "node": remote})
    reply(remote, chats=[other, chat], jobs=[])
    button("Create trigger")
    type_text("Trigger name", "weekly-review")
    select("Cadence", "Down")
    type_text("Cron expression", "@weekly")
    type_text("IANA time zone", "Europe/Paris")
    select("Action", "End")
    owner = control(pyatspi.ROLE_COMBO_BOX, "Owner chat")
    assert "Select an owner chat" in owner.name
    select("Owner chat", "End")
    type_text("Prompt", "Review the latest run.")
    type_text("Context for the fresh chat (optional)", "Use the weekly report.")
    button("Save trigger")
    command = {"op": "set_wake_trigger", "node": remote, "agent": agent, "name": "weekly-review",
               "prompt": "Review the latest run.", "schedule": {"kind": "cron", "expression": "@weekly",
               "timezone": "Europe/Paris"}, "action": {"kind": "new_chat", "context": "Use the weekly report."}}
    expect(command)
    job = {k: v for k, v in command.items() if k not in ("op", "node")}
    job.update(chat=chat["name"], provider=chat["provider"], next_run_at=1893456000, retry_at=None,
               last_message_id=None, last_run={"id": "occurrence", "scheduled_at": 1893250000,
               "state": "started", "child_id": "fixture-child", "error": None})
    reply(remote, jobs=[job], chats=[chat], notice="Trigger saved.")
    control(None, "Child chat fixture-child")
    control(None, "Cadence @weekly · Europe/Paris")
    wait_for(process, lambda: find(None, "Started · scheduled", showing=False), "accepted run")
    button("Edit")
    assert not control(pyatspi.ROLE_COMBO_BOX, "Owner chat").getState().contains(pyatspi.STATE_ENABLED)
    select("Cadence", "End")
    type_text("Run at (ISO 8601 with time zone)", "2030-06-01T08:00:00Z")
    select("Action", "Home")
    button("Save trigger")
    command.update(action={"kind": "wake_chat"}, schedule={"kind": "once", "at": "2030-06-01T08:00:00Z"})
    expect(command)
    reply(remote, jobs=[job], chats=[chat], operation_error="Rejected by the host.")
    control(None, "Rejected by the host.")
    assert control(pyatspi.ROLE_ENTRY, "Run at (ISO 8601 with time zone)").queryText().getText(0, -1) == command["schedule"]["at"]
    button("Save trigger")
    expect(command)
    job.update(schedule=command["schedule"], action=command["action"], last_run=None, last_message_id="fixture-message")
    reply(remote, jobs=[job], chats=[chat], notice="Trigger saved.")
    control(None, "Last scheduled message fixture-message")
    button("Remove")
    control(pyatspi.ROLE_DIALOG, "Remove trigger")
    assert find(None, "a child launch already claimed can still start", showing=False)
    button("Cancel")
    button("Remove")
    dialog = control(pyatspi.ROLE_DIALOG, "Remove trigger")
    confirmation = find(pyatspi.ROLE_PUSH_BUTTON, "Remove", exact=True, root=dialog)
    assert confirmation.queryAction().doAction(0)
    expect({"op": "remove_wake_trigger", "node": remote, "agent": agent, "name": "weekly-review"})
    reply(remote, jobs=[], chats=[chat], notice="Trigger removed.")
    control(None, "Trigger removed.")
    control(None, "No triggers on this machine.")
    # A historical service-owned job remains visible and removable without
    # offering that service as a new owner or claiming it can launch a child.
    button("Refresh current page")
    expect({"op": "triggers", "node": remote})
    job.update(agent="service", chat="Gent Scheduler", provider="scheduler", name="legacy",
               last_run={"id": "unconfirmed", "scheduled_at": 1893250000, "state": "claimed",
                         "child_id": None, "error": None})
    reply(remote, jobs=[job], chats=[other])
    control(pyatspi.ROLE_HEADING, "legacy")
    wait_for(process, lambda: find(None, "Claimed · launch unconfirmed", showing=False), "claimed launch")
    assert not find(pyatspi.ROLE_PUSH_BUTTON, "Edit", exact=True, showing=False)
    control(pyatspi.ROLE_PUSH_BUTTON, "Remove")
    button("Create trigger")
    select("Action", "End")
    assert "Wake existing chat" in control(pyatspi.ROLE_COMBO_BOX, "Action").name
    assert "Generic MCP" in control(pyatspi.ROLE_COMBO_BOX, "Owner chat").name
    control(None, "Fresh chats support Codex and Claude Code. The owner needs a managed binding on this machine when the trigger runs.")
    button("Cancel")
    assert calls.empty()


if __name__ == "__main__":
    binary, icon = (Path(arg).resolve(strict=True) for arg in sys.argv[1:])
    with tempfile.TemporaryDirectory() as home:
        env = dict(os.environ, HOME=home, XDG_CONFIG_HOME=home + "/config",
                   XDG_CACHE_HOME=home + "/cache", XDG_DATA_HOME=home + "/data")
        with subprocess.Popen([binary, icon, "window"], env=env, text=True, stdin=subprocess.PIPE,
                              stdout=subprocess.PIPE) as presenter:
            try:
                exercise(presenter)
            finally:
                presenter.stdin.close()
                try:
                    presenter.wait(timeout=8)
                except subprocess.TimeoutExpired:
                    presenter.kill()
            assert presenter.returncode == 0
