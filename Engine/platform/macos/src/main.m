// The macOS app shell's entry point.
//
// winit's macOS backend installs its own NSApplication delegate and runs the event loop from `EventLoop::run`, so the
// shell only has to enter Rust: `avalanche_macos_main` is exported by the static library (`apps/game/src/macos.rs`).
//
// Project Avalanche macOS patch (memory): `DISPATCH_SOURCE_TYPE_MEMORYPRESSURE` forwards system memory pressure to the
// Rust hook `avalanche_macos_memory_warning()`; the existing watermark path stays active beside it.
//
// Project Avalanche macOS patch (Game Center): the Rust side (`apps/game/src/cloud_sync.rs`) hands the profile's
// unlocked achievement identifiers to `avalanche_macos_game_center_report()`. This shell authenticates
// `GKLocalPlayer` and reports each id once per process. The Info.plist flag `AvalancheGameCenterEnabled` (written by
// the bundler from the signed app's entitlement) keeps unsigned and Personal Team builds off GameKit.
//
// Project Avalanche macOS patch (iCloud): `avalanche_macos_icloud_enabled()` exposes the bundler's
// `AvalancheICloudEnabled` Info.plist flag so the Rust key-value sync skips `NSUbiquitousKeyValueStore` when the app
// has no iCloud entitlement.

#import <AppKit/AppKit.h>
#import <GameKit/GameKit.h>
#import <dispatch/dispatch.h>
#import <signal.h>

extern void avalanche_macos_main(void);
extern void avalanche_macos_memory_warning(void);
extern void avalanche_macos_edr_start(void);
extern void avalanche_macos_thermal_state_changed(int state);

/// Project Avalanche patch (thermal governor): the process's thermal state (0 nominal, 1 fair, 2 serious, 3 critical).
int avalanche_macos_thermal_state(void) {
    return (int)[NSProcessInfo processInfo].thermalState;
}

// MARK: - Capability flags from the generated Info.plist

static BOOL AvalancheInfoFlag(NSString *key) {
    id value = [[NSBundle mainBundle] objectForInfoDictionaryKey:key];
    return [value respondsToSelector:@selector(boolValue)] && [value boolValue];
}

static BOOL AvalancheEnvOff(NSString *key) {
    NSString *value = [NSProcessInfo processInfo].environment[key];
    return [value isKindOfClass:[NSString class]] &&
           ([value isEqualToString:@"off"] || [value isEqualToString:@"0"] || [value isEqualToString:@"false"]);
}

/// Whether the Rust iCloud key-value sync may touch `NSUbiquitousKeyValueStore`: the app must carry the iCloud
/// entitlement (the bundler writes the Info.plist flag when it includes `com.apple.developer.ubiquity-kvstore-identifier`).
int avalanche_macos_icloud_enabled(void) {
    static BOOL enabled = NO;
    static dispatch_once_t once;
    dispatch_once(&once, ^{
        enabled = AvalancheInfoFlag(@"AvalancheICloudEnabled");
    });
    return enabled ? 1 : 0;
}

// MARK: - Game Center

static BOOL AvalancheGameCenterEnabled(void) {
    static BOOL enabled = NO;
    static dispatch_once_t once;
    dispatch_once(&once, ^{
        enabled = AvalancheInfoFlag(@"AvalancheGameCenterEnabled") && !AvalancheEnvOff(@"SSX_GAME_CENTER");
        if (!enabled) {
            NSLog(@"[Project Avalanche] Game Center: off (no Game Center entitlement or SSX_GAME_CENTER=off)");
        }
    });
    return enabled;
}

static dispatch_queue_t AvalancheGameCenterQueue(void) {
    static dispatch_queue_t queue = nil;
    static dispatch_once_t once;
    dispatch_once(&once, ^{
        queue = dispatch_queue_create("org.projavalanche.macos.game-center", DISPATCH_QUEUE_SERIAL);
    });
    return queue;
}

// Touched only on AvalancheGameCenterQueue().
static BOOL gGameCenterAuthenticated = NO;
static NSMutableSet<NSString *> *gGameCenterPending = nil;
static NSMutableSet<NSString *> *gGameCenterAttempted = nil;

static void AvalancheGameCenterEnsureState(void) {
    if (gGameCenterPending == nil) {
        gGameCenterPending = [NSMutableSet set];
        gGameCenterAttempted = [NSMutableSet set];
    }
}

/// Reports the pending ids that have not been attempted yet. Must run on AvalancheGameCenterQueue().
static void AvalancheFlushGameCenterAchievements(void) {
    AvalancheGameCenterEnsureState();
    if (!gGameCenterAuthenticated || gGameCenterPending.count == 0) {
        return;
    }
    NSMutableArray<GKAchievement *> *batch = [NSMutableArray array];
    NSMutableArray<NSString *> *ids = [NSMutableArray array];
    for (NSString *identifier in gGameCenterPending) {
        if ([gGameCenterAttempted containsObject:identifier]) {
            continue;
        }
        GKAchievement *achievement = [[GKAchievement alloc] initWithIdentifier:identifier];
        if (achievement == nil) {
            continue;
        }
        achievement.percentComplete = 100.0;
        achievement.showsCompletionBanner = YES;
        [batch addObject:achievement];
        [ids addObject:identifier];
    }
    [gGameCenterAttempted addObjectsFromArray:ids];
    [gGameCenterPending minusSet:[NSSet setWithArray:ids]];
    if (batch.count == 0) {
        return;
    }
    NSLog(@"[Project Avalanche] Game Center: reporting %lu achievement(s)", (unsigned long)batch.count);
    [GKAchievement reportAchievements:batch
                withCompletionHandler:^(NSError *error) {
                    dispatch_async(AvalancheGameCenterQueue(), ^{
                        if (error != nil) {
                            NSLog(@"[Project Avalanche] Game Center: %lu achievement report(s) failed: %@",
                                  (unsigned long)batch.count, error.localizedDescription);
                        } else {
                            NSLog(@"[Project Avalanche] Game Center: %lu achievement(s) reported",
                                  (unsigned long)batch.count);
                        }
                    });
                }];
}

