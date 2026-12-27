#import <AVKit/AVKit.h>
#import <Cocoa/Cocoa.h>
#import <CoreAudio/CoreAudio.h>
#import <Foundation/Foundation.h>
#import <WebKit/WebKit.h>
#include <stdbool.h>
#include <stdlib.h>
#include <string.h>

// ===========================================================================
// A. Native macOS Safari/WebKit (WKWebView) Google Sign-In Window
// ===========================================================================

static NSString *const kMacGoogleLoginUrl =
    @"https://accounts.google.com/Logout?service=youtube&continue="
    @"https%3A%2F%2Faccounts.google.com%2FAccountChooser%3Fservice%3Dyoutube"
    @"%26continue%3Dhttps%253A%252F%252Fwww.youtube.com%252Fsignin%253Faction_handle_signin"
    @"%253Dtrue%2526app%253Ddesktop%2526next%253Dhttps%25253A%25252F%25252Fmusic.youtube.com%25252F";
static NSString *const kMacMusicYoutubeUrl = @"https://music.youtube.com/";
static NSString *const kMacSafariUserAgent =
    @"Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) "
    @"AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.0 Safari/605.1.15";

static NSLock *g_mac_login_lock = nil;
static int g_mac_login_status = 0; // 0 = pending/idle, 1 = success, 2 = cancelled, 3 = error
static NSString *g_mac_login_cookie = nil;
static NSString *g_mac_login_visitor_data = nil;
static NSString *g_mac_login_data_sync_id = nil;
static NSString *g_mac_login_error = nil;

static void rl_mac_ensure_login_lock(void) {
    static dispatch_once_t onceToken;
    dispatch_once(&onceToken, ^{
        g_mac_login_lock = [[NSLock alloc] init];
    });
}

static void rl_mac_set_login_result(
    int status,
    NSString *cookie,
    NSString *visitorData,
    NSString *dataSyncId,
    NSString *errorMsg
) {
    rl_mac_ensure_login_lock();
    [g_mac_login_lock lock];
    g_mac_login_status = status;
    g_mac_login_cookie = [cookie copy];
    g_mac_login_visitor_data = [visitorData copy];
    g_mac_login_data_sync_id = [dataSyncId copy];
    g_mac_login_error = [errorMsg copy];
    [g_mac_login_lock unlock];
}

static BOOL rl_mac_cookie_matches_youtube(NSHTTPCookie *cookie) {
    NSString *domain = cookie.domain.lowercaseString ?: @"";
    return [domain isEqualToString:@"youtube.com"]
        || [domain hasSuffix:@".youtube.com"]
        || [domain isEqualToString:@"music.youtube.com"];
}

static BOOL rl_mac_host_is_youtube_non_music(NSString *host) {
    if (host.length == 0 || [host containsString:@"music.youtube.com"]) {
        return NO;
    }
    return [host isEqualToString:@"youtube.com"] || [host hasSuffix:@".youtube.com"];
}

static char *rl_mac_dup_nsstring(NSString *s) {
    if (!s || s.length == 0) {
        return NULL;
    }
    const char *utf8 = s.UTF8String;
    if (!utf8) {
        return NULL;
    }
    return strdup(utf8);
}

@class RLMacGoogleLoginController;
static RLMacGoogleLoginController *g_login_controller = nil;

@interface RLMacGoogleLoginController
    : NSObject <NSWindowDelegate, WKNavigationDelegate, WKUIDelegate>
@property (nonatomic, strong) NSWindow *window;
@property (nonatomic, strong) WKWebView *webView;
@property (nonatomic, strong) NSButton *backButton;
@property (nonatomic, strong) NSTimer *pollTimer;
@property (nonatomic, assign) BOOL delivered;
@property (nonatomic, assign) BOOL checkingSession;
@property (nonatomic, assign) BOOL redirectedToMusic;
@property (nonatomic, assign) NSInteger cookieOnlyPolls;
@end

@implementation RLMacGoogleLoginController

