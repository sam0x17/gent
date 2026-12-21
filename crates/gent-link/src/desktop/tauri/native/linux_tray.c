// GTK objects and the canonical menu server live on the presenter's GTK thread.
#include "linux_tray.h"
#include <libdbusmenu-glib/server.h>
#include <stdbool.h>

static void (*primary_action)(void), (*dismiss_action)(void);
static void (*menu_action)(const char *);
static GtkStatusIcon *legacy;
static GtkWidget *menu, *status_item;
static DbusmenuServer *server;
static DbusmenuMenuitem *root, *status_export;
static GdkPixbuf *icon;
static gint anchor_x, anchor_y;
static GtkWidget *wayland_window, *wayland_bar;
static GtkWidget *wayland_status;
static GtkWidget *primary_item, *wayland_primary;
static DbusmenuMenuitem *primary_export;
struct progress_slot {
    GtkWidget *item, *alternate;
    DbusmenuMenuitem *remote;
};
static struct progress_slot update_slot, recovery_slot;

void gent_tray_progress(bool update, const char *label) {
    struct progress_slot *slot = update ? &update_slot : &recovery_slot;
    bool visible = *label != 0;
    GtkWidget *items[] = {slot->item, slot->alternate};
    for (unsigned i = 0; i < G_N_ELEMENTS(items); ++i) {
        if (!items[i]) continue;
        gtk_widget_set_no_show_all(items[i], TRUE);
        gtk_menu_item_set_label(GTK_MENU_ITEM(items[i]), label);
        gtk_widget_set_visible(items[i], visible);
    }
    dbusmenu_menuitem_property_set(slot->remote, DBUSMENU_MENUITEM_PROP_LABEL, label);
    dbusmenu_menuitem_property_set_bool(slot->remote, DBUSMENU_MENUITEM_PROP_VISIBLE, visible);
}


gboolean gent_tray_wayland(void) {
    return g_str_has_prefix(G_OBJECT_TYPE_NAME(gdk_display_get_default()), "GdkWayland");
}

void gent_tray_anchor(gint x, gint y) {
    GdkDisplay *display = gdk_display_get_default();
    // Panels without global coordinates conventionally send zero or (-1,-1).
    if (!gent_tray_wayland() && ((x == 0 && y == 0) || (x == -1 && y == -1))) {
        GdkDevice *pointer = gdk_seat_get_pointer(gdk_display_get_default_seat(display));
        if (pointer) gdk_device_get_position(pointer, NULL, &x, &y);
    }
    anchor_x = x;
    anchor_y = y;
}

void gent_tray_present(GtkWidget *webview, bool covered) {
    GtkWindow *window = GTK_WINDOW(gtk_widget_get_toplevel(webview));
    GdkDisplay *display = gdk_display_get_default();
    GdkMonitor *monitor = NULL;
    if (gent_tray_wayland() && ((anchor_x == 0 && anchor_y == 0) || (anchor_x == -1 && anchor_y == -1))) {
        GtkApplication *app = gtk_window_get_application(window);
        GtkWindow *active = app ? gtk_application_get_active_window(app) : NULL;
        if (active && gtk_widget_get_mapped(GTK_WIDGET(active)))
            monitor = gdk_display_get_monitor_at_window(display, gtk_widget_get_window(GTK_WIDGET(active)));
    }
    if (!monitor) monitor = gdk_display_get_monitor_at_point(display, anchor_x, anchor_y);
    // show_all maps the panel and its children. Keep an uncleared document
    // out of that first mapped frame until the trusted shell acknowledges reset.
    gboolean previous = gtk_widget_get_no_show_all(webview);
    if (covered) {
        gtk_widget_set_no_show_all(webview, TRUE);
        gtk_widget_hide(webview);
        GtkWidget *label = g_object_get_data(G_OBJECT(webview), "gent-tray-loading");
        if (!label) {
            label = gtk_label_new("Loading dashboards…");
            gtk_widget_set_no_show_all(label, TRUE);
            gtk_container_add(GTK_CONTAINER(gtk_widget_get_parent(webview)), label);
            g_object_set_data(G_OBJECT(webview), "gent-tray-loading", label);
        }
        gtk_widget_show(label);
    }
    gent_dashboard_present(webview, monitor);
    if (covered) gtk_widget_set_no_show_all(webview, previous);
}

void gent_tray_uncover(GtkWidget *webview) {
    GtkWidget *label = g_object_get_data(G_OBJECT(webview), "gent-tray-loading");
    if (label) gtk_widget_hide(label);
    gtk_widget_show(webview);
}

