"""Exercise row actions on disposable nodes and chat bindings through WebKit."""
import json
import subprocess

import pyatspi

from desktop_webkit_fixture import click, find, pointer_click, wait_for
from mcp_client import Client


def directory(cli, env, command, *, during_rename=False):
    result = subprocess.run([*cli, "--json", command], env=env, capture_output=True)
    # A node rename atomically replaces config.toml. Retry the documented
    # concurrent read within wait_for's deadline, never the rename itself.
    if during_rename and result.returncode and result.stderr.startswith(b"gent: configuration changed; retry: "):
        return None
    result.check_returncode()
    rows = json.loads(result.stdout)
    return {row["id"]: (row["name"], row.get("revoked", False)) for row in rows}


def open_dialog(process, kind, target, current_name, *, remove=False):
    table = "Registered chats" if kind == "chat" else "Cluster nodes"
    verb = {"chat": "Unregister chat", "node": "Remove node"}[kind] if remove else "Rename " + kind
    def row():
        root = find(pyatspi.ROLE_TABLE, table, exact=True, showing=False)
        if root:
            cell = find(pyatspi.ROLE_TABLE_CELL, target, root=root, exact=True, showing=False)
            if cell:
                return cell.parent
    tr = wait_for(process, row, "row for " + target)
    assert not pyatspi.findDescendant(tr, lambda item: item.getRole() == pyatspi.ROLE_RADIO_BUTTON)
    label = (verb if remove else "More actions for") + f" {current_name} ({target})"
    control = find(None, label, root=tr, exact=True, showing=False)
    assert control, label
    control.queryComponent().scrollTo(pyatspi.SCROLL_ANYWHERE)
    assert control.queryAction().doAction(0)
    if not remove:
        click(process, pyatspi.ROLE_MENU_ITEM, verb + "…", exact=True)
    dialog = wait_for(process, lambda: find(pyatspi.ROLE_DIALOG, verb, exact=True), verb)
    identity = find(pyatspi.ROLE_PARAGRAPH, target, root=dialog)
    assert identity and current_name in identity.queryText().getText(0, -1)
    return dialog


def cancel(process, verb):
    click(process, pyatspi.ROLE_PUSH_BUTTON, "Cancel", exact=True)
    wait_for(process, lambda: not find(pyatspi.ROLE_DIALOG, verb, exact=True), "cancelled " + verb)


def focus_desktop():
    # AT-SPI can activate a background window's controls; XTest sends typing to X11's focused window.
    window, = subprocess.check_output(
        ["xdotool", "search", "--onlyvisible", "--name", "^Gent Desktop$"], text=True).splitlines()
    subprocess.run(["xdotool", "windowactivate", "--sync", window, "windowfocus", "--sync", window],
                   check=True, timeout=5)


def submit_name(process, dialog, kind, old, name):
    entry = find(pyatspi.ROLE_ENTRY, "New " + kind + " name", root=dialog)
    assert entry.queryText().getText(0, -1) == old
    focus_desktop()
    assert entry.queryComponent().grabFocus()
    wait_for(process, lambda: entry.getState().contains(pyatspi.STATE_FOCUSED), "focused rename field")
    subprocess.run(["xdotool", "key", "ctrl+a"], check=True)
    subprocess.run(["xdotool", "type", name], check=True)
    # XTest queues keystrokes independently of WebKit's accessibility actions.
    wait_for(process, lambda: entry.queryText().getText(0, -1) == name, "complete rename field: " + name)
    subprocess.run(["xdotool", "key", "Return"], check=True)
    wait_for(process, lambda: not find(pyatspi.ROLE_DIALOG, "Rename " + kind, exact=True), "submitted rename")


def rename(process, cli, env, kind, target, name):
    command = "nodes" if kind == "node" else "agents"
    before = directory(cli, env, command)
    old = before[target][0]
    verb = "Rename " + kind
    open_dialog(process, kind, target, old)
    cancel(process, verb)
    assert directory(cli, env, command) == before
    dialog = open_dialog(process, kind, target, old)
    submit_name(process, dialog, kind, old, name)
    expected = {**before, target: (name, False)}
    wait_for(process, lambda: directory(cli, env, command, during_rename=True) == expected, "confirmed rename to " + name)


def keyboard_menu(process, remote):
    # After a native tray popup, activating the X11 window and focusing
    # an accessible DOM node can still leave keyboard input outside WebKit.
    # Give the view a real pointer focus transition before testing the keys.
    focus_desktop()
    field = wait_for(process, lambda: find(None, "Filter nodes", exact=True, showing=False), "node filter")
    field.queryComponent().scrollTo(pyatspi.SCROLL_ANYWHERE)
    pointer_click(field)
    wait_for(process, lambda: field.getState().contains(pyatspi.STATE_FOCUSED), "node filter focused")
    label = f"{remote['name']} ({remote['id']})"
    trigger = wait_for(process, lambda: find(None, "More actions for " + label, exact=True, showing=False),
                       "remote node menu trigger")
    # Prove that real X11 keyboard input reaches this WebKit row. The menu
    # trigger is the previous tab stop from the row's Remove button.
    adjacent = wait_for(process, lambda: find(None, "Remove node " + label, exact=True, showing=False),
                        "remote node's adjacent action")
    adjacent.queryComponent().scrollTo(pyatspi.SCROLL_ANYWHERE)
    assert adjacent.queryComponent().grabFocus()
    wait_for(process, lambda: adjacent.getState().contains(pyatspi.STATE_FOCUSED), "adjacent action focused")
    subprocess.run(["xdotool", "key", "--clearmodifiers", "shift+Tab"], check=True)
    # AT-SPI reports focus before WebKit has finished scrolling the narrow
    # table. Wait for two matching screen positions before sending the one
    # real ArrowDown, otherwise its menu can open outside the scrollport.
    previous = None
    def focused_trigger():
        nonlocal previous
        box = trigger.queryComponent().getExtents(pyatspi.DESKTOP_COORDS)
        current = (box.x, box.y, box.width, box.height)
        state = trigger.getState()
        ready = state.contains(pyatspi.STATE_FOCUSED) and state.contains(pyatspi.STATE_SHOWING)
        stable = ready and current == previous
        previous = current if ready else None
        return stable
    wait_for(process, focused_trigger, "visible, focused node menu trigger after scrolling")
    subprocess.run(["xdotool", "key", "Down"], check=True)
    def focused_item(label):
        item = find(pyatspi.ROLE_MENU_ITEM, label, exact=True)
        return item and item.getState().contains(pyatspi.STATE_FOCUSED)
    wait_for(process, lambda: focused_item("Rename node…"), "keyboard-opened row menu")
    subprocess.run(["xdotool", "key", "End"], check=True)
    wait_for(process, lambda: focused_item("Change role…"), "keyboard row role action")
    subprocess.run(["xdotool", "key", "Escape"], check=True)
    wait_for(process, lambda: trigger.getState().contains(pyatspi.STATE_FOCUSED), "focus returned to row")


