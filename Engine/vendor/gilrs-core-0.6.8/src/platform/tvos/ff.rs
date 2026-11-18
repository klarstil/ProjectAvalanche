// Project Avalanche patch T35: force feedback is a no-op on tvOS. The game uses no rumble, and GameController's
// haptics need a GCDeviceHaptics engine and a running app to play it; reporting `is_ff_supported() == false` keeps
// gilrs from ever opening this device.

use std::time::Duration;

#[derive(Debug)]
/// Represents gamepad. Reexported as FfDevice
pub struct Device;

impl Device {
    /// Sets magnitude for strong and weak ff motors.
    pub fn set_ff_state(&mut self, _strong: u16, _weak: u16, _min_duration: Duration) {}
}
