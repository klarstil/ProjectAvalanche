// Project Avalanche tvOS — App entry point.
// Calls the Rust `avalanche_tvos_main()` exported from the staticlib.
// Based on Bevy's iOS example pattern (D7).

#import <UIKit/UIKit.h>

// The Rust entry point, exported from the game's or smoke app's staticlib.
extern void avalanche_tvos_main(void);

int main(int argc, char *argv[]) {
    @autoreleasepool {
        avalanche_tvos_main();
    }
    return 0;
}