- (instancetype)init {
    self = [super init];
    if (!self) {
        return nil;
    }

    const CGFloat winW = 540.0;
    const CGFloat winH = 720.0;
    const CGFloat barH = 38.0;

    NSRect frame = NSMakeRect(0, 0, winW, winH);
    NSWindowStyleMask mask = NSWindowStyleMaskTitled
        | NSWindowStyleMaskClosable
        | NSWindowStyleMaskResizable
        | NSWindowStyleMaskMiniaturizable;
    self.window = [[NSWindow alloc] initWithContentRect:frame
                                              styleMask:mask
                                                backing:NSBackingStoreBuffered
                                                  defer:NO];
    self.window.releasedWhenClosed = NO;
    self.window.title = @"Sign in with Google — Record Labs";
    self.window.minSize = NSMakeSize(420.0, 520.0);
    self.window.delegate = self;
    NSAppearance *dark = [NSAppearance appearanceNamed:NSAppearanceNameDarkAqua];
    if (dark != nil) {
        self.window.appearance = dark;
    }
    self.window.backgroundColor =
        [NSColor colorWithCalibratedRed:14.0 / 255.0 green:14.0 / 255.0 blue:18.0 / 255.0 alpha:1.0];

    NSView *content = self.window.contentView;
    NSRect contentBounds = content.bounds;

    NSView *topBar = [[NSView alloc] initWithFrame:NSMakeRect(0, contentBounds.size.height - barH, contentBounds.size.width, barH)];
    topBar.autoresizingMask = NSViewWidthSizable | NSViewMinYMargin;
    topBar.wantsLayer = YES;
    topBar.layer.backgroundColor =
        [NSColor colorWithCalibratedRed:22.0 / 255.0 green:22.0 / 255.0 blue:28.0 / 255.0 alpha:1.0].CGColor;

    self.backButton = [NSButton buttonWithTitle:@"Back" target:self action:@selector(handleBack)];
    self.backButton.frame = NSMakeRect(10, 6, 68, 26);
    self.backButton.bezelStyle = NSBezelStyleRounded;
    self.backButton.enabled = NO;
    [topBar addSubview:self.backButton];

    NSButton *reloadBtn = [NSButton buttonWithTitle:@"Reload" target:self action:@selector(handleReload)];
    reloadBtn.frame = NSMakeRect(84, 6, 76, 26);
    reloadBtn.bezelStyle = NSBezelStyleRounded;
    [topBar addSubview:reloadBtn];

    NSButton *cancelBtn = [NSButton buttonWithTitle:@"Cancel" target:self action:@selector(handleCancel)];
    cancelBtn.frame = NSMakeRect(contentBounds.size.width - 86, 6, 76, 26);
    cancelBtn.autoresizingMask = NSViewMinXMargin;
    cancelBtn.bezelStyle = NSBezelStyleRounded;
    [topBar addSubview:cancelBtn];

    WKWebViewConfiguration *cfg = [[WKWebViewConfiguration alloc] init];
    cfg.websiteDataStore = [WKWebsiteDataStore defaultDataStore];
    cfg.preferences.javaScriptCanOpenWindowsAutomatically = YES;

    self.webView = [[WKWebView alloc] initWithFrame:NSMakeRect(0, 0, contentBounds.size.width, contentBounds.size.height - barH)
                                      configuration:cfg];
    self.webView.autoresizingMask = NSViewWidthSizable | NSViewHeightSizable;
    self.webView.navigationDelegate = self;
    self.webView.UIDelegate = self;
    self.webView.customUserAgent = kMacSafariUserAgent;

    [content addSubview:self.webView];
    [content addSubview:topBar];

    [self.window center];
    return self;
}

- (void)showAndStart {
    [NSApp activateIgnoringOtherApps:YES];
    [self.window makeKeyAndOrderFront:nil];

    WKHTTPCookieStore *store = self.webView.configuration.websiteDataStore.httpCookieStore;
    __weak typeof(self) weakSelf = self;
    // Clear ONLY .youtube.com / music.youtube.com cookies so remembered Google accounts
    // remain available in the Account Chooser while old YouTube sessions are reset.
    [store getAllCookies:^(NSArray<NSHTTPCookie *> *cookies) {
        dispatch_group_t group = dispatch_group_create();
        for (NSHTTPCookie *c in cookies) {
            if (rl_mac_cookie_matches_youtube(c)) {
                dispatch_group_enter(group);
                [store deleteCookie:c completionHandler:^{
                    dispatch_group_leave(group);
                }];
            }
        }
        dispatch_group_notify(group, dispatch_get_main_queue(), ^{
            __strong typeof(weakSelf) s = weakSelf;
            if (!s || s.delivered) {
                return;
            }
            NSURL *url = [NSURL URLWithString:kMacGoogleLoginUrl];
            if (url != nil) {
                [s.webView loadRequest:[NSURLRequest requestWithURL:url]];
            }
        });
    }];

    self.pollTimer = [NSTimer scheduledTimerWithTimeInterval:1.0
                                                      target:self
                                                    selector:@selector(onPollTimer)
                                                    userInfo:nil
                                                     repeats:YES];
}

- (void)handleBack {
    if (self.webView.canGoBack) {
        [self.webView goBack];
    }
}

- (void)handleReload {
    [self.webView reload];
}

- (void)handleCancel {
    [self finishWithStatus:2 cookie:nil visitorData:nil dataSyncId:nil error:nil];
}

- (void)windowWillClose:(NSNotification *)notification {
    (void)notification;
    if (!self.delivered) {
        self.delivered = YES;
        [self.pollTimer invalidate];
        self.pollTimer = nil;
        rl_mac_set_login_result(2, nil, nil, nil, nil);
    }
    if (g_login_controller == self) {
        g_login_controller = nil;
    }
}

