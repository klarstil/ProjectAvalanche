// Project Avalanche patch T35: gilrs-core's tvOS backend, on GameController.framework.
//
// Connection: `GCController.controllers()` is read at start-up and on every `next_event` (Bevy calls it once a frame).
// That yields the initial pads, later connections and disconnections without NSNotification observers, their blocks
// and their lifetime; the array holds a handful of pads at most. Ids are sequential: a free slot is reused on a
// reconnect, otherwise a new id is appended — the order gilrs's own Connected handling expects.
//
// Codes: the standard `native_ev_codes` with a nil UUID, so gilrs applies `Mapping::default` and Bevy sees the usual
// `GamepadButton`/`GamepadAxis` names, as the WGI and wasm backends do. Triggers are `AXIS_LT2`/`AXIS_RT2` with
// `min: 0`; the game reads `LeftTrigger2`/`RightTrigger2` with a 0.5 threshold.
//
// Values: each `next_event` reads the extended gamepad's (or the Siri Remote's micro gamepad's) current values and
// diffs them against the last snapshot. The axes are quantised to gilrs's `i32` range, so float noise below one step
// emits nothing.

use std::collections::VecDeque;
use std::fmt::{Display, Formatter, Result as FmtResult};
use std::time::{Duration, Instant};

use objc2::rc::Retained;
use objc2_game_controller::{
    GCController, GCControllerButtonInput, GCControllerDirectionPad, GCExtendedGamepad, GCDevice, GCMicroGamepad,
};
use uuid::Uuid;

use super::FfDevice;
use crate::{AxisInfo, Event, EventType, PlatformError, PowerInfo};

#[derive(Debug)]
pub struct Gilrs {
    slots: Vec<Slot>,
    events: VecDeque<Event>,
}

// Project Avalanche patch T35: gilrs asserts that its platform context is `Send` (`gilrs/src/gamepad.rs`). A
// `GCController` is main-thread-only; Bevy keeps the `Gilrs` context in a `NonSend` resource, so it stays on the main
// thread. Any other user must call it from the main thread too, as GameController requires.
unsafe impl Send for Gilrs {}

#[derive(Debug)]
struct Slot {
    controller: Option<Retained<GCController>>,
    last: Snapshot,
    pad: Gamepad,
}

#[derive(Debug)]
pub struct Gamepad {
    name: String,
    connected: bool,
}

impl Gilrs {
    pub(crate) fn new() -> Result<Self, PlatformError> {
        let mut this = Gilrs { slots: Vec::new(), events: VecDeque::new() };
        this.scan(true);
        Ok(this)
    }

    pub(crate) fn next_event(&mut self) -> Option<Event> {
        if self.events.is_empty() {
            self.scan(false);
        }
        self.events.pop_front()
    }

    pub(crate) fn next_event_blocking(&mut self, timeout: Option<Duration>) -> Option<Event> {
        let started = Instant::now();
        loop {
            if let Some(event) = self.next_event() {
                return Some(event);
            }
            if timeout.is_some_and(|limit| started.elapsed() >= limit) {
                return None;
            }
            std::thread::sleep(Duration::from_millis(4));
        }
    }

    pub fn gamepad(&self, id: usize) -> Option<&Gamepad> {
        self.slots.get(id).map(|slot| &slot.pad)
    }

    /// Returns index greater than index of last connected gamepad.
    pub fn last_gamepad_hint(&self) -> usize {
        self.slots.len()
    }

