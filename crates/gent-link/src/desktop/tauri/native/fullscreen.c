#include <gtk/gtk.h>
#include <stdbool.h>

typedef struct {
    bool tray;
    bool (*escape)(bool);
    void (*exited)(bool);
    GtkEventController *keys;
} FullscreenHooks;

static gboolean key_pressed(GtkEventControllerKey *keys G_GNUC_UNUSED, guint keyval,
                            guint code G_GNUC_UNUSED, GdkModifierType state, gpointer data) {
    FullscreenHooks *hooks = data;
    return keyval == GDK_KEY_Escape && !(state & gtk_accelerator_get_default_mod_mask())
        && hooks->escape(hooks->tray);
}

static gboolean state_changed(GtkWidget *window, GdkEventWindowState *event,
                              gpointer data) {
    FullscreenHooks *hooks = data;
    if (event->window == gtk_widget_get_window(window) &&
        (event->changed_mask & GDK_WINDOW_STATE_FULLSCREEN) &&
        !(event->new_window_state & GDK_WINDOW_STATE_FULLSCREEN)) {
        hooks->exited(hooks->tray);
    }
    return GDK_EVENT_PROPAGATE;
}

static void release_hooks(gpointer data) {
    FullscreenHooks *hooks = data;
    g_object_unref(hooks->keys);
    g_free(hooks);
}

void gent_fullscreen_watch(GtkWidget *webview, bool tray, bool (*escape)(bool), void (*exited)(bool)) {
    GtkWidget *window = gtk_widget_get_toplevel(webview);
    g_return_if_fail(GTK_IS_WINDOW(window));
    if (g_object_get_data(G_OBJECT(window), "gent-fullscreen-hooks")) return;

    FullscreenHooks *hooks = g_new0(FullscreenHooks, 1);
    hooks->tray = tray;
    hooks->escape = escape;
    hooks->exited = exited;
    hooks->keys = gtk_event_controller_key_new(window);
    gtk_event_controller_set_propagation_phase(hooks->keys, GTK_PHASE_CAPTURE);
    g_signal_connect(hooks->keys, "key-pressed", G_CALLBACK(key_pressed), hooks);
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
