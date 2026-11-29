#!/usr/bin/env python3
"""Exercise the installed Linux launcher and WebKit accessibility tree in a private D-Bus session."""
from contextlib import ExitStack
import argparse
import json
import os
from pathlib import Path
import secrets
import shutil
import socket
import subprocess
import tempfile
import time

import pyatspi

from desktop_nodes_fixture import enroll_fixture_nodes
from desktop_tray_fixture import TrayHost
from mcp_client import Client


def wait_for(process, read, description, timeout=30):
    until = time.monotonic() + timeout
    while time.monotonic() < until:
        if process.poll() is not None:
            raise RuntimeError(f"Gent Desktop exited with {process.returncode} before {description}")
        result = read()
        if result:
            print("verified", description, flush=True)
            return result
        time.sleep(.15)
    raise RuntimeError(f"Timed out waiting for {description}")


def find(role, text, *, exact=False, root=None, showing=True):
    def matches(item):
        if role is not None and item.getRole() != role:
            return False
        name = item.name or ""
        if not name and "Text" in item.get_interfaces():
            name = item.queryText().getText(0, -1)
        return (name == text if exact else text in name) and (not showing or item.getState().contains(pyatspi.STATE_SHOWING))
    return pyatspi.findDescendant(pyatspi.Registry.getDesktop(0) if root is None else root, matches)


