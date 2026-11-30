// GTK3's X11 fallback applies the global EWMH workarea only to the primary
// monitor. On older WMs use the panel's partial struts for each physical output.
#include "linux_tray.h"
#include <gdk/gdkx.h>

static gboolean cardinals(GdkWindow *window, const char *name, gulong *out, guint count) {
    g_autofree guchar *data = NULL;
    gint format = 0, length = 0;
    GdkAtom type;
    GdkAtom cardinal = gdk_atom_intern_static_string("CARDINAL");
    if (!gdk_property_get(window, gdk_atom_intern(name, FALSE), cardinal,
                          0, 4 * count, FALSE, &type, &format, &length, &data) ||
        type != cardinal || format != 32 || length != (gint)(count * sizeof(gulong)))
        return FALSE;
    memcpy(out, data, length);
    return TRUE;
}

GdkRectangle gent_dashboard_workarea(GdkMonitor *monitor) {
    GdkRectangle fallback, bounds;
    gdk_monitor_get_workarea(monitor, &fallback);
    GdkScreen *screen = gdk_display_get_default_screen(gdk_monitor_get_display(monitor));
    if (!GDK_IS_X11_SCREEN(screen) || gdk_x11_screen_supports_net_wm_hint(
            screen, gdk_atom_intern_static_string("_GTK_WORKAREAS")))
        return fallback;

    gdk_monitor_get_geometry(monitor, &bounds);
    GdkWindow *root = gdk_screen_get_root_window(screen);
    gint scale = gdk_window_get_scale_factor(root);
    gint64 root_width = (gint64)gdk_window_get_width(root) * scale;
    gint64 root_height = (gint64)gdk_window_get_height(root) * scale;
    gint64 x = (gint64)bounds.x * scale, y = (gint64)bounds.y * scale;
    gint64 right = x + (gint64)bounds.width * scale, bottom = y + (gint64)bounds.height * scale;
    gint64 left_limit = x, top_limit = y, right_limit = right, bottom_limit = bottom;
    guint32 desktop = gdk_x11_screen_get_current_desktop(screen);
    gboolean has_strut = FALSE;
    // A listed client may disappear before XGetWindowProperty completes.
    GdkDisplay *display = gdk_screen_get_display(screen);
    gdk_x11_display_error_trap_push(display);
    GList *windows = gdk_screen_get_window_stack(screen);
    for (GList *p = windows; p; p = p->next) {
        gulong s[12] = {0}, desk;
        if (!cardinals(p->data, "_NET_WM_STRUT_PARTIAL", s, 12)) {
            if (!cardinals(p->data, "_NET_WM_STRUT", s, 4)) continue;
            s[5] = s[7] = root_height - 1;
            s[9] = s[11] = root_width - 1;
        }
        if (!(s[0] || s[1] || s[2] || s[3])) continue;
        if (cardinals(p->data, "_NET_WM_DESKTOP", &desk, 1) && desk != desktop && desk != G_MAXUINT32)
            continue;
        has_strut = TRUE;
        if (s[0] && (gint64)s[4] < bottom && (gint64)s[5] >= y)
            left_limit = MAX(left_limit, (gint64)s[0]);
        if (s[1] && (gint64)s[6] < bottom && (gint64)s[7] >= y)
            right_limit = MIN(right_limit, root_width - (gint64)s[1]);
        if (s[2] && (gint64)s[8] < right && (gint64)s[9] >= x)
            top_limit = MAX(top_limit, (gint64)s[2]);
        if (s[3] && (gint64)s[10] < right && (gint64)s[11] >= x)
            bottom_limit = MIN(bottom_limit, root_height - (gint64)s[3]);
    }
    g_list_free_full(windows, g_object_unref);
    gdk_x11_display_error_trap_pop_ignored(display);
    if (!has_strut) return fallback;
    gint left = (left_limit + scale - 1) / scale, top = (top_limit + scale - 1) / scale;
    gint width = right_limit / scale - left, height = bottom_limit / scale - top;
    return width > 0 && height > 0 ? (GdkRectangle){left, top, width, height} : fallback;
}
