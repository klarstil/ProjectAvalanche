// The app shell's entry point.
//
// winit's UIKit backend installs the application delegate and calls `UIApplicationMain` itself from
// `EventLoop::run`, so the shell only has to enter Rust. `avalanche_tvos_main` is exported by the static library
// (`apps/game/src/tvos.rs` for the game; `apps/tvos-smoke` until then).
//
// Build: the bundler renders this into the generated Xcode project and links `libavalanche_game.a`.

#import <Foundation/Foundation.h>

extern void avalanche_tvos_main(void);

int main(int argc, char *argv[]) {
    @autoreleasepool {
        avalanche_tvos_main();
    }
    return 0;
}
