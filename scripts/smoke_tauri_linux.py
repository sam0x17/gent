#!/usr/bin/env python3
"""Exercise the installed Linux launcher and WebKit accessibility tree in a private D-Bus session."""
from contextlib import closing, ExitStack
import argparse
import json
import os
from pathlib import Path
import secrets
import shutil
import socket
import struct
import subprocess
import tempfile
import time

import pyatspi

from desktop_board_windows_fixture import exercise_board_windows
from desktop_directory_fixture import exercise_nodes, exercise_chats
from desktop_webkit_fixture import check_restarted_tray, click, exercise_tray_dashboard, find, tray_content, visible_windows, wait_for
from desktop_nodes_fixture import enroll_fixture_nodes
from desktop_private_entry_fixture import exercise_private_entry
from desktop_tray_fixture import TrayHost
from desktop_machine_fixture import exercise as exercise_machine, exercise_progress
from desktop_tray_stall_fixture import exercise_linux as exercise_tray_stall
from mcp_client import Client


def stacked_restore(process, cli, home):
    hide = find(pyatspi.ROLE_PUSH_BUTTON, "Hide dashboard", exact=True)
    gallery = pyatspi.findAncestor(hide, lambda item: item.getRole() == pyatspi.ROLE_ARTICLE).parent

    # Board documents have separate WebKit accessibility trees that disappear on deletion.
    # Count just the gallery's direct article children, without descending into those documents.
    def cards(count):
        articles = [item for item in gallery if item.getRole() == pyatspi.ROLE_ARTICLE]
        return articles if len(articles) == count else None

    with ExitStack() as cleanup:
        for name in ("North", "South"):
            owner = Client([*cli, "mcp", "serve", "--binding", home / f"board-{name}.key"])
            cleanup.callback(owner.close)
            owner.call("gent_register", {"name":name, "provider":"generic-mcp"})
            owner.call("gent_dashboard_publish", {"expected_revision":0, "title":name, "html":f"<p>{name}</p>"})
            cleanup.callback(owner.call, "gent_dashboard_delete", {"expected_revision":1})
        first, second, last = wait_for(process, lambda: cards(3), "three board rows", timeout=45)
        hide = find(pyatspi.ROLE_PUSH_BUTTON, "Hide dashboard", root=first, exact=True, showing=False)
        update = find(pyatspi.ROLE_PUSH_BUTTON, "Request dashboard update", root=second, exact=True, showing=False)
        hide.queryComponent().scrollTo(pyatspi.SCROLL_ANYWHERE)
        assert hide.queryComponent().grabFocus()
        subprocess.run(["xdotool", "key", "Return"], check=True)
        wait_for(process, lambda: update.getState().contains(pyatspi.STATE_FOCUSED), "hide kept focus on the next board")
        summary = wait_for(process, lambda: find(None, "Restore hidden dashboards (1)", exact=True, showing=False),
                           "one hidden board")
        summary.queryComponent().scrollTo(pyatspi.SCROLL_ANYWHERE)
        board = last.queryComponent().getExtents(pyatspi.DESKTOP_COORDS)
        footer = summary.queryComponent().getExtents(pyatspi.DESKTOP_COORDS)
        assert board.y + board.height <= footer.y and abs(board.x - footer.x) <= 1
        assert summary.queryComponent().grabFocus()
        subprocess.run(["xdotool", "key", "Return", "Tab", "Return"], check=True)
        wait_for(process, lambda: cards(3), "restored board in stack")
    wait_for(process, lambda: cards(1), "removed temporary boards", timeout=45)


