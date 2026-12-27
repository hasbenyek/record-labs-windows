#import <AVFoundation/AVFoundation.h>
#import <AVKit/AVKit.h>
#import <Foundation/Foundation.h>
#import <MediaPlayer/MediaPlayer.h>
#import <UIKit/UIKit.h>
#include <math.h>
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

typedef struct {
    int kind;       // 1=PlayPause, 2=Play, 3=Pause, 4=Next, 5=Previous, 6=Stop, 7=SeekTo
    int64_t pos_ms;
} RLIosMediaEventItem;

#define RL_MEDIA_QUEUE_CAP 64

static NSLock *g_media_lock = nil;
static RLIosMediaEventItem g_media_queue[RL_MEDIA_QUEUE_CAP];
static int g_media_head = 0;
static int g_media_tail = 0;
static int g_media_count = 0;

static NSString *g_cached_art_track_id = nil;
static size_t g_cached_art_len = 0;
static MPMediaItemArtwork *g_cached_artwork = nil;

static void rl_ensure_media_lock(void) {
    static dispatch_once_t onceToken;
    dispatch_once(&onceToken, ^{
        g_media_lock = [[NSLock alloc] init];
    });
}

static void rl_enqueue_media_event(int kind, int64_t pos_ms) {
    rl_ensure_media_lock();
    [g_media_lock lock];
    if (g_media_count >= RL_MEDIA_QUEUE_CAP) {
        g_media_head = (g_media_head + 1) % RL_MEDIA_QUEUE_CAP;
        g_media_count -= 1;
    }
    g_media_queue[g_media_tail].kind = kind;
    g_media_queue[g_media_tail].pos_ms = pos_ms;
    g_media_tail = (g_media_tail + 1) % RL_MEDIA_QUEUE_CAP;
    g_media_count += 1;
    [g_media_lock unlock];
}

