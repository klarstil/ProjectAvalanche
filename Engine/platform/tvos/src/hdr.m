// Project Avalanche tvOS patch (HDR/EDR, T56 host side).
//
// The main-thread bridge for the tvOS HDR/EDR output:
// - asks the window's `AVDisplayManager` for a 1920x1080 HEVC / BT.2020 / PQ display criterion (`60 Hz`) so the
//   renderer stays at 1080p and the TV performs the 4K upscaling,
// - watches `AVDisplayManagerModeSwitchStartNotification` / `EndNotification` (and `isDisplayModeSwitchInProgress`)
//   and forwards the state as `avalanche_tvos_set_display_switching(int)` (implemented in Rust, `apps/game/src/tvos.rs`),
// - polls `UIScreen.mainScreen.currentEDRHeadroom` and forwards it as `avalanche_tvos_set_edr_headroom(float)`.
// Nothing here touches Metal: wgpu-hal reads the Rust atomics through the T56 accessors.

#import <AVFoundation/AVFoundation.h>
#import <AVKit/AVKit.h>
#import <CoreMedia/CoreMedia.h>
#import <UIKit/UIKit.h>

extern void avalanche_tvos_set_edr_headroom(float headroom);
extern void avalanche_tvos_set_display_switching(int switching);

static UIWindow *AvalancheHdrKeyWindow(void) {
    UIWindow *fallback = nil;
    for (UIScene *scene in UIApplication.sharedApplication.connectedScenes) {
        if (![scene isKindOfClass:[UIWindowScene class]]) {
            continue;
        }
        for (UIWindow *window in ((UIWindowScene *)scene).windows) {
            if (window.isKeyWindow) {
                return window;
            }
            if (fallback == nil) {
                fallback = window;
            }
        }
    }
    return fallback;
}

static AVDisplayManager *AvalancheDisplayManager(void) {
    UIWindow *window = AvalancheHdrKeyWindow();
    if (window == nil) {
        return nil;
    }
    if ([window respondsToSelector:@selector(avDisplayManager)]) {
        return [window avDisplayManager];
    }
    return nil;
}

static BOOL AvalancheSwitching(AVDisplayManager *manager) {
    if (manager == nil) {
        return NO;
    }
    if ([manager respondsToSelector:@selector(isDisplayModeSwitchInProgress)]) {
        return manager.isDisplayModeSwitchInProgress;
    }
    return NO;
}

static void AvalancheReportHeadroom(void) {
    if (![NSThread isMainThread]) {
        dispatch_async(dispatch_get_main_queue(), ^{
            AvalancheReportHeadroom();
        });
        return;
    }
    UIScreen *screen = UIScreen.mainScreen;
    if (screen == nil) {
        return;
    }
    CGFloat current = 0.0;
    if ([screen respondsToSelector:@selector(currentEDRHeadroom)]) {
        current = screen.currentEDRHeadroom;
    }
    if (!isfinite(current) || current <= 0.0) {
        current = 1.0;
    }
    avalanche_tvos_set_edr_headroom((float)current);
}

static BOOL gHdrWanted = NO;
static BOOL gHdrDone = NO;
static BOOL gHdrLoggedMatchingOff = NO;

static void AvalancheTryRequestHdrDisplay(void);

static void AvalanchePollDisplay(void) {
    if (![NSThread isMainThread]) {
        dispatch_async(dispatch_get_main_queue(), ^{
            AvalanchePollDisplay();
        });
        return;
    }
    AVDisplayManager *manager = AvalancheDisplayManager();
    avalanche_tvos_set_display_switching(AvalancheSwitching(manager) ? 1 : 0);
    AvalancheReportHeadroom();
    AvalancheTryRequestHdrDisplay();
}

