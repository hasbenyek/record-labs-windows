#import <Foundation/Foundation.h>
#import <UIKit/UIKit.h>
#import <objc/runtime.h>
#include <stdbool.h>
#include <stddef.h>
#include <string.h>

#if __has_include(<CarPlay/CarPlay.h>)
#import <CarPlay/CarPlay.h>
#define RL_HAS_CARPLAY 1
#else
#define RL_HAS_CARPLAY 0
#endif

// ---------------------------------------------------------------------------
// Thread-safe event queue back to Rust (`rl_platform::ios_os`)
// ---------------------------------------------------------------------------

typedef struct {
    int kind;        // 1=PlayMediaId, 2=SkipQueueIndex, 3=CarConnected, 4=CarDisconnected
    int index;
    char payload[512];
} RLCarEventItem;

#define RL_CAR_QUEUE_CAP 64

static NSLock *g_car_lock = nil;
static RLCarEventItem g_car_queue[RL_CAR_QUEUE_CAP];
static int g_car_head = 0;
static int g_car_tail = 0;
static int g_car_count = 0;

static NSDictionary *g_car_catalog = nil;
static BOOL g_car_enabled = YES;
static BOOL g_car_show_downloads = YES;
static BOOL g_car_show_playlists = YES;
static BOOL g_car_show_queue = YES;
static BOOL g_car_show_artwork = YES;

static __weak UIWindowScene *g_phone_window_scene = nil;

static void rl_ensure_car_lock(void) {
    static dispatch_once_t onceToken;
    dispatch_once(&onceToken, ^{
        g_car_lock = [[NSLock alloc] init];
    });
}

static void rl_car_enqueue(int kind, NSString *mediaId, int index) {
    rl_ensure_car_lock();
    [g_car_lock lock];
    if (g_car_count >= RL_CAR_QUEUE_CAP) {
        g_car_head = (g_car_head + 1) % RL_CAR_QUEUE_CAP;
        g_car_count -= 1;
    }
    RLCarEventItem *slot = &g_car_queue[g_car_tail];
    slot->kind = kind;
    slot->index = index;
    slot->payload[0] = '\0';
    if (mediaId && mediaId.length > 0) {
        const char *utf8 = mediaId.UTF8String;
        if (utf8) {
            strncpy(slot->payload, utf8, sizeof(slot->payload) - 1);
            slot->payload[sizeof(slot->payload) - 1] = '\0';
        }
    }
    g_car_tail = (g_car_tail + 1) % RL_CAR_QUEUE_CAP;
    g_car_count += 1;
    [g_car_lock unlock];
}

// ---------------------------------------------------------------------------
// UIWindowScene swizzle so winit's `WinitUIWindow` attaches cleanly under
// `UIApplicationSceneManifest` (prevents black screen on iOS 15+).
// ---------------------------------------------------------------------------

@implementation UIWindow (RLCarPlaySceneAttach)
+ (void)load {
    static dispatch_once_t onceToken;
    dispatch_once(&onceToken, ^{
        Class cls = [UIWindow class];
        SEL origSel = @selector(makeKeyAndVisible);
        SEL swizSel = @selector(rl_carplay_makeKeyAndVisible);
        Method origM = class_getInstanceMethod(cls, origSel);
        Method swizM = class_getInstanceMethod(cls, swizSel);
        if (origM && swizM) {
            method_exchangeImplementations(origM, swizM);
        }
    });
}

- (void)rl_carplay_makeKeyAndVisible {
    if (@available(iOS 13.0, *)) {
        if (!self.windowScene && g_phone_window_scene) {
            self.windowScene = g_phone_window_scene;
        } else if (!self.windowScene) {
            for (UIScene *scene in [UIApplication sharedApplication].connectedScenes) {
                if ([scene isKindOfClass:[UIWindowScene class]] &&
                    scene.session.role == UIWindowSceneSessionRoleApplication) {
                    self.windowScene = (UIWindowScene *)scene;
                    break;
                }
            }
        }
    }
    [self rl_carplay_makeKeyAndVisible];
}
@end

@interface RLPhoneSceneDelegate : UIResponder <UIWindowSceneDelegate>
@property (strong, nonatomic) UIWindow *window;
@end

@implementation RLPhoneSceneDelegate
- (void)scene:(UIScene *)scene
    willConnectToSession:(UISceneSession *)session
                 options:(UISceneConnectionOptions *)connectionOptions {
    (void)session;
    (void)connectionOptions;
    if (![scene isKindOfClass:[UIWindowScene class]]) {
        return;
    }
    UIWindowScene *ws = (UIWindowScene *)scene;
    g_phone_window_scene = ws;
    dispatch_async(dispatch_get_main_queue(), ^{
        for (UIWindow *win in [UIApplication sharedApplication].windows) {
            if (!win.windowScene && ![win isKindOfClass:NSClassFromString(@"CPWindow")]) {
                win.windowScene = ws;
                win.frame = ws.coordinateSpace.bounds;
                self.window = win;
            }
        }
    });
}
@end