def restore_offline(process, home, choice_name):
    click(process, pyatspi.ROLE_PUSH_BUTTON, "Hide dashboard")
    summary = wait_for(process, lambda: find(None, "Restore hidden dashboards (1)", exact=True), "last hidden board")
    # Disconnect the disposable daemon while the presenter still has the board in its last snapshot.
    endpoint = home / "daemon.sock"
    offline = endpoint.with_suffix(".offline")
    endpoint.rename(offline)
    try:
        click(process, pyatspi.ROLE_PAGE_TAB, "About")
        click(process, pyatspi.ROLE_PAGE_TAB, "Dashboard")
        wait_for(process, lambda: find(pyatspi.ROLE_PUSH_BUTTON, "Retry loading dashboards"), "offline dashboard read")
        assert summary.queryComponent().grabFocus()
        subprocess.run(["xdotool", "key", "Return", "Tab"], check=True)
        choice = wait_for(process, lambda: find(pyatspi.ROLE_PUSH_BUTTON, choice_name), "offline restore choice")
        assert choice.getState().contains(pyatspi.STATE_FOCUSED)
        subprocess.run(["xdotool", "key", "Return"], check=True)
        update = wait_for(process, lambda: find(pyatspi.ROLE_PUSH_BUTTON, "Request dashboard update"), "restored offline board")
        assert not update.getState().contains(pyatspi.STATE_ENABLED)
        tab = find(pyatspi.ROLE_PAGE_TAB, "Dashboard", exact=True)
        wait_for(process, lambda: tab.getState().contains(pyatspi.STATE_FOCUSED), "offline restore focused Dashboard", timeout=5)
    finally:
        offline.rename(endpoint)


