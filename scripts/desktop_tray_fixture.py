"""XDG StatusNotifier host used in a private D-Bus session by the Linux UI fixture."""
from queue import Empty, Queue
import threading
import time
from gi.repository import Gio, GLib


class TrayHost:
    """Receive the real indicator registration and invoke its exported D-Bus menu."""
    name = "org.kde.StatusNotifierWatcher"
    xml = """<node><interface name="org.kde.StatusNotifierWatcher">
      <method name="RegisterStatusNotifierItem"><arg type="s" direction="in"/></method>
      <property name="IsStatusNotifierHostRegistered" type="b" access="read"/>
    </interface></node>"""

    def __init__(self, desktop_socket):
        self.desktop_socket = desktop_socket
        self.endpoint = None
        self.registrations = Queue()
        iface = Gio.DBusNodeInfo.new_for_xml(self.xml).interfaces[0]
        acquired = threading.Event()
        # AT-SPI uses the main thread's default context. Keep its callbacks off the tray thread.
        context = GLib.MainContext.new()
        context.push_thread_default()
        try:
            self.bus = Gio.bus_get_sync(Gio.BusType.SESSION)
            self.object_id = self.bus.register_object("/StatusNotifierWatcher", iface, self.register,
                                                      lambda *_: GLib.Variant("b", True), None)
            self.owner = Gio.bus_own_name_on_connection(self.bus, self.name, Gio.BusNameOwnerFlags.DO_NOT_QUEUE,
                                                        lambda *_: acquired.set(), None)
        finally:
            context.pop_thread_default()
        self.loop = GLib.MainLoop.new(context, False)
        self.thread = threading.Thread(target=self.loop.run, daemon=True)
        self.thread.start()
        assert acquired.wait(5), "use a fresh D-Bus session for the fixture tray"

    def register(self, _, sender, path, iface, method, params, invocation):
        arg, = params.unpack()
        self.registrations.put((sender, arg) if arg.startswith("/") else (arg, "/StatusNotifierItem"))
        invocation.return_value(None)

    def call(self, target, path, iface, method, params):
        return self.bus.call_sync(target, path, iface, method, params, None,
                                  Gio.DBusCallFlags.NONE, 4000, None).unpack()

    def item(self):
        if self.endpoint:
            return self.endpoint
        try:
            target, item = self.registrations.get(timeout=12)
        except Empty:
            owner, = self.call("org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus",
                               "GetNameOwner", GLib.Variant("(s)", (self.name,)))
            raise AssertionError(f"No tray registration within 12s "
                                 f"(desktop socket present={self.desktop_socket.is_socket()}, "
                                 f"fixture owns watcher={owner == self.bus.get_unique_name()}, "
                                 f"watcher thread alive={self.thread.is_alive()})") from None
        self.endpoint = (target, item)
        is_menu, = self.call(target, item, "org.freedesktop.DBus.Properties", "Get",
                             GLib.Variant("(ss)", ("org.kde.StatusNotifierItem", "ItemIsMenu")))
        assert not is_menu
        return self.endpoint

    def activate(self, x, y):
        self.call(*self.item(), "org.kde.StatusNotifierItem", "Activate", GLib.Variant("(ii)", (x, y)))

    def context_menu(self, x, y):
        self.call(*self.item(), "org.kde.StatusNotifierItem", "ContextMenu", GLib.Variant("(ii)", (x, y)))

    def restart(self):
        previous = self.item()
        self.close()
        for _ in range(50):
            owned, = self.call("org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus",
                               "NameHasOwner", GLib.Variant("(s)", (self.name,)))
            if not owned:
                break
            time.sleep(.05)
        assert not owned
        self.__init__(self.desktop_socket)
        assert self.item() == previous, "the same presenter must register with a replacement watcher"

    def menu(self, state, wait):
        target, item = self.item()
        menu, = self.call(target, item, "org.freedesktop.DBus.Properties", "Get",
                          GLib.Variant("(ss)", ("org.kde.StatusNotifierItem", "Menu")))
        def ready():
            _, layout = self.call(target, menu, "com.canonical.dbusmenu", "GetLayout",
                                  GLib.Variant("(iias)", (0, 1, ["label"])))
            items = {props["label"]: index for index, props, _ in layout[2] if "label" in props}
            return items if state in items else None

        items = wait(ready, "daemon status in tray menu")

        def click(label):
            self.call(target, menu, "com.canonical.dbusmenu", "Event",
                      GLib.Variant("(isvu)", (items[label], "clicked", GLib.Variant("i", 0), 0)))
        return click

    def close(self):
        Gio.bus_unown_name(self.owner)
        self.bus.unregister_object(self.object_id)
        self.loop.quit()
        self.thread.join(3)
