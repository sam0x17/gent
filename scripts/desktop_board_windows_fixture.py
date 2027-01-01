"""Exercise shared dashboard layout and per-board windows in the installed presenter."""
from contextlib import closing, ExitStack
import json
import subprocess

import pyatspi
from desktop_tray_fixture import TrayHost
from desktop_webkit_fixture import Gdk, GdkX11, find, pointer_click, tray_content, visible_windows, wait_for
from mcp_client import Client


BUTTON = pyatspi.ROLE_PUSH_BUTTON
TITLES = ("Amber", "Blue", "Green")


def document_for(item):
    return pyatspi.findAncestor(item, lambda node: node.getRole() == pyatspi.ROLE_DOCUMENT_WEB)


def control(process, label, root=None, role=BUTTON):
    return wait_for(process, lambda: find(role, label, exact=True, root=root, showing=False), label)


def card(root, title):
    toggle = find(BUTTON, title, root=root, exact=True, showing=False)
    return toggle and pyatspi.findAncestor(toggle, lambda node: node.getRole() == pyatspi.ROLE_ARTICLE)


def layout(process, document, order, collapsed):
    def ready():
        cards = [card(document, title) for title in order]
        if not all(cards) or [node.getIndexInParent() for node in cards] != list(range(len(cards))):
            return False
        for title, node in zip(order, cards):
            toggle = find(BUTTON, title, root=node, exact=True, showing=False)
            body = find(pyatspi.ROLE_HEADING, title + " content", root=node, exact=True, showing=False)
            if toggle.getState().contains(pyatspi.STATE_EXPANDED) != (title not in collapsed):
                return False
            if bool(body) != (title not in collapsed):
                return False
        return True
    wait_for(process, ready, f"board order {order}, collapsed {sorted(collapsed)}")


def activate(item):
    item.queryComponent().scrollTo(pyatspi.SCROLL_ANYWHERE)
    pointer_click(item)