    /// Reconciles the slots with `GCController.controllers()`, then (unless this is the initial scan) reads and diffs
    /// the connected pads' values.
    fn scan(&mut self, initial: bool) {
        let controllers = unsafe { GCController::controllers() };

        let count = controllers.count();
        let at = |index: usize| unsafe { controllers.objectAtIndex_unchecked(index) };

        // Gone: a slot whose controller is no longer in the array.
        for (id, slot) in self.slots.iter_mut().enumerate() {
            let Some(controller) = &slot.controller else { continue };
            let ptr = Retained::as_ptr(controller);
            let present = (0..count).any(|index| std::ptr::from_ref(at(index)) == ptr);
            if !present {
                slot.controller = None;
                slot.pad.connected = false;
                slot.last = Snapshot::default();
                self.events.push_back(Event::new(id, EventType::Disconnected));
            }
        }

        // New: a controller in the array without a slot.
        for index in 0..count {
            let controller = at(index);
            let ptr = std::ptr::from_ref(controller);
            let known = self
                .slots
                .iter()
                .any(|slot| slot.controller.as_deref().is_some_and(|known| std::ptr::from_ref(known) == ptr));
            if known {
                continue;
            }
            let name = unsafe { controller.vendorName() }
                .map(|name| name.to_string())
                .unwrap_or_else(|| "GameController".to_string());
            let slot = Slot {
                controller: unsafe { Retained::retain(ptr as *mut GCController) },
                last: Snapshot::default(),
                pad: Gamepad { name, connected: true },
            };
            let id = match self.slots.iter().position(|existing| existing.controller.is_none()) {
                Some(id) => {
                    self.slots[id] = slot;
                    id
                }
                None => {
                    self.slots.push(slot);
                    self.slots.len() - 1
                }
            };
            if !initial {
                self.events.push_back(Event::new(id, EventType::Connected));
            }
        }

        if initial {
            return;
        }

        // Values: read each connected pad, diff against the last snapshot.
        for (id, slot) in self.slots.iter_mut().enumerate() {
            let Some(controller) = &slot.controller else { continue };
            let snapshot = if let Some(gamepad) = unsafe { controller.extendedGamepad() } {
                Snapshot::read_extended(&gamepad)
            } else if let Some(gamepad) = unsafe { controller.microGamepad() } {
                Snapshot::read_micro(&gamepad)
            } else {
                continue;
            };
            if snapshot.buttons != slot.last.buttons {
                for (index, code) in BUTTONS.iter().enumerate() {
                    if snapshot.buttons[index] == slot.last.buttons[index] {
                        continue;
                    }
                    let event = if snapshot.buttons[index] {
                        EventType::ButtonPressed(crate::EvCode(*code))
                    } else {
                        EventType::ButtonReleased(crate::EvCode(*code))
                    };
                    self.events.push_back(Event::new(id, event));
                }
            }
            for (index, code) in AXES.iter().enumerate() {
                let (old, new) = (slot.last.axes[index], snapshot.axes[index]);
                let (min, _) = axis_range(*code);
                if quantize(old, min) != quantize(new, min) {
                    self.events
                        .push_back(Event::new(id, EventType::AxisValueChanged(quantize(new, min), crate::EvCode(*code))));
                }
            }
            slot.last = snapshot;
        }
    }
}

impl Gamepad {
    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn uuid(&self) -> Uuid {
        // Nil: gilrs then applies `Mapping::default`, the standard `native_ev_codes` mapping.
        Uuid::nil()
    }

    pub fn vendor_id(&self) -> Option<u16> {
        None
    }

    pub fn product_id(&self) -> Option<u16> {
        None
    }

    pub fn power_info(&self) -> PowerInfo {
        PowerInfo::Unknown
    }

    pub fn is_ff_supported(&self) -> bool {
        false
    }

    /// Creates Ffdevice corresponding to this gamepad.
    pub fn ff_device(&self) -> Option<FfDevice> {
        Some(FfDevice)
    }

    pub fn buttons(&self) -> &[EvCode] {
        &BUTTONS
    }

    pub fn axes(&self) -> &[EvCode] {
        &AXES
    }

    pub(crate) fn axis_info(&self, nec: EvCode) -> Option<&AxisInfo> {
        axis_info(nec)
    }

    pub fn is_connected(&self) -> bool {
        self.connected
    }
}

