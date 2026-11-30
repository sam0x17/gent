"""Drive the trusted WebKit presenter through Linux accessibility actions."""
import subprocess
import time

import pyatspi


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


def visible_windows(title):
    result = subprocess.run(["xdotool", "search", "--onlyvisible", "--name", "^" + title + "$"],
                            text=True, capture_output=True)
    if result.returncode != 1:
        result.check_returncode()
    return result.stdout.splitlines()


def exercise_tray_dashboard(process, tray, publisher):
    """Exercise the SNI item on a disposable publisher after the main gallery smoke."""
    main, = visible_windows("Gent Desktop")
    panel_title = "Gent Dashboards"
    menu_item = "Open Gent Desktop"
    title = "Tray fixture board"
    heading = "Published tray content"

    def open_menu(activate, description):
        activate(30, 30)
        wait_for(process, lambda: find(pyatspi.ROLE_MENU_ITEM, menu_item, exact=True), description)
        assert find(pyatspi.ROLE_MENU_ITEM, "Quit Gent Desktop", exact=True)
        assert not visible_windows(panel_title)
        subprocess.run(["xdotool", "key", "Escape"], check=True)
        wait_for(process, lambda: not find(pyatspi.ROLE_MENU_ITEM, menu_item, exact=True),
                 "dismissed native tray menu")

    def open_panel():
        tray.activate(30, 30)
        window, = wait_for(process, lambda: visible_windows(panel_title), "separate tray window")
        assert window != main
        close = wait_for(process, lambda: find(pyatspi.ROLE_PUSH_BUTTON, "Close dashboard panel", exact=True),
                         "tray close button")
        document = pyatspi.findAncestor(close, lambda item: item.getRole() == pyatspi.ROLE_DOCUMENT_WEB)
        wait_for(process, lambda: find(pyatspi.ROLE_HEADING, heading, root=document, exact=True),
                 "authored dashboard in the tray window")
        assert not find(pyatspi.ROLE_PAGE_TAB_LIST, "", root=document, showing=False)
        assert not find(pyatspi.ROLE_PUSH_BUTTON, "Hide dashboard", root=document, showing=False)
        assert not find(pyatspi.ROLE_HEADING, "Example dashboard", root=document, showing=False)
        assert not find(pyatspi.ROLE_MENU_ITEM, menu_item, exact=True)
        return close

    state = publisher.call("gent_dashboard_get")[0]
    assert state["board"] is None
    open_menu(tray.activate, "primary activation menu with zero published boards")
    reply = publisher.call("gent_dashboard_publish", {
        "expected_revision": state["revision"], "title": title, "html": f"<h1>{heading}</h1>"})[0]
    try:
        wait_for(process, lambda: find(pyatspi.ROLE_HEADING, heading, exact=True),
                 "published board in the main gallery", timeout=45)
        click(process, pyatspi.ROLE_PAGE_TAB, "Settings", exact=True)
        click(process, pyatspi.ROLE_PUSH_BUTTON, "Edit full configuration", scroll=True)
        field = wait_for(process, lambda: find(pyatspi.ROLE_ENTRY, "Full configuration", exact=True),
                         "main configuration field")
        draft = "# unsaved tray fixture"
        assert field.queryComponent().grabFocus()
        subprocess.run(["xdotool", "windowactivate", "--sync", main, "key", "ctrl+a"], check=True)
        subprocess.run(["xdotool", "type", draft], check=True)
        wait_for(process, lambda: field.queryText().getText(0, -1) == draft, "unsaved main editor text")

        def preserved():
            tab = find(pyatspi.ROLE_PAGE_TAB, "Settings", exact=True)
            return (visible_windows("Gent Desktop") == [main] and tab and
                    tab.getState().contains(pyatspi.STATE_SELECTED) and field.queryText().getText(0, -1) == draft)

        open_menu(tray.context_menu, "secondary activation menu with a published board")
        close = open_panel()
        assert preserved()
        assert close.queryAction().doAction(0)
        wait_for(process, lambda: not visible_windows(panel_title), "tray window dismissed by ×")
        assert preserved()
        field.queryComponent().scrollTo(pyatspi.SCROLL_ANYWHERE)
        box = field.queryComponent().getExtents(pyatspi.DESKTOP_COORDS)
        close = open_panel()
        surface = pyatspi.findAncestor(close, lambda item: item.getRole() == pyatspi.ROLE_FRAME)
        panel = surface.queryComponent().getExtents(pyatspi.DESKTOP_COORDS)
        main_frame = pyatspi.findAncestor(field, lambda item: item.getRole() == pyatspi.ROLE_FRAME)
        main_box = main_frame.queryComponent().getExtents(pyatspi.DESKTOP_COORDS)
        assert 0 < panel.width < main_box.width and 0 < panel.height < main_box.height
        for x in (box.x + box.width - 5, box.x + 5):
            y = box.y + box.height // 2
            if not (panel.x <= x < panel.x + panel.width and panel.y <= y < panel.y + panel.height):
                break
        else:
            raise AssertionError("No exposed main editor to click outside the tray window")
        assert visible_windows(panel_title)
        subprocess.run(["xdotool", "mousemove", str(x), str(y), "click", "1"], check=True)
        wait_for(process, lambda: not visible_windows(panel_title), "tray window dismissed by outside click")
        assert preserved()
        click(process, pyatspi.ROLE_PUSH_BUTTON, "Cancel", exact=True, scroll=True)
        click(process, pyatspi.ROLE_PAGE_TAB, "Dashboard", exact=True)
        subprocess.run(["xdotool", "key", "alt+F4"], check=True)
        wait_for(process, lambda: not visible_windows("Gent Desktop"), "main window hidden")
        close = open_panel()
        assert not visible_windows("Gent Desktop")
        assert close.queryAction().doAction(0)
        wait_for(process, lambda: not visible_windows(panel_title), "closed standalone tray window")
        assert not visible_windows("Gent Desktop")
        menu = tray.menu("Daemon running", lambda read, name: wait_for(process, read, name))
        menu(menu_item)
        wait_for(process, lambda: visible_windows("Gent Desktop") == [main], "same main window reopened")
        click(process, pyatspi.ROLE_PUSH_BUTTON, "Hide dashboard", exact=True, scroll=True)
        wait_for(process, lambda: find(None, "All dashboards are hidden."), "sole tray board hidden")
        open_menu(tray.activate, "primary activation menu with every board hidden")
    finally:
        publisher.call("gent_dashboard_delete", {"expected_revision": reply["revision"]})