- (void)dealloc {
    [self.pollTimer invalidate];
    self.pollTimer = nil;
}

- (void)finishWithStatus:(int)status
                  cookie:(NSString *)cookie
             visitorData:(NSString *)visitorData
              dataSyncId:(NSString *)dataSyncId
                   error:(NSString *)errorMsg {
    if (self.delivered) {
        return;
    }
    self.delivered = YES;
    [self.pollTimer invalidate];
    self.pollTimer = nil;
    rl_mac_set_login_result(status, cookie, visitorData, dataSyncId, errorMsg);
    dispatch_async(dispatch_get_main_queue(), ^{
        [self.window orderOut:nil];
        [self.window close];
        if (g_login_controller == self) {
            g_login_controller = nil;
        }
    });
}

- (void)maybeRedirectYoutubeToMusic {
    if (self.delivered || self.redirectedToMusic) {
        return;
    }
    WKHTTPCookieStore *store = self.webView.configuration.websiteDataStore.httpCookieStore;
    __weak typeof(self) weakSelf = self;
    [store getAllCookies:^(NSArray<NSHTTPCookie *> *cookies) {
        dispatch_async(dispatch_get_main_queue(), ^{
            __strong typeof(weakSelf) s = weakSelf;
            if (!s || s.delivered || s.redirectedToMusic) {
                return;
            }
            BOOL hasAuthCookie = NO;
            for (NSHTTPCookie *c in cookies) {
                if (!rl_mac_cookie_matches_youtube(c)) {
                    continue;
                }
                if ([c.name isEqualToString:@"SAPISID"] || [c.name isEqualToString:@"__Secure-3PAPISID"]) {
                    hasAuthCookie = YES;
                    break;
                }
            }
            if (hasAuthCookie) {
                s.redirectedToMusic = YES;
                NSURL *url = [NSURL URLWithString:kMacMusicYoutubeUrl];
                if (url != nil) {
                    [s.webView loadRequest:[NSURLRequest requestWithURL:url]];
                }
            }
        });
    }];
}

- (void)onPollTimer {
    if (self.delivered) {
        return;
    }
    NSString *host = self.webView.URL.host.lowercaseString ?: @"";
    if ([host containsString:@"music.youtube.com"]) {
        [self checkLoginSession];
    } else if (rl_mac_host_is_youtube_non_music(host)) {
        [self maybeRedirectYoutubeToMusic];
    }
}

- (void)webView:(WKWebView *)webView didFinishNavigation:(WKNavigation *)navigation {
    (void)navigation;
    self.backButton.enabled = webView.canGoBack;
    NSString *host = webView.URL.host.lowercaseString ?: @"";
    if ([host containsString:@"music.youtube.com"]) {
        [self checkLoginSession];
    } else if (rl_mac_host_is_youtube_non_music(host)) {
        [self maybeRedirectYoutubeToMusic];
    }
}

- (WKWebView *)webView:(WKWebView *)webView
    createWebViewWithConfiguration:(WKWebViewConfiguration *)configuration
               forNavigationAction:(WKNavigationAction *)navigationAction
                    windowFeatures:(WKWindowFeatures *)windowFeatures {
    (void)configuration;
    (void)windowFeatures;
    if (!navigationAction.targetFrame.isMainFrame && navigationAction.request != nil) {
        [webView loadRequest:navigationAction.request];
    }
    return nil;
}

