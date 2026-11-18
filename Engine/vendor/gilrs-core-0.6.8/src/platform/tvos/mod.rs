// Project Avalanche patch T35: the tvOS backend. GameController.framework reports the pads paired to the Apple TV;
// the Xbox One pad is an extended gamepad.

mod ff;
mod gamepad;

pub use self::ff::Device as FfDevice;
pub use self::gamepad::{native_ev_codes, EvCode, Gamepad, Gilrs};

// False: GameController reports a stick pushed up as +1.0, and gilrs only negates Y axes when the platform's HID
// convention is "down is positive" (macOS, WGI). Bevy's `LeftStickY` is positive up, so no negation here.
pub const IS_Y_AXIS_REVERSED: bool = false;
