#import <AVFoundation/AVFoundation.h>
#import <Foundation/Foundation.h>
#import <UIKit/UIKit.h>
#include <stdbool.h>
#include <stddef.h>
#include <string.h>

extern void record_labs_ios_main(void);

static float g_cached_w = 393.0f;
static float g_cached_h = 852.0f;
static float g_cached_scale = 3.0f;
static float g_cached_top = 0.0f;
static float g_cached_right = 0.0f;
static float g_cached_bottom = 0.0f;
static float g_cached_left = 0.0f;
static float g_ime_bottom = 0.0f;

UIWindow *rl_ios_find_key_window(void) {
    UIApplication *app = [UIApplication sharedApplication];
    if (!app) {
        return nil;
    }
    if (@available(iOS 13.0, *)) {
        for (UIScene *scene in app.connectedScenes) {
            if (![scene isKindOfClass:[UIWindowScene class]]) {
                continue;
            }
            UIWindowScene *ws = (UIWindowScene *)scene;
            for (UIWindow *win in ws.windows) {
                if (win.isKeyWindow) {
                    return win;
                }
            }
            if (ws.windows.count > 0) {
                return ws.windows.firstObject;
            }
        }
    }
#pragma clang diagnostic push
#pragma clang diagnostic ignored "-Wdeprecated-declarations"
    UIWindow *keyWin = app.keyWindow;
    if (keyWin) {
        return keyWin;
    }
    return app.windows.firstObject;
#pragma clang diagnostic pop
}

static UIWindow *rl_find_key_window(void) {
    return rl_ios_find_key_window();
}

static void rl_refresh_screen_metrics_main(void) {
    UIWindow *win = rl_find_key_window();
    UIScreen *screen = win ? win.screen : [UIScreen mainScreen];
    CGRect bounds = win ? win.bounds : screen.bounds;
    CGFloat scale = screen ? screen.scale : 1.0;
    if (bounds.size.width > 1.0 && bounds.size.height > 1.0) {
        g_cached_w = (float)bounds.size.width;
        g_cached_h = (float)bounds.size.height;
    }
    if (scale > 0.0) {
        g_cached_scale = (float)scale;
    }
}

static void rl_refresh_safe_insets_main(void) {
    UIWindow *win = rl_find_key_window();
    if (!win) {
        return;
    }
    if (@available(iOS 11.0, *)) {
        UIEdgeInsets ins = win.safeAreaInsets;
        g_cached_top = (float)MAX(0.0, ins.top);
        g_cached_right = (float)MAX(0.0, ins.right);
        g_cached_bottom = (float)MAX(0.0, ins.bottom);
        g_cached_left = (float)MAX(0.0, ins.left);
    }
}

void rl_ios_get_screen_metrics(float *out_w, float *out_h, float *out_scale) {
    if ([NSThread isMainThread]) {
        rl_refresh_screen_metrics_main();
    }
    if (out_w) *out_w = g_cached_w;
    if (out_h) *out_h = g_cached_h;
    if (out_scale) *out_scale = g_cached_scale;
}

void rl_ios_get_safe_insets(float *out_top, float *out_right, float *out_bottom, float *out_left) {
    if ([NSThread isMainThread]) {
        rl_refresh_safe_insets_main();
    }
    if (out_top) *out_top = g_cached_top;
    if (out_right) *out_right = g_cached_right;
    if (out_bottom) *out_bottom = g_cached_bottom;
    if (out_left) *out_left = g_cached_left;
}

float rl_ios_get_ime_bottom(void) {
    return g_ime_bottom;
}

unsigned int rl_ios_max_refresh_hz(void) {
    if (@available(iOS 10.3, *)) {
        NSInteger fps = [UIScreen mainScreen].maximumFramesPerSecond;
        if (fps > 0) {
            return (unsigned int)fps;
        }
    }
    return 60u;
}