/// Starts the main-thread observers and the headroom/display-switch poller (called from `main`).
void avalanche_tvos_hdr_start(void) {
    dispatch_async(dispatch_get_main_queue(), ^{
        static BOOL started = NO;
        if (started) {
            return;
        }
        started = YES;

        NSNotificationCenter *center = NSNotificationCenter.defaultCenter;
        NSOperationQueue *main = [NSOperationQueue mainQueue];
        [center addObserverForName:AVDisplayManagerModeSwitchStartNotification
                            object:nil
                             queue:main
                        usingBlock:^(NSNotification *note) {
                            (void)note;
                            avalanche_tvos_set_display_switching(1);
                        }];
        [center addObserverForName:AVDisplayManagerModeSwitchEndNotification
                            object:nil
                             queue:main
                        usingBlock:^(NSNotification *note) {
                            (void)note;
                            avalanche_tvos_set_display_switching(0);
                            AvalancheReportHeadroom();
                        }];
        NSTimer *timer = [NSTimer scheduledTimerWithTimeInterval:0.25
                                                         repeats:YES
                                                           block:^(NSTimer *t) {
                                                               (void)t;
                                                               AvalanchePollDisplay();
                                                           }];
        (void)timer;
        AvalanchePollDisplay();

        AVDisplayManager *manager = AvalancheDisplayManager();
        UIScreen *screen = UIScreen.mainScreen;
        CGFloat potential = 0.0;
        if ([screen respondsToSelector:@selector(potentialEDRHeadroom)]) {
            potential = screen.potentialEDRHeadroom;
        }
        NSLog(@"[Project Avalanche] EDR: headroom %.3f (potential %.3f), AVDisplayManager %@, criteria matching %@",
              (double)screen.currentEDRHeadroom, (double)potential, manager != nil ? @"yes" : @"no",
              manager != nil && manager.isDisplayCriteriaMatchingEnabled ? @"on" : @"off");
    });
}

/// Asks the Apple TV for a 1080p HDR display mode (1920x1080 HEVC PQ/BT.2020 at 60 Hz) once the window and its
/// `AVDisplayManager` exist and criteria matching is enabled. Retried by the main-thread poller: `SSX_EDR` is read
/// before winit creates the window, so the first attempt has no manager to talk to.
static void AvalancheTryRequestHdrDisplay(void) {
    if (!gHdrWanted || gHdrDone) {
        return;
    }
    AVDisplayManager *manager = AvalancheDisplayManager();
    if (manager == nil) {
        return;
    }
    if ([manager respondsToSelector:@selector(isDisplayCriteriaMatchingEnabled)] &&
        !manager.isDisplayCriteriaMatchingEnabled) {
        if (!gHdrLoggedMatchingOff) {
            gHdrLoggedMatchingOff = YES;
            NSLog(@"[Project Avalanche] EDR: display criteria matching is disabled in Settings");
        }
        return;
    }
    NSDictionary *extensions = @{
        (__bridge NSString *)kCMFormatDescriptionExtension_ColorPrimaries :
            (__bridge NSString *)kCMFormatDescriptionColorPrimaries_ITU_R_2020,
        (__bridge NSString *)kCMFormatDescriptionExtension_TransferFunction :
            (__bridge NSString *)kCMFormatDescriptionTransferFunction_SMPTE_ST_2084_PQ,
        (__bridge NSString *)kCMFormatDescriptionExtension_YCbCrMatrix :
            (__bridge NSString *)kCMFormatDescriptionYCbCrMatrix_ITU_R_2020,
    };
    CMVideoFormatDescriptionRef description = NULL;
    OSStatus status = CMVideoFormatDescriptionCreate(kCFAllocatorDefault, kCMVideoCodecType_HEVC, 1920, 1080,
                                                     (__bridge CFDictionaryRef)extensions, &description);
    if (status != noErr || description == NULL) {
        gHdrDone = YES;
        NSLog(@"[Project Avalanche] EDR: CMVideoFormatDescriptionCreate failed (%d)", (int)status);
        return;
    }
    if (@available(tvOS 17.0, *)) {
        AVDisplayCriteria *criteria = [[AVDisplayCriteria alloc] initWithRefreshRate:60.0f
                                                                      formatDescription:description];
        if (criteria != nil) {
            manager.preferredDisplayCriteria = criteria;
            gHdrDone = YES;
            NSLog(@"[Project Avalanche] EDR: requested 1920x1080 HEVC PQ/BT.2020 at 60 Hz (TV upscales to 4K)");
        }
    }
    CFRelease(description);
}

/// Called from Rust (`apps/game/src/tvos.rs`) when `SSX_EDR` is on.
void avalanche_tvos_request_hdr_display(void) {
    if (![NSThread isMainThread]) {
        dispatch_async(dispatch_get_main_queue(), ^{
            avalanche_tvos_request_hdr_display();
        });
        return;
    }
    gHdrWanted = YES;
    AvalancheTryRequestHdrDisplay();
}
