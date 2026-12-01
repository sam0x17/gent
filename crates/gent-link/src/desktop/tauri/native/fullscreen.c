#include <gtk/gtk.h>
#include <stdbool.h>

typedef struct {
    char *label;
    bool (*escape)(const char *);
    void (*changed)(const char *, bool);
    GtkEventController *keys;
    bool consumed_escape;
} FullscreenHooks;

static gboolean key_pressed(GtkEventControllerKey *keys G_GNUC_UNUSED, guint keyval,
                            guint code G_GNUC_UNUSED, GdkModifierType state, gpointer data) {
    FullscreenHooks *hooks = data;
    if (keyval != GDK_KEY_Escape) return GDK_EVENT_PROPAGATE;
    if (hooks->consumed_escape) return GDK_EVENT_STOP;
    if (state & gtk_accelerator_get_default_mod_mask()) return GDK_EVENT_PROPAGATE;
    hooks->consumed_escape = hooks->escape(hooks->label);
    return hooks->consumed_escape;
}

static void key_released(GtkEventControllerKey *keys G_GNUC_UNUSED, guint keyval,
                         guint code G_GNUC_UNUSED, GdkModifierType state G_GNUC_UNUSED, gpointer data) {
    if (keyval == GDK_KEY_Escape) ((FullscreenHooks *)data)->consumed_escape = false;
}

static gboolean focus_out(GtkWidget *window G_GNUC_UNUSED, GdkEventFocus *event G_GNUC_UNUSED,
                          gpointer data) {
    // The key release can go to a different window after switching focus.
    ((FullscreenHooks *)data)->consumed_escape = false;
    return GDK_EVENT_PROPAGATE;
}

static gboolean state_changed(GtkWidget *window, GdkEventWindowState *event,
                              gpointer data) {
    FullscreenHooks *hooks = data;
    if (event->window == gtk_widget_get_window(window) &&
        (event->changed_mask & GDK_WINDOW_STATE_FULLSCREEN)) {
        hooks->changed(hooks->label, !!(event->new_window_state & GDK_WINDOW_STATE_FULLSCREEN));
    }
    return GDK_EVENT_PROPAGATE;
}

static void release_hooks(gpointer data) {
    FullscreenHooks *hooks = data;
    g_object_unref(hooks->keys);
    g_free(hooks->label);
    g_free(hooks);
}

void gent_fullscreen_watch(GtkWidget *webview, const char *label, bool (*escape)(const char *), void (*changed)(const char *, bool)) {
    GtkWidget *window = gtk_widget_get_toplevel(webview);
    g_return_if_fail(GTK_IS_WINDOW(window));
    if (g_object_get_data(G_OBJECT(window), "gent-fullscreen-hooks")) return;

    FullscreenHooks *hooks = g_new0(FullscreenHooks, 1);
    hooks->label = g_strdup(label);
    hooks->escape = escape;
    hooks->changed = changed;
    hooks->keys = gtk_event_controller_key_new(window);
    gtk_event_controller_set_propagation_phase(hooks->keys, GTK_PHASE_CAPTURE);
    g_signal_connect(hooks->keys, "key-pressed", G_CALLBACK(key_pressed), hooks);
    g_signal_connect(hooks->keys, "key-released", G_CALLBACK(key_released), hooks);
    g_signal_connect(window, "focus-out-event", G_CALLBACK(focus_out), hooks);
    g_signal_connect(window, "window-state-event", G_CALLBACK(state_changed), hooks);
    g_object_set_data_full(G_OBJECT(window), "gent-fullscreen-hooks", hooks, release_hooks);
}

int gent_fullscreen_state(GtkWidget *webview) {
    GtkWidget *window = gtk_widget_get_toplevel(webview);
    if (!GTK_IS_WINDOW(window)) return -1;
    GdkWindow *gdk = gtk_widget_get_window(window);
    if (!gdk) return -1;
    return (gdk_window_get_state(gdk) & GDK_WINDOW_STATE_FULLSCREEN) != 0;
}
