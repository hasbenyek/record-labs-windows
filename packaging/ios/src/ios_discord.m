#import <AuthenticationServices/AuthenticationServices.h>
#import <Foundation/Foundation.h>
#import <UIKit/UIKit.h>
#include <stdbool.h>
#include <stdlib.h>
#include <string.h>

extern UIWindow *rl_ios_find_key_window(void);

static NSLock *g_discord_lock = nil;
static BOOL g_discord_has_result = NO;
static NSString *g_discord_code = nil;
static NSString *g_discord_state = nil;
static NSString *g_discord_error = nil;
static NSString *g_discord_error_desc = nil;
static ASWebAuthenticationSession *g_discord_session = nil;

static void rl_ensure_discord_lock(void) {
    static dispatch_once_t onceToken;
    dispatch_once(&onceToken, ^{
        g_discord_lock = [[NSLock alloc] init];
    });
}

static void rl_set_discord_result(
    NSString *code,
    NSString *state,
    NSString *error,
    NSString *errorDesc
) {
    rl_ensure_discord_lock();
    [g_discord_lock lock];
    g_discord_has_result = YES;
    g_discord_code = [code copy];
    g_discord_state = [state copy];
    g_discord_error = [error copy];
    g_discord_error_desc = [errorDesc copy];
    [g_discord_lock unlock];
}

static char *rl_dup_str(NSString *s) {
    if (!s || s.length == 0) {
        return NULL;
    }
    const char *utf8 = s.UTF8String;
    return utf8 ? strdup(utf8) : NULL;
}

@interface RLDiscordAuthPresenter : NSObject <ASWebAuthenticationPresentationContextProviding>
@end

@implementation RLDiscordAuthPresenter
- (ASPresentationAnchor)presentationAnchorForWebAuthenticationSession:(ASWebAuthenticationSession *)session {
    (void)session;
    UIWindow *win = rl_ios_find_key_window();
    if (win) {
        return win;
    }
    return [[UIWindow alloc] init];
}
@end

static RLDiscordAuthPresenter *g_discord_presenter = nil;

bool rl_ios_launch_discord_oauth(const char *authorize_url) {
    if (!authorize_url || authorize_url[0] == '\0') {
        return false;
    }
    NSString *urlStr = [NSString stringWithUTF8String:authorize_url];
    NSURL *url = urlStr ? [NSURL URLWithString:urlStr] : nil;
    if (!url) {
        return false;
    }

    rl_ensure_discord_lock();
    [g_discord_lock lock];
    g_discord_has_result = NO;
    g_discord_code = nil;
    g_discord_state = nil;
    g_discord_error = nil;
    g_discord_error_desc = nil;
    [g_discord_lock unlock];

    dispatch_async(dispatch_get_main_queue(), ^{
        if (g_discord_session) {
            [g_discord_session cancel];
            g_discord_session = nil;
        }
        if (!g_discord_presenter) {
            g_discord_presenter = [[RLDiscordAuthPresenter alloc] init];
        }
        ASWebAuthenticationSession *session = [[ASWebAuthenticationSession alloc]
            initWithURL:url
            callbackURLScheme:@"recordlabsdiscord"
            completionHandler:^(NSURL *callbackURL, NSError *error) {
                g_discord_session = nil;
                if (error != nil || callbackURL == nil) {
                    NSString *errCode = (error && error.code == ASWebAuthenticationSessionErrorCodeCanceledLogin)
                        ? @"cancelled"
                        : @"oauth_failed";
                    NSString *errDesc = error.localizedDescription ?: @"Discord sign-in cancelled";
                    rl_set_discord_result(nil, nil, errCode, errDesc);
                    return;
                }
                NSURLComponents *comps = [NSURLComponents componentsWithURL:callbackURL
                                                    resolvingAgainstBaseURL:NO];
                NSString *code = nil;
                NSString *state = nil;
                NSString *err = nil;
                NSString *errDesc = nil;
                for (NSURLQueryItem *item in comps.queryItems) {
                    if ([item.name isEqualToString:@"code"]) {
                        code = item.value;
                    } else if ([item.name isEqualToString:@"state"]) {
                        state = item.value;
                    } else if ([item.name isEqualToString:@"error"]) {
                        err = item.value;
                    } else if ([item.name isEqualToString:@"error_description"]) {
                        errDesc = item.value;
                    }
                }
                rl_set_discord_result(code, state, err, errDesc);
            }];
        if (@available(iOS 13.0, *)) {
            session.presentationContextProvider = g_discord_presenter;
            session.prefersEphemeralWebBrowserSession = NO;
        }
        g_discord_session = session;
        [session start];
    });
    return true;
}

void rl_ios_cancel_discord_oauth(void) {
    dispatch_async(dispatch_get_main_queue(), ^{
        if (g_discord_session) {
            [g_discord_session cancel];
            g_discord_session = nil;
        }
    });
}

bool rl_ios_take_discord_oauth_callback(
    char **out_code,
    char **out_state,
    char **out_error,
    char **out_error_desc
) {
    if (out_code) *out_code = NULL;
    if (out_state) *out_state = NULL;
    if (out_error) *out_error = NULL;
    if (out_error_desc) *out_error_desc = NULL;

    rl_ensure_discord_lock();
    [g_discord_lock lock];
    if (!g_discord_has_result) {
        [g_discord_lock unlock];
        return false;
    }
    if (out_code) *out_code = rl_dup_str(g_discord_code);
    if (out_state) *out_state = rl_dup_str(g_discord_state);
    if (out_error) *out_error = rl_dup_str(g_discord_error);
    if (out_error_desc) *out_error_desc = rl_dup_str(g_discord_error_desc);
    g_discord_has_result = NO;
    g_discord_code = nil;
    g_discord_state = nil;
    g_discord_error = nil;
    g_discord_error_desc = nil;
    [g_discord_lock unlock];
    return true;
}
