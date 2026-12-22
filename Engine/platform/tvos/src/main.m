// The app shell's entry point.
//
// winit's UIKit backend installs the application delegate and calls `UIApplicationMain` itself from
// `EventLoop::run`, so the shell only has to enter Rust. `avalanche_tvos_main` is exported by the static library
// (`apps/game/src/tvos.rs` for the game; `apps/tvos-smoke` until then).
//
// Project Avalanche tvOS patch: apps linked against the tvOS 26 SDK must adopt the UIScene lifecycle — UIKit's
// "no scene lifecycle adoption" runtime issue traps at launch otherwise. winit 0.30 creates its window from the
// application-did-finish-launching notification, before a scene exists, so this delegate attaches the window(s) to
// the connected scene once UIKit provides it.
//
// Project Avalanche tvOS patch (memory): UIKit's memory-warning paths call the Rust hook
// `avalanche_tvos_memory_warning()`. winit passes nil for both the application and the delegate to `UIApplicationMain`
// (it uses notifications, not delegate methods), so this shell installs its own application delegate from the scene
// delegate's earliest callback and also observes `UIApplicationDidReceiveMemoryWarningNotification`. UIKit may send
// both for one warning; Rust coalesces them.
//
// Project Avalanche tvOS patch (Game Center): the Rust side (`apps/game/src/tvos.rs`) hands the profile's unlocked
// achievement identifiers (the catalogue's `game_center` identifiers, or the numeric ids) to
// `avalanche_tvos_game_center_report()`. This shell authenticates `GKLocalPlayer`, presents the sign-in view
// controller when Game Center asks for one, and reports each id once per process. The Info.plist flag
// `AvalancheGameCenterEnabled` (written by the bundler from the signed app's entitlement) keeps Simulator and
// Personal Team builds without the entitlement off GameKit.
//
// Project Avalanche tvOS patch (iCloud): `avalanche_tvos_icloud_enabled()` exposes the bundler's
// `AvalancheICloudEnabled` Info.plist flag so the Rust key-value sync skips `NSUbiquitousKeyValueStore` when the app
// has no iCloud entitlement.

#import <GameKit/GameKit.h>
#import <UIKit/UIKit.h>

extern void avalanche_tvos_main(void);
extern void avalanche_tvos_memory_warning(void);
extern void avalanche_tvos_hdr_start(void);
extern void avalanche_tvos_thermal_state_changed(int state);

/// Project Avalanche patch (thermal governor): the process's thermal state (0 nominal, 1 fair, 2 serious, 3 critical).
int avalanche_tvos_thermal_state(void) {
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
int avalanche_tvos_icloud_enabled(void) {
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
        queue = dispatch_queue_create("org.projavalanche.tvos.game-center", DISPATCH_QUEUE_SERIAL);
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

/// Called by Rust (`apps/game/src/tvos.rs`) with the unlocked achievement identifiers (the catalogue's `game_center`
/// identifiers, or the numeric ids); safe from any thread.
void avalanche_tvos_game_center_report(const char *const *identifiers, size_t count) {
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

static UIViewController *AvalancheTopViewControllerFrom(UIViewController *controller) {
    UIViewController *top = controller;
    while (top.presentedViewController != nil) {
        top = top.presentedViewController;
    }
    return top;
}

/// The view controller of the key window (winit's), for presenting Game Center's sign-in controller.
static UIViewController *AvalancheTopViewController(void) {
    UIWindow *fallback = nil;
    for (UIScene *scene in UIApplication.sharedApplication.connectedScenes) {
        if (![scene isKindOfClass:[UIWindowScene class]]) {
            continue;
        }
        for (UIWindow *window in ((UIWindowScene *)scene).windows) {
            if (window.isKeyWindow) {
                return AvalancheTopViewControllerFrom(window.rootViewController);
            }
            if (fallback == nil) {
                fallback = window;
            }
        }
    }
    return AvalancheTopViewControllerFrom(fallback.rootViewController);
}

/// Starts Game Center authentication once the scene's window exists.
static void AvalancheStartGameCenter(void) {
    static dispatch_once_t once;
    dispatch_once(&once, ^{
        if (!AvalancheGameCenterEnabled()) {
            return;
        }
        GKLocalPlayer *player = [GKLocalPlayer localPlayer];
        player.authenticateHandler = ^(UIViewController *viewController, NSError *error) {
          if (viewController != nil) {
              dispatch_async(dispatch_get_main_queue(), ^{
                UIViewController *top = AvalancheTopViewController();
                if (top != nil) {
                    [top presentViewController:viewController animated:YES completion:nil];
                } else {
                    NSLog(@"[Project Avalanche] Game Center: no view controller for the sign-in screen");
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

// MARK: - App and scene delegates

@interface AvalancheAppDelegate : UIResponder <UIApplicationDelegate>
+ (instancetype)shared;
@end

@implementation AvalancheAppDelegate

+ (instancetype)shared {
    // One strong reference for the process's life: `UIApplication.delegate` is weak, and this works with or without
    // ARC (under MRC the singleton is intentionally never released).
    static AvalancheAppDelegate *shared = nil;
    if (shared == nil) {
        shared = [[AvalancheAppDelegate alloc] init];
    }
    return shared;
}

- (void)applicationDidReceiveMemoryWarning:(UIApplication *)application {
    avalanche_tvos_memory_warning();
}

@end

@interface AvalancheSceneDelegate : UIResponder <UIWindowSceneDelegate>
@end

@implementation AvalancheSceneDelegate

- (void)attachWindowsToScene:(UIScene *)scene {
    for (UIWindow *window in UIApplication.sharedApplication.windows) {
        if (window.windowScene == nil) {
            window.windowScene = (UIWindowScene *)scene;
            [window makeKeyAndVisible];
        }
    }
}

- (void)scene:(UIScene *)scene
    willConnectToSession:(UISceneSession *)session
                 options:(UISceneConnectionOptions *)connectionOptions {
    if (UIApplication.sharedApplication.delegate == nil) {
        UIApplication.sharedApplication.delegate = [AvalancheAppDelegate shared];
    }
    [self attachWindowsToScene:scene];
}

- (void)sceneDidBecomeActive:(UIScene *)scene {
    [self attachWindowsToScene:scene];
    AvalancheStartGameCenter();
}

@end

int main(int argc, char *argv[]) {
    @autoreleasepool {
        // UIKit's notification for a memory warning, beside the delegate method above; the observer lives for the
        // process's life.
        static id observer = nil;
        observer = [[NSNotificationCenter defaultCenter]
            addObserverForName:UIApplicationDidReceiveMemoryWarningNotification
                        object:nil
                         queue:[NSOperationQueue mainQueue]
                    usingBlock:^(NSNotification *note) {
                        (void)note;
                        avalanche_tvos_memory_warning();
                    }];
        // Project Avalanche patch (thermal governor): access thermalState before registering (Apple's requirement), then
        // forward every change to Rust (`ssx_bevy::thermal`).
        (void)[NSProcessInfo processInfo].thermalState;
        avalanche_tvos_thermal_state_changed(avalanche_tvos_thermal_state());
        static id thermalObserver = nil;
        thermalObserver = [[NSNotificationCenter defaultCenter]
            addObserverForName:NSProcessInfoThermalStateDidChangeNotification
                        object:nil
                         queue:[NSOperationQueue mainQueue]
                    usingBlock:^(NSNotification *note) {
                        (void)note;
                        avalanche_tvos_thermal_state_changed(avalanche_tvos_thermal_state());
                    }];
        avalanche_tvos_hdr_start();
        avalanche_tvos_main();
    }
    return 0;
}
