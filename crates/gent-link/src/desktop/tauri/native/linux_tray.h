#pragma once
#include <gtk/gtk.h>
#include <stdbool.h>
#include <stdint.h>

void gent_sni_start(GdkPixbuf *icon, void (*primary)(void), void (*dismiss)(void));
void gent_tray_legacy_visible(gboolean visible);
void gent_tray_anchor(gint x, gint y);
void gent_tray_open_menu(void);
gboolean gent_tray_wayland(void);
GdkRectangle gent_dashboard_workarea(GdkMonitor *monitor);
char *gent_dashboard_output_key(GdkMonitor *monitor);
bool gent_tray_size_read(const char *display, int32_t *width, int32_t *height);
void gent_tray_size_save(const char *display, int32_t width, int32_t height);
bool gent_tray_dock_read(const char *display, int32_t *offset);
void gent_tray_dock_save(const char *display, int32_t offset);
uint64_t gent_sway_panel(GdkRectangle *bounds);
bool gent_sway_workarea(const char *display, GdkRectangle *area);
bool gent_sway_place(uint64_t id, int32_t x, int32_t y);
void gent_dashboard_present(GtkWidget *webview, GdkMonitor *monitor);