/// One read of the pad, in the order of `BUTTONS` and `AXES`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Snapshot {
    buttons: [bool; 15],
    axes: [f32; 6],
}

impl Snapshot {
    fn read_extended(gamepad: &GCExtendedGamepad) -> Self {
        unsafe {
            let dpad = gamepad.dpad();
            let thumbstick = |stick: &GCControllerDirectionPad| {
                (stick.xAxis().value(), stick.yAxis().value())
            };
            let pressed = |button: &GCControllerButtonInput| button.isPressed();
            let optional = |button: Option<Retained<GCControllerButtonInput>>| {
                button.is_some_and(|button| button.isPressed())
            };
            let (left_x, left_y) = thumbstick(&gamepad.leftThumbstick());
            let (right_x, right_y) = thumbstick(&gamepad.rightThumbstick());
            Snapshot {
                buttons: [
                    pressed(&gamepad.buttonA()),
                    pressed(&gamepad.buttonB()),
                    pressed(&gamepad.buttonX()),
                    pressed(&gamepad.buttonY()),
                    pressed(&gamepad.leftShoulder()),
                    pressed(&gamepad.rightShoulder()),
                    pressed(&gamepad.buttonMenu()),
                    optional(gamepad.buttonOptions()),
                    optional(gamepad.buttonHome()),
                    optional(gamepad.leftThumbstickButton()),
                    optional(gamepad.rightThumbstickButton()),
                    pressed(&dpad.up()),
                    pressed(&dpad.down()),
                    pressed(&dpad.left()),
                    pressed(&dpad.right()),
                ],
                axes: [
                    left_x,
                    left_y,
                    right_x,
                    right_y,
                    gamepad.leftTrigger().value(),
                    gamepad.rightTrigger().value(),
                ],
            }
        }
    }

    fn read_micro(gamepad: &GCMicroGamepad) -> Self {
        unsafe {
            let dpad = gamepad.dpad();
            let pressed = |button: &GCControllerButtonInput| button.isPressed();
            Snapshot {
                buttons: [
                    pressed(&gamepad.buttonA()),
                    pressed(&gamepad.buttonMenu()),
                    false,
                    false,
                    false,
                    false,
                    pressed(&gamepad.buttonX()),
                    false,
                    false,
                    false,
                    false,
                    pressed(&dpad.up()),
                    pressed(&dpad.down()),
                    pressed(&dpad.left()),
                    pressed(&dpad.right()),
                ],
                axes: [
                    dpad.xAxis().value(),
                    dpad.yAxis().value(),
                    0.0,
                    0.0,
                    0.0,
                    0.0,
                ],
            }
        }
    }
}

/// The quantised value gilrs reports: `min..=max` of the axis.
fn quantize(value: f32, min: i32) -> i32 {
    let value = value.clamp(-1.0, 1.0);
    if min == 0 {
        (value.max(0.0) * i32::MAX as f32) as i32
    } else {
        (value * i32::MAX as f32) as i32
    }
}

fn axis_range(code: EvCode) -> (i32, i32) {
    match code {
        native_ev_codes::AXIS_LT2 | native_ev_codes::AXIS_RT2 => (0, i32::MAX),
        _ => (i32::MIN, i32::MAX),
    }
}

fn axis_info(code: EvCode) -> Option<&'static AxisInfo> {
    static STICK: AxisInfo = AxisInfo { min: i32::MIN, max: i32::MAX, deadzone: None };
    static TRIGGER: AxisInfo = AxisInfo { min: 0, max: i32::MAX, deadzone: None };
    match code {
        native_ev_codes::AXIS_LSTICKX
        | native_ev_codes::AXIS_LSTICKY
        | native_ev_codes::AXIS_RSTICKX
        | native_ev_codes::AXIS_RSTICKY => Some(&STICK),
        native_ev_codes::AXIS_LT2 | native_ev_codes::AXIS_RT2 => Some(&TRIGGER),
        _ => None,
    }
}

