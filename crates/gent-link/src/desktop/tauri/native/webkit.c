// Use the installed WebKitGTK's public feature and content-filter APIs. The
// cache contains the fixed rules only; no documents, URLs or profile data.
#include <stdbool.h>
#include <string.h>
#include <webkit2/webkit2.h>

struct Filter {
    WebKitUserContentManager *manager;
    void *context;
    void (*ready)(void *context, bool installed, bool interactive);
    bool interactive;
};

static void installed(GObject *source, GAsyncResult *result, gpointer data) {
    struct Filter *filter = data;
    WebKitUserContentFilter *rule = webkit_user_content_filter_store_save_finish(
        WEBKIT_USER_CONTENT_FILTER_STORE(source), result, NULL);
    if (rule) {
        webkit_user_content_manager_add_filter(filter->manager, rule);
        webkit_user_content_filter_unref(rule);
    }
    filter->ready(filter->context, rule != NULL, filter->interactive);
    g_object_unref(filter->manager);
    g_free(filter);
}

#if WEBKIT_CHECK_VERSION(2, 42, 0)
// Remain loadable on an older 4.1 runtime. Static documents retain their
// response sandbox and content blocker there.
#pragma weak webkit_settings_get_all_features
#pragma weak webkit_feature_list_get_length
#pragma weak webkit_feature_list_get
#pragma weak webkit_feature_get_identifier
#pragma weak webkit_settings_set_feature_enabled
#pragma weak webkit_settings_get_feature_enabled
#pragma weak webkit_feature_list_unref

static bool disable_speculation(WebKitSettings *settings) {
    if (!webkit_settings_get_all_features || !webkit_feature_list_get_length ||
        !webkit_feature_list_get || !webkit_feature_get_identifier ||
        !webkit_settings_set_feature_enabled || !webkit_settings_get_feature_enabled ||
        !webkit_feature_list_unref)
        return false;
    WebKitFeatureList *features = webkit_settings_get_all_features();
    if (!features)
        return false;
    const char *deny[] = {
        "LinkDNSPrefetch", "LinkPreconnect", "LinkPreconnectEarlyHints",
        "LinkPrefetch", "LinkPreload", "SpeculationRulesPrefetch", NULL
    };
    bool disabled = true;
    for (gsize i = 0; i < webkit_feature_list_get_length(features); i++) {
        WebKitFeature *feature = webkit_feature_list_get(features, i);
        if (g_strv_contains(deny, webkit_feature_get_identifier(feature))) {
            webkit_settings_set_feature_enabled(settings, feature, FALSE);
            disabled &= !webkit_settings_get_feature_enabled(settings, feature);
        }
    }
    webkit_feature_list_unref(features);
    return disabled;
}
#endif

// The signal also covers sandboxed dashboard documents where the shell
// cannot receive DOM events. Keep WebKit's own edit targets and enabled state.
static gboolean text_menu(WebKitWebView *view, WebKitContextMenu *menu, GdkEvent *event,
                          WebKitHitTestResult *hit, gpointer data) {
    (void)view;
    (void)event;
    (void)data;
    bool editable = webkit_hit_test_result_context_is_editable(hit);
    if (!editable && !webkit_hit_test_result_context_is_selection(hit))
        return TRUE;
    GList *items = g_list_copy(webkit_context_menu_get_items(menu));
    for (GList *it = items; it; it = it->next) {
        WebKitContextMenuItem *item = it->data;
        WebKitContextMenuAction action = webkit_context_menu_item_get_stock_action(item);
        bool edit = action == WEBKIT_CONTEXT_MENU_ACTION_CUT ||
                    action == WEBKIT_CONTEXT_MENU_ACTION_PASTE ||
                    action == WEBKIT_CONTEXT_MENU_ACTION_SELECT_ALL ||
                    action == WEBKIT_CONTEXT_MENU_ACTION_DELETE;
        GAction *command = webkit_context_menu_item_get_gaction(item);
        if (!(action == WEBKIT_CONTEXT_MENU_ACTION_COPY || (editable && edit)) ||
            !command || !g_action_get_enabled(command))
            webkit_context_menu_remove(menu, item);
    }
    g_list_free(items);
    return webkit_context_menu_get_n_items(menu) == 0;
}

void gent_protect_webkit(WebKitWebView *view, const char *board_size, void *context, void (*ready)(void *, bool, bool)) {
    g_signal_connect(view, "context-menu", G_CALLBACK(text_menu), NULL);
    WebKitSettings *settings = webkit_web_view_get_settings(view);
    WebKitUserContentManager *manager = webkit_web_view_get_user_content_manager(view);
    if (!settings || !manager) {
        ready(context, false, false);
        return;
    }
    WebKitUserScript *script = webkit_user_script_new_for_world(board_size,
        WEBKIT_USER_CONTENT_INJECT_ALL_FRAMES, WEBKIT_USER_SCRIPT_INJECT_AT_DOCUMENT_END,
        "gent-board-size", NULL, NULL);
    if (!script) {
        ready(context, false, false);
        return;
    }
    webkit_user_content_manager_add_script(manager, script);
    webkit_user_script_unref(script);
    webkit_settings_set_enable_webrtc(settings, FALSE);
    webkit_settings_set_enable_media_stream(settings, FALSE);
    struct Filter *filter = g_new0(struct Filter, 1);
    filter->context = context;
    filter->ready = ready;
    filter->manager = g_object_ref(manager);
#if WEBKIT_CHECK_VERSION(2, 42, 0)
    filter->interactive = disable_speculation(settings) && !webkit_settings_get_enable_webrtc(settings);
#endif
    char *path = g_build_filename(g_get_user_cache_dir(), "gent-desktop", "content-filters", NULL);
    WebKitUserContentFilterStore *store = webkit_user_content_filter_store_new(path);
    g_free(path);
    // WebKit's content-rule regex dialect has no alternation operator.
    const char *rules = "["
        "{\"trigger\":{\"url-filter\":\"^https?://\"},\"action\":{\"type\":\"block\"}},"
        "{\"trigger\":{\"url-filter\":\"^wss?://\"},\"action\":{\"type\":\"block\"}},"
        "{\"trigger\":{\"url-filter\":\"^ftp://\"},\"action\":{\"type\":\"block\"}},"
        "{\"trigger\":{\"url-filter\":\"^file:\"},\"action\":{\"type\":\"block\"}}]";
    GBytes *source = g_bytes_new(rules, strlen(rules));
    webkit_user_content_filter_store_save(store, "offline", source, NULL, installed, filter);
    g_bytes_unref(source);
    g_object_unref(store);
}