- (void)checkLoginSession {
    if (self.delivered || self.checkingSession) {
        return;
    }
    self.checkingSession = YES;
    WKHTTPCookieStore *store = self.webView.configuration.websiteDataStore.httpCookieStore;
    __weak typeof(self) weakSelf = self;
    [store getAllCookies:^(NSArray<NSHTTPCookie *> *cookies) {
        dispatch_async(dispatch_get_main_queue(), ^{
            __strong typeof(weakSelf) s = weakSelf;
            if (!s || s.delivered) {
                return;
            }
            BOOL hasAuthCookie = NO;
            NSMutableDictionary<NSString *, NSString *> *cookieMap = [NSMutableDictionary dictionary];
            for (NSHTTPCookie *c in cookies) {
                if (!rl_mac_cookie_matches_youtube(c) || c.name.length == 0) {
                    continue;
                }
                cookieMap[c.name] = c.value ?: @"";
                if ([c.name isEqualToString:@"SAPISID"] || [c.name isEqualToString:@"__Secure-3PAPISID"]) {
                    hasAuthCookie = YES;
                }
            }
            if (!hasAuthCookie || cookieMap.count == 0) {
                s.checkingSession = NO;
                return;
            }
            NSMutableArray<NSString *> *pairs = [NSMutableArray arrayWithCapacity:cookieMap.count];
            for (NSString *k in cookieMap) {
                [pairs addObject:[NSString stringWithFormat:@"%@=%@", k, cookieMap[k]]];
            }
            NSString *cookieHeader = [pairs componentsJoinedByString:@"; "];

            NSString *js =
                @"(function(){try{"
                @"var y=window.ytcfg;"
                @"var yc=(window.yt&&window.yt.config_)||{};"
                @"var getCfg=function(k){return (y&&y.get?y.get(k):undefined)||yc[k]||'';};"
                @"var rawDs=String(getCfg('DATASYNC_ID')||'');"
                @"var vd=String(getCfg('VISITOR_DATA')||'');"
                @"var loggedIn=Boolean((y&&y.get?y.get('LOGGED_IN'):false)||yc.LOGGED_IN);"
                @"return JSON.stringify({loggedIn:loggedIn,vd:vd,ds:rawDs.split('||')[0]||''});"
                @"}catch(e){return '{}';}})()";

            [s.webView evaluateJavaScript:js completionHandler:^(id result, NSError *err) {
                (void)err;
                dispatch_async(dispatch_get_main_queue(), ^{
                    __strong typeof(weakSelf) s2 = weakSelf;
                    if (!s2 || s2.delivered) {
                        return;
                    }
                    BOOL loggedIn = NO;
                    NSString *vd = @"";
                    NSString *ds = @"";
                    if ([result isKindOfClass:[NSString class]]) {
                        NSData *data = [(NSString *)result dataUsingEncoding:NSUTF8StringEncoding];
                        if (data != nil) {
                            NSDictionary *obj = [NSJSONSerialization JSONObjectWithData:data options:0 error:nil];
                            if ([obj isKindOfClass:[NSDictionary class]]) {
                                loggedIn = [obj[@"loggedIn"] boolValue];
                                if ([obj[@"vd"] isKindOfClass:[NSString class]]) {
                                    vd = obj[@"vd"];
                                }
                                if ([obj[@"ds"] isKindOfClass:[NSString class]]) {
                                    ds = obj[@"ds"];
                                    NSRange sep = [ds rangeOfString:@"||"];
                                    if (sep.location != NSNotFound) {
                                        ds = [ds substringToIndex:sep.location];
                                    }
                                }
                            }
                        }
                    }
                    s2.cookieOnlyPolls += 1;
                    s2.checkingSession = NO;
                    if ((loggedIn && vd.length > 0 && ds.length > 0) || s2.cookieOnlyPolls >= 10) {
                        [s2 finishWithStatus:1
                                      cookie:cookieHeader
                                 visitorData:(vd.length > 0 ? vd : nil)
                                  dataSyncId:(ds.length > 0 ? ds : nil)
                                       error:nil];
                    }
                });
            }];
        });
    }];
}

@end

bool rl_macos_launch_google_login(void) {
    rl_mac_set_login_result(0, nil, nil, nil, nil);
    dispatch_async(dispatch_get_main_queue(), ^{
        if (g_login_controller != nil) {
            [NSApp activateIgnoringOtherApps:YES];
            [g_login_controller.window makeKeyAndOrderFront:nil];
            return;
        }
        RLMacGoogleLoginController *ctrl = [[RLMacGoogleLoginController alloc] init];
        if (!ctrl) {
            rl_mac_set_login_result(3, nil, nil, nil, @"Failed to create macOS sign-in window.");
            return;
        }
        g_login_controller = ctrl;
        [ctrl showAndStart];
    });
    return true;
}

void rl_macos_cancel_google_login(void) {
    dispatch_async(dispatch_get_main_queue(), ^{
        RLMacGoogleLoginController *ctrl = g_login_controller;
        g_login_controller = nil;
        if (ctrl != nil) {
            [ctrl finishWithStatus:2 cookie:nil visitorData:nil dataSyncId:nil error:nil];
        } else {
            rl_mac_ensure_login_lock();
            [g_mac_login_lock lock];
            if (g_mac_login_status == 0) {
                g_mac_login_status = 2;
            }
            [g_mac_login_lock unlock];
        }
    });
}

void rl_macos_clear_google_login_data(void) {
    dispatch_async(dispatch_get_main_queue(), ^{
        NSSet<NSString *> *types = [WKWebsiteDataStore allWebsiteDataTypes];
        [[WKWebsiteDataStore defaultDataStore] removeDataOfTypes:types
                                                   modifiedSince:[NSDate distantPast]
                                               completionHandler:^{}];
    });
}

