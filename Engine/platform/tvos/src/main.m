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

#import <UIKit/UIKit.h>

extern void avalanche_tvos_main(void);
extern void avalanche_tvos_memory_warning(void);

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
        avalanche_tvos_main();
    }
    return 0;
}
