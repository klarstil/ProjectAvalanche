//! `avalanche-game` on the desktop: parse the command line and run [`avalanche_game::run`].
//!
//! The game itself lives in `lib.rs` so the tvOS app shell can link it as a static library and enter it from
//! Objective-C (`lib.rs`'s `tvos` module).

use avalanche_game::{Cli, run};
use bevy::prelude::AppExit;
use clap::Parser;

fn main() -> AppExit {
    ssx_core::self_check::answer();
    ssx_core::program_build!();
    match run(Cli::parse()) {
        Ok(exit) => exit,
        Err(e) => {
            ssx_core::eprintln!("error: {e:#}");
            AppExit::error()
        }
    }
}