def click(process, role, text, *, exact=False, scroll=False):
    item = wait_for(process, lambda: find(role, text, exact=exact, showing=not scroll), text)
    if scroll:
        item.queryComponent().scrollTo(pyatspi.SCROLL_ANYWHERE)
    if "Action" in item.get_interfaces() and item.queryAction().nActions and item.queryAction().doAction(0):
        return
    component = item.queryComponent()
    component.scrollTo(pyatspi.SCROLL_ANYWHERE)
    bounds = component.getExtents(pyatspi.DESKTOP_COORDS)
    subprocess.run(["xdotool", "mousemove", str(bounds.x + bounds.width // 2),
                    str(bounds.y + bounds.height // 2), "click", "1"], check=True)


def boards(process, cli, env, publisher, agent):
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
    members = json.loads(subprocess.check_output([*cli, "--json", "agents"], env=env))
    desktop, = [a for a in members if a["provider"] == "desktop"]
    assert message["sender"] == desktop["id"] and message["recipient"] == agent["id"]
    assert f"Board ID {agent['id']}, viewed revision 1," in message["text"]
    publisher.call("gent_ack", {"message_id":message["id"]})
    review = wait_for(process, lambda: find(pyatspi.ROLE_PUSH_BUTTON, "Review batch"), "board action")
    assert review.queryComponent().grabFocus()
    publish(1, "Second observed result")
    subprocess.run(["xdotool", "key", "Return"], check=True)
    action, = wait_for(process, lambda: publisher.call("gent_inbox")[0], "focused action after publication")
    assert action["recipient"] == agent["id"] and action["text"].endswith("Review batch 2.")
    publisher.call("gent_ack", {"message_id":action["id"]})
    click(process, pyatspi.ROLE_PUSH_BUTTON, "Hide dashboard")
    wait_for(process, lambda: find(None, "All dashboards are hidden."), "hidden board")
    summary = wait_for(process, lambda: find(None, "Restore hidden dashboards (1)", exact=True), "restore menu")
    assert summary.queryComponent().grabFocus()
    subprocess.run(["xdotool", "key", "Return"], check=True)
    click(process, pyatspi.ROLE_PUSH_BUTTON, title + " · " + agent["name"])
    wait_for(process, lambda: find(pyatspi.ROLE_HEADING, "Second observed result"), "restored document")
    assert publisher.call("gent_dashboard_delete", {"expected_revision":2})[0]["revision"] == 3
    wait_for(process, lambda: find(None, "No chats have published a dashboard."), "last board deleted", timeout=45)
    assert publisher.call("gent_dashboard_get")[0] == {"revision":3, "board":None}
    assert publisher.call("gent_inbox")[0] == []


def rename(process, cli, env, node, name):
    def names():
        rows = json.loads(subprocess.check_output([*cli, "--json", "nodes"], env=env))
        return {row["id"]: row["name"] for row in rows}

    before = names()
    node_id = node["id"]
    table = wait_for(process, lambda: find(pyatspi.ROLE_TABLE, "Cluster nodes", exact=True, showing=False), "Status node table")
    # The UUID column can be outside the horizontal viewport. Activate the radio in its row.
    cell = wait_for(process, lambda: find(pyatspi.ROLE_TABLE_CELL, node_id, root=table, exact=True, showing=False),
                    "node ID in Status")
    radio = pyatspi.findDescendant(cell.parent, lambda item: item.getRole() == pyatspi.ROLE_RADIO_BUTTON)
    assert radio is not None, f"Missing selector for node {node_id}"
    radio.queryComponent().scrollTo(pyatspi.SCROLL_ANYWHERE)
    assert radio.queryAction().doAction(0), f"Could not select node {node_id}"
    wait_for(process, lambda: radio.getState().contains(pyatspi.STATE_CHECKED), "selected node radio")

    def open_dialog():
        click(process, pyatspi.ROLE_PUSH_BUTTON, "Rename node", scroll=True)
        dialog = wait_for(process, lambda: find(pyatspi.ROLE_DIALOG, "Rename node", exact=True), "rename dialog")
        wait_for(process, lambda: find(pyatspi.ROLE_PARAGRAPH, node_id, root=dialog),
                 "rename dialog for " + node_id)
        return dialog

    open_dialog()
    click(process, pyatspi.ROLE_PUSH_BUTTON, "Cancel", exact=True)
    wait_for(process, lambda: not find(pyatspi.ROLE_DIALOG, "Rename node", exact=True), "cancelled rename")
    assert names() == before

    dialog = open_dialog()
    entry = wait_for(process, lambda: find(pyatspi.ROLE_ENTRY, "New node name", root=dialog), "rename field")
    assert entry.queryText().getText(0, -1) == before[node_id]
    # AT-SPI can activate a background window's controls; XTest sends typing to X11's focused window.
    window, = subprocess.check_output(
        ["xdotool", "search", "--onlyvisible", "--name", "^Gent Desktop$"], text=True).splitlines()
    subprocess.run(["xdotool", "windowactivate", "--sync", window, "windowfocus", "--sync", window],
                   check=True, timeout=5)
    assert entry.queryComponent().grabFocus()
    wait_for(process, lambda: entry.getState().contains(pyatspi.STATE_FOCUSED), "focused rename field")
    subprocess.run(["xdotool", "key", "ctrl+a"], check=True)
    subprocess.run(["xdotool", "type", name], check=True)
    # XTest queues keystrokes independently of WebKit's accessibility actions.
    wait_for(process, lambda: entry.queryText().getText(0, -1) == name, "complete rename field: " + name)
    subprocess.run(["xdotool", "key", "Return"], check=True)
    wait_for(process, lambda: not find(pyatspi.ROLE_DIALOG, "Rename node", exact=True), "submitted rename")
    expected = {**before, node_id: name}
    try:
        wait_for(process, lambda: names() == expected, "confirmed rename to " + name)
    except RuntimeError as error:
        raise AssertionError(f"Expected node names {expected!r}, got {names()!r}") from error


def first_run(cli, home, env):
    process = subprocess.Popen([*cli, "desktop"], env=env)
    try:
        wait_for(process, lambda: find(None, "Set up this node"), "first-run setup")
        click(process, pyatspi.ROLE_PUSH_BUTTON, "Join with invitation")
        click(process, pyatspi.ROLE_PUSH_BUTTON, "Cancel", exact=True)
        click(process, pyatspi.ROLE_PAGE_TAB, "Settings")
        for title in ("Resume goals after provider failures", "Continue ordinary chats after provider errors"):
            box = wait_for(process, lambda: find(pyatspi.ROLE_CHECK_BOX, title), title)
            assert not box.getState().contains(pyatspi.STATE_ENABLED)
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
    created = json.loads(subprocess.check_output(
        [*cli, "--json", "cluster", "new", "Tauri Smoke", "--local"], env=env, timeout=25))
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
        tray = TrayHost(home / "desktop.sock")
        cleanup.callback(tray.close)
        exercise(cli, home, env, publisher, agent, [created["node"], remote, hosted], tray)
        assert daemon.poll() is None, "quitting Desktop stopped the daemon"


def stop(process):
    if process.poll() is None:
        process.terminate()
        try:
            process.wait(timeout=8)
        except subprocess.TimeoutExpired:
            process.kill()
            process.wait()


def exercise(cli, home, env, publisher, agent, nodes, tray):
    process = subprocess.Popen([*cli, "desktop"], env=env)
    try:
        boards(process, cli, env, publisher, agent)
        click(process, pyatspi.ROLE_PAGE_TAB, "Status")
        for member, name in zip(nodes, ["WebKit owner", "WebKit remote", "WebKit hosted"], strict=True):
            rename(process, cli, env, member, name)
        click(process, pyatspi.ROLE_PAGE_TAB, "Chats")
        wait_for(process, lambda: find(pyatspi.ROLE_TABLE_CELL, agent["name"]), "registered publisher in Chats")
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
        click(process, pyatspi.ROLE_PAGE_TAB, "Stats")
        wait_for(process, lambda: find(None, "Accepted sends"), "cluster traffic statistics")
        click(process, pyatspi.ROLE_PAGE_TAB, "About")
        version = json.loads(subprocess.check_output([*cli, "--json", "version"], env=env))
        wait_for(process, lambda: find(None, version["commit"][:12]), "installed build on About")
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
        menu = tray.menu("Daemon running", lambda check, msg: wait_for(process, check, msg))
        menu("Quit Gent Desktop")
        assert process.wait(timeout=10) == 0
        subprocess.run([*cli, "desktop", "disable"], check=True, env=env, capture_output=True)
        assert not entry.exists() and not login.exists()
    finally:
        stop(process)
    print("PASS Tauri/WebKit publish, refresh to publisher, new revision, hide/restore, delete, node rename, settings, reopen and quit")


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("gent", type=Path)
    parser.add_argument("presenter", type=Path)
    args = parser.parse_args()
    with (tempfile.TemporaryDirectory(prefix="gent-tauri-smoke-") as scratch,
          tempfile.TemporaryDirectory(prefix="gent-nodes-", dir="/dev/shm") as state):
        run(args.gent.resolve(), args.presenter.resolve(), Path(scratch), Path(state))