void rl_ios_device_name(char *out_buf, size_t out_cap) {
    if (!out_buf || out_cap == 0) {
        return;
    }
    out_buf[0] = '\0';
    UIDevice *dev = [UIDevice currentDevice];
    NSString *name = dev.name;
    if (!name || [name stringByTrimmingCharactersInSet:[NSCharacterSet whitespaceAndNewlineCharacterSet]].length == 0) {
        name = dev.model ?: @"iPhone";
    }
    const char *utf8 = name.UTF8String;
    if (utf8) {
        strncpy(out_buf, utf8, out_cap - 1);
        out_buf[out_cap - 1] = '\0';
    }
}

void rl_ios_set_landscape_fullscreen(bool enabled) {
    dispatch_async(dispatch_get_main_queue(), ^{
        UIWindow *win = rl_ios_find_key_window();
        UIViewController *root = win ? win.rootViewController : nil;
        UIInterfaceOrientationMask mask = enabled
            ? UIInterfaceOrientationMaskLandscapeRight
            : UIInterfaceOrientationMaskPortrait;
        if (@available(iOS 16.0, *)) {
            if (root) {
                [root setNeedsUpdateOfSupportedInterfaceOrientations];
            }
            UIWindowScene *ws = win ? win.windowScene : nil;
            if (!ws) {
                for (UIScene *s in [UIApplication sharedApplication].connectedScenes) {
                    if ([s isKindOfClass:[UIWindowScene class]]) {
                        ws = (UIWindowScene *)s;
                        break;
                    }
                }
            }
            if (ws) {
                UIWindowSceneGeometryPreferencesIOS *prefs =
                    [[UIWindowSceneGeometryPreferencesIOS alloc] initWithInterfaceOrientations:mask];
                [ws requestGeometryUpdateWithPreferences:prefs errorHandler:^(NSError *err) {
                    (void)err;
                }];
            }
        } else {
            NSNumber *value = @(enabled
                ? UIInterfaceOrientationLandscapeRight
                : UIInterfaceOrientationPortrait);
            [[UIDevice currentDevice] setValue:value forKey:@"orientation"];
            [UIViewController attemptRotationToDeviceOrientation];
        }
        dispatch_after(
            dispatch_time(DISPATCH_TIME_NOW, (int64_t)(180 * NSEC_PER_MSEC)),
            dispatch_get_main_queue(),
            ^{
                rl_refresh_screen_metrics_main();
                rl_refresh_safe_insets_main();
            }
        );
    });
}

static void rl_install_keyboard_observers(void) {
    NSNotificationCenter *nc = [NSNotificationCenter defaultCenter];
    [nc addObserverForName:UIKeyboardWillChangeFrameNotification
                    object:nil
                     queue:[NSOperationQueue mainQueue]
                usingBlock:^(NSNotification *note) {
                    NSValue *val = note.userInfo[UIKeyboardFrameEndUserInfoKey];
                    if (!val) {
                        return;
                    }
                    CGRect endFrame = [val CGRectValue];
                    UIWindow *win = rl_find_key_window();
                    CGRect winBounds = win ? win.bounds : [UIScreen mainScreen].bounds;
                    CGRect localEnd = win ? [win convertRect:endFrame fromWindow:nil] : endFrame;
                    CGFloat overlap = CGRectGetMaxY(winBounds) - CGRectGetMinY(localEnd);
                    g_ime_bottom = (float)MAX(0.0, overlap);
                }];
    [nc addObserverForName:UIKeyboardWillHideNotification
                    object:nil
                     queue:[NSOperationQueue mainQueue]
                usingBlock:^(__unused NSNotification *note) {
                    g_ime_bottom = 0.0f;
                }];
}

int main(int argc, char *argv[]) {
    @autoreleasepool {
        NSError *error = nil;
        AVAudioSession *session = [AVAudioSession sharedInstance];
        [session setCategory:AVAudioSessionCategoryPlayback
                        mode:AVAudioSessionModeDefault
                     options:0
                       error:&error];
        [session setActive:YES error:&error];
        rl_refresh_screen_metrics_main();
        rl_install_keyboard_observers();
        record_labs_ios_main();
        return 0;
    }
}