def boards(process, cli, home, env, publisher, agent):
    title = "Tauri proof board"
    def publish(revision, heading):
        # The heading appears only when the authored frame runs its own script
        # without access to the desktop bridge or WebRTC.
        html = ("<!doctype html><html><body><h1 id='result'>Waiting</h1><script>"
                "if (typeof window.gent === 'undefined' && typeof RTCPeerConnection === 'undefined') "
                f"document.getElementById('result').textContent = {json.dumps(heading)};"
                "</script></body></html>")
        result = publisher.call("gent_dashboard_publish", {
            "expected_revision":revision, "title":title, "html":html,
            "actions":[{"id":"review","label":"Review batch","message":f"Review batch {revision + 1}."}]})[0]
        assert result["revision"] == revision + 1 and result["agent"] == agent["id"]
        wait_for(process, lambda: find(pyatspi.ROLE_HEADING, heading), heading, timeout=45)
    click(process, pyatspi.ROLE_PAGE_TAB, "Dashboard")
    wait_for(process, lambda: find(None, "No chats have published a dashboard."), "empty dashboard")
    publish(0, "First observed result")
    click(process, pyatspi.ROLE_PUSH_BUTTON, "Request dashboard update")
    message, = wait_for(process, lambda: publisher.call("gent_inbox")[0], "publisher refresh message")
    chats = json.loads(subprocess.check_output([*cli, "--json", "chats"], env=env))
    assert agent["id"] in {chat["id"] for chat in chats}
    assert message["sender"] not in {chat["id"] for chat in chats}
    members = json.loads(subprocess.check_output([*cli, "--json", "agents", "--include-services"], env=env))
    desktop, = [a for a in members if a["provider"] == "desktop"]
    assert message["sender"] == desktop["id"] and message["recipient"] == agent["id"]
    assert f"Board ID {agent['id']}, viewed revision 1," in message["text"]
    publisher.call("gent_ack", {"message_id":message["id"]})
    busy = wait_for(process, lambda: find(pyatspi.ROLE_PUSH_BUTTON, "Waiting for dashboard update"), "busy refresh")
    assert not busy.getState().contains(pyatspi.STATE_ENABLED)
    assert not find(None, "Update requested from the publishing chat.")
    publisher.call("gent_reply", {"message_id":message["id"], "request_id":publisher.call("gent_request_ids")[0]["request_ids"][0],
                                  "text":"Already current."})
    wait_for(process, lambda: find(pyatspi.ROLE_PUSH_BUTTON, "Request dashboard update"), "same-revision completion")
    click(process, pyatspi.ROLE_PUSH_BUTTON, "Request dashboard update")
    message, = wait_for(process, lambda: publisher.call("gent_inbox")[0], "second refresh message")
    publisher.call("gent_ack", {"message_id":message["id"]})
    review = wait_for(process, lambda: find(pyatspi.ROLE_PUSH_BUTTON, "Review batch"), "board action")
    assert review.queryComponent().grabFocus()
    publish(1, "Second observed result")
    subprocess.run(["xdotool", "key", "Return"], check=True)
    action, = wait_for(process, lambda: publisher.call("gent_inbox")[0], "focused action after publication")
    assert action["recipient"] == agent["id"] and action["text"].endswith("Review batch 2.")
    publisher.call("gent_ack", {"message_id":action["id"]})
    stacked_restore(process, cli, home)
    hide = find(pyatspi.ROLE_PUSH_BUTTON, "Hide dashboard", exact=True)
    assert hide.queryComponent().grabFocus()
    subprocess.run(["xdotool", "key", "Return"], check=True)
    wait_for(process, lambda: find(None, "All dashboards are hidden."), "hidden board")
    summary = wait_for(process, lambda: find(None, "Restore hidden dashboards (1)", exact=True), "restore menu")
    example = wait_for(process, lambda: find(pyatspi.ROLE_HEADING, "Example dashboard", exact=True), "example board")
    article = pyatspi.findAncestor(example, lambda item: item.getRole() == pyatspi.ROLE_ARTICLE)
    summary.queryComponent().scrollTo(pyatspi.SCROLL_ANYWHERE)
    document = pyatspi.findAncestor(summary, lambda item: item.getRole() == pyatspi.ROLE_DOCUMENT_WEB)
    viewport = document.queryComponent().getExtents(pyatspi.DESKTOP_COORDS)
    board = article.queryComponent().getExtents(pyatspi.DESKTOP_COORDS)
    footer = summary.queryComponent().getExtents(pyatspi.DESKTOP_COORDS)
    assert board.height > 0 and footer.height > 0 and board.y + board.height <= footer.y
    assert footer.y + footer.height <= viewport.y + viewport.height + 1
    assert abs(footer.x - board.x) <= 1, "Restore should start at the board's left edge"
    wait_for(process, lambda: summary.getState().contains(pyatspi.STATE_FOCUSED), "restore focused after hide")
    subprocess.run(["xdotool", "key", "Return", "Tab"], check=True)
    choice = wait_for(process, lambda: find(pyatspi.ROLE_PUSH_BUTTON, title + " · " + agent["name"]), "hidden publisher")
    wait_for(process, lambda: choice.getState().contains(pyatspi.STATE_FOCUSED), "keyboard restore choice")
    # The disclosure expands below the example, whose height comes from its document.
    assert article.queryComponent().getExtents(pyatspi.DESKTOP_COORDS).height == board.height
    choice.queryComponent().scrollTo(pyatspi.SCROLL_ANYWHERE)
    subprocess.run(["xdotool", "key", "Return"], check=True)
    wait_for(process, lambda: find(pyatspi.ROLE_HEADING, "Second observed result"), "restored document")
    update = find(pyatspi.ROLE_PUSH_BUTTON, "Request dashboard update", exact=True)
    assert update.getState().contains(pyatspi.STATE_FOCUSED)
    restore_offline(process, home, title + " · " + agent["name"])
    assert publisher.call("gent_dashboard_delete", {"expected_revision":2})[0]["revision"] == 3
    wait_for(process, lambda: find(None, "No chats have published a dashboard."), "last board deleted", timeout=45)
    assert publisher.call("gent_dashboard_get")[0] == {"revision":3, "board":None}
    assert publisher.call("gent_inbox")[0] == []


