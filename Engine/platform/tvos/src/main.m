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

#import <UIKit/UIKit.h>

extern void avalanche_tvos_main(void);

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
    [self attachWindowsToScene:scene];
}

- (void)sceneDidBecomeActive:(UIScene *)scene {
    [self attachWindowsToScene:scene];
}

@end

int main(int argc, char *argv[]) {
    @autoreleasepool {
        avalanche_tvos_main();
    }
    return 0;
}