// ---------------------------------------------------------------------------
// Apple CarPlay Template Scene Delegate (iOS 14+)
// ---------------------------------------------------------------------------

#if RL_HAS_CARPLAY

API_AVAILABLE(ios(14.0))
static CPInterfaceController *g_car_interface = nil;
API_AVAILABLE(ios(14.0))
static CPTabBarTemplate *g_car_tab_bar = nil;

static NSArray<NSDictionary *> *rl_car_array(NSString *key) {
    rl_ensure_car_lock();
    [g_car_lock lock];
    id val = g_car_catalog ? g_car_catalog[key] : nil;
    [g_car_lock unlock];
    if ([val isKindOfClass:[NSArray class]]) {
        return (NSArray<NSDictionary *> *)val;
    }
    return @[];
}

API_AVAILABLE(ios(14.0))
static void rl_car_open_now_playing(void) {
    if (!g_car_interface) {
        return;
    }
    CPNowPlayingTemplate *np = [CPNowPlayingTemplate sharedTemplate];
    np.upNextButtonEnabled = YES;
    np.albumArtistButtonEnabled = NO;
    [np updateNowPlayingButtons:@[
        [[CPNowPlayingShuffleButton alloc] initWithHandler:^(__unused CPNowPlayingButton *btn) {
            rl_car_enqueue(1, @"cmd:shuffle:toggle", -1);
        }],
        [[CPNowPlayingRepeatButton alloc] initWithHandler:^(__unused CPNowPlayingButton *btn) {
            rl_car_enqueue(1, @"cmd:repeat:toggle", -1);
        }],
    ]];
    if (![g_car_interface.topTemplate isKindOfClass:[CPNowPlayingTemplate class]]) {
        [g_car_interface pushTemplate:np animated:YES completion:nil];
    }
}

API_AVAILABLE(ios(14.0))
static CPListItem *rl_car_make_track_item(NSDictionary *dict, NSString *mediaId, NSInteger queueIdx) {
    NSString *title = [dict[@"title"] isKindOfClass:[NSString class]] ? dict[@"title"] : @"Unknown track";
    NSString *artist = [dict[@"artist"] isKindOfClass:[NSString class]] ? dict[@"artist"] : @"";
    CPListItem *item = [[CPListItem alloc] initWithText:title detailText:artist];
    item.handler = ^(__unused id<CPSelectableListItem> selectable, void (^completion)(void)) {
        if (queueIdx >= 0) {
            rl_car_enqueue(2, nil, (int)queueIdx);
        } else {
            rl_car_enqueue(1, mediaId, -1);
        }
        rl_car_open_now_playing();
        if (completion) {
            completion();
        }
    };
    return item;
}

API_AVAILABLE(ios(14.0))
static CPListTemplate *rl_car_build_tracks_list(NSString *title,
                                                NSString *systemIcon,
                                                NSArray<NSDictionary *> *tracks,
                                                NSString *mode,
                                                NSString *playAllId) {
    NSMutableArray<CPListItem *> *items = [NSMutableArray array];
    if (playAllId && tracks.count > 0) {
        CPListItem *playAll = [[CPListItem alloc]
            initWithText:[NSString stringWithFormat:@"Play All %@", title]
              detailText:[NSString stringWithFormat:@"%lu songs", (unsigned long)tracks.count]];
        playAll.handler = ^(__unused id<CPSelectableListItem> selectable, void (^completion)(void)) {
            rl_car_enqueue(1, playAllId, -1);
            rl_car_open_now_playing();
            if (completion) {
                completion();
            }
        };
        [items addObject:playAll];
    }
    NSUInteger limit = MIN(tracks.count, (NSUInteger)40);
    for (NSUInteger i = 0; i < limit; i++) {
        NSDictionary *t = tracks[i];
        if (![t isKindOfClass:[NSDictionary class]]) continue;
        if ([mode isEqualToString:@"queue"]) {
            [items addObject:rl_car_make_track_item(t, [NSString stringWithFormat:@"queue:%lu", (unsigned long)i], (NSInteger)i)];
        } else {
            NSString *tid = [t[@"id"] isKindOfClass:[NSString class]] ? t[@"id"] : @"";
            if (tid.length == 0) continue;
            [items addObject:rl_car_make_track_item(t, [NSString stringWithFormat:@"track:%@", tid], -1)];
        }
    }
    CPListSection *section = [[CPListSection alloc] initWithItems:items];
    CPListTemplate *list = [[CPListTemplate alloc] initWithTitle:title sections:@[section]];
    list.tabTitle = title;
    UIImage *img = [UIImage systemImageNamed:systemIcon];
    if (img) {
        list.tabImage = img;
    }
    list.emptyViewTitleVariants = @[title];
    list.emptyViewSubtitleVariants = @[@"Open Record Labs on iPhone to populate"];
    return list;
}