def first_run(cli, home, env):
    process = subprocess.Popen([*cli, "desktop"], env=env)
    try:
        wait_for(process, lambda: find(pyatspi.ROLE_HEADING, "Set up this node", exact=True), "first-run setup")
        click(process, pyatspi.ROLE_PUSH_BUTTON, "Join with invitation")
        click(process, pyatspi.ROLE_PUSH_BUTTON, "Cancel", exact=True)
        click(process, pyatspi.ROLE_PAGE_TAB, "Settings")
        for title in ("Resume goals after provider failures", "Continue ordinary chats after provider errors"):
            box = wait_for(process, lambda: find(pyatspi.ROLE_CHECK_BOX, title), title)
            assert not box.getState().contains(pyatspi.STATE_ENABLED)
        wait_for(process, lambda: find(None, "Set up this node on the Nodes tab"), "first-run settings guidance")
        editor = find(pyatspi.ROLE_PUSH_BUTTON, "Edit full configuration", showing=False)
        assert editor and not editor.getState().contains(pyatspi.STATE_ENABLED)
        assert not (home / "config.toml").exists()
        with socket.socket(socket.AF_UNIX, socket.SOCK_DGRAM) as control:
            control.sendto(b"quit", str(home / "auth/desktop/desktop.sock"))
        assert process.wait(timeout=10) == 0
    finally:
        stop(process)


def run(binary, presenter, scratch, state):
    home = state / "node"
    env = dict(os.environ, HOME=str(scratch), XDG_CONFIG_HOME=str(scratch / "config"),
               XDG_CACHE_HOME=str(scratch / "cache"), XDG_DATA_HOME=str(scratch / "data"),
               XDG_STATE_HOME=str(scratch / "state"), GTK_MODULES="gail:atk-bridge",
               HTTP_PROXY="http://127.0.0.1:1", HTTPS_PROXY="http://127.0.0.1:1",
               NO_PROXY="localhost,127.0.0.1", LIBGL_ALWAYS_SOFTWARE="1",
               MESA_SHADER_CACHE_DISABLE="true")
    if presenter == binary.with_name("gent-desktop") and binary.name == "gent":
        install = binary.parent
    else:
        install = scratch / "bin"
        install.mkdir()
        # A Cargo installation has a real executable; /proc/self/exe resolves symlinks.
        for path, name in [(binary, "gent"), (presenter, "gent-desktop")]:
            try:
                os.link(path, install / name)
            except OSError:
                shutil.copy2(path, install / name)
    cli = [install / "gent", "--home", home]
    revision = json.loads(subprocess.check_output([*cli, "--json", "version"], env=env))["commit"]
    assert subprocess.check_output([install / "gent-desktop", "--gent-revision"], env=env,
                                   text=True).strip() == revision
    first_run(cli, home, env)
    exercise_tray_stall(install / "gent-desktop", home / "auth/desktop/desktop-icon.png", env, home)
    created = json.loads(subprocess.check_output(
        [*cli, "--json", "cluster", "new", "Tauri Smoke", "--local"], env=env, timeout=25))
    exercise_progress(install / "gent-desktop", home / "auth/desktop/desktop-icon.png", env, home)
    exercise_machine(cli, home, env, created)
    (home / "test-entitlement").write_text(created["node"]["id"])
    relay_key = home / "smoke-relay.key"
    relay_key.touch(mode=0o600)
    relay_key.write_text(secrets.token_hex(32))
    with (home / "config.toml").open("a") as config:
        config.write('\n[relay]\nendpoint = "http://127.0.0.1:9"\ncredential_file = "smoke-relay.key"\n'
                     '\n[transport]\ndirect = "off"\nrelays = []\n')
    with ExitStack() as cleanup:
        daemon = subprocess.Popen([*cli, "daemon", "run"], env=env)
        cleanup.callback(stop, daemon)
        wait_for(daemon, lambda: (home / "daemon.sock").is_socket(), "local daemon socket", timeout=120)
        remote, hosted = enroll_fixture_nodes(install / "gent", home, created, env)
        publisher = Client([*cli, "mcp", "serve", "--binding", home / "publisher.key"])
        cleanup.callback(publisher.close)
        agent = publisher.call("gent_register", {"name":"WebKit fixture", "provider":"generic-mcp"})[0]["agent"]
        with closing(TrayHost(home / "desktop.sock")) as tray:
            sizes = exercise(cli, home, env, publisher, agent, [created["node"], remote, hosted], tray)
        restart_desktop(cli, home, env, sizes)
        exercise_board_windows(cli, home, env, stop)
        assert daemon.poll() is None, "quitting Desktop stopped the daemon"