void rl_ios_media_init(void) {
    static dispatch_once_t onceToken;
    dispatch_once(&onceToken, ^{
        rl_ensure_media_lock();
        dispatch_async(dispatch_get_main_queue(), ^{
            NSError *err = nil;
            AVAudioSession *session = [AVAudioSession sharedInstance];
            [session setCategory:AVAudioSessionCategoryPlayback
                            mode:AVAudioSessionModeDefault
                         options:0
                           error:&err];
            [session setActive:YES error:&err];
            [[UIApplication sharedApplication] beginReceivingRemoteControlEvents];

            MPRemoteCommandCenter *cc = [MPRemoteCommandCenter sharedCommandCenter];

            cc.playCommand.enabled = YES;
            [cc.playCommand addTargetWithHandler:^MPRemoteCommandHandlerStatus(__unused MPRemoteCommandEvent *e) {
                rl_enqueue_media_event(2, 0);
                return MPRemoteCommandHandlerStatusSuccess;
            }];

            cc.pauseCommand.enabled = YES;
            [cc.pauseCommand addTargetWithHandler:^MPRemoteCommandHandlerStatus(__unused MPRemoteCommandEvent *e) {
                rl_enqueue_media_event(3, 0);
                return MPRemoteCommandHandlerStatusSuccess;
            }];

            cc.togglePlayPauseCommand.enabled = YES;
            [cc.togglePlayPauseCommand addTargetWithHandler:^MPRemoteCommandHandlerStatus(__unused MPRemoteCommandEvent *e) {
                rl_enqueue_media_event(1, 0);
                return MPRemoteCommandHandlerStatusSuccess;
            }];

            cc.nextTrackCommand.enabled = YES;
            [cc.nextTrackCommand addTargetWithHandler:^MPRemoteCommandHandlerStatus(__unused MPRemoteCommandEvent *e) {
                rl_enqueue_media_event(4, 0);
                return MPRemoteCommandHandlerStatusSuccess;
            }];

            cc.previousTrackCommand.enabled = YES;
            [cc.previousTrackCommand addTargetWithHandler:^MPRemoteCommandHandlerStatus(__unused MPRemoteCommandEvent *e) {
                rl_enqueue_media_event(5, 0);
                return MPRemoteCommandHandlerStatusSuccess;
            }];

            cc.stopCommand.enabled = YES;
            [cc.stopCommand addTargetWithHandler:^MPRemoteCommandHandlerStatus(__unused MPRemoteCommandEvent *e) {
                rl_enqueue_media_event(6, 0);
                return MPRemoteCommandHandlerStatusSuccess;
            }];

            cc.changePlaybackPositionCommand.enabled = YES;
            [cc.changePlaybackPositionCommand addTargetWithHandler:^MPRemoteCommandHandlerStatus(MPRemoteCommandEvent *e) {
                if ([e isKindOfClass:[MPChangePlaybackPositionCommandEvent class]]) {
                    MPChangePlaybackPositionCommandEvent *pe = (MPChangePlaybackPositionCommandEvent *)e;
                    int64_t posMs = MAX((int64_t)0, (int64_t)llround(pe.positionTime * 1000.0));
                    rl_enqueue_media_event(7, posMs);
                    return MPRemoteCommandHandlerStatusSuccess;
                }
                return MPRemoteCommandHandlerStatusCommandFailed;
            }];

            NSNotificationCenter *nc = [NSNotificationCenter defaultCenter];
            [nc addObserverForName:AVAudioSessionInterruptionNotification
                            object:session
                             queue:[NSOperationQueue mainQueue]
                        usingBlock:^(NSNotification *note) {
                            NSNumber *typeVal = note.userInfo[AVAudioSessionInterruptionTypeKey];
                            if (!typeVal) return;
                            AVAudioSessionInterruptionType type = (AVAudioSessionInterruptionType)typeVal.unsignedIntegerValue;
                            if (type == AVAudioSessionInterruptionTypeBegan) {
                                rl_enqueue_media_event(3, 0);
                            } else if (type == AVAudioSessionInterruptionTypeEnded) {
                                NSNumber *optVal = note.userInfo[AVAudioSessionInterruptionOptionKey];
                                if (optVal && (optVal.unsignedIntegerValue & AVAudioSessionInterruptionOptionShouldResume)) {
                                    NSError *e2 = nil;
                                    [[AVAudioSession sharedInstance] setActive:YES error:&e2];
                                    rl_enqueue_media_event(2, 0);
                                }
                            }
                        }];

            [nc addObserverForName:AVAudioSessionRouteChangeNotification
                            object:session
                             queue:[NSOperationQueue mainQueue]
                        usingBlock:^(NSNotification *note) {
                            NSNumber *reasonVal = note.userInfo[AVAudioSessionRouteChangeReasonKey];
                            if (!reasonVal) return;
                            AVAudioSessionRouteChangeReason reason = (AVAudioSessionRouteChangeReason)reasonVal.unsignedIntegerValue;
                            if (reason == AVAudioSessionRouteChangeReasonOldDeviceUnavailable) {
                                rl_enqueue_media_event(3, 0);
                            }
                        }];
        });
    });
}