int rl_macos_take_google_login_result(
    char **out_cookie,
    char **out_visitor_data,
    char **out_data_sync_id,
    char **out_error
) {
    if (out_cookie) *out_cookie = NULL;
    if (out_visitor_data) *out_visitor_data = NULL;
    if (out_data_sync_id) *out_data_sync_id = NULL;
    if (out_error) *out_error = NULL;

    rl_mac_ensure_login_lock();
    [g_mac_login_lock lock];
    int status = g_mac_login_status;
    if (status == 1) {
        if (out_cookie) *out_cookie = rl_mac_dup_nsstring(g_mac_login_cookie);
        if (out_visitor_data) *out_visitor_data = rl_mac_dup_nsstring(g_mac_login_visitor_data);
        if (out_data_sync_id) *out_data_sync_id = rl_mac_dup_nsstring(g_mac_login_data_sync_id);
        g_mac_login_status = 0;
        g_mac_login_cookie = nil;
        g_mac_login_visitor_data = nil;
        g_mac_login_data_sync_id = nil;
        g_mac_login_error = nil;
    } else if (status == 2) {
        g_mac_login_status = 0;
        g_mac_login_cookie = nil;
        g_mac_login_visitor_data = nil;
        g_mac_login_data_sync_id = nil;
        g_mac_login_error = nil;
    } else if (status == 3) {
        if (out_error) *out_error = rl_mac_dup_nsstring(g_mac_login_error);
        g_mac_login_status = 0;
        g_mac_login_cookie = nil;
        g_mac_login_visitor_data = nil;
        g_mac_login_data_sync_id = nil;
        g_mac_login_error = nil;
    }
    [g_mac_login_lock unlock];
    return status;
}

void rl_macos_free_cstring(char *ptr) {
    if (ptr) {
        free(ptr);
    }
}

// ===========================================================================
// B. Native macOS Menu Bar (NSApplication.sharedApplication.mainMenu)
// ===========================================================================

static NSCondition *g_menu_cond = nil;
static NSMutableArray<NSNumber *> *g_menu_queue = nil;

static void rl_mac_ensure_menu_queue(void) {
    static dispatch_once_t onceToken;
    dispatch_once(&onceToken, ^{
        g_menu_cond = [[NSCondition alloc] init];
        g_menu_queue = [[NSMutableArray alloc] init];
    });
}

@interface RLMacMenuTarget : NSObject
- (void)handleMenuItem:(NSMenuItem *)sender;
@end

@implementation RLMacMenuTarget
- (void)handleMenuItem:(NSMenuItem *)sender {
    NSInteger tag = sender.tag;
    if (tag <= 0) {
        return;
    }
    rl_mac_ensure_menu_queue();
    [g_menu_cond lock];
    [g_menu_queue addObject:@(tag)];
    [g_menu_cond signal];
    [g_menu_cond unlock];
}
@end

static RLMacMenuTarget *g_menu_target = nil;

static NSMenuItem *rl_mac_action_item(
    NSString *title,
    NSInteger tag,
    NSString *keyEquiv,
    NSEventModifierFlags mask
) {
    NSMenuItem *item = [[NSMenuItem alloc] initWithTitle:title
                                                  action:@selector(handleMenuItem:)
                                           keyEquivalent:keyEquiv ?: @""];
    item.tag = tag;
    item.target = g_menu_target;
    if (keyEquiv.length > 0 && mask != 0) {
        item.keyEquivalentModifierMask = mask;
    }
    return item;
}

static NSMenuItem *rl_mac_submenu_item(NSString *title, NSMenu *submenu) {
    NSMenuItem *container = [[NSMenuItem alloc] initWithTitle:title action:nil keyEquivalent:@""];
    container.submenu = submenu;
    return container;
}

static NSString *rl_mac_key_str(unichar ch) {
    return [NSString stringWithCharacters:&ch length:1];
}