API_AVAILABLE(ios(14.0))
static CPListTemplate *rl_car_build_playlists_list(NSArray<NSDictionary *> *playlists) {
    NSMutableArray<CPListItem *> *items = [NSMutableArray array];
    NSUInteger limit = MIN(playlists.count, (NSUInteger)40);
    for (NSUInteger i = 0; i < limit; i++) {
        NSDictionary *pl = playlists[i];
        if (![pl isKindOfClass:[NSDictionary class]]) continue;
        NSString *name = [pl[@"name"] isKindOfClass:[NSString class]] ? pl[@"name"] : @"";
        if (name.length == 0) continue;
        NSArray *tracks = [pl[@"tracks"] isKindOfClass:[NSArray class]] ? pl[@"tracks"] : @[];
        CPListItem *item = [[CPListItem alloc]
            initWithText:name
              detailText:[NSString stringWithFormat:@"%lu songs", (unsigned long)tracks.count]];
        item.accessoryType = CPListItemAccessoryTypeDisclosureIndicator;
        item.handler = ^(__unused id<CPSelectableListItem> selectable, void (^completion)(void)) {
            NSMutableArray<CPListItem *> *plItems = [NSMutableArray array];
            if (tracks.count > 0) {
                CPListItem *playAll = [[CPListItem alloc]
                    initWithText:[NSString stringWithFormat:@"Play %@", name]
                      detailText:[NSString stringWithFormat:@"%lu songs", (unsigned long)tracks.count]];
                playAll.handler = ^(__unused id<CPSelectableListItem> s2, void (^done2)(void)) {
                    rl_car_enqueue(1, [NSString stringWithFormat:@"playlist:%@", name], -1);
                    rl_car_open_now_playing();
                    if (done2) done2();
                };
                [plItems addObject:playAll];
            }
            NSUInteger tlim = MIN(tracks.count, (NSUInteger)40);
            for (NSUInteger j = 0; j < tlim; j++) {
                NSDictionary *t = tracks[j];
                if (![t isKindOfClass:[NSDictionary class]]) continue;
                NSString *mid = [NSString stringWithFormat:@"playlist_track:%@:%lu", name, (unsigned long)j];
                [plItems addObject:rl_car_make_track_item(t, mid, -1)];
            }
            CPListSection *sec = [[CPListSection alloc] initWithItems:plItems];
            CPListTemplate *detail = [[CPListTemplate alloc] initWithTitle:name sections:@[sec]];
            if (g_car_interface) {
                [g_car_interface pushTemplate:detail animated:YES completion:nil];
            }
            if (completion) {
                completion();
            }
        };
        [items addObject:item];
    }
    CPListSection *section = [[CPListSection alloc] initWithItems:items];
    CPListTemplate *list = [[CPListTemplate alloc] initWithTitle:@"Playlists" sections:@[section]];
    list.tabTitle = @"Playlists";
    UIImage *img = [UIImage systemImageNamed:@"music.note.list"];
    if (img) {
        list.tabImage = img;
    }
    return list;
}

