#import <Foundation/Foundation.h>
#import <UIKit/UIKit.h>
#import <WebKit/WebKit.h>
#include <stdbool.h>
#include <stdlib.h>
#include <string.h>

extern UIWindow *rl_ios_find_key_window(void);

static NSString *const kGoogleLoginUrl =
    @"https://accounts.google.com/ServiceLogin?continue=https%3A%2F%2Fmusic.youtube.com";
static NSString *const kMusicYoutubeUrl = @"https://music.youtube.com";
static NSString *const kCleanSafariUserAgent =
    @"Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X) "
    @"AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.0 Mobile/15E148 Safari/604.1";

static NSLock *g_login_lock = nil;
static int g_login_status = 0; // 0 = idle/pending, 1 = success, 2 = cancelled, 3 = error
static NSString *g_login_cookie = nil;
static NSString *g_login_visitor_data = nil;
static NSString *g_login_data_sync_id = nil;
static NSString *g_login_error = nil;
static __weak UINavigationController *g_login_nav = nil;

static void rl_ensure_login_lock(void) {
    static dispatch_once_t onceToken;
    dispatch_once(&onceToken, ^{
        g_login_lock = [[NSLock alloc] init];
    });
}

static void rl_set_login_result(
    int status,
    NSString *cookie,
    NSString *visitorData,
    NSString *dataSyncId,
    NSString *errorMsg
) {
    rl_ensure_login_lock();
    [g_login_lock lock];
    g_login_status = status;
    g_login_cookie = [cookie copy];
    g_login_visitor_data = [visitorData copy];
    g_login_data_sync_id = [dataSyncId copy];
    g_login_error = [errorMsg copy];
    [g_login_lock unlock];
}

static UIViewController *rl_find_root_view_controller(void) {
    UIWindow *win = rl_ios_find_key_window();
    if (win.rootViewController != nil) {
        return win.rootViewController;
    }
    UIApplication *app = [UIApplication sharedApplication];
    if (@available(iOS 13.0, *)) {
        for (UIScene *scene in app.connectedScenes) {
            if (![scene isKindOfClass:[UIWindowScene class]]) {
                continue;
            }
            UIWindowScene *ws = (UIWindowScene *)scene;
            for (UIWindow *w in ws.windows) {
                if (w.rootViewController != nil) {
                    return w.rootViewController;
                }
            }
        }
    }
#pragma clang diagnostic push
#pragma clang diagnostic ignored "-Wdeprecated-declarations"
    for (UIWindow *w in app.windows) {
        if (w.rootViewController != nil) {
            return w.rootViewController;
        }
    }
#pragma clang diagnostic pop
    return nil;
}

static UIViewController *rl_top_view_controller(UIViewController *root) {
    UIViewController *vc = root;
    while (vc.presentedViewController != nil) {
        vc = vc.presentedViewController;
    }
    return vc;
}

static BOOL rl_cookie_matches_youtube(NSHTTPCookie *cookie) {
    NSString *domain = cookie.domain.lowercaseString ?: @"";
    return [domain isEqualToString:@"youtube.com"]
        || [domain hasSuffix:@".youtube.com"]
        || [domain isEqualToString:@"music.youtube.com"];
}

static BOOL rl_host_is_youtube_non_music(NSString *host) {
    if (host.length == 0 || [host containsString:@"music.youtube.com"]) {
        return NO;
    }
    return [host isEqualToString:@"youtube.com"] || [host hasSuffix:@".youtube.com"];
}

@interface RLGoogleLoginViewController
    : UIViewController <WKNavigationDelegate, WKUIDelegate, UIAdaptivePresentationControllerDelegate>
@property (nonatomic, strong) WKWebView *webView;
@property (nonatomic, strong) NSTimer *pollTimer;
@property (nonatomic, strong) UIBarButtonItem *backButtonItem;
@property (nonatomic, assign) BOOL delivered;
@property (nonatomic, assign) BOOL checkingSession;
@property (nonatomic, assign) BOOL redirectedToMusic;
@property (nonatomic, assign) NSInteger cookieOnlyPolls;
@end

