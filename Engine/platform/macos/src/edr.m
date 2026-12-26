// Project Avalanche macOS patch (HDR/EDR, host side).
//
// The main-thread bridge for the macOS HDR/EDR output: polls the current screen's EDR headroom
// (`NSScreen.maximumExtendedDynamicRangeColorComponentValue`) and forwards it as
// `avalanche_macos_set_edr_headroom(float)` (implemented in Rust, `apps/game/src/macos.rs`). Nothing here touches
// Metal: wgpu-hal reads the Rust atomics through the T56 accessors; there is no AVDisplayManager/mode switching on
// macOS.

#import <AppKit/AppKit.h>

extern void avalanche_macos_set_edr_headroom(float headroom);

static void AvalancheReportHeadroom(void) {
    if (![NSThread isMainThread]) {
        dispatch_async(dispatch_get_main_queue(), ^{
          AvalancheReportHeadroom();
        });
        return;
    }
    NSScreen *screen = NSScreen.mainScreen;
    if (screen == nil) {
        return;
    }
    CGFloat current = 0.0;
    if (@available(macOS 10.11, *)) {
        current = screen.maximumExtendedDynamicRangeColorComponentValue;
    }
    if (!isfinite(current) || current <= 0.0) {
        current = 1.0;
    }
    avalanche_macos_set_edr_headroom((float)current);
}

/// Starts the main-thread headroom poller and screen-change observer (called from `main`).
void avalanche_macos_edr_start(void) {
    dispatch_async(dispatch_get_main_queue(), ^{
      static BOOL started = NO;
      if (started) {
          return;
      }
      started = YES;

      NSNotificationCenter *center = NSNotificationCenter.defaultCenter;
      [center addObserverForName:NSApplicationDidChangeScreenParametersNotification
                          object:nil
                           queue:[NSOperationQueue mainQueue]
                      usingBlock:^(NSNotification *note) {
                        (void)note;
                        AvalancheReportHeadroom();
                      }];
      NSTimer *timer = [NSTimer scheduledTimerWithTimeInterval:0.25
                                                       repeats:YES
                                                         block:^(NSTimer *t) {
                                                           (void)t;
                                                           AvalancheReportHeadroom();
                                                         }];
      (void)timer;
      AvalancheReportHeadroom();

      NSScreen *screen = NSScreen.mainScreen;
      CGFloat current = 0.0;
      CGFloat potential = 0.0;
      if (@available(macOS 10.11, *)) {
          current = screen.maximumExtendedDynamicRangeColorComponentValue;
      }
      if (@available(macOS 10.15, *)) {
          potential = screen.maximumPotentialExtendedDynamicRangeColorComponentValue;
      }
      NSLog(@"[Project Avalanche] EDR: headroom %.3f (potential %.3f)", (double)current, (double)potential);
    });
}