/// Called by Rust (`apps/game/src/cloud_sync.rs`) with the unlocked achievement identifiers (the catalogue's
/// `game_center` identifiers, or the numeric ids); safe from any thread.
void avalanche_macos_game_center_report(const char *const *identifiers, size_t count) {
    if (identifiers == NULL || count == 0 || !AvalancheGameCenterEnabled()) {
        return;
    }
    NSMutableArray<NSString *> *pending = [NSMutableArray arrayWithCapacity:count];
    for (size_t i = 0; i < count; i++) {
        if (identifiers[i] == NULL) {
            continue;
        }
        NSString *identifier = [NSString stringWithUTF8String:identifiers[i]];
        if (identifier.length > 0) {
            [pending addObject:identifier];
        }
    }
    if (pending.count == 0) {
        return;
    }
    dispatch_async(AvalancheGameCenterQueue(), ^{
        AvalancheGameCenterEnsureState();
        [gGameCenterPending addObjectsFromArray:pending];
        AvalancheFlushGameCenterAchievements();
    });
}

/// Starts Game Center authentication. The handler's view controller (when Game Center asks for a sign-in UI) is
/// presented as a sheet from the key window's content view controller if one exists.
static void AvalancheStartGameCenter(void) {
    static dispatch_once_t once;
    dispatch_once(&once, ^{
        if (!AvalancheGameCenterEnabled()) {
            return;
        }
        GKLocalPlayer *player = [GKLocalPlayer localPlayer];
        player.authenticateHandler = ^(NSViewController *viewController, NSError *error) {
          if (viewController != nil) {
              dispatch_async(dispatch_get_main_queue(), ^{
                NSWindow *window = NSApplication.sharedApplication.keyWindow ?: NSApplication.sharedApplication.mainWindow;
                NSViewController *top = window.contentViewController;
                if (top != nil) {
                    [top presentViewControllerAsSheet:viewController];
                } else {
                    NSLog(@"[Project Avalanche] Game Center: the sign-in screen has no window to present");
                }
              });
              return;
          }
          BOOL authenticated = [GKLocalPlayer localPlayer].isAuthenticated;
          dispatch_async(AvalancheGameCenterQueue(), ^{
            AvalancheGameCenterEnsureState();
            gGameCenterAuthenticated = authenticated;
            if (authenticated) {
                NSLog(@"[Project Avalanche] Game Center: signed in (%lu achievement(s) pending)",
                      (unsigned long)gGameCenterPending.count);
                AvalancheFlushGameCenterAchievements();
            } else if (error != nil) {
                NSLog(@"[Project Avalanche] Game Center: not signed in: %@", error.localizedDescription);
            } else {
                NSLog(@"[Project Avalanche] Game Center: not signed in");
            }
          });
        };
    });
}

int main(int argc, char *argv[]) {
    @autoreleasepool {
        // Rust's runtime normally ignores SIGPIPE; this process enters Rust from Objective-C, so set it here. The
        // movie helper's stdin/stdout pipes close when a movie ends and a write must not kill the game.
        signal(SIGPIPE, SIG_IGN);
        // Project Avalanche patch (memory): forward system memory pressure to Rust (`ssx_bevy::memory`). The source
        // lives for the process's life.
        static dispatch_source_t memoryPressure = nil;
        memoryPressure = dispatch_source_create(DISPATCH_SOURCE_TYPE_MEMORYPRESSURE,
                                                0,
                                                DISPATCH_MEMORYPRESSURE_WARN | DISPATCH_MEMORYPRESSURE_CRITICAL,
                                                dispatch_get_main_queue());
        if (memoryPressure != nil) {
            dispatch_source_set_event_handler(memoryPressure, ^{
              avalanche_macos_memory_warning();
            });
            dispatch_resume(memoryPressure);
        }
        // Project Avalanche patch (thermal governor): access thermalState before registering (Apple's requirement),
        // then forward every change to Rust (`ssx_bevy::thermal`).
        (void)[NSProcessInfo processInfo].thermalState;
        avalanche_macos_thermal_state_changed(avalanche_macos_thermal_state());
        static id thermalObserver = nil;
        thermalObserver = [[NSNotificationCenter defaultCenter]
            addObserverForName:NSProcessInfoThermalStateDidChangeNotification
                        object:nil
                         queue:[NSOperationQueue mainQueue]
                    usingBlock:^(NSNotification *note) {
                      (void)note;
                      avalanche_macos_thermal_state_changed(avalanche_macos_thermal_state());
                    }];
        avalanche_macos_edr_start();
        AvalancheStartGameCenter();
        avalanche_macos_main();
    }
    return 0;
}