def stop(process):
    if process.poll() is None:
        process.terminate()
        try:
            process.wait(timeout=8)
        except subprocess.TimeoutExpired:
            process.kill()
            process.wait()


def restart_desktop(cli, home, env, sizes):
    heading = "Board after Desktop restart"
    # A new publisher has no hidden-board preference from the previous run.
    with ExitStack() as cleanup:
        publisher = Client([*cli, "mcp", "serve", "--binding", home / "restart-board.key"])
        cleanup.callback(publisher.close)
        publisher.call("gent_register", {"name": "Restart fixture", "provider": "generic-mcp"})
        publisher.call("gent_dashboard_publish", {"expected_revision": 0, "title": heading, "html": f"<h1>{heading}</h1>"})
        cleanup.callback(publisher.call, "gent_dashboard_delete", {"expected_revision": 1})
        tray = cleanup.enter_context(closing(TrayHost(home / "desktop.sock")))
        process = subprocess.Popen([*cli, "desktop"], env=env)
        cleanup.callback(stop, process)
        wait_for(process, lambda: find(pyatspi.ROLE_HEADING, heading, exact=True), "restarted Desktop shows board")
        # Only the navigation rail remains beside the gallery. Inbox restores both panels.
        for label in ("Sidebar width", "Right panel width", "Toggle sidebar", "Control Center"):
            assert not find(None, label, exact=True), label
        click(process, pyatspi.ROLE_PAGE_TAB, "Inbox", exact=True)
        check_panels(process, home, restarted=True)
        click(process, pyatspi.ROLE_PAGE_TAB, "Dashboard", exact=True)
        wait_for(process, lambda: find(pyatspi.ROLE_HEADING, heading, exact=True), "returned to gallery")
        menu = tray.menu("Daemon running", lambda check, msg: wait_for(process, check, msg))
        check_restarted_tray(process, tray, heading, sizes)
        menu("Quit Gent Desktop")
        assert process.wait(timeout=10) == 0
    stored = json.loads((home / "desktop-tray-sizes.json").read_text())
    assert sorted(stored.values()) == sorted(list(size) for size in sizes), (stored, sizes)
    print("PASS tray sizes after full Desktop restart and fullscreen", sizes, flush=True)