static void rl_mac_build_and_set_menu_bar(void) {
    if (g_menu_target == nil) {
        g_menu_target = [[RLMacMenuTarget alloc] init];
    }

    NSMenu *mainMenu = [[NSMenu alloc] initWithTitle:@"RecordLabsMainMenu"];

    // 1. Record Labs (App Menu)
    NSMenu *appMenu = [[NSMenu alloc] initWithTitle:@"Record Labs"];
    [appMenu addItem:rl_mac_action_item(@"About Record Labs", 1, @"", 0)];
    [appMenu addItem:rl_mac_action_item(@"Check for Updates…", 2, @"", 0)];
    [appMenu addItem:[NSMenuItem separatorItem]];
    [appMenu addItem:rl_mac_action_item(@"Settings…", 3, @",", NSEventModifierFlagCommand)];
    [appMenu addItem:[NSMenuItem separatorItem]];
    NSMenuItem *hideItem = [[NSMenuItem alloc] initWithTitle:@"Hide Record Labs"
                                                      action:@selector(hide:)
                                               keyEquivalent:@"h"];
    hideItem.keyEquivalentModifierMask = NSEventModifierFlagCommand;
    [appMenu addItem:hideItem];
    NSMenuItem *hideOthersItem = [[NSMenuItem alloc] initWithTitle:@"Hide Others"
                                                            action:@selector(hideOtherApplications:)
                                                     keyEquivalent:@"h"];
    hideOthersItem.keyEquivalentModifierMask = NSEventModifierFlagCommand | NSEventModifierFlagOption;
    [appMenu addItem:hideOthersItem];
    [appMenu addItem:[[NSMenuItem alloc] initWithTitle:@"Show All"
                                                action:@selector(unhideAllApplications:)
                                         keyEquivalent:@""]];
    [appMenu addItem:[NSMenuItem separatorItem]];
    NSMenuItem *quitItem = [[NSMenuItem alloc] initWithTitle:@"Quit Record Labs"
                                                      action:@selector(terminate:)
                                               keyEquivalent:@"q"];
    quitItem.keyEquivalentModifierMask = NSEventModifierFlagCommand;
    [appMenu addItem:quitItem];
    [mainMenu addItem:rl_mac_submenu_item(@"Record Labs", appMenu)];

    // 2. Profile
    NSMenu *profileMenu = [[NSMenu alloc] initWithTitle:@"Profile"];
    [profileMenu addItem:rl_mac_action_item(@"Open Profile", 4, @"3", NSEventModifierFlagCommand)];
    [profileMenu addItem:rl_mac_action_item(@"Sign In / Switch Account…", 5, @"", 0)];
    [profileMenu addItem:[NSMenuItem separatorItem]];
    [profileMenu addItem:rl_mac_action_item(@"Music Recap", 6, @"", 0)];
    [profileMenu addItem:rl_mac_action_item(@"Music Recognition History", 7, @"", 0)];
    [profileMenu addItem:[NSMenuItem separatorItem]];
    [profileMenu addItem:rl_mac_action_item(@"Integrations", 8, @"", 0)];
    [profileMenu addItem:rl_mac_action_item(@"Discord Rich Presence", 9, @"", 0)];
    [profileMenu addItem:rl_mac_action_item(@"Last.fm Scrobbling", 10, @"", 0)];
    [profileMenu addItem:rl_mac_action_item(@"Listen Together", 11, @"", 0)];
    [mainMenu addItem:rl_mac_submenu_item(@"Profile", profileMenu)];

    // 3. Settings
    NSMenu *settingsMenu = [[NSMenu alloc] initWithTitle:@"Settings"];
    [settingsMenu addItem:rl_mac_action_item(@"All Settings…", 3, @"", 0)];
    [settingsMenu addItem:[NSMenuItem separatorItem]];
    [settingsMenu addItem:rl_mac_action_item(@"Appearance", 12, @"", 0)];
    [settingsMenu addItem:rl_mac_action_item(@"Player and Audio", 13, @"", 0)];
    [settingsMenu addItem:rl_mac_action_item(@"Stream Sources", 14, @"", 0)];
    [settingsMenu addItem:rl_mac_action_item(@"Content", 15, @"", 0)];
    [settingsMenu addItem:rl_mac_action_item(@"Lyrics Translation", 16, @"", 0)];
    [settingsMenu addItem:[NSMenuItem separatorItem]];
    [settingsMenu addItem:rl_mac_action_item(@"Privacy", 17, @"", 0)];
    [settingsMenu addItem:rl_mac_action_item(@"Storage", 18, @"", 0)];
    [settingsMenu addItem:rl_mac_action_item(@"Backup & Restore", 19, @"", 0)];
    [mainMenu addItem:rl_mac_submenu_item(@"Settings", settingsMenu)];

    // 4. Edit (standard responder chain so text inputs keep native macOS shortcuts)
    NSMenu *editMenu = [[NSMenu alloc] initWithTitle:@"Edit"];
    NSMenuItem *undoItem = [[NSMenuItem alloc] initWithTitle:@"Undo" action:@selector(undo:) keyEquivalent:@"z"];
    undoItem.keyEquivalentModifierMask = NSEventModifierFlagCommand;
    [editMenu addItem:undoItem];
    NSMenuItem *redoItem = [[NSMenuItem alloc] initWithTitle:@"Redo" action:@selector(redo:) keyEquivalent:@"Z"];
    redoItem.keyEquivalentModifierMask = NSEventModifierFlagCommand | NSEventModifierFlagShift;
    [editMenu addItem:redoItem];
    [editMenu addItem:[NSMenuItem separatorItem]];
    NSMenuItem *cutItem = [[NSMenuItem alloc] initWithTitle:@"Cut" action:@selector(cut:) keyEquivalent:@"x"];
    cutItem.keyEquivalentModifierMask = NSEventModifierFlagCommand;
    [editMenu addItem:cutItem];
    NSMenuItem *copyItem = [[NSMenuItem alloc] initWithTitle:@"Copy" action:@selector(copy:) keyEquivalent:@"c"];
    copyItem.keyEquivalentModifierMask = NSEventModifierFlagCommand;
    [editMenu addItem:copyItem];
    NSMenuItem *pasteItem = [[NSMenuItem alloc] initWithTitle:@"Paste" action:@selector(paste:) keyEquivalent:@"v"];
    pasteItem.keyEquivalentModifierMask = NSEventModifierFlagCommand;
    [editMenu addItem:pasteItem];
    NSMenuItem *selectAllItem = [[NSMenuItem alloc] initWithTitle:@"Select All" action:@selector(selectAll:) keyEquivalent:@"a"];
    selectAllItem.keyEquivalentModifierMask = NSEventModifierFlagCommand;
    [editMenu addItem:selectAllItem];
    [mainMenu addItem:rl_mac_submenu_item(@"Edit", editMenu)];

    // 5. Playback
    NSMenu *playbackMenu = [[NSMenu alloc] initWithTitle:@"Playback"];
    // Deliberately no Space keyEquivalent so typing spaces in Search is never stolen.
    [playbackMenu addItem:rl_mac_action_item(@"Play / Pause", 23, @"", 0)];
    [playbackMenu addItem:rl_mac_action_item(@"Next Track", 24, rl_mac_key_str(NSRightArrowFunctionKey), NSEventModifierFlagCommand)];
    [playbackMenu addItem:rl_mac_action_item(@"Previous Track", 25, rl_mac_key_str(NSLeftArrowFunctionKey), NSEventModifierFlagCommand)];
    [playbackMenu addItem:[NSMenuItem separatorItem]];
    [playbackMenu addItem:rl_mac_action_item(@"Home", 20, @"1", NSEventModifierFlagCommand)];
    [playbackMenu addItem:rl_mac_action_item(@"Library", 21, @"2", NSEventModifierFlagCommand)];
    [playbackMenu addItem:rl_mac_action_item(@"Search", 22, @"f", NSEventModifierFlagCommand)];
    [playbackMenu addItem:[NSMenuItem separatorItem]];
    [playbackMenu addItem:rl_mac_action_item(@"Floating Lyrics (PiP)", 26, @"", 0)];
    [mainMenu addItem:rl_mac_submenu_item(@"Playback", playbackMenu)];

    // 6. Window
    NSMenu *windowMenu = [[NSMenu alloc] initWithTitle:@"Window"];
    NSMenuItem *minItem = [[NSMenuItem alloc] initWithTitle:@"Minimize"
                                                     action:@selector(performMiniaturize:)
                                              keyEquivalent:@"m"];
    minItem.keyEquivalentModifierMask = NSEventModifierFlagCommand;
    [windowMenu addItem:minItem];
    [windowMenu addItem:[[NSMenuItem alloc] initWithTitle:@"Zoom"
                                                   action:@selector(performZoom:)
                                            keyEquivalent:@""]];
    [windowMenu addItem:[NSMenuItem separatorItem]];
    [windowMenu addItem:[[NSMenuItem alloc] initWithTitle:@"Bring All to Front"
                                                   action:@selector(arrangeInFront:)
                                            keyEquivalent:@""]];
    [mainMenu addItem:rl_mac_submenu_item(@"Window", windowMenu)];

    NSApp.mainMenu = mainMenu;
    [NSApp setWindowsMenu:windowMenu];
}