@implementation RLGoogleLoginViewController

- (void)viewDidLoad {
    [super viewDidLoad];

    if (@available(iOS 13.0, *)) {
        self.overrideUserInterfaceStyle = UIUserInterfaceStyleDark;
    }
    self.title = @"Sign in to Google";
    self.view.backgroundColor = [UIColor colorWithRed:10.0/255.0 green:10.0/255.0 blue:13.0/255.0 alpha:1.0];

    UIBarButtonItem *cancelItem = [[UIBarButtonItem alloc]
        initWithBarButtonSystemItem:UIBarButtonSystemItemCancel
                             target:self
                             action:@selector(handleCancel)];
    self.backButtonItem = [[UIBarButtonItem alloc]
        initWithTitle:@"Back"
                style:UIBarButtonItemStylePlain
               target:self
               action:@selector(handleBack)];
    self.navigationItem.leftBarButtonItems = @[cancelItem];

    if (@available(iOS 13.0, *)) {
        UINavigationBarAppearance *appearance = [[UINavigationBarAppearance alloc] init];
        [appearance configureWithOpaqueBackground];
        appearance.backgroundColor = [UIColor colorWithRed:20.0/255.0 green:20.0/255.0 blue:24.0/255.0 alpha:1.0];
        appearance.titleTextAttributes = @{ NSForegroundColorAttributeName: [UIColor whiteColor] };
        self.navigationController.navigationBar.standardAppearance = appearance;
        self.navigationController.navigationBar.scrollEdgeAppearance = appearance;
        self.navigationController.navigationBar.tintColor = [UIColor whiteColor];
    }

    WKWebViewConfiguration *cfg = [[WKWebViewConfiguration alloc] init];
    cfg.websiteDataStore = [WKWebsiteDataStore defaultDataStore];
    cfg.allowsInlineMediaPlayback = YES;
    cfg.preferences.javaScriptCanOpenWindowsAutomatically = YES;
    if (@available(iOS 13.0, *)) {
        cfg.defaultWebpagePreferences.preferredContentMode = WKContentModeMobile;
    }

    self.webView = [[WKWebView alloc] initWithFrame:self.view.bounds configuration:cfg];
    self.webView.autoresizingMask = UIViewAutoresizingFlexibleWidth | UIViewAutoresizingFlexibleHeight;
    self.webView.navigationDelegate = self;
    self.webView.UIDelegate = self;
    self.webView.customUserAgent = kCleanSafariUserAgent;
    self.webView.backgroundColor = self.view.backgroundColor;
    self.webView.opaque = NO;
    [self.view addSubview:self.webView];

    NSSet<NSString *> *allTypes = [WKWebsiteDataStore allWebsiteDataTypes];
    __weak typeof(self) weakSelf = self;
    [[WKWebsiteDataStore defaultDataStore] removeDataOfTypes:allTypes
                                               modifiedSince:[NSDate distantPast]
                                           completionHandler:^{
        dispatch_async(dispatch_get_main_queue(), ^{
            __strong typeof(weakSelf) strongSelf = weakSelf;
            if (!strongSelf || strongSelf.delivered) {
                return;
            }
            NSURL *url = [NSURL URLWithString:kGoogleLoginUrl];
            if (url) {
                [strongSelf.webView loadRequest:[NSURLRequest requestWithURL:url]];
            }
        });
    }];

    self.pollTimer = [NSTimer scheduledTimerWithTimeInterval:1.0
                                                      target:self
                                                    selector:@selector(onPollTimer)
                                                    userInfo:nil
                                                     repeats:YES];
}

- (void)updateBackButton {
    UIBarButtonItem *cancelItem = self.navigationItem.leftBarButtonItems.firstObject;
    if (!cancelItem) {
        return;
    }
    if (self.webView.canGoBack) {
        self.navigationItem.leftBarButtonItems = @[cancelItem, self.backButtonItem];
    } else {
        self.navigationItem.leftBarButtonItems = @[cancelItem];
    }
}

