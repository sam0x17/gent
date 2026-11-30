#pragma once
#include <gtk/gtk.h>

void gent_sni_start(GdkPixbuf *icon, void (*primary)(void), void (*dismiss)(void));
void gent_tray_legacy_visible(gboolean visible);
void gent_tray_anchor(gint x, gint y);
void gent_tray_open_menu(void);
gboolean gent_tray_wayland(void);
GdkRectangle gent_dashboard_workarea(GdkMonitor *monitor);
void gent_dashboard_present(GtkWindow *window, GdkMonitor *monitor);