#[cfg(feature = "serde-serialize")]
use serde::{Deserialize, Serialize};

#[cfg_attr(feature = "serde-serialize", derive(Serialize, Deserialize))]
#[derive(Copy, Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct EvCode(u16);

impl EvCode {
    pub fn into_u32(self) -> u32 {
        self.0 as u32
    }
}

impl Display for EvCode {
    fn fmt(&self, f: &mut Formatter) -> FmtResult {
        self.0.fmt(f)
    }
}

const BUTTONS: [EvCode; 15] = [
    native_ev_codes::BTN_SOUTH,
    native_ev_codes::BTN_EAST,
    native_ev_codes::BTN_WEST,
    native_ev_codes::BTN_NORTH,
    native_ev_codes::BTN_LT,
    native_ev_codes::BTN_RT,
    native_ev_codes::BTN_START,
    native_ev_codes::BTN_SELECT,
    native_ev_codes::BTN_MODE,
    native_ev_codes::BTN_LTHUMB,
    native_ev_codes::BTN_RTHUMB,
    native_ev_codes::BTN_DPAD_UP,
    native_ev_codes::BTN_DPAD_DOWN,
    native_ev_codes::BTN_DPAD_LEFT,
    native_ev_codes::BTN_DPAD_RIGHT,
];

const AXES: [EvCode; 6] = [
    native_ev_codes::AXIS_LSTICKX,
    native_ev_codes::AXIS_LSTICKY,
    native_ev_codes::AXIS_RSTICKX,
    native_ev_codes::AXIS_RSTICKY,
    native_ev_codes::AXIS_LT2,
    native_ev_codes::AXIS_RT2,
];

pub mod native_ev_codes {
    use super::EvCode;

    pub const AXIS_LSTICKX: EvCode = EvCode(0);
    pub const AXIS_LSTICKY: EvCode = EvCode(1);
    pub const AXIS_LEFTZ: EvCode = EvCode(2);
    pub const AXIS_RSTICKX: EvCode = EvCode(3);
    pub const AXIS_RSTICKY: EvCode = EvCode(4);
    pub const AXIS_RIGHTZ: EvCode = EvCode(5);
    pub const AXIS_DPADX: EvCode = EvCode(6);
    pub const AXIS_DPADY: EvCode = EvCode(7);
    pub const AXIS_RT: EvCode = EvCode(8);
    pub const AXIS_LT: EvCode = EvCode(9);
    pub const AXIS_RT2: EvCode = EvCode(10);
    pub const AXIS_LT2: EvCode = EvCode(11);

    pub const BTN_SOUTH: EvCode = EvCode(12);
    pub const BTN_EAST: EvCode = EvCode(13);
    pub const BTN_C: EvCode = EvCode(14);
    pub const BTN_NORTH: EvCode = EvCode(15);
    pub const BTN_WEST: EvCode = EvCode(16);
    pub const BTN_Z: EvCode = EvCode(17);
    pub const BTN_LT: EvCode = EvCode(18);
    pub const BTN_RT: EvCode = EvCode(19);
    pub const BTN_LT2: EvCode = EvCode(20);
    pub const BTN_RT2: EvCode = EvCode(21);
    pub const BTN_SELECT: EvCode = EvCode(22);
    pub const BTN_START: EvCode = EvCode(23);
    pub const BTN_MODE: EvCode = EvCode(24);
    pub const BTN_LTHUMB: EvCode = EvCode(25);
    pub const BTN_RTHUMB: EvCode = EvCode(26);

    pub const BTN_DPAD_UP: EvCode = EvCode(27);
    pub const BTN_DPAD_DOWN: EvCode = EvCode(28);
    pub const BTN_DPAD_LEFT: EvCode = EvCode(29);
    pub const BTN_DPAD_RIGHT: EvCode = EvCode(30);
}