static void present_wayland_menu(GtkWindow *window) {
    GdkMonitor *monitor = gdk_display_get_monitor_at_point(gdk_display_get_default(), anchor_x, anchor_y);
    if (monitor) {
        GdkRectangle area;
        gint width, height;
        gdk_monitor_get_workarea(monitor, &area);
        gtk_window_get_size(window, &width, &height);
        gtk_window_resize(window, MIN(width, area.width), MIN(height, area.height));
    }
    // Tao creates hidden windows with hidden children and accept-focus off.
    gtk_window_set_accept_focus(window, TRUE);
    gtk_widget_show_all(GTK_WIDGET(window));
    gtk_window_present(window);
}

void gent_tray_open_menu(void) {
    if (wayland_window) {
        // A panel D-Bus call carries no implicit input serial. Wayland may decline
        // an xdg_popup grab; use a focusable native menu window for this path.
        present_wayland_menu(GTK_WINDOW(wayland_window));
        gtk_menu_shell_select_first(GTK_MENU_SHELL(wayland_bar), TRUE);
        return;
    }
    GdkWindow *screen = gdk_get_default_root_window();
    GdkRectangle point = {anchor_x, anchor_y, 1, 1};
    GdkEvent *event = gdk_event_new(GDK_BUTTON_PRESS);
    event->button.window = g_object_ref(screen);
    event->button.time = gtk_get_current_event_time();
    event->button.button = GDK_BUTTON_SECONDARY;
    gdk_event_set_device(event, gdk_seat_get_pointer(gdk_display_get_default_seat(gdk_display_get_default())));
    gtk_menu_popup_at_rect(GTK_MENU(menu), screen, &point, GDK_GRAVITY_SOUTH_WEST, GDK_GRAVITY_NORTH_WEST, event);
    gdk_event_free(event);
}

static void selected(GtkMenuItem *item G_GNUC_UNUSED, gpointer id) {
    if (wayland_window) gtk_widget_hide(wayland_window);
    menu_action(id);
}

static void exported_selected(DbusmenuMenuitem *item G_GNUC_UNUSED, guint stamp G_GNUC_UNUSED, gpointer id) {
    dismiss_action();
    menu_action(id);
}

static gboolean about_to_show(DbusmenuMenuitem *item G_GNUC_UNUSED, gpointer data G_GNUC_UNUSED) {
    dismiss_action();
    return FALSE;
}

static gboolean menu_focus_out(GtkWidget *window, GdkEventFocus *event G_GNUC_UNUSED, gpointer data G_GNUC_UNUSED) {
    gtk_widget_hide(window);
    return FALSE;
}

static gboolean menu_key(GtkWidget *window, GdkEventKey *event, gpointer data G_GNUC_UNUSED) {
    if (event->keyval != GDK_KEY_Escape) return FALSE;
    gtk_widget_hide(window);
    return TRUE;
}

// GtkStatusIcon is the GTK3 XEmbed implementation for panels without an SNI host.
G_GNUC_BEGIN_IGNORE_DEPRECATIONS
static void legacy_primary(GtkStatusIcon *status, gpointer data G_GNUC_UNUSED) {
    GdkRectangle rect;
    if (gtk_status_icon_get_geometry(status, NULL, &rect, NULL))
        gent_tray_anchor(rect.x + rect.width/2, rect.y + rect.height/2);
    else gent_tray_anchor(0, 0);
    primary_action();
}
static void legacy_context(GtkStatusIcon *status, guint button, guint stamp, gpointer data G_GNUC_UNUSED) {
    dismiss_action();
    gtk_menu_popup(GTK_MENU(menu), NULL, NULL, gtk_status_icon_position_menu, status, button, stamp);
}

void gent_tray_legacy_visible(gboolean visible) {
    if (legacy) gtk_status_icon_set_visible(legacy, visible);
}

void gent_tray_init(const guint8 *rgba, guint width, guint height, void (*primary)(void),
                    void (*dismiss)(void), void (*action)(const char *)) {
    primary_action = primary;
    dismiss_action = dismiss;
    menu_action = action;
    g_autoptr(GBytes) bytes = g_bytes_new(rgba, (gsize)width * height * 4);
    icon = gdk_pixbuf_new_from_bytes(bytes, GDK_COLORSPACE_RGB, TRUE, 8, width, height, width * 4);
    if (!gent_tray_wayland()) {
        legacy = gtk_status_icon_new_from_pixbuf(icon);
        gtk_status_icon_set_title(legacy, "Gent Desktop");
        gtk_status_icon_set_tooltip_text(legacy, "Gent Desktop");
        g_signal_connect(legacy, "activate", G_CALLBACK(legacy_primary), NULL);
        g_signal_connect(legacy, "popup-menu", G_CALLBACK(legacy_context), NULL);
    }
    menu = g_object_ref_sink(gtk_menu_new());
    if (gent_tray_wayland()) {
        wayland_window = gtk_window_new(GTK_WINDOW_TOPLEVEL);
        gtk_window_set_title(GTK_WINDOW(wayland_window), "Gent Desktop menu");
        gtk_window_set_decorated(GTK_WINDOW(wayland_window), FALSE);
        gtk_window_set_skip_taskbar_hint(GTK_WINDOW(wayland_window), TRUE);
        gtk_window_set_resizable(GTK_WINDOW(wayland_window), FALSE);
        wayland_bar = gtk_menu_bar_new();
        gtk_menu_bar_set_pack_direction(GTK_MENU_BAR(wayland_bar), GTK_PACK_DIRECTION_TTB);
        gtk_container_add(GTK_CONTAINER(wayland_window), wayland_bar);
        gtk_widget_show(wayland_bar);
        g_signal_connect(wayland_window, "delete-event", G_CALLBACK(gtk_widget_hide_on_delete), NULL);
        g_signal_connect(wayland_window, "focus-out-event", G_CALLBACK(menu_focus_out), NULL);
        g_signal_connect(wayland_window, "key-press-event", G_CALLBACK(menu_key), NULL);
    }
    root = dbusmenu_menuitem_new();
    g_signal_connect(root, DBUSMENU_MENUITEM_SIGNAL_ABOUT_TO_SHOW, G_CALLBACK(about_to_show), NULL);
}
G_GNUC_END_IGNORE_DEPRECATIONS