void rl_ios_media_publish(
    const char *track_id,
    const char *title,
    const char *artist,
    const char *album,
    int64_t duration_ms,
    int64_t position_ms,
    bool is_playing,
    float playback_rate,
    const uint8_t *artwork_ptr,
    size_t artwork_len
) {
    rl_ios_media_init();
    if (!title || title[0] == '\0') {
        dispatch_async(dispatch_get_main_queue(), ^{
            MPNowPlayingInfoCenter *center = [MPNowPlayingInfoCenter defaultCenter];
            center.nowPlayingInfo = nil;
            if (@available(iOS 13.0, *)) {
                center.playbackState = MPNowPlayingPlaybackStateStopped;
            }
            g_cached_art_track_id = nil;
            g_cached_art_len = 0;
            g_cached_artwork = nil;
        });
        return;
    }

    NSString *nsTrackId = track_id ? [NSString stringWithUTF8String:track_id] : @"";
    NSString *nsTitle = [NSString stringWithUTF8String:title] ?: @"";
    NSString *nsArtist = artist ? ([NSString stringWithUTF8String:artist] ?: @"") : @"";
    NSString *nsAlbum = album ? ([NSString stringWithUTF8String:album] ?: @"") : @"";
    NSData *artData = (artwork_ptr && artwork_len > 0)
        ? [NSData dataWithBytes:artwork_ptr length:artwork_len]
        : nil;

    dispatch_async(dispatch_get_main_queue(), ^{
        MPNowPlayingInfoCenter *center = [MPNowPlayingInfoCenter defaultCenter];
        NSMutableDictionary<NSString *, id> *info = [NSMutableDictionary dictionary];
        info[MPMediaItemPropertyTitle] = nsTitle;
        if (nsArtist.length > 0) {
            info[MPMediaItemPropertyArtist] = nsArtist;
        }
        if (nsAlbum.length > 0) {
            info[MPMediaItemPropertyAlbumTitle] = nsAlbum;
        }
        if (duration_ms > 0) {
            info[MPMediaItemPropertyPlaybackDuration] = @((double)duration_ms / 1000.0);
        }
        info[MPNowPlayingInfoPropertyElapsedPlaybackTime] = @((double)MAX((int64_t)0, position_ms) / 1000.0);
        double rate = is_playing ? (double)(playback_rate > 0.05f ? playback_rate : 1.0f) : 0.0;
        info[MPNowPlayingInfoPropertyPlaybackRate] = @(rate);
        info[MPNowPlayingInfoPropertyDefaultPlaybackRate] = @((double)(playback_rate > 0.05f ? playback_rate : 1.0f));

        BOOL sameArt = [nsTrackId isEqualToString:(g_cached_art_track_id ?: @"")]
            && artData.length == g_cached_art_len
            && g_cached_artwork != nil;
        if (!sameArt) {
            g_cached_art_track_id = [nsTrackId copy];
            g_cached_art_len = artData.length;
            g_cached_artwork = nil;
            if (artData.length > 0) {
                UIImage *img = [UIImage imageWithData:artData];
                if (img) {
                    g_cached_artwork = [[MPMediaItemArtwork alloc]
                        initWithBoundsSize:img.size
                            requestHandler:^UIImage *(__unused CGSize size) {
                                return img;
                            }];
                }
            }
        }
        if (g_cached_artwork) {
            info[MPMediaItemPropertyArtwork] = g_cached_artwork;
        }

        center.nowPlayingInfo = info;
        if (@available(iOS 13.0, *)) {
            center.playbackState = is_playing
                ? MPNowPlayingPlaybackStatePlaying
                : MPNowPlayingPlaybackStatePaused;
        }
    });
}

bool rl_ios_media_poll_event(int *out_kind, int64_t *out_pos_ms) {
    if (!out_kind || !out_pos_ms) {
        return false;
    }
    rl_ensure_media_lock();
    [g_media_lock lock];
    if (g_media_count <= 0) {
        [g_media_lock unlock];
        return false;
    }
    RLIosMediaEventItem item = g_media_queue[g_media_head];
    g_media_head = (g_media_head + 1) % RL_MEDIA_QUEUE_CAP;
    g_media_count -= 1;
    [g_media_lock unlock];
    *out_kind = item.kind;
    *out_pos_ms = item.pos_ms;
    return true;
}

@interface RLIosAirPlayDelegate : NSObject <AVRoutePickerViewDelegate>
@property (nonatomic, weak) AVRoutePickerView *picker;
@end

static RLIosAirPlayDelegate *g_ios_airplay_delegate = nil;
static AVRoutePickerView *g_ios_airplay_picker = nil;