void rl_macos_install_menu_bar(void) {
    rl_mac_ensure_menu_queue();
    dispatch_async(dispatch_get_main_queue(), ^{
        rl_mac_build_and_set_menu_bar();
        // Re-check once after winit finishes startup in case it installed a default menu.
        dispatch_after(dispatch_time(DISPATCH_TIME_NOW, (int64_t)(250 * NSEC_PER_MSEC)),
                       dispatch_get_main_queue(), ^{
            if (![[NSApp mainMenu].title isEqualToString:@"RecordLabsMainMenu"]) {
                rl_mac_build_and_set_menu_bar();
            }
        });
    });
}

int rl_macos_wait_menu_action(void) {
    rl_mac_ensure_menu_queue();
    [g_menu_cond lock];
    while (g_menu_queue.count == 0) {
        [g_menu_cond wait];
    }
    NSNumber *num = g_menu_queue.firstObject;
    [g_menu_queue removeObjectAtIndex:0];
    int tag = num.intValue;
    [g_menu_cond unlock];
    return tag;
}

// ===========================================================================
// C. Native macOS AirPlay Route Picker & Active AirPlay Output Detection
// ===========================================================================

@interface RLMacAirPlayDelegate : NSObject <AVRoutePickerViewDelegate>
@end

static RLMacAirPlayDelegate *g_mac_airplay_delegate = nil;
static AVRoutePickerView *g_mac_airplay_picker = nil;

@implementation RLMacAirPlayDelegate
- (void)routePickerViewDidEndPresentingRoutes:(AVRoutePickerView *)routePickerView API_AVAILABLE(macos(10.15)) {
    dispatch_async(dispatch_get_main_queue(), ^{
        [routePickerView removeFromSuperview];
        if (g_mac_airplay_picker == routePickerView) {
            g_mac_airplay_picker = nil;
            g_mac_airplay_delegate = nil;
        }
    });
}
@end

