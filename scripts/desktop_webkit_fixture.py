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
