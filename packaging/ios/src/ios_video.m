#import <AVFoundation/AVFoundation.h>
#import <CoreGraphics/CoreGraphics.h>
#import <CoreMedia/CoreMedia.h>
#import <CoreVideo/CoreVideo.h>
#import <Foundation/Foundation.h>
#import <QuartzCore/QuartzCore.h>
#include <math.h>
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include <stdlib.h>

@interface RLIosVideoDecoder : NSObject
@property (nonatomic, strong) AVPlayer *player;
@property (nonatomic, strong) AVPlayerItem *item;
@property (nonatomic, strong) AVPlayerItemVideoOutput *videoOutput;
@property (nonatomic, strong) id endObserver;
@property (nonatomic, assign) uint32_t maxW;
@property (nonatomic, assign) uint32_t maxH;
@property (nonatomic, assign) int64_t baseMs;
@property (nonatomic, assign) int64_t startMs;
@property (nonatomic, assign) BOOL seekKeyframe;
@property (nonatomic, assign) BOOL loopPlayback;
@property (nonatomic, assign) BOOL paused;
@property (nonatomic, assign) BOOL eof;
@property (nonatomic, assign) BOOL didDisableAudioTracks;
@property (nonatomic, assign) BOOL hasPtsOffset;
@property (nonatomic, assign) BOOL hasFirstFrame;
@property (nonatomic, assign) int64_t ptsOffsetMs;
@property (nonatomic, assign) CFTimeInterval lastPollHostTime;
@property (nonatomic, assign) double minFrameIntervalSec;
@end

@implementation RLIosVideoDecoder

- (instancetype)initWithUrl:(NSString *)urlStr
                  userAgent:(NSString *)userAgent
                       maxW:(uint32_t)maxW
                       maxH:(uint32_t)maxH
                     baseMs:(int64_t)baseMs
                    startMs:(int64_t)startMs
               seekKeyframe:(BOOL)seekKeyframe
                  targetFps:(uint32_t)targetFps
               loopPlayback:(BOOL)loopPlayback {
    self = [super init];
    if (!self) {
        return nil;
    }

    self.maxW = MAX(64u, maxW);
    self.maxH = MAX(64u, maxH);
    self.baseMs = MAX((int64_t)0, baseMs);
    self.startMs = MAX((int64_t)0, startMs);
    self.seekKeyframe = seekKeyframe;
    self.loopPlayback = loopPlayback;
    uint32_t clampedFps = MIN(30u, MAX(12u, targetFps));
    self.minFrameIntervalSec = (1.0 / (double)clampedFps) * 0.85;

    BOOL isRemote = [urlStr hasPrefix:@"http://"] || [urlStr hasPrefix:@"https://"];
    NSURL *nsUrl = nil;
    if (isRemote || [urlStr hasPrefix:@"file://"]) {
        nsUrl = [NSURL URLWithString:urlStr];
    } else {
        nsUrl = [NSURL fileURLWithPath:urlStr];
    }
    if (!nsUrl) {
        return nil;
    }

    NSDictionary *assetOptions = nil;
    if (isRemote && userAgent.length > 0) {
        assetOptions = @{
            @"AVURLAssetHTTPHeaderFieldsKey": @{ @"User-Agent": userAgent }
        };
    }

    AVURLAsset *asset = [AVURLAsset URLAssetWithURL:nsUrl options:assetOptions];
    AVPlayerItem *item = [AVPlayerItem playerItemWithAsset:asset];
    if (@available(iOS 10.0, *)) {
        item.preferredForwardBufferDuration = 1.0;
    }
    if (@available(iOS 9.0, *)) {
        item.canUseNetworkResourcesForLiveStreamingWhilePaused = YES;
    }

    NSDictionary *pixelAttrs = @{
        (id)kCVPixelBufferPixelFormatTypeKey: @(kCVPixelFormatType_32BGRA)
    };
    AVPlayerItemVideoOutput *output =
        [[AVPlayerItemVideoOutput alloc] initWithPixelBufferAttributes:pixelAttrs];
    output.suppressesPlayerRendering = YES;
    [item addOutput:output];

    AVPlayer *player = [AVPlayer playerWithPlayerItem:item];
    player.muted = YES;
    player.volume = 0.0f;
    player.actionAtItemEnd = AVPlayerActionAtItemEndNone;
    player.automaticallyWaitsToMinimizeStalling = NO;
    if (@available(iOS 12.0, *)) {
        player.preventsDisplaySleepDuringVideoPlayback = NO;
    }

    self.item = item;
    self.videoOutput = output;
    self.player = player;

    __weak typeof(self) weakSelf = self;
    self.endObserver = [[NSNotificationCenter defaultCenter]
        addObserverForName:AVPlayerItemDidPlayToEndTimeNotification
                    object:item
                     queue:nil
                usingBlock:^(__unused NSNotification *note) {
                    __strong typeof(weakSelf) s = weakSelf;
                    if (!s) {
                        return;
                    }
                    if (s.loopPlayback) {
                        [s.player seekToTime:kCMTimeZero
                             toleranceBefore:kCMTimeZero
                              toleranceAfter:kCMTimeZero
                           completionHandler:^(BOOL finished) {
                               (void)finished;
                               if (!s.paused) {
                                   [s.player playImmediatelyAtRate:1.0f];
                               }
                           }];
                    } else {
                        s.eof = YES;
                    }
                }];

    int64_t seekTargetMs = 0;
    if (seekKeyframe && self.startMs > 0) {
        seekTargetMs = self.startMs;
    } else if (!seekKeyframe && self.startMs > self.baseMs + 500) {
        seekTargetMs = self.startMs - self.baseMs;
    }
    if (seekTargetMs > 0) {
        CMTime target = CMTimeMake(seekTargetMs, 1000);
        [player seekToTime:target
           toleranceBefore:CMTimeMake(250, 1000)
            toleranceAfter:CMTimeMake(250, 1000)];
    }

    [player playImmediatelyAtRate:1.0f];
    return self;
}