def reopen_during_read(process, cli, home, env, tray, chat_id):
    """Withhold this supervisor's real Chats reply while both native windows open."""
    main, = visible_windows("Gent Desktop")
    endpoint = home / "daemon.sock"
    upstream = home / "daemon-smoke.sock"
    with ExitStack() as sockets:
        listener = sockets.enter_context(socket.socket(socket.AF_UNIX, socket.SOCK_STREAM))
        endpoint.rename(upstream)
        try:
            listener.bind(str(endpoint))
            listener.listen()
            click(process, pyatspi.ROLE_PAGE_TAB, "Chats", exact=True)
            deadline = time.monotonic() + 8
            while time.monotonic() < deadline:
                listener.settimeout(max(.01, deadline-time.monotonic()))
                client, _ = listener.accept()
                sockets.enter_context(client)
                client.settimeout(3)
                with client.makefile("rb") as reader:
                    frame = reader.readline()
                if not frame:
                    continue
                with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as daemon:
                    daemon.settimeout(3)
                    daemon.connect(str(upstream))
                    daemon.sendall(frame)
                    with daemon.makefile("rb") as reader:
                        reply = reader.readline()
                request = json.loads(frame)
                credentials = client.getsockopt(socket.SOL_SOCKET, socket.SO_PEERCRED, struct.calcsize("3i"))
                pid, _, _ = struct.unpack("3i", credentials)
                if pid == process.pid and request.get("role") == "owner" and request["action"]["op"] == "agents":
                    assert json.loads(reply)["status"] == "ok"
                    break
                client.sendall(reply)
            else:
                raise AssertionError("Desktop did not read the chat directory")
        finally:
            upstream.replace(endpoint)

        subprocess.run(["xdotool", "windowactivate", "--sync", main, "key", "alt+F4"], check=True, timeout=5)
        wait_for(process, lambda: not visible_windows("Gent Desktop"), "main window hid during Chats read")
        tray.activate(30, 30)
        wait_for(process, lambda: visible_windows("Gent Dashboards") and tray_content("Loading dashboards…"),
                 "mapped mini panel while Chats reply was held", timeout=4)
        subprocess.run(["xdotool", "key", "Escape"], check=True)
        wait_for(process, lambda: not visible_windows("Gent Dashboards"), "cancelled stalled panel", timeout=3)
        start = time.monotonic()
        subprocess.run([*cli, "desktop"], check=True, env=env, timeout=3)
        wait_for(process, lambda: visible_windows("Gent Desktop") == [main],
                 "desktop.sock raised the same full window before the Chats reply", timeout=3)
        elapsed = time.monotonic() - start
        # Reopening a hidden main window selects Dashboard. Return to Chats
        # while its original directory read is still outstanding.
        click(process, pyatspi.ROLE_PAGE_TAB, "Chats", exact=True)
        client.sendall(reply)
    wait_for(process, lambda: find(pyatspi.ROLE_TABLE_CELL, chat_id, exact=True, showing=False),
             "held directory reply reached Chats")
    click(process, pyatspi.ROLE_PAGE_TAB, "Dashboard", exact=True)
    print(f"PASS mini loading and full Desktop reopen ({elapsed:.3f}s) during a held directory read", flush=True)