def exercise_nodes(process, cli, env, nodes):
    # A narrow viewport scrolls the row before its menu opens. WebKit can
    # deliver that scroll event after ArrowDown has already focused the menu.
    window, = subprocess.check_output(["xdotool", "search", "--onlyvisible", "--name", "^Gent Desktop$"], text=True).splitlines()
    geometry = dict(line.split("=", 1) for line in subprocess.check_output(
        ["xdotool", "getwindowgeometry", "--shell", window], text=True).splitlines())
    tab = find(pyatspi.ROLE_PAGE_TAB, "Nodes", exact=True)
    document = pyatspi.findAncestor(tab, lambda item: item.getRole() == pyatspi.ROLE_DOCUMENT_WEB)
    subprocess.run(["xdotool", "windowactivate", "--sync", window, "windowsize", window, "560", "420"], check=True)
    try:
        # X11 can report the new window size before WebKit has reflowed the table.
        wait_for(process, lambda: document.queryComponent().getExtents(pyatspi.DESKTOP_COORDS).width == 560,
                 "narrow Nodes layout")
        keyboard_menu(process, nodes[1])
    finally:
        subprocess.run(["xdotool", "windowsize", window, geometry["WIDTH"], geometry["HEIGHT"]], check=True)
    for member, name in zip(nodes, ["WebKit owner", "WebKit remote", "WebKit hosted"], strict=True):
        rename(process, cli, env, "node", member["id"], name)
    owner, remote, _ = nodes
    assert not find(None, f"Remove node WebKit owner ({owner['id']})", exact=True, showing=False)
    before = directory(cli, env, "nodes")
    target = remote["id"]
    open_dialog(process, "node", target, "WebKit remote", remove=True)
    cancel(process, "Remove node")
    assert directory(cli, env, "nodes") == before
    open_dialog(process, "node", target, "WebKit remote", remove=True)
    click(process, pyatspi.ROLE_PUSH_BUTTON, "Remove node", exact=True)
    del before[target]
    wait_for(process, lambda: directory(cli, env, "nodes") == before, "only remote fixture node removed")


def exercise_chats(process, cli, env, home, publisher):
    # Give the disposable target the publisher's label, so selecting by name would be unsafe.
    client = Client([*cli, "mcp", "serve", "--binding", home / "directory-test.key"])
    try:
        target = client.call("gent_register", {"name":publisher["name"], "provider":"generic-mcp"})[0]["agent"]["id"]
        assert target != publisher["id"]
        click(process, pyatspi.ROLE_PUSH_BUTTON, "Refresh current page")
        name = "Renamed WebKit chat"
        # The label can change away and back while this dialog is open.
        old = publisher["name"]
        observed = open_dialog(process, "chat", target, old)
        def host_rename(new, generation):
            return json.loads(subprocess.check_output([*cli, "--json", "agent", "rename", target, new,
                                                       "--expect-generation", str(generation)], env=env))
        other = host_rename("Host edit", 1)
        restored = host_rename(old, other["registration_generation"])
        submit_name(process, observed, "chat", old, "Stale GUI edit")
        wait_for(process, lambda: find(None, "registration changed;"), "stale dialog rejected after label restored")
        assert directory(cli, env, "agents")[target] == (old, False)
        assert restored["registration_generation"] == 3
        click(process, pyatspi.ROLE_PUSH_BUTTON, "Refresh current page")
        rename(process, cli, env, "chat", target, name)
        before = directory(cli, env, "agents")
        open_dialog(process, "chat", target, name, remove=True)
        cancel(process, "Unregister chat")
        assert directory(cli, env, "agents") == before
        open_dialog(process, "chat", target, name, remove=True)
        click(process, pyatspi.ROLE_PUSH_BUTTON, "Unregister chat", exact=True)
        before[target] = (name, True)
        wait_for(process, lambda: directory(cli, env, "agents") == before, "only target binding revoked")
        wait_for(process, lambda: not find(pyatspi.ROLE_TABLE_CELL, target, exact=True, showing=False),
                 "unregistered chat left the active directory")
        client.call("gent_identity", error=True)
        click(process, pyatspi.ROLE_CHECK_BOX, "Show inactive chats")
        wait_for(process, lambda: find(pyatspi.ROLE_TABLE_CELL, target, exact=True, showing=False),
                 "revoked registration retained in inactive inventory")
        assert not find(None, f"Unregister chat {name} ({target})", exact=True, showing=False)
    finally:
        client.close()