- (void)disableAudioTracksIfNeeded {
    if (self.didDisableAudioTracks) {
        return;
    }
    NSArray<AVPlayerItemTrack *> *tracks = self.item.tracks;
    if (tracks.count == 0) {
        return;
    }
    BOOL sawTrack = NO;
    for (AVPlayerItemTrack *t in tracks) {
        sawTrack = YES;
        if ([t.assetTrack.mediaType isEqualToString:AVMediaTypeAudio]) {
            t.enabled = NO;
        }
    }
    if (sawTrack) {
        self.didDisableAudioTracks = YES;
    }
}

- (void)setPausedState:(BOOL)paused {
    self.paused = paused;
    if (paused) {
        [self.player pause];
    } else if (!self.eof) {
        [self.player playImmediatelyAtRate:1.0f];
    }
}

static void rl_fit_even_dims(
    size_t srcW,
    size_t srcH,
    uint32_t maxW,
    uint32_t maxH,
    uint32_t *outW,
    uint32_t *outH
) {
    if (srcW == 0 || srcH == 0) {
        *outW = 0;
        *outH = 0;
        return;
    }
    double scaleW = (double)maxW / (double)srcW;
    double scaleH = (double)maxH / (double)srcH;
    double scale = fmin(1.0, fmin(scaleW, scaleH));
    uint32_t w = (uint32_t)llround((double)srcW * scale);
    uint32_t h = (uint32_t)llround((double)srcH * scale);
    w = (w >= 2u) ? (w & ~1u) : 2u;
    h = (h >= 2u) ? (h & ~1u) : 2u;
    *outW = w;
    *outH = h;
}