def exercise_inbox(process, cli, env, publisher, agent):
    def inbox(*args):
        return json.loads(subprocess.check_output([*cli, "--json", "inbox", *args], env=env))
    inbox("tag", "Local", "--questions", "quiet")
    inbox("chat", agent["id"], "--tag", "Local")
    question = "Include the optional test suite?"
    posted = publisher.call("gent_user_post", dict(request_id=publisher.request_id(),
        text=question, question=True, fields=[dict(kind="yes_no", id="run", label=question)]))[0]
    click(process, pyatspi.ROLE_PAGE_TAB, "Inbox", exact=True)
    wait_for(process, lambda: find(pyatspi.ROLE_CHECK_BOX, "Handled", exact=True), "inline question")
    panel = wait_for(process, lambda: find(None, "Control Center", exact=True), "Inbox panel toggle")
    assert panel.getRole() in (pyatspi.ROLE_TOGGLE_BUTTON, pyatspi.ROLE_PUSH_BUTTON)
    assert not find(pyatspi.ROLE_PUSH_BUTTON, "Thread", exact=True)

    def pending():
        item, = inbox("list", "--pending")["messages"]
        assert item["id"] == posted["message_id"] and item["needs_input"]
        return item["read"]

    assert not find(pyatspi.ROLE_CHECK_BOX, "Read", exact=True)
    # An AT-SPI activation need not deliver a real input event to WebKit.
    window, = visible_windows("Gent Desktop")
    subprocess.run(["xdotool", "windowactivate", "--sync", window,
                    "mousemove", "--window", window, "340", "176"], check=True)
    wait_for(process, pending, "visible question read while still needing input")
    click(process, pyatspi.ROLE_CHECK_BOX, "Handled", exact=True, scroll=True)
    wait_for(process, lambda: not inbox("list","--pending")["messages"], "checked off question")
    click(process, pyatspi.ROLE_CHECK_BOX, "Handled", exact=True, scroll=True)
    wait_for(process, lambda: inbox("list","--pending")["messages"] and pending(), "restored question")
    # Hover the row after its completion state settles.
    control = wait_for(process, lambda: find(pyatspi.ROLE_CHECK_BOX, "Handled", exact=True), "restored control")
    rect = control.queryComponent().getExtents(pyatspi.DESKTOP_COORDS)
    subprocess.run(["xdotool", "mousemove", str(rect.x + rect.width // 2), str(rect.y + rect.height // 2)], check=True)
    click(process, pyatspi.ROLE_PUSH_BUTTON, "Reply", exact=True, scroll=True)
    click(process, pyatspi.ROLE_PUSH_BUTTON, "Cancel reply", exact=True, scroll=True)
    click(process, pyatspi.ROLE_PUSH_BUTTON, "No", exact=True, scroll=True)
    message, = wait_for(process, lambda: publisher.call("gent_inbox")[0], "Inbox reply reached originating chat")
    assert message["text"].endswith("\nNo") and posted["message_id"] in message["text"]
    publisher.call("gent_ack", {"message_id":message["id"]})
    assert not inbox("list","--pending")["messages"]
    click(process, pyatspi.ROLE_PUSH_BUTTON, "Jump to message from ", scroll=True)
    assert find(pyatspi.ROLE_CHECK_BOX, "Handled", exact=True)
    inbox("chat", agent["id"], "--clear")
    print("PASS Gent Inbox WebKit inline reply, jump, automatic read, reversible completion and one-tap No", flush=True)


def check_panels(process, home, *, restarted=False):
    """Check the two WebKit separators against the supervisor's saved widths."""
    def saved():
        file = next(home.glob("*.center.widths.json"), None)
        return json.loads(file.read_text()) if file else {}

    for panel, label, key in [("sidebar", "Sidebar width", "Right"), ("dock", "Right panel width", "Left")]:
        handle = wait_for(process, lambda: find(None, label, exact=True), label)
        if restarted:
            expected = saved()[panel]
            wait_for(process, lambda: handle.queryValue().currentValue == expected, label + " restored")
            continue
        expected = handle.queryValue().currentValue + 10
        assert handle.queryComponent().grabFocus()
        subprocess.run(["xdotool", "key", key], check=True)
        wait_for(process, lambda: saved().get(panel) == expected, label + " saved")


def exercise(cli, home, env, publisher, agent, nodes, tray):
    process = subprocess.Popen([*cli, "desktop"], env=env)
    try:
        boards(process, cli, home, env, publisher, agent)
        reopen_during_read(process, cli, home, env, tray, agent["id"])
        sizes = exercise_tray_dashboard(process, tray, publisher, cli, home)
        click(process, pyatspi.ROLE_PAGE_TAB, "Nodes", exact=True)
        wait_for(process, lambda: find(pyatspi.ROLE_HEADING, "Nodes", exact=True), "enrolled Nodes heading")
        exercise_nodes(process, cli, env, nodes)
        click(process, pyatspi.ROLE_PAGE_TAB, "Chats")
        exercise_chats(process, cli, env, home, agent)
        exercise_inbox(process, cli, env, publisher, agent)
        exercise_private_entry(process, cli, home, env)
        check_panels(process, home)
        settings = wait_for(process, lambda: find(pyatspi.ROLE_PAGE_TAB, "Settings"), "WebKit Settings tab")
        assert settings.queryAction().doAction(0)
        option = "Continue ordinary chats after provider errors"
        def switch():
            box = find(pyatspi.ROLE_CHECK_BOX, option)
            return box if box and box.getState().contains(pyatspi.STATE_ENABLED) else None
        checkbox = wait_for(process, switch, "editable ordinary recovery setting")
        assert not checkbox.getState().contains(pyatspi.STATE_CHECKED)
        assert checkbox.queryAction().doAction(0)
        wait_for(process, lambda: (home / "babysitter-ordinary-enabled").is_file(), "supervisor setting write")
        subprocess.run([*cli, "desktop"], env=env, check=True, timeout=5)
        checkbox = wait_for(process, switch, "same open settings page")
        assert checkbox.getState().contains(pyatspi.STATE_CHECKED)
        assert checkbox.queryAction().doAction(0)
        wait_for(process, lambda: not (home / "babysitter-ordinary-enabled").exists(), "setting removal")
        click(process, pyatspi.ROLE_PUSH_BUTTON, "Edit full configuration", scroll=True)
        cancel = wait_for(process, lambda: find(pyatspi.ROLE_PUSH_BUTTON, "Cancel", exact=True), "config editor")
        cancel.queryComponent().scrollTo(pyatspi.SCROLL_ANYWHERE)
        assert cancel.queryComponent().grabFocus() and cancel.queryAction().doAction(0)
        def editor_button():
            return find(pyatspi.ROLE_PUSH_BUTTON, "Edit full configuration", showing=False)
        wait_for(process, lambda: editor_button() and editor_button().getState().contains(pyatspi.STATE_FOCUSED),
                 "focus returned to configuration editor button")

        # Make a read fail after an authoritative success. The CLI and daemon own this same fixture.
        config = home / "config.toml"
        config.chmod(0o644)
        try:
            click(process, pyatspi.ROLE_PUSH_BUTTON, "Refresh current page")
            wait_for(process, lambda: find(None, "record must be private", showing=False), "settings read error")
            assert not editor_button().getState().contains(pyatspi.STATE_ENABLED)
            assert not find(pyatspi.ROLE_CHECK_BOX, option, showing=False).getState().contains(pyatspi.STATE_ENABLED)
        finally:
            config.chmod(0o600)
        click(process, pyatspi.ROLE_PUSH_BUTTON, "Refresh current page")
        wait_for(process, switch, "preference editing restored")
        click(process, pyatspi.ROLE_PAGE_TAB, "Stats")
        wait_for(process, lambda: find(None, "Accepted sends"), "cluster traffic statistics")
        click(process, pyatspi.ROLE_PAGE_TAB, "About")
        version = json.loads(subprocess.check_output([*cli, "--json", "version"], env=env))
        wait_for(process, lambda: find(None, version["commit"][:12]), "installed build on About")
        assert find(pyatspi.ROLE_PUSH_BUTTON, "Check for updates", exact=True)
        assert not find(pyatspi.ROLE_PUSH_BUTTON, "Install update", exact=True)
        subprocess.run([*cli, "desktop", "enable"], check=True, env=env, capture_output=True)
        entry, = (Path(env["XDG_DATA_HOME"]) / "applications").glob("*.desktop")
        login, = (Path(env["XDG_CONFIG_HOME"]) / "autostart").glob("*.desktop")
        assert "--background" in login.read_text()
        subprocess.run(["xdotool", "key", "alt+F4"], check=True)
        def visible():
            return subprocess.run(["xdotool", "search", "--onlyvisible", "--name", "^Gent Desktop$"],
                                  capture_output=True).stdout.strip()
        wait_for(process, lambda: not visible(), "close hides the window")
        subprocess.run(["gio", "launch", str(entry)], check=True, env=env)
        wait_for(process, visible, "launcher reopens the running presenter")
        tray.restart()
        menu = tray.menu("Daemon running", lambda check, msg: wait_for(process, check, msg))
        menu("Quit Gent Desktop")
        assert process.wait(timeout=10) == 0
        subprocess.run([*cli, "desktop", "disable"], check=True, env=env, capture_output=True)
        assert not entry.exists() and not login.exists()
    finally:
        stop(process)
    print("PASS Tauri/WebKit publish, refresh to publisher, new revision, hide/restore, delete, node rename, settings, reopen and quit")
    return sizes


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("gent", type=Path)
    parser.add_argument("presenter", type=Path)
    args = parser.parse_args()
    with (tempfile.TemporaryDirectory(prefix="gent-tauri-smoke-") as scratch,
          tempfile.TemporaryDirectory(prefix="gent-nodes-", dir="/dev/shm") as state):
        run(args.gent.resolve(), args.presenter.resolve(), Path(scratch), Path(state))