@implementation RLIosAirPlayDelegate
- (void)routePickerViewDidEndPresentingRoutes:(AVRoutePickerView *)routePickerView {
    dispatch_async(dispatch_get_main_queue(), ^{
        [routePickerView removeFromSuperview];
        if (g_ios_airplay_picker == routePickerView) {
            g_ios_airplay_picker = nil;
            g_ios_airplay_delegate = nil;
        }
    });
}
@end

static UIView *rl_ios_key_root_view(void) {
    UIWindow *win = nil;
    for (UIScene *scene in [UIApplication sharedApplication].connectedScenes) {
        if (![scene isKindOfClass:[UIWindowScene class]]) continue;
        UIWindowScene *ws = (UIWindowScene *)scene;
        for (UIWindow *w in ws.windows) {
            if (w.isKeyWindow) {
                win = w;
                break;
            }
            if (!win && !w.hidden) {
                win = w;
            }
        }
        if (win) break;
    }
    return win.rootViewController.view ?: win;
}

static UIButton *rl_ios_find_picker_button(UIView *root) {
    for (UIView *sub in root.subviews) {
        if ([sub isKindOfClass:[UIButton class]]) {
            return (UIButton *)sub;
        }
        UIButton *nested = rl_ios_find_picker_button(sub);
        if (nested) return nested;
    }
    return nil;
}

bool rl_ios_present_airplay_picker(void) {
    if (@available(iOS 11.0, *)) {
        dispatch_async(dispatch_get_main_queue(), ^{
            UIView *root = rl_ios_key_root_view();
            if (!root) return;
            if (g_ios_airplay_picker) {
                [g_ios_airplay_picker removeFromSuperview];
                g_ios_airplay_picker = nil;
                g_ios_airplay_delegate = nil;
            }
            AVRoutePickerView *picker = [[AVRoutePickerView alloc]
                initWithFrame:CGRectMake(root.bounds.size.width * 0.5 - 22.0,
                                         root.bounds.size.height * 0.5 - 22.0,
                                         44.0,
                                         44.0)];
            picker.alpha = 0.01;
            picker.userInteractionEnabled = YES;
            RLIosAirPlayDelegate *del = [[RLIosAirPlayDelegate alloc] init];
            del.picker = picker;
            picker.delegate = del;
            g_ios_airplay_delegate = del;
            g_ios_airplay_picker = picker;
            [root addSubview:picker];
            [picker layoutIfNeeded];
            UIButton *btn = rl_ios_find_picker_button(picker);
            if (btn) {
                [btn sendActionsForControlEvents:UIControlEventTouchUpInside];
            }
            dispatch_after(dispatch_time(DISPATCH_TIME_NOW, (int64_t)(20 * NSEC_PER_SEC)),
                           dispatch_get_main_queue(), ^{
                if (g_ios_airplay_picker == picker) {
                    [picker removeFromSuperview];
                    g_ios_airplay_picker = nil;
                    g_ios_airplay_delegate = nil;
                }
            });
        });
        return true;
    }
    return false;
}

bool rl_ios_current_airplay_route(char *out_buf, size_t out_cap) {
    if (!out_buf || out_cap == 0) {
        return false;
    }
    out_buf[0] = '\0';
    AVAudioSessionRouteDescription *route = [AVAudioSession sharedInstance].currentRoute;
    for (AVAudioSessionPortDescription *outPort in route.outputs) {
        if ([outPort.portType isEqualToString:AVAudioSessionPortAirPlay]) {
            NSString *name = outPort.portName ?: @"AirPlay";
            const char *utf8 = name.UTF8String;
            if (utf8 && utf8[0] != '\0') {
                size_t len = strlen(utf8);
                if (len >= out_cap) len = out_cap - 1;
                memcpy(out_buf, utf8, len);
                out_buf[len] = '\0';
                return true;
            }
        }
    }
    return false;
}