- (BOOL)pollFrameW:(uint32_t *)outW
                 h:(uint32_t *)outH
             ptsMs:(int64_t *)outPtsMs
              rgba:(uint8_t **)outRgba
               len:(size_t *)outLen {
    if (self.eof) {
        return NO;
    }
    if (self.item.status == AVPlayerItemStatusFailed) {
        self.eof = YES;
        return NO;
    }
    [self disableAudioTracksIfNeeded];

    if (!self.paused && self.player.rate < 0.5f && self.item.status == AVPlayerItemStatusReadyToPlay) {
        [self.player playImmediatelyAtRate:1.0f];
    }

    CFTimeInterval nowHost = CACurrentMediaTime();
    if (self.hasFirstFrame && self.lastPollHostTime > 0.0
        && (nowHost - self.lastPollHostTime) < self.minFrameIntervalSec) {
        return NO;
    }

    CMTime itemTime = [self.videoOutput itemTimeForHostTime:nowHost];
    BOOL hasNew = CMTIME_IS_VALID(itemTime) && [self.videoOutput hasNewPixelBufferForItemTime:itemTime];
    if (!hasNew && !self.hasFirstFrame) {
        CMTime curT = self.item.currentTime;
        if (CMTIME_IS_VALID(curT) && [self.videoOutput hasNewPixelBufferForItemTime:curT]) {
            itemTime = curT;
            hasNew = YES;
        }
    }
    if (!hasNew) {
        return NO;
    }

    CMTime displayTime = kCMTimeInvalid;
    CVPixelBufferRef pb = [self.videoOutput copyPixelBufferForItemTime:itemTime
                                                    itemTimeForDisplay:&displayTime];
    if (!pb) {
        return NO;
    }

    CMTime useTime = CMTIME_IS_VALID(displayTime) ? displayTime : itemTime;
    double sec = CMTimeGetSeconds(useTime);
    int64_t rawMs = isfinite(sec) ? (int64_t)llround(sec * 1000.0) : 0;
    if (!self.hasPtsOffset) {
        self.hasPtsOffset = YES;
        if (!self.loopPlayback && !self.seekKeyframe && self.baseMs > 1000 && rawMs < self.baseMs - 1000) {
            self.ptsOffsetMs = self.baseMs;
        } else {
            self.ptsOffsetMs = 0;
        }
    }
    int64_t ptsMs = rawMs + self.ptsOffsetMs;
    if (ptsMs < 0) {
        ptsMs = 0;
    }

    CVReturn lockRes = CVPixelBufferLockBaseAddress(pb, kCVPixelBufferLock_ReadOnly);
    if (lockRes != kCVReturnSuccess) {
        CVPixelBufferRelease(pb);
        return NO;
    }

    size_t srcW = CVPixelBufferGetWidth(pb);
    size_t srcH = CVPixelBufferGetHeight(pb);
    size_t bytesPerRow = CVPixelBufferGetBytesPerRow(pb);
    void *baseAddress = CVPixelBufferGetBaseAddress(pb);

    uint32_t dstW = 0;
    uint32_t dstH = 0;
    rl_fit_even_dims(srcW, srcH, self.maxW, self.maxH, &dstW, &dstH);

    BOOL ok = NO;
    if (baseAddress && dstW >= 2 && dstH >= 2) {
        size_t outBytes = (size_t)dstW * (size_t)dstH * 4u;
        uint8_t *buf = (uint8_t *)malloc(outBytes);
        if (buf) {
            CGColorSpaceRef cs = CGColorSpaceCreateDeviceRGB();
            CGDataProviderRef provider = CGDataProviderCreateWithData(
                NULL,
                baseAddress,
                bytesPerRow * srcH,
                NULL
            );
            CGImageRef srcImg = CGImageCreate(
                srcW,
                srcH,
                8,
                32,
                bytesPerRow,
                cs,
                (CGBitmapInfo)(kCGBitmapByteOrder32Little | kCGImageAlphaNoneSkipFirst),
                provider,
                NULL,
                false,
                kCGRenderingIntentDefault
            );
            CGContextRef ctx = CGBitmapContextCreate(
                buf,
                dstW,
                dstH,
                8,
                (size_t)dstW * 4u,
                cs,
                (CGBitmapInfo)(kCGBitmapByteOrder32Big | kCGImageAlphaPremultipliedLast)
            );
            if (srcImg && ctx) {
                CGContextSetInterpolationQuality(ctx, kCGInterpolationLow);
                CGContextDrawImage(ctx, CGRectMake(0, 0, (CGFloat)dstW, (CGFloat)dstH), srcImg);
                self.lastPollHostTime = nowHost;
                self.hasFirstFrame = YES;
                *outW = dstW;
                *outH = dstH;
                *outPtsMs = ptsMs;
                *outRgba = buf;
                *outLen = outBytes;
                ok = YES;
            } else {
                free(buf);
            }
            if (ctx) CGContextRelease(ctx);
            if (srcImg) CGImageRelease(srcImg);
            if (provider) CGDataProviderRelease(provider);
            if (cs) CGColorSpaceRelease(cs);
        }
    }

    CVPixelBufferUnlockBaseAddress(pb, kCVPixelBufferLock_ReadOnly);
    CVPixelBufferRelease(pb);
    return ok;
}