def drag(process, document, order, *, cancel, from_title=False, columns=1):
    dragged = order[-1]
    handle = control(process, dragged if from_title else "Reorder " + dragged, document)
    handle.queryComponent().scrollTo(pyatspi.SCROLL_ANYWHERE)
    aimed = None

    def aim():
        nonlocal aimed
        box = handle.queryComponent().getExtents(pyatspi.DESKTOP_COORDS)
        center = (box.x + box.width // 2, box.y + box.height // 2)
        hit = document.queryComponent().getAccessibleAtPoint(*center, pyatspi.DESKTOP_COORDS)
        if hit == handle or (hit and pyatspi.findAncestor(hit, lambda node: node == handle)):
            if center == aimed:
                return center
            subprocess.run(["xdotool", "mousemove", *map(str, center)], check=True)
            aimed = center

    x, y = wait_for(process, aim, f"pointer over {handle.name} after layout")
    try:
        subprocess.run(["xdotool", "mousedown", "1"], check=True)
        wait_for(process, lambda: handle.getState().contains(pyatspi.STATE_FOCUSED),
                 f"physical press on {handle.name}")
        subprocess.run(["xdotool", "mousemove", str(x + 12), str(y)], check=True)
        chooser = control(process, "Move " + dragged, document, role=None)
        slots = [child for child in chooser if child.getRole() == BUTTON]
        assert len(slots) == len(order)

        def boxes():
            bounds = [slot.queryComponent().getExtents(pyatspi.DESKTOP_COORDS) for slot in slots]
            return [(b.x, b.y, b.width, b.height) for b in bounds]

        fixed = boxes()
        assert all(w > 0 and h > 0 for _, _, w, h in fixed)
        if columns is None:
            columns = sum(abs(top - fixed[0][1]) <= 1 for _, top, _, _ in fixed)
        for i, (left, top, _, _) in enumerate(fixed):
            if i % columns:
                x, y, w, _ = fixed[i-1]
                assert abs(top-y) <= 1 and left >= x+w-1, fixed
            if i >= columns:
                x, y, _, h = fixed[i-columns]
                assert abs(left-x) <= 1 and top >= y+h-1, fixed
        # Land explicitly in each slot: the opening pointer need not coincide
        # with the source position once the cards have collapsed.
        for destination in reversed(range(len(slots))):
            x, y, w, h = fixed[destination]
            subprocess.run(["xdotool", "mousemove", str(x + w // 2), str(y + h // 2)], check=True)
            preview = list(order[:-1])
            preview.insert(destination, dragged)
            labels = [
                f"{'Preview position' if i == destination else 'Move to position'} "
                f"{i+1} of {len(order)}: {title}, {title} fixture"
                for i, title in enumerate(preview)
            ]
            wait_for(process, lambda: [slot.name for slot in slots] == labels,
                     f"{dragged} preview at {destination+1} with neighboring labels in order")
            assert boxes() == fixed, "drop zones moved as their accessible labels changed"
        if cancel:
            # Hold across the X server's autorepeat delay. One physical Escape
            # cancels reorder even in a fullscreen window with iframe content.
            subprocess.run(["xdotool", "keydown", "Escape", "sleep", "1.2", "keyup", "Escape"], check=True)
    finally:
        subprocess.run(["xdotool", "mouseup", "1"], check=True)
    return columns


def open_panel(process, tray):
    tray.activate(60, 16)
    wait_for(process, lambda: visible_windows("Gent Dashboards"), "mapped mini dashboard")
    # A close button from the previous presenter can still have a stale
    # accessibility parent during restart. Find both controls in the live view.
    _, document = wait_for(process, lambda: tray_content("Open Gent Desktop", BUTTON),
                           "live mini dashboard toolbar")
    return document


def fullscreen_window(xid):
    state = subprocess.check_output(["xprop", "-id", xid, "_NET_WM_STATE"], text=True)
    return "_NET_WM_STATE_FULLSCREEN" in state


def choose_mini_grid_size(process, mini, xid, home):
    activate(control(process, "Fullscreen grid size (columns × rows)", mini, pyatspi.ROLE_COMBO_BOX))

    def popup_choice():
        assert visible_windows("Gent Dashboards") == [xid], "opening the grid picker dismissed the mini"
        # WebKit exposes the native GTK popup outside the page's accessibility tree.
        return find(pyatspi.ROLE_TABLE_CELL, "3 × N", exact=True)

    choice = wait_for(process, popup_choice, "native mini grid picker")
    action = choice.queryAction()
    activate_row = next(i for i in range(action.nActions) if action.getName(i) == "activate")
    assert action.doAction(activate_row)

    def saved():
        return any(json.loads(path.read_text())["size"] == {"columns": 3, "rows": 0}
                   for path in home.glob("desktop-hidden-boards-*.grid.json"))

    wait_for(process, saved, "mini saved the selected 3 × N grid")
    assert visible_windows("Gent Dashboards") == [xid] and fullscreen_window(xid)


def board_window(process, gallery, title, fullscreen, publisher):
    label = "Open dashboard in fullscreen" if fullscreen else "Open dashboard in new window"
    activate(control(process, label, card(gallery, title)))
    name = title + " — Gent Dashboard"
    xid, = wait_for(process, lambda: visible_windows(name), "native window for " + title)
    close = control(process, "Close dashboard window")
    document = document_for(close)
    control(process, title + " content", document, pyatspi.ROLE_HEADING)
    assert all(not find(pyatspi.ROLE_HEADING, other + " content", root=document, exact=True, showing=False)
               for other in TITLES if other != title)

    if fullscreen:
        wait_for(process, lambda: fullscreen_window(xid), "native board window fullscreen")
        focus = control(process, "Focus " + title, document)
        activate(focus)
        wait_for(process, lambda: focus.getState().contains(pyatspi.STATE_FOCUSED), "focused board frame")
        subprocess.run(["xdotool", "key", "Escape"], check=True)
        wait_for(process, lambda: not fullscreen_window(xid), "Escape left board fullscreen")
        assert visible_windows(name) == [xid]
    else:
        assert not fullscreen_window(xid)
    activate(control(process, "Review " + title, document))
    message, = wait_for(process, lambda: publisher.call("gent_inbox")[0], "board action reached " + title)
    assert message["text"].endswith("Review " + title + ".")
    publisher.call("gent_ack", {"message_id": message["id"]})
    activate(close)
    wait_for(process, lambda: not visible_windows(name), "closed only " + title)
    assert visible_windows("Gent Desktop")
    if not fullscreen:
        activate(control(process, label, card(gallery, title)))
        reopened, = wait_for(process, lambda: visible_windows(name), "reopened window for " + title)
        viewer = document_for(control(process, "Close dashboard window"))
        control(process, title + " content", viewer, pyatspi.ROLE_HEADING)
        subprocess.run(["xdotool", "windowactivate", "--sync", reopened, "key", "alt+F4"], check=True)
        wait_for(process, lambda: not visible_windows(name), "window manager closed the reopened board")


def saved_grid(process, main, restarted):
    """Save a subset, then verify that its detached window stays scoped after restart."""
    if restarted:
        activate(control(process, "Stations", main, role=None))
    else:
        activate(control(process, "Create grid", main))
        control(process, "Grid name", main, role=None)
        subprocess.run(["xdotool", "type", "Stations"], check=True)
        subprocess.run(["xdotool", "key", "Return"], check=True)
        control(process, "Stations", main, role=None)
        for title in ("Amber", "Green"):
            subprocess.run(["xdotool", "type", title], check=True)
            subprocess.run(["xdotool", "key", "Down", "Return"], check=True)
            wait_for(process, lambda: card(main, title), "added " + title)
        subprocess.run(["xdotool", "key", "Escape"], check=True)
    layout(process, main, ("Amber", "Green"), set())
    assert not card(main, "Blue")
    activate(control(process, "Fullscreen grid", main))
    title = "Stations — Gent Grid"
    xid, = wait_for(process, lambda: visible_windows(title), "independent grid window")
    wait_for(process, lambda: fullscreen_window(xid), "grid entered fullscreen")
    close = control(process, "Close grid window")
    view = document_for(close)
    for board in ("Amber", "Green"):
        control(process, board + " content", view, pyatspi.ROLE_HEADING)
    assert not find(None, "Blue content", root=view, showing=False)
    subprocess.run(["xdotool", "key", "Escape"], check=True)
    wait_for(process, lambda: not fullscreen_window(xid), "grid left fullscreen")
    assert close.queryAction().doAction(0)
    wait_for(process, lambda: not visible_windows(title), "closed only the grid")
    activate(control(process, "All", main, role=pyatspi.ROLE_TOGGLE_BUTTON))


def exercise_board_windows(cli, home, env, stop):
    order = ("Green", "Amber", "Blue")
    with ExitStack() as publishers:
        clients = {}
        for title in TITLES:
            client = Client([*cli, "mcp", "serve", "--binding", home / (title + ".key")])
            publishers.callback(client.close)
            clients[title] = client
            client.call("gent_register", {"name": title + " fixture", "provider": "generic-mcp"})
            client.call("gent_dashboard_publish", {"expected_revision": 0, "title": title,
                        "html": f"<h1>{title} content</h1><button>Focus {title}</button>",
                        "actions": [{"id": "review", "label": "Review " + title, "message": "Review " + title + "."}]})
            publishers.callback(client.call, "gent_dashboard_delete", {"expected_revision": 1})
        for restarted in (False, True):
            with ExitStack() as session:
                tray = session.enter_context(closing(TrayHost(home / "desktop.sock")))
                process = subprocess.Popen([*cli, "desktop"], env=env)
                session.callback(stop, process)
                main = document_for(control(process, "Dashboard", role=pyatspi.ROLE_PAGE_TAB))
                if not restarted:
                    layout(process, main, TITLES, set())
                    activate(control(process, "Blue", main))
                    layout(process, main, TITLES, {"Blue"})
                    drag(process, main, TITLES, cancel=True)
                    layout(process, main, TITLES, {"Blue"})
                    drag(process, main, TITLES, cancel=False, from_title=True)
                layout(process, main, order, {"Blue"})
                mini = open_panel(process, tray)
                layout(process, mini, order, {"Blue"})
                if not restarted:
                    drag(process, mini, order, cancel=True)
                    assert visible_windows("Gent Dashboards"), "first Escape during reorder dismissed the mini"
                    layout(process, mini, order, {"Blue"})
                    xid, = visible_windows("Gent Dashboards")
                    activate(control(process, "Enter dashboard fullscreen", mini, role=None))
                    wait_for(process, lambda: fullscreen_window(xid), "mini fullscreen before reorder")
                    control(process, "Exit dashboard fullscreen", mini, role=None)
                    # Openbox and the fullscreen button can both update while
                    # WebKit still lays out the cards at the docked size.
                    display = Gdk.Display.get_default()
                    window = GdkX11.X11Window.foreign_new_for_display(display, int(xid))
                    monitor = display.get_monitor_at_window(window).get_geometry()
                    full = (monitor.x, monitor.y, monitor.width, monitor.height)
                    wait_for(process, lambda: tuple(mini.queryComponent().getExtents(pyatspi.DESKTOP_COORDS)) == full,
                             "fullscreen WebKit viewport before reorder")
                    columns = drag(process, mini, order, cancel=True, columns=None)
                    layout(process, mini, order, {"Blue"})
                    # The gallery is hidden from accessibility while the chooser is open.
                    def same_tracks():
                        bounds = [card(mini, name).queryComponent().getExtents(pyatspi.DESKTOP_COORDS)
                                  for name in order]
                        return sum(abs(b.y - bounds[0].y) <= 1 for b in bounds) == columns
                    wait_for(process, same_tracks, "fullscreen chooser matches gallery columns")
                    assert fullscreen_window(xid), "cancelling reorder also left fullscreen"
                    choose_mini_grid_size(process, mini, xid, home)
                    activate(control(process, "Focus Green", mini))
                    subprocess.run(["xdotool", "key", "Escape"], check=True)
                    wait_for(process, lambda: not fullscreen_window(xid), "next Escape returned mini to dock")
                activate(control(process, "Blue", mini))
                layout(process, mini, order, set())
                layout(process, main, order, set())
                if not restarted:
                    activate(control(process, "Blue", mini))
                    layout(process, main, order, {"Blue"})
                    activate(control(process, "Close dashboard panel", mini))
                    wait_for(process, lambda: not visible_windows("Gent Dashboards"), "mini closed")
                    board_window(process, main, "Amber", False, clients["Amber"])
                else:
                    board_window(process, mini, "Blue", True, clients["Blue"])
                    wait_for(process, lambda: not visible_windows("Gent Dashboards"), "mini dismissed on popout")
                    layout(process, main, order, set())
                saved_grid(process, main, restarted)
                tray.menu("Daemon running", lambda check, msg: wait_for(process, check, msg))("Quit Gent Desktop")
                assert process.wait(timeout=10) == 0
