"""Drive the trusted WebKit presenter through Linux accessibility actions."""
from contextlib import contextmanager, ExitStack
from multiprocessing import get_context
import os
from pathlib import Path
import signal
import subprocess
import time

import gi
import pyatspi
from mcp_client import Client

gi.require_version("Gdk", "3.0")
gi.require_version("GdkX11", "3.0")
from gi.repository import Gdk, GdkX11, GLib

# The same native window can show a loading title until WebKit clears the
# previous board. Both titles count as mapped for first-key and dismissal tests.
TRAY_TITLES = "(Gent Dashboards|Loading dashboards…)"


def wait_for(process, read, description, timeout=30, *, interval=.15):
    until = time.monotonic() + timeout
    while time.monotonic() < until:
        if process.poll() is not None:
            raise RuntimeError(f"Gent Desktop exited with {process.returncode} before {description}")
        result = read()
        if result:
            print("verified", description, flush=True)
            return result
        time.sleep(interval)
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


def pointer_click(item):
    box = item.queryComponent().getExtents(pyatspi.DESKTOP_COORDS)
    assert box.width > 0 and box.height > 0
    subprocess.run(["xdotool", "mousemove", str(box.x + box.width // 2),
                    str(box.y + box.height // 2), "click", "1"], check=True)


def window_bounds(window):
    _, x, y = window.get_origin()
    size = window.get_geometry()
    return x, y, size.width, size.height


SIZING_BOARD = """<!doctype html><html><head><meta charset="utf-8">
<style>
body, h1 { margin: 0 }
#content { height: 760px }
@media (max-width: 500px) { #content { height: 960px } }
#bounded { height: clamp(24px, 20vh, 200px) }
#more { height: 240px }
#details:focus ~ #focus-space { height: 96px }
</style></head><body>
<h1>Second tray content</h1>
<button id="toggle">Change board height</button>
<button id="details">Focus details</button>
<div id="content"></div><div id="bounded"></div><div id="more" hidden></div><div id="focus-space"></div>
<button id="tail">Board tail</button>
<script>
const more = document.getElementById("more");
const root = document.scrollingElement;
const toggle = document.getElementById("toggle");
// The chart grows with its viewport. A visible tail can precede its final size.
function reportFit() {
    const bottom = Math.ceil(document.body.getBoundingClientRect().bottom + scrollY);
    const label = more.hidden ? "Expand fitted board" : "Collapse fitted board";
    toggle.setAttribute("aria-label", innerHeight === bottom ? label : "Fitting board");
}
new ResizeObserver(reportFit).observe(document.body);
window.addEventListener("resize", reportFit);
reportFit();
let wheeled = false, innerScrolled = false;
document.addEventListener("wheel", () => { wheeled = true; }, {passive: true});
document.addEventListener("scroll", () => { if (wheeled && root.scrollTop) innerScrolled = true; });
toggle.onclick = () => {
    if (!more.hidden) {
        // Focus changes layout on the very resize that acknowledges the collapse.
        const before = innerHeight;
        function focusOnShrink() {
            if (innerHeight >= before) return;
            window.removeEventListener("resize", focusOnShrink);
            document.getElementById("details").focus({preventScroll: true});
        }
        window.addEventListener("resize", focusOnShrink);
    }
    more.hidden = !more.hidden;
    reportFit();
};
document.getElementById("tail").onclick = event => {
    const fits = root.scrollHeight <= root.clientHeight + 1;
    event.target.textContent = wheeled && !innerScrolled && !root.scrollTop && fits
        ? "Reached tail without inner scroll" : "Board has inner scroll";
};
</script></body></html>"""


def exercise_board_sizes(process, document, window, area, tall_title, short_title):
    def bounds(item):
        return item.queryComponent().getExtents(pyatspi.DESKTOP_COORDS)

    tall, short = [find(pyatspi.ROLE_ARTICLE, name, root=document, exact=True, showing=False)
                   for name in (tall_title, short_title)]
    viewport = bounds(document)
    wait_for(process, lambda: bounds(tall).height > viewport.height and 0 < bounds(short).height < viewport.height / 2,
             "tall and short boards have independent natural heights", timeout=8)
    tail = find(pyatspi.ROLE_PUSH_BUTTON, "Board tail", root=tall, exact=True, showing=False)

    def tail_fits():
        card_box, tail_box = bounds(tall), bounds(tail)
        gap = (card_box.y + card_box.height) - (tail_box.y + tail_box.height)
        return 0 <= gap < tail_box.height

    wait_for(process, tail_fits, "cold board includes its full viewport-relative block and tail", timeout=5)
    toggle = wait_for(process, lambda: find(pyatspi.ROLE_PUSH_BUTTON, "Expand fitted board", root=tall, exact=True),
                      "cold frame matches its content height", timeout=5)
    original = bounds(tall).height
    pointer_click(toggle)
    wait_for(process, lambda: toggle.name == "Collapse fitted board" and abs(bounds(tall).height - original - 240) <= 1,
             "expanded frame fits the additional 240px", timeout=5)
    pointer_click(toggle)
    details = find(pyatspi.ROLE_PUSH_BUTTON, "Focus details", root=tall, exact=True)
    wait_for(process, lambda: details.getState().contains(pyatspi.STATE_FOCUSED) and
             abs(bounds(tall).height - original - 96) <= 1,
             "CSS focus expansion fitted during the iframe shrink", timeout=5)

    # Cross the authored media breakpoint using the real panel control.
    grip = find(pyatspi.ROLE_PUSH_BUTTON, "Resize left edge", root=document, exact=True)
    assert grip.queryComponent().grabFocus()
    wait_for(process, lambda: abs(bounds(tall).height - original) <= 1,
             "blur restored the original board height", timeout=5)
    steps = (viewport.width - 400) // 16
    assert steps > 0
    subprocess.run(["xdotool", "key", "--repeat", str(steps), "--delay", "55", "Right"], check=True)
    panel_geometry(process, window, area, viewport.width - 16 * steps, viewport.height)
    wait_for(process, lambda: bounds(tall).height >= original + 199, "board reflowed in the narrowed panel", timeout=5)

    view = bounds(document)
    bottom = view.y + view.height
    start_y = bounds(tall).y
    assert bounds(tail).y >= bottom and bounds(short).y >= bottom
    bay = bounds(find(pyatspi.ROLE_LANDMARK, "Dashboard list", root=document, exact=True))
    end = bay.x + bay.width
    # WebKitGTK paints the overlay thumb at the right edge of the scrollport.
    x, y = end - 4, bay.y + 28
    assert max(box.x + box.width for box in (bounds(tall), bounds(short))) <= x < end <= view.x + view.width, \
        "the scrollbar must be beside the cards and inside the panel"
    subprocess.run(["xdotool", "mousemove", str(x), str(y), "sleep", "0.25", "mousedown", "1"], check=True)
    try:
        subprocess.run(["xdotool", "mousemove", str(x), str(y + 60)], check=True)
        wait_for(process, lambda: bounds(tall).y < start_y, "scrollbar drag moved the outer list", timeout=5)
        subprocess.run(["xdotool", "mousemove", str(x), str(y)], check=True)
    finally:
        subprocess.run(["xdotool", "mouseup", "1"], check=True)
    wait_for(process, lambda: abs(bounds(tall).y - start_y) <= 1, "scrollbar drag restored list position", timeout=5)
    assert window_bounds(window) == (view.x, view.y, view.width, view.height)
    # Start over the authored control. Scrolling the board list moves both cards.
    hit = bounds(toggle)
    x, y = hit.x + hit.width // 2, hit.y + hit.height // 2
    assert view.x <= x < view.x + view.width and view.y <= y < bottom
    subprocess.run(["xdotool", "mousemove", str(x), str(y)], check=True)
    for _ in range(40):
        if bounds(short).y + bounds(short).height <= bottom and bounds(tail).y >= view.y:
            break
        subprocess.run(["xdotool", "click", "5"], check=True)
    assert bounds(tall).y < start_y and bounds(short).y + bounds(short).height <= bottom, \
        "wheel over the board must bring the next card into the panel"
    pointer_click(tail)
    wait_for(process, lambda: find(pyatspi.ROLE_PUSH_BUTTON, "Reached tail without inner scroll",
                                   root=tall, exact=True), "physical click reached the authored tail", timeout=5)
    next_button = find(pyatspi.ROLE_PUSH_BUTTON, "Fixture board focus", root=short, exact=True)
    pointer_click(next_button)
    wait_for(process, lambda: next_button.getState().contains(pyatspi.STATE_FOCUSED),
             "physical click reached the next board after the wheel scroll", timeout=5)


def panel_geometry(process, window, area, width, height, *, left=None):
    """Read the presenter's X11 client bounds after the window manager applies the change."""
    current = None
    def read():
        nonlocal current
        current = window_bounds(window)
        wanted = (area.x + area.width - width if left is None else left, area.y, width, height)
        return current if all(abs(a - b) <= 1 for a, b in zip(current, wanted)) else None
    try:
        return wait_for(process, read, f"docked {width}×{height} at work area "
                        f"{area.x},{area.y} {area.width}×{area.height}", timeout=8)
    except RuntimeError as error:
        raise AssertionError(f"{error}; observed X11 bounds {current}") from error


def exercise_fullscreen(process, window, document, heading, mini=False):
    xid = str(window.get_xid())
    monitor = window.get_display().get_monitor_at_window(window).get_geometry()
    full = (monitor.x, monitor.y, monitor.width, monitor.height)
    saved = window_bounds(window)
    assert saved != full

    def button(label):
        item = wait_for(process, lambda: find(None, label, exact=True, root=document), label)
        assert item.getRole() in (pyatspi.ROLE_PUSH_BUTTON, pyatspi.ROLE_TOGGLE_BUTTON)
        return item

    def await_state(expected, description):
        observed = None
        def read():
            nonlocal observed
            atoms = subprocess.check_output(["xprop", "-id", xid, "_NET_WM_STATE"], text=True)
            active = "_NET_WM_STATE_FULLSCREEN" in atoms.replace(",", " ").split()
            observed = (active, window_bounds(window))
            return observed == (expected, full if expected else saved)
        try:
            wait_for(process, read, description, timeout=8)
        except RuntimeError as error:
            raise AssertionError(f"{error}; observed fullscreen, X11 bounds {observed}") from error

    for exit_method in ("button", "Escape"):
        pointer_click(button("Enter dashboard fullscreen"))
        await_state(True, f"native fullscreen {full} on window {xid}")
        leave = button("Exit dashboard fullscreen")
        assert find(pyatspi.ROLE_HEADING, heading, exact=True, root=document)
        if exit_method == "button":
            pointer_click(leave)
        else:
            # The embedded board has its own WebKit document and keyboard focus.
            inside = find(pyatspi.ROLE_PUSH_BUTTON, "Fixture board focus", exact=True, root=document)
            inside.queryComponent().scrollTo(pyatspi.SCROLL_ANYWHERE)
            pointer_click(inside)
            wait_for(process, lambda: inside.getState().contains(pyatspi.STATE_FOCUSED),
                     "keyboard focus inside the sandboxed dashboard")
            subprocess.run(["xdotool", "key", "Escape"], check=True)
        await_state(False, f"{exit_method} restored window {xid} to {saved}")
        button("Enter dashboard fullscreen")
        if not mini:
            tab = find(pyatspi.ROLE_PAGE_TAB, "Dashboard", exact=True, root=document)
            assert tab and tab.getState().contains(pyatspi.STATE_SELECTED)
    if mini:
        subprocess.run(["xdotool", "key", "Escape"], check=True)
        wait_for(process, lambda: not visible_windows(TRAY_TITLES), "second Escape dismissed restored panel")


def resize_panel(process, window, area, document):
    def grip(name):
        return wait_for(process, lambda: find(pyatspi.ROLE_PUSH_BUTTON, "Resize " + name,
                                              exact=True, root=document), "Resize " + name)

    width, height = area.width // 2, area.height // 2
    panel_geometry(process, window, area, width, height)
    for removed in ("Resize right edge", "Resize bottom-right corner"):
        assert not find(pyatspi.ROLE_PUSH_BUTTON, removed, exact=True, root=document, showing=False)
    # Probe the old WebKit handles and the outermost native resize strip.
    right = area.x + area.width
    for x, y in [(right - 1, area.y + height // 2), (right - 6, area.y + height // 2),
                 (right - 1, area.y + height - 1), (right - 9, area.y + height - 9),
                 (right - 12, area.y + height - 1)]:
        subprocess.run(["xdotool", "mousemove", str(x), str(y), "mousedown", "1"], check=True)
        try:
            subprocess.run(["xdotool", "sleep", "0.15", "mousemove", str(x - 40), str(y - 32),
                            "sleep", "0.15"], check=True)
        finally:
            subprocess.run(["xdotool", "mouseup", "1"], check=True)
        panel_geometry(process, window, area, width, height)
    assert grip("bottom-left corner").queryComponent().grabFocus()
    for key, dx, dy in [("Left", 16, 0), ("Down", 0, 16), ("Right", -16, 0), ("Up", 0, -16)]:
        subprocess.run(["xdotool", "key", key], check=True)
        width, height = width + dx, height + dy
        panel_geometry(process, window, area, width, height)
    # Use diagonal travel on single-axis handles too.
    for edge, inset, dx, dy, dw, dh in [
        ("top edge", 0, -12, 24, 0, -24),
        ("bottom edge", 0, -18, 32, 0, 32), ("left edge", 0, -40, 14, 40, 0),
        ("bottom-left corner", 0, -48, 32, 48, 32),
        # Inside the native border strip the WebKit grip receives the press.
        ("bottom-left corner", 8, -12, 10, 12, 10),
    ]:
        box = grip(edge).queryComponent().getExtents(pyatspi.DESKTOP_COORDS)
        gx, gy = box.x + box.width // 2, box.y + box.height // 2
        assert box.width > 0 and box.height > 0
        if "left" in edge:
            gx = area.x + area.width - width + inset
        if "top" in edge:
            gy = area.y + inset
        if "bottom" in edge:
            gy = area.y + height - 1 - inset
        assert box.x <= gx < box.x + box.width and box.y <= gy < box.y + box.height
        subprocess.run(["xdotool", "mousemove", str(gx), str(gy), "mousedown", "1"], check=True)
        try:
            subprocess.run(["xdotool", "sleep", "0.3", "mousemove", str(gx + dx // 2),
                            str(gy + dy // 2)], check=True)
            panel_geometry(process, window, area, width + dw // 2, height + dh // 2)
            # Release at the final coordinate, then immediately move without a
            # button. Only the held travel may contribute to the saved size.
            subprocess.run(["xdotool", "mousemove", str(gx + dx), str(gy + dy), "mouseup", "1",
                            "mousemove", str(area.x + area.width // 2), str(area.y + area.height // 2),
                            "sleep", "0.06"], check=True)
        finally:
            subprocess.run(["xdotool", "mouseup", "1"], check=True)
        width, height = width + dw, height + dh
        panel_geometry(process, window, area, width, height)
    return width, height


@contextmanager
def panel_workarea(process, display, height=40):
    """Give the single-monitor CI desktop a real reserved area, including during fullscreen."""
    monitor = display.get_monitor(0).get_geometry()
    assert display.get_n_monitors() == 1 and (monitor.x, monitor.y) == (0, 0)
    attrs = Gdk.WindowAttr()
    attrs.window_type = Gdk.WindowType.TOPLEVEL
    attrs.wclass = Gdk.WindowWindowClass.INPUT_OUTPUT
    attrs.width, attrs.height = monitor.width, height
    attrs.x, attrs.y = 0, 0
    dock = Gdk.Window.new(None, attrs, Gdk.WindowAttributesType.X | Gdk.WindowAttributesType.Y)
    dock.set_type_hint(Gdk.WindowTypeHint.DOCK)
    dock.set_decorations(Gdk.WMDecoration(0))
    dock.set_accept_focus(False)
    dock.set_geometry_hints(Gdk.Geometry(), Gdk.WindowHints.USER_POS)
    display.sync()
    xid = str(dock.get_xid())
    try:
        for prop, values in (("_NET_WM_STRUT", (0, 0, height, 0)),
                             ("_NET_WM_STRUT_PARTIAL", (0, 0, height, 0, 0, 0, 0, 0, 0, monitor.width - 1, 0, 0))):
            subprocess.run(["xprop", "-id", xid, "-f", prop, "32c", "-set", prop,
                            ", ".join(map(str, values))], check=True)
        dock.show()
        display.sync()
        def reserved():
            values = subprocess.check_output(["xprop", "-root", "_NET_WORKAREA"], text=True)
            return values.partition(" = ")[2].strip().split(", ")[:4] == [
                "0", str(height), str(monitor.width), str(monitor.height - height)]
        wait_for(process, reserved, "Openbox reserved the top panel", timeout=5)
        dock.move(0, 0)
        display.sync()
        wait_for(process, lambda: window_bounds(dock) == (0, 0, monitor.width, height),
                 "mapped X11 dock covers its reservation", timeout=5)
        area = monitor.copy()
        area.y += height
        area.height -= height
        yield [area]
    finally:
        dock.destroy()
        display.sync()


def exercise_tray_dashboard(process, tray, publisher, cli, home, *, workareas=None):
    display = Gdk.Display.get_default()
    if workareas is None and display.get_n_monitors() == 1:
        with panel_workarea(process, display) as areas:
            return exercise_panel(process, tray, publisher, cli, home, areas)
    if workareas is None:
        workareas = [display.get_monitor(i).get_workarea() for i in range(display.get_n_monitors())]
    return exercise_panel(process, tray, publisher, cli, home, workareas)


def mapped_panel(process, tray, area):
    tray.activate(area.x + area.width // 2, area.y + 24)
    xid, = wait_for(process, lambda: visible_windows(TRAY_TITLES), "separate tray window", interval=.005)
    return xid


def foreground_editor():
    """Run a normal GTK client that records real input before the tray host activates Gent."""
    gi.require_version("Gtk", "3.0")
    from gi.repository import Gtk

    window = Gtk.Window(title="Tray fixture application")
    entry = Gtk.Entry()
    entry.get_accessible().set_name("Foreground editor")
    window.add(entry)
    window.show_all()
    Gtk.main()


def tray_content(text, role=None):
    # WebKit can keep the close button's AT-SPI parent pointing to a retired
    # document. Walk down the live tree and require both visible controls in
    # the same tray document on every observation.
    try:
        document = find(pyatspi.ROLE_DOCUMENT_WEB, "Gent Dashboards", exact=True)
        if document is None:
            return None
        close = find(pyatspi.ROLE_PUSH_BUTTON, "Close dashboard panel", root=document, exact=True)
        if close is not None and find(role, text, root=document, exact=True):
            return close, document
    except GLib.Error as error:
        if error.domain != "atspi_error" or "Object does not exist" not in error.message:
            raise
    return None


def panel_content(process, xid, heading):
    close, document = wait_for(process, lambda: tray_content(heading, pyatspi.ROLE_HEADING),
                               "authored dashboard in the tray window")
    native = GdkX11.X11Window.foreign_new_for_display(Gdk.Display.get_default(), int(xid))
    return close, document, native


@contextmanager
def frozen_web_content(presenter_pid):
    # A sandbox wrapper can sit between the presenter and its content processes.
    children = {}
    for line in subprocess.check_output(["ps", "-eo", "pid=,ppid="], text=True).splitlines():
        pid, parent = map(int, line.split())
        children.setdefault(parent, []).append(pid)
    remaining = [presenter_pid]
    stopped = []
    with ExitStack() as cleanup:
        while remaining:
            parent = remaining.pop()
            for pid in children.get(parent, []):
                remaining.append(pid)
                proc = Path(f"/proc/{pid}")
                if (proc / "exe").resolve().name != "WebKitWebProcess":
                    continue
                fd = os.pidfd_open(pid)
                cleanup.callback(os.close, fd)
                signal.pidfd_send_signal(fd, signal.SIGSTOP)
                cleanup.callback(signal.pidfd_send_signal, fd, signal.SIGCONT)
                stopped.append(proc)
        assert stopped, "no WebKit content process belongs to the fixture presenter"
        until = time.monotonic() + 2
        while not all("State:\tT" in (proc / "status").read_text() for proc in stopped):
            assert time.monotonic() < until, "WebKit did not stop"
            time.sleep(.01)
        yield


def reopen_before_clear(process, tray, area, heading):
    xid = mapped_panel(process, tray, area)
    _, _, native = panel_content(process, xid, heading)
    presenter = int(subprocess.check_output(["xdotool", "getwindowpid", xid]))

    def shows_board_color():
        x, y, width, height = window_bounds(native)
        image = Gdk.pixbuf_get_from_window(Gdk.get_default_root_window(), x, y, width, height)
        assert image is not None
        pixel = bytes([250, 0, 200]) + (b"\xff" if image.get_has_alpha() else b"")
        return pixel * 12 in image.get_pixels()

    wait_for(process, shows_board_color, "authored board color painted on the X11 display")
    with frozen_web_content(presenter):
        tray.activate(30, 30)
        wait_for(process, lambda: not visible_windows(TRAY_TITLES), "hid mini before WebKit could clear it", timeout=2)
        assert mapped_panel(process, tray, area) == xid
        wait_for(process, lambda: visible_windows("Loading dashboards…") == [xid],
                 "same mini mapped with its native loading cover", timeout=2)
        end = time.monotonic() + .4
        while time.monotonic() < end:
            assert not shows_board_color(), "reopened mini exposed pixels of its previous board"
            time.sleep(.015)
        subprocess.run(["xdotool", "key", "Escape"], check=True, timeout=2)
        wait_for(process, lambda: not visible_windows(TRAY_TITLES), "native Escape dismissed covered mini", timeout=2)
        assert mapped_panel(process, tray, area) == xid
    close, _, _ = panel_content(process, xid, heading)
    wait_for(process, shows_board_color, "current open rendered after WebKit resumed")
    pointer_click(close)
    wait_for(process, lambda: not visible_windows(TRAY_TITLES), "closed recovered mini")


def move_panel(process, document, native, area, width, height):
    heading = find(pyatspi.ROLE_HEADING, "Gent Dashboards", exact=True, root=document)
    box = heading.queryComponent().getExtents(pyatspi.DESKTOP_COORDS)
    x, y = box.x + 20, box.y + box.height // 2
    start_x, start_y, _, _ = window_bounds(native)
    left = area.x + (area.width - width) // 2
    drop_x, drop_y = left + x - start_x, area.y + 80
    subprocess.run(["xdotool", "mousemove", str(x), str(y), "mousedown", "1"], check=True)
    try:
        subprocess.run(["xdotool", "sleep", "0.2", "mousemove", str(drop_x), str(drop_y)], check=True)
        wait_for(process, lambda: window_bounds(native)[:2] == (left, drop_y - (y - start_y)),
                 "held titlebar followed the pointer", timeout=5)
    finally:
        subprocess.run(["xdotool", "mouseup", "1"], check=True)
    panel_geometry(process, native, area, width, height, left=left)


def check_restarted_tray(process, tray, heading, sizes):
    display = Gdk.Display.get_default()
    if display.get_n_monitors() == 1:
        monitor = display.get_monitor(0).get_geometry()
        width, height = sizes[0]
        # First open on a smaller work area. The clamp must leave the preference intact.
        # Openbox caps a top strut at half the display height.
        reservation = min(monitor.height - height + 32, monitor.height // 2)
        with panel_workarea(process, display, reservation) as (area,):
            assert area.height < height
            close, _, native = panel_content(process, mapped_panel(process, tray, area), heading)
            panel_geometry(process, native, area, width, area.height, left=area.x + (area.width - width) // 2)
            pointer_click(close)
            wait_for(process, lambda: not visible_windows(TRAY_TITLES), "closed clamped panel")
        wait_for(process, lambda: display.get_monitor(0).get_workarea().height == monitor.height,
                 "normal work area restored")
    # Activate on the first screen even when the last drag targeted another one.
    xid = mapped_panel(process, tray, display.get_monitor(0).get_workarea())
    _, document, native = panel_content(process, xid, heading)
    monitor = display.get_monitor(len(sizes) - 1)
    area = monitor.get_workarea()
    width, height = sizes[-1]
    panel_geometry(process, native, area, width, height, left=area.x + (area.width - width) // 2)
    if len(sizes) > 1:
        monitor = display.get_monitor(0)
        area = monitor.get_workarea()
        move_panel(process, document, native, area, *sizes[0])
    # Quit from fullscreen. The supervisor must retain the user's docked size.
    enter = find(None, "Enter dashboard fullscreen", root=document, exact=True)
    assert enter.queryAction().doAction(0)
    full = monitor.get_geometry()
    wait_for(process, lambda: window_bounds(native) == (full.x, full.y, full.width, full.height),
             "restarted panel fills its display before Quit")


def exercise_panel(process, tray, publisher, cli, home, areas):
    """Exercise the SNI item on a disposable publisher after the main gallery smoke."""
    main, = visible_windows("Gent Desktop")
    panel_title = TRAY_TITLES
    menu_item = "Open Gent Desktop"
    title = "Tray fixture board"
    heading = "Published tray content"
    display = Gdk.Display.get_default()

    def open_menu(activate, description):
        activate(30, 30)
        wait_for(process, lambda: find(pyatspi.ROLE_MENU_ITEM, menu_item, exact=True), description)
        assert find(pyatspi.ROLE_MENU_ITEM, "Quit Gent Desktop", exact=True)
        assert not visible_windows(panel_title)
        subprocess.run(["xdotool", "key", "Escape"], check=True)
        wait_for(process, lambda: not find(pyatspi.ROLE_MENU_ITEM, menu_item, exact=True),
                 "dismissed native tray menu")

    def open_panel(area=areas[0], expected=heading):
        window = mapped_panel(process, tray, area)
        assert window != main
        close, document, native = panel_content(process, window, expected)
        assert not find(pyatspi.ROLE_PAGE_TAB_LIST, "", root=document, showing=False)
        assert find(pyatspi.ROLE_PUSH_BUTTON, "Hide dashboard", root=document, exact=True)
        assert not find(pyatspi.ROLE_HEADING, "Example dashboard", root=document, showing=False)
        assert not find(pyatspi.ROLE_MENU_ITEM, menu_item, exact=True)
        return close, document, native

    state = publisher.call("gent_dashboard_get")[0]
    assert state["board"] is None
    open_menu(tray.activate, "primary activation menu with zero published boards")
    reply = publisher.call("gent_dashboard_publish", {
        "expected_revision": state["revision"], "title": title,
        "html": f'<h1 style="background:#fa00c8">{heading}</h1><button>Fixture board focus</button>'})[0]
    try:
        wait_for(process, lambda: find(pyatspi.ROLE_HEADING, heading, exact=True),
                 "published board in the main gallery", timeout=45)
        main_tab = find(pyatspi.ROLE_PAGE_TAB, "Dashboard", exact=True)
        main_doc = pyatspi.findAncestor(main_tab, lambda node: node.getRole() == pyatspi.ROLE_DOCUMENT_WEB)
        exercise_fullscreen(process, GdkX11.X11Window.foreign_new_for_display(display, int(main)), main_doc, heading)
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
        other = get_context("spawn").Process(target=foreground_editor)
        other.start()
        try:
            xid, = wait_for(process, lambda: visible_windows("Tray fixture application"), "other app window")
            editor = wait_for(process, lambda: find(pyatspi.ROLE_TEXT, "Foreground editor", exact=True),
                              "other app editor").queryText()
            def focus_other():
                key = "y" if editor.getText(0, -1) == "x" else "x"
                subprocess.run(["xdotool", "windowactivate", "--sync", xid, "mousemove", "--window", xid,
                                "28", "12", "click", "1", "key", "ctrl+a", key], check=True, timeout=5)
                wait_for(process, lambda: editor.getText(0, -1) == key, "keyboard input reached the other app")
                assert subprocess.check_output(["xdotool", "getactivewindow"], text=True).strip() == xid

            for opening, key in (("cold", "space"), ("warm", "Escape"), ("warm", "space")):
                focus_other()
                mapped_panel(process, tray, areas[0])
                # No AX or focus wait between X11 map and the untargeted first key.
                subprocess.run(["xdotool", "key", key], check=True)
                wait_for(process, lambda: not visible_windows(panel_title),
                         f"first {key} dismissed the {opening} panel at map", timeout=5)
            reopen_before_clear(process, tray, areas[0], heading)
            focus_other()
            close, document, native = open_panel()
            active = subprocess.check_output(["xdotool", "getactivewindow"], text=True).strip()
            assert active == str(native.get_xid()), f"expected active mini {native.get_xid()}, got {active}"
            assert close.getState().contains(pyatspi.STATE_FOCUSED), "Close lacked initial keyboard focus"
            subprocess.run(["xdotool", "key", "Tab"], check=True)
            wait_for(process, lambda: pyatspi.findDescendant(document, lambda item:
                     item != close and item.getRole() != pyatspi.ROLE_DOCUMENT_WEB and
                     item.getState().contains(pyatspi.STATE_FOCUSED)), "Tab moved focus inside the panel")
            subprocess.run(["xdotool", "key", "Escape"], check=True)
            wait_for(process, lambda: not visible_windows(panel_title), "Escape dismissed the panel after Tab")
            focus_other()
            close, document, native = open_panel()
            panel_geometry(process, native, areas[0], areas[0].width // 2, areas[0].height // 2)
            # As in tray_content, the close button's cached AT-SPI parent
            # can refer to the document retired on the previous dismissal.
            toolbar = pyatspi.findDescendant(document, lambda item:
                item.getRole() in (pyatspi.ROLE_LANDMARK, pyatspi.ROLE_TOOL_BAR) and
                find(pyatspi.ROLE_PUSH_BUTTON, "Close dashboard panel", root=item, exact=True))
            assert toolbar and find(pyatspi.ROLE_HEADING, "Gent Dashboards", root=toolbar, exact=True), \
                "expected the branded Gent Dashboards heading in the tray toolbar"
            first_card = find(pyatspi.ROLE_ARTICLE, title, root=document, exact=True)
            view, bar, card = [item.queryComponent().getExtents(pyatspi.DESKTOP_COORDS)
                               for item in (document, toolbar, first_card)]
            assert abs(bar.x - view.x) <= 1 and abs(bar.y - view.y) <= 1 and \
                abs((bar.x + bar.width) - (view.x + view.width)) <= 1, f"toolbar {bar} vs webview {view}"
            assert bar.height > 0 and card.y >= bar.y + bar.height, f"first card {card} vs toolbar {bar}"
            pointer_click(close)
            wait_for(process, lambda: not visible_windows(panel_title), "first physical click dismissed header ×")
        finally:
            other.terminate()
            other.join(timeout=5)
        assert preserved()
        close, document, native = open_panel()
        saved = resize_panel(process, native, areas[0], document)
        exercise_fullscreen(process, native, document, heading, mini=True)
        assert preserved()
        close, document, native = open_panel()
        panel_geometry(process, native, areas[0], *saved)
        gear = find(pyatspi.ROLE_PUSH_BUTTON, menu_item, exact=True, root=document)
        pointer_click(gear)
        wait_for(process, lambda: not visible_windows(panel_title) and
                 subprocess.check_output(["xdotool", "getactivewindow"], text=True).strip() == main,
                 "gear returned to the open main window")
        assert preserved()
        # On a multi-output display, visit another monitor before returning to the resized one.
        if len(areas) > 1:
            close, document, native = open_panel(areas[1])
            second_width, second_height = areas[1].width // 2, areas[1].height // 2
            panel_geometry(process, native, areas[1], second_width, second_height)
            grip = find(pyatspi.ROLE_PUSH_BUTTON, "Resize bottom edge", exact=True, root=document)
            assert grip.queryComponent().grabFocus()
            subprocess.run(["xdotool", "key", "Down"], check=True)
            panel_geometry(process, native, areas[1], second_width, second_height + 16)
            exercise_fullscreen(process, native, document, heading, mini=True)
        field.queryComponent().scrollTo(pyatspi.SCROLL_ANYWHERE)
        box = field.queryComponent().getExtents(pyatspi.DESKTOP_COORDS)
        close, _, native = open_panel()
        panel_geometry(process, native, areas[0], *saved)
        surface = pyatspi.findAncestor(close, lambda item: item.getRole() == pyatspi.ROLE_FRAME)
        panel = surface.queryComponent().getExtents(pyatspi.DESKTOP_COORDS)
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
        if len(areas) > 1:
            close, _, native = open_panel(areas[1])
            panel_geometry(process, native, areas[1], second_width, second_height + 16)
            pointer_click(close)
            wait_for(process, lambda: not visible_windows(panel_title), "dismissed second monitor's resized panel")
        click(process, pyatspi.ROLE_PUSH_BUTTON, "Cancel", exact=True, scroll=True)
        subprocess.run(["xdotool", "key", "alt+F4"], check=True)
        wait_for(process, lambda: not visible_windows("Gent Desktop"), "main window hidden")
        close, document, native = open_panel()
        panel_geometry(process, native, areas[0], *saved)
        assert not visible_windows("Gent Desktop")
        pointer_click(find(pyatspi.ROLE_PUSH_BUTTON, menu_item, root=document, exact=True))
        wait_for(process, lambda: not visible_windows(panel_title), "gear dismissed standalone tray window")
        wait_for(process, lambda: visible_windows("Gent Desktop") == [main], "same main window reopened")
        with ExitStack() as cleanup:
            second = Client([*cli, "mcp", "serve", "--binding", home / "tray-second.key"])
            cleanup.callback(second.close)
            second.call("gent_register", {"name": "Second tray fixture", "provider": "generic-mcp"})
            second_heading = "Second tray content"
            second.call("gent_dashboard_publish", {"expected_revision": 0, "title": "Second tray board",
                        "html": SIZING_BOARD})
            cleanup.callback(second.call, "gent_dashboard_delete", {"expected_revision": 1})
            main_tab = wait_for(process, lambda: find(pyatspi.ROLE_PAGE_TAB, "Dashboard", exact=True),
                                "main dashboard after opening via gear")
            assert main_tab.getState().contains(pyatspi.STATE_SELECTED)
            main_doc = pyatspi.findAncestor(main_tab, lambda node: node.getRole() == pyatspi.ROLE_DOCUMENT_WEB)
            _, document, native = open_panel(expected=second_heading)
            exercise_board_sizes(process, document, native, areas[0], "Second tray board", title)
            sizes = [window_bounds(native)[2:]]
            if len(areas) > 1:
                sizes.append((second_width, second_height + 16))
            destination = areas[len(sizes) - 1]
            move_panel(process, document, native, destination, *sizes[-1])
            close = find(pyatspi.ROLE_PUSH_BUTTON, "Close dashboard panel", exact=True, root=document)
            pointer_click(close)
            wait_for(process, lambda: not visible_windows(panel_title), "closed user-positioned panel")
            _, document, native = open_panel(expected=second_heading)
            panel_geometry(process, native, destination, *sizes[-1],
                           left=destination.x + (destination.width - sizes[-1][0]) // 2)
            for target in (title, "Second tray board"):
                header = find(pyatspi.ROLE_HEADING, target, root=document, exact=True, showing=False)
                card = pyatspi.findAncestor(header, lambda node: node.getRole() == pyatspi.ROLE_ARTICLE)
                hide = find(pyatspi.ROLE_PUSH_BUTTON, "Hide dashboard", root=card, exact=True, showing=False)
                hide.queryComponent().scrollTo(pyatspi.SCROLL_ANYWHERE)
                pointer_click(hide)
                if target == title:
                    wait_for(process, lambda: not find(pyatspi.ROLE_HEADING, title, root=document,
                             exact=True, showing=False), "compact hide removed only the first card")
                    assert find(pyatspi.ROLE_HEADING, second_heading, root=document, exact=True)
                    wait_for(process, lambda: not find(pyatspi.ROLE_HEADING, title, root=main_doc,
                             exact=True, showing=False) and find(pyatspi.ROLE_HEADING, "Second tray board",
                             root=main_doc, exact=True, showing=False), "main gallery kept the other card")
            wait_for(process, lambda: not visible_windows(panel_title), "last compact hide dismissed panel")
            wait_for(process, lambda: find(None, "All dashboards are hidden.", root=main_doc), "main gallery all hidden")
            open_menu(tray.activate, "primary activation menu with every board hidden")
    finally:
        publisher.call("gent_dashboard_delete", {"expected_revision": reply["revision"]})
    return sizes