static void forget_id(gpointer id, GClosure *closure G_GNUC_UNUSED) {
    g_free(id);
}

static GtkWidget *append_item(GtkWidget *shell, const char *id, const char *label, bool enabled) {
    GtkWidget *item = label ? gtk_menu_item_new_with_label(label) : gtk_separator_menu_item_new();
    gtk_widget_set_sensitive(item, enabled);
    if (id && (enabled || g_strcmp0(id, "primary") == 0))
        g_signal_connect_data(item, "activate", G_CALLBACK(selected), g_strdup(id),
                              forget_id, 0);
    gtk_menu_shell_append(GTK_MENU_SHELL(shell), item);
    gtk_widget_show(item);
    return item;
}

void gent_tray_item(const char *id, const char *label, bool enabled) {
    GtkWidget *item = append_item(menu, id, label, enabled);
    GtkWidget *alternate = wayland_bar ? append_item(wayland_bar, id, label, enabled) : NULL;
    DbusmenuMenuitem *remote = dbusmenu_menuitem_new();
    if (label) {
        dbusmenu_menuitem_property_set(remote, DBUSMENU_MENUITEM_PROP_LABEL, label);
        dbusmenu_menuitem_property_set_bool(remote, DBUSMENU_MENUITEM_PROP_ENABLED, enabled);
        if (enabled || g_strcmp0(id, "primary") == 0)
            g_signal_connect_data(remote, DBUSMENU_MENUITEM_SIGNAL_ITEM_ACTIVATED,
                G_CALLBACK(exported_selected), g_strdup(id), forget_id, 0);
    } else dbusmenu_menuitem_property_set(remote, DBUSMENU_MENUITEM_PROP_TYPE, "separator");
    dbusmenu_menuitem_child_append(root, remote);
    if (g_strcmp0(id, "primary") == 0) {
        primary_item = item;
        primary_export = remote;
        wayland_primary = alternate;
    }
    bool update = g_strcmp0(id, "update-progress") == 0;
    if (update || g_strcmp0(id, "recovery-progress") == 0) {
        struct progress_slot *slot = update ? &update_slot : &recovery_slot;
        *slot = (struct progress_slot){item, alternate, remote};
        gent_tray_progress(update, "");
    }
    if (g_strcmp0(id, "state") == 0) {
        status_item = item;
        status_export = remote;
        wayland_status = alternate;
    }
    g_object_unref(remote); // The root retains its children.
}

void gent_tray_primary(const char *label, bool enabled) {
    if (!primary_item) return;
    gtk_menu_item_set_label(GTK_MENU_ITEM(primary_item), label);
    gtk_widget_set_sensitive(primary_item, enabled);
    if (wayland_primary) {
        gtk_menu_item_set_label(GTK_MENU_ITEM(wayland_primary), label);
        gtk_widget_set_sensitive(wayland_primary, enabled);
    }
    dbusmenu_menuitem_property_set(primary_export, DBUSMENU_MENUITEM_PROP_LABEL, label);
    dbusmenu_menuitem_property_set_bool(primary_export, DBUSMENU_MENUITEM_PROP_ENABLED, enabled);
}

void gent_tray_status(const char *label) {
    if (!status_item) return;
    gtk_menu_item_set_label(GTK_MENU_ITEM(status_item), label);
    if (wayland_status) gtk_menu_item_set_label(GTK_MENU_ITEM(wayland_status), label);
    dbusmenu_menuitem_property_set(status_export, DBUSMENU_MENUITEM_PROP_LABEL, label);
}

void gent_tray_start(void) {
    server = dbusmenu_server_new("/Menu");
    dbusmenu_server_set_root(server, root);
    gent_sni_start(icon, primary_action, dismiss_action);
}