- (void)stop {
    self.eof = YES;
    if (self.endObserver) {
        [[NSNotificationCenter defaultCenter] removeObserver:self.endObserver];
        self.endObserver = nil;
    }
    [self.player pause];
    if (self.item && self.videoOutput) {
        [self.item removeOutput:self.videoOutput];
    }
    [self.player replaceCurrentItemWithPlayerItem:nil];
    self.videoOutput = nil;
    self.item = nil;
    self.player = nil;
}

- (void)dealloc {
    [self stop];
}

@end

static NSLock *g_video_lock = nil;
static NSMutableDictionary<NSNumber *, RLIosVideoDecoder *> *g_video_decoders = nil;
static int64_t g_next_video_handle = 1;

static void rl_ensure_video_table(void) {
    static dispatch_once_t onceToken;
    dispatch_once(&onceToken, ^{
        g_video_lock = [[NSLock alloc] init];
        g_video_decoders = [NSMutableDictionary dictionary];
    });
}

static RLIosVideoDecoder *rl_get_video_decoder(int64_t handle) {
    if (handle <= 0) {
        return nil;
    }
    rl_ensure_video_table();
    [g_video_lock lock];
    RLIosVideoDecoder *dec = g_video_decoders[@(handle)];
    [g_video_lock unlock];
    return dec;
}

int64_t rl_ios_video_start(
    const char *url,
    const char *user_agent,
    uint32_t max_w,
    uint32_t max_h,
    int64_t base_ms,
    int64_t start_ms,
    bool seek_keyframe,
    uint32_t target_fps,
    bool loop_playback
) {
    if (!url || url[0] == '\0') {
        return 0;
    }
    NSString *urlStr = [NSString stringWithUTF8String:url];
    NSString *uaStr = (user_agent && user_agent[0] != '\0')
        ? [NSString stringWithUTF8String:user_agent]
        : nil;
    if (!urlStr) {
        return 0;
    }

    RLIosVideoDecoder *dec = [[RLIosVideoDecoder alloc] initWithUrl:urlStr
                                                          userAgent:uaStr
                                                               maxW:max_w
                                                               maxH:max_h
                                                             baseMs:base_ms
                                                            startMs:start_ms
                                                       seekKeyframe:seek_keyframe
                                                          targetFps:target_fps
                                                       loopPlayback:loop_playback];
    if (!dec) {
        return 0;
    }

    rl_ensure_video_table();
    [g_video_lock lock];
    int64_t handle = g_next_video_handle++;
    g_video_decoders[@(handle)] = dec;
    [g_video_lock unlock];
    return handle;
}

bool rl_ios_video_poll_frame(
    int64_t handle,
    uint32_t *out_w,
    uint32_t *out_h,
    int64_t *out_pts_ms,
    uint8_t **out_rgba,
    size_t *out_len
) {
    if (!out_w || !out_h || !out_pts_ms || !out_rgba || !out_len) {
        return false;
    }
    *out_w = 0;
    *out_h = 0;
    *out_pts_ms = 0;
    *out_rgba = NULL;
    *out_len = 0;

    RLIosVideoDecoder *dec = rl_get_video_decoder(handle);
    if (!dec) {
        return false;
    }
    @autoreleasepool {
        return [dec pollFrameW:out_w h:out_h ptsMs:out_pts_ms rgba:out_rgba len:out_len] ? true : false;
    }
}

void rl_ios_video_free_buffer(uint8_t *ptr) {
    if (ptr) {
        free(ptr);
    }
}

void rl_ios_video_set_paused(int64_t handle, bool paused) {
    RLIosVideoDecoder *dec = rl_get_video_decoder(handle);
    if (dec) {
        [dec setPausedState:paused ? YES : NO];
    }
}

bool rl_ios_video_is_eof(int64_t handle) {
    RLIosVideoDecoder *dec = rl_get_video_decoder(handle);
    return dec ? (dec.eof ? true : false) : true;
}

void rl_ios_video_stop(int64_t handle) {
    if (handle <= 0) {
        return;
    }
    rl_ensure_video_table();
    [g_video_lock lock];
    RLIosVideoDecoder *dec = g_video_decoders[@(handle)];
    [g_video_decoders removeObjectForKey:@(handle)];
    [g_video_lock unlock];
    if (dec) {
        [dec stop];
    }
}