API_AVAILABLE(ios(14.0))
static void rl_car_refresh_templates(void) {
    if (!g_car_interface) {
        return;
    }
    rl_ensure_car_lock();
    [g_car_lock lock];
    BOOL enabled = g_car_enabled;
    BOOL showDL = g_car_show_downloads;
    BOOL showPL = g_car_show_playlists;
    BOOL showQ = g_car_show_queue;
    [g_car_lock unlock];

    if (!enabled) {
        CPListTemplate *disabled = [[CPListTemplate alloc] initWithTitle:@"Record Labs" sections:@[]];
        disabled.emptyViewTitleVariants = @[@"CarPlay disabled"];
        disabled.emptyViewSubtitleVariants = @[@"Enable Apple CarPlay in Profile settings on iPhone"];
        [g_car_interface setRootTemplate:disabled animated:YES completion:nil];
        g_car_tab_bar = nil;
        return;
    }

    NSMutableArray<CPTemplate *> *tabs = [NSMutableArray array];
    if (showQ) {
        [tabs addObject:rl_car_build_tracks_list(@"Up Next", @"list.bullet", rl_car_array(@"queue"), @"queue", nil)];
    }
    if (showPL) {
        [tabs addObject:rl_car_build_tracks_list(@"Recent", @"clock", rl_car_array(@"recent"), @"track", @"recent_all")];
    }
    [tabs addObject:rl_car_build_tracks_list(@"Liked", @"heart", rl_car_array(@"liked"), @"track", @"liked_all")];
    if (showDL) {
        [tabs addObject:rl_car_build_tracks_list(@"Downloads", @"arrow.down.circle", rl_car_array(@"downloads"), @"track", @"downloads_all")];
    }
    if (showPL && tabs.count < 5) {
        [tabs addObject:rl_car_build_playlists_list(rl_car_array(@"playlists"))];
    }
    // CarPlay limits CPTabBarTemplate to maximum 5 tabs on iPhone.
    while (tabs.count > 5) {
        [tabs removeLastObject];
    }

    if (g_car_tab_bar) {
        [g_car_tab_bar updateTemplates:tabs];
    } else {
        g_car_tab_bar = [[CPTabBarTemplate alloc] initWithTemplates:tabs];
        [g_car_interface setRootTemplate:g_car_tab_bar animated:YES completion:nil];
    }
}

@interface RLCarPlaySceneDelegate : UIResponder <CPTemplateApplicationSceneDelegate>
@end

@implementation RLCarPlaySceneDelegate
- (void)templateApplicationScene:(CPTemplateApplicationScene *)templateApplicationScene
    didConnectInterfaceController:(CPInterfaceController *)interfaceController {
    (void)templateApplicationScene;
    if (@available(iOS 14.0, *)) {
        g_car_interface = interfaceController;
        g_car_tab_bar = nil;
        rl_car_enqueue(3, nil, 1);
        rl_car_refresh_templates();
    }
}

- (void)templateApplicationScene:(CPTemplateApplicationScene *)templateApplicationScene
    didDisconnectInterfaceController:(CPInterfaceController *)interfaceController {
    (void)templateApplicationScene;
    (void)interfaceController;
    if (@available(iOS 14.0, *)) {
        g_car_interface = nil;
        g_car_tab_bar = nil;
        rl_car_enqueue(4, nil, 0);
    }
}
@end

#endif

// ---------------------------------------------------------------------------
// C FFI called from `rl_platform::ios_os`
// ---------------------------------------------------------------------------

void rl_ios_car_sync(const char *catalog_json,
                     bool enabled,
                     bool show_downloads,
                     bool show_playlists,
                     bool show_queue,
                     bool show_artwork) {
    rl_ensure_car_lock();
    NSDictionary *parsed = nil;
    if (catalog_json && catalog_json[0] != '\0') {
        NSData *data = [NSData dataWithBytes:catalog_json length:strlen(catalog_json)];
        id obj = [NSJSONSerialization JSONObjectWithData:data options:0 error:nil];
        if ([obj isKindOfClass:[NSDictionary class]]) {
            parsed = (NSDictionary *)obj;
        }
    }
    [g_car_lock lock];
    if (parsed) {
        g_car_catalog = parsed;
    }
    g_car_enabled = enabled ? YES : NO;
    g_car_show_downloads = show_downloads ? YES : NO;
    g_car_show_playlists = show_playlists ? YES : NO;
    g_car_show_queue = show_queue ? YES : NO;
    g_car_show_artwork = show_artwork ? YES : NO;
    [g_car_lock unlock];

#if RL_HAS_CARPLAY
    if (@available(iOS 14.0, *)) {
        dispatch_async(dispatch_get_main_queue(), ^{
            rl_car_refresh_templates();
        });
    }
#endif
}

bool rl_ios_car_poll_event(int *out_kind, char *out_buf, size_t out_cap, int *out_index) {
    if (!out_kind || !out_index) {
        return false;
    }
    rl_ensure_car_lock();
    [g_car_lock lock];
    if (g_car_count <= 0) {
        [g_car_lock unlock];
        return false;
    }
    RLCarEventItem item = g_car_queue[g_car_head];
    g_car_head = (g_car_head + 1) % RL_CAR_QUEUE_CAP;
    g_car_count -= 1;
    [g_car_lock unlock];

    *out_kind = item.kind;
    *out_index = item.index;
    if (out_buf && out_cap > 0) {
        size_t len = strlen(item.payload);
        if (len >= out_cap) len = out_cap - 1;
        memcpy(out_buf, item.payload, len);
        out_buf[len] = '\0';
    }
    return true;
}
