// Fixture-only observer for the renderer of the disposable app's mini panel.
#import <AppKit/AppKit.h>
#import <WebKit/WebKit.h>
#import <objc/message.h>

static WKWebView *webView(NSView *root) {
    if ([root isKindOfClass:WKWebView.class]) return (WKWebView *)root;
    for (NSView *child in root.subviews) {
        WKWebView *result = webView(child);
        if (result) return result;
    }
    return nil;
}

__attribute__((constructor)) static void observe(void) {
    const char *path = getenv("GENT_FIXTURE_RENDERER_FILE");
    if (!path || strcmp(getprogname(), "GentDesktop")) return;
    NSString *file = [NSString stringWithUTF8String:path];
    dispatch_async(dispatch_get_main_queue(), ^{
        [NSTimer scheduledTimerWithTimeInterval:0.05 repeats:YES block:^(NSTimer *timer) {
            static NSString *lastBadge;
            NSString *badge = NSApp.dockTile.badgeLabel ?: @"";
            if (NSApp.activationPolicy == NSApplicationActivationPolicyRegular && ![badge isEqual:lastBadge]) {
                [badge writeToFile:[file stringByAppendingString:@".badge"] atomically:YES
                    encoding:NSUTF8StringEncoding error:nil];
                lastBadge = [badge copy];
            }
            static pid_t last;
            for (NSWindow *window in NSApp.windows) {
                if (!window.visible || ![window.title isEqualToString:@"Gent Dashboards"]) continue;
                WKWebView *view = webView(window.contentView);
                SEL selector = NSSelectorFromString(@"_webProcessIdentifier");
                if (![view respondsToSelector:selector]) continue;
                pid_t pid = ((pid_t (*)(id, SEL))objc_msgSend)(view, selector);
                if (pid <= 0 || pid == last) continue;
                [[NSString stringWithFormat:@"%d", pid] writeToFile:file atomically:YES
                    encoding:NSUTF8StringEncoding error:nil];
                last = pid;
                return;
            }
        }];
    });
}