static NSButton *rl_mac_find_picker_button(NSView *root) {
    for (NSView *sub in root.subviews) {
        if ([sub isKindOfClass:[NSButton class]]) {
            return (NSButton *)sub;
        }
        NSButton *nested = rl_mac_find_picker_button(sub);
        if (nested) return nested;
    }
    return nil;
}

bool rl_macos_present_airplay_picker(void) {
    if (@available(macOS 10.15, *)) {
        dispatch_async(dispatch_get_main_queue(), ^{
            NSWindow *win = NSApp.keyWindow ?: NSApp.mainWindow ?: NSApp.windows.firstObject;
            NSView *content = win.contentView;
            if (!content) return;
            if (g_mac_airplay_picker) {
                [g_mac_airplay_picker removeFromSuperview];
                g_mac_airplay_picker = nil;
                g_mac_airplay_delegate = nil;
            }
            NSPoint mouseInScreen = [NSEvent mouseLocation];
            NSRect winRect = [win convertRectFromScreen:NSMakeRect(mouseInScreen.x, mouseInScreen.y, 1, 1)];
            NSPoint pt = [content convertPoint:winRect.origin fromView:nil];
            CGFloat px = MIN(MAX(pt.x - 16.0, 12.0), MAX(12.0, content.bounds.size.width - 44.0));
            CGFloat py = MIN(MAX(pt.y - 16.0, 12.0), MAX(12.0, content.bounds.size.height - 44.0));

            AVRoutePickerView *picker = [[AVRoutePickerView alloc] initWithFrame:NSMakeRect(px, py, 32.0, 32.0)];
            picker.alphaValue = 0.01;
            RLMacAirPlayDelegate *del = [[RLMacAirPlayDelegate alloc] init];
            picker.delegate = del;
            g_mac_airplay_delegate = del;
            g_mac_airplay_picker = picker;
            [content addSubview:picker];
            [picker layoutSubtreeIfNeeded];
            NSButton *btn = rl_mac_find_picker_button(picker);
            if (btn) {
                [btn performClick:nil];
            }
            dispatch_after(dispatch_time(DISPATCH_TIME_NOW, (int64_t)(15 * NSEC_PER_SEC)),
                           dispatch_get_main_queue(), ^{
                if (g_mac_airplay_picker == picker) {
                    [picker removeFromSuperview];
                    g_mac_airplay_picker = nil;
                    g_mac_airplay_delegate = nil;
                }
            });
        });
        return true;
    }
    return false;
}

bool rl_macos_current_airplay_route(char *out_buf, size_t out_cap) {
    if (!out_buf || out_cap == 0) {
        return false;
    }
    out_buf[0] = '\0';

    AudioObjectPropertyAddress defaultAddr = {
        kAudioHardwarePropertyDefaultOutputDevice,
        kAudioObjectPropertyScopeGlobal,
        kAudioObjectPropertyElementMain
    };
    AudioDeviceID deviceId = kAudioObjectUnknown;
    UInt32 size = sizeof(deviceId);
    if (AudioObjectGetPropertyData(kAudioObjectSystemObject, &defaultAddr, 0, NULL, &size, &deviceId) != noErr
        || deviceId == kAudioObjectUnknown) {
        return false;
    }

    AudioObjectPropertyAddress transportAddr = {
        kAudioDevicePropertyTransportType,
        kAudioObjectPropertyScopeGlobal,
        kAudioObjectPropertyElementMain
    };
    UInt32 transport = 0;
    size = sizeof(transport);
    if (AudioObjectGetPropertyData(deviceId, &transportAddr, 0, NULL, &size, &transport) != noErr) {
        return false;
    }
    if (transport != kAudioDeviceTransportTypeAirPlay) {
        return false;
    }

    AudioObjectPropertyAddress nameAddr = {
        kAudioObjectPropertyName,
        kAudioObjectPropertyScopeGlobal,
        kAudioObjectPropertyElementMain
    };
    CFStringRef cfName = NULL;
    size = sizeof(cfName);
    if (AudioObjectGetPropertyData(deviceId, &nameAddr, 0, NULL, &size, &cfName) != noErr || !cfName) {
        const char *fallback = "AirPlay";
        size_t len = MIN(strlen(fallback), out_cap - 1);
        memcpy(out_buf, fallback, len);
        out_buf[len] = '\0';
        return true;
    }
    Boolean ok = CFStringGetCString(cfName, out_buf, (CFIndex)out_cap, kCFStringEncodingUTF8);
    CFRelease(cfName);
    if (!ok || out_buf[0] == '\0') {
        const char *fallback = "AirPlay";
        size_t len = MIN(strlen(fallback), out_cap - 1);
        memcpy(out_buf, fallback, len);
        out_buf[len] = '\0';
    }
    return true;
}