- (void)handleBack {
    if (self.webView.canGoBack) {
        [self.webView goBack];
    }
}

- (void)handleCancel {
    [self finishWithStatus:2 cookie:nil visitorData:nil dataSyncId:nil error:nil];
}

- (void)presentationControllerDidDismiss:(UIPresentationController *)presentationController {
    (void)presentationController;
    [self handleCancel];
}

- (void)viewDidDisappear:(BOOL)animated {
    [super viewDidDisappear:animated];
    if (self.isBeingDismissed || self.navigationController.isBeingDismissed) {
        if (!self.delivered) {
            [self.pollTimer invalidate];
            self.pollTimer = nil;
            self.delivered = YES;
            rl_set_login_result(2, nil, nil, nil, nil);
        }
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
    rl_set_login_result(status, cookie, visitorData, dataSyncId, errorMsg);
    dispatch_async(dispatch_get_main_queue(), ^{
        if (self.presentingViewController != nil) {
            [self dismissViewControllerAnimated:YES completion:nil];
        } else if (self.navigationController.presentingViewController != nil) {
            [self.navigationController dismissViewControllerAnimated:YES completion:nil];
        }
        if (g_login_nav == self.navigationController) {
            g_login_nav = nil;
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
            __strong typeof(weakSelf) strongSelf = weakSelf;
            if (!strongSelf || strongSelf.delivered || strongSelf.redirectedToMusic) {
                return;
            }
            BOOL hasAuthCookie = NO;
            for (NSHTTPCookie *c in cookies) {
                if (!rl_cookie_matches_youtube(c)) {
                    continue;
                }
                if ([c.name isEqualToString:@"SAPISID"] || [c.name isEqualToString:@"__Secure-3PAPISID"]) {
                    hasAuthCookie = YES;
                    break;
                }
            }
            if (hasAuthCookie) {
                strongSelf.redirectedToMusic = YES;
                NSURL *url = [NSURL URLWithString:kMusicYoutubeUrl];
                if (url) {
                    [strongSelf.webView loadRequest:[NSURLRequest requestWithURL:url]];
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
    } else if (rl_host_is_youtube_non_music(host)) {
        [self maybeRedirectYoutubeToMusic];
    }
}

- (void)webView:(WKWebView *)webView
    decidePolicyForNavigationAction:(WKNavigationAction *)navigationAction
                    decisionHandler:(void (^)(WKNavigationActionPolicy))decisionHandler {
    (void)webView;
    NSURL *url = navigationAction.request.URL;
    NSString *scheme = url.scheme.lowercaseString ?: @"";
    if (scheme.length == 0
        || [scheme isEqualToString:@"http"]
        || [scheme isEqualToString:@"https"]
        || [scheme isEqualToString:@"about"]) {
        decisionHandler(WKNavigationActionPolicyAllow);
        return;
    }
    // Block external app/App Store deep links (youtubemusic://, youtube://, vnd.youtube://, itms-apps://)
    // so mobile banners never kick the user out of the in-app Google sign-in sheet.
    decisionHandler(WKNavigationActionPolicyCancel);
}

- (void)webView:(WKWebView *)webView didFinishNavigation:(WKNavigation *)navigation {
    (void)navigation;
    [self updateBackButton];
    NSString *host = webView.URL.host.lowercaseString ?: @"";
    if ([host containsString:@"music.youtube.com"]) {
        [self checkLoginSession];
    } else if (rl_host_is_youtube_non_music(host)) {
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
            __strong typeof(weakSelf) strongSelf = weakSelf;
            if (!strongSelf || strongSelf.delivered) {
                return;
            }
            BOOL hasAuthCookie = NO;
            NSMutableDictionary<NSString *, NSString *> *cookieMap = [NSMutableDictionary dictionary];
            for (NSHTTPCookie *c in cookies) {
                if (!rl_cookie_matches_youtube(c)) {
                    continue;
                }
                if (c.name.length == 0) {
                    continue;
                }
                cookieMap[c.name] = c.value ?: @"";
                if ([c.name isEqualToString:@"SAPISID"] || [c.name isEqualToString:@"__Secure-3PAPISID"]) {
                    hasAuthCookie = YES;
                }
            }
            if (!hasAuthCookie || cookieMap.count == 0) {
                strongSelf.checkingSession = NO;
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

            [strongSelf.webView evaluateJavaScript:js completionHandler:^(id result, NSError *err) {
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
                        if (data) {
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

static char *rl_dup_nsstring(NSString *s) {
    if (!s || s.length == 0) {
        return NULL;
    }
    const char *utf8 = s.UTF8String;
    if (!utf8) {
        return NULL;
    }
    return strdup(utf8);
}

bool rl_ios_launch_google_login(void) {
    rl_set_login_result(0, nil, nil, nil, nil);
    dispatch_async(dispatch_get_main_queue(), ^{
        UIViewController *root = rl_find_root_view_controller();
        if (!root) {
            rl_set_login_result(3, nil, nil, nil, @"No active window available for sign-in");
            return;
        }
        UIViewController *top = rl_top_view_controller(root);
        if (g_login_nav != nil && g_login_nav.presentingViewController != nil) {
            return;
        }
        RLGoogleLoginViewController *vc = [[RLGoogleLoginViewController alloc] init];
        UINavigationController *nav = [[UINavigationController alloc] initWithRootViewController:vc];
        if (@available(iOS 13.0, *)) {
            nav.overrideUserInterfaceStyle = UIUserInterfaceStyleDark;
            nav.modalPresentationStyle = UIModalPresentationPageSheet;
            nav.presentationController.delegate = vc;
        } else {
            nav.modalPresentationStyle = UIModalPresentationFullScreen;
        }
        g_login_nav = nav;
        [top presentViewController:nav animated:YES completion:nil];
    });
    return true;
}

void rl_ios_cancel_google_login(void) {
    dispatch_async(dispatch_get_main_queue(), ^{
        UINavigationController *nav = g_login_nav;
        g_login_nav = nil;
        if (nav != nil && nav.presentingViewController != nil) {
            [nav dismissViewControllerAnimated:YES completion:nil];
        }
        rl_ensure_login_lock();
        [g_login_lock lock];
        if (g_login_status == 0) {
            g_login_status = 2;
        }
        [g_login_lock unlock];
    });
}

int rl_ios_take_google_login_result(
    char **out_cookie,
    char **out_visitor_data,
    char **out_data_sync_id,
    char **out_error
) {
    if (out_cookie) *out_cookie = NULL;
    if (out_visitor_data) *out_visitor_data = NULL;
    if (out_data_sync_id) *out_data_sync_id = NULL;
    if (out_error) *out_error = NULL;

    rl_ensure_login_lock();
    [g_login_lock lock];
    int status = g_login_status;
    if (status == 1) {
        if (out_cookie) *out_cookie = rl_dup_nsstring(g_login_cookie);
        if (out_visitor_data) *out_visitor_data = rl_dup_nsstring(g_login_visitor_data);
        if (out_data_sync_id) *out_data_sync_id = rl_dup_nsstring(g_login_data_sync_id);
        g_login_status = 0;
        g_login_cookie = nil;
        g_login_visitor_data = nil;
        g_login_data_sync_id = nil;
        g_login_error = nil;
    } else if (status == 2) {
        g_login_status = 0;
        g_login_cookie = nil;
        g_login_visitor_data = nil;
        g_login_data_sync_id = nil;
        g_login_error = nil;
    } else if (status == 3) {
        if (out_error) *out_error = rl_dup_nsstring(g_login_error);
        g_login_status = 0;
        g_login_cookie = nil;
        g_login_visitor_data = nil;
        g_login_data_sync_id = nil;
        g_login_error = nil;
    }
    [g_login_lock unlock];
    return status;
}

void rl_ios_free_cstring(char *ptr) {
    if (ptr) {
        free(ptr);
    }
}
