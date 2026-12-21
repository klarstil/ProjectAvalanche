use std::cell::Cell;

use objc2::rc::Retained;
// Project Avalanche patch T26: the tvOS controller-user-interaction property is set with `msg_send!`.
#[cfg(target_os = "tvos")]
use objc2::msg_send;
use objc2::{declare_class, msg_send_id, mutability, ClassType, DeclaredClass};
use objc2_foundation::{MainThreadMarker, NSObject, NSSet};
// Project Avalanche patch T25: tvOS uses a subset of UIKit; orientation/status-bar APIs are iOS-only.
#[cfg(not(target_os = "tvos"))]
use objc2_ui_kit::{
    UIDevice, UIInterfaceOrientationMask, UIRectEdge, UIStatusBarStyle, UIUserInterfaceIdiom,
};
use objc2_ui_kit::{UIResponder, UIView, UIViewController};
// Project Avalanche patch T50: the Siri Remote's press events are read on tvOS and mapped to the game's keys.
#[cfg(target_os = "tvos")]
use objc2_ui_kit::{UIPress, UIPressType, UIPressesEvent};

use super::app_state::{self, EventWrapper};
#[cfg(target_os = "tvos")]
use super::window::WinitUIWindow;
use crate::platform::ios::{ScreenEdge, StatusBarStyle, ValidOrientations};
#[cfg(target_os = "tvos")]
use crate::event::{ElementState, KeyEvent, WindowEvent};
#[cfg(target_os = "tvos")]
use crate::keyboard::{Key, KeyCode, KeyLocation, NamedKey, NativeKeyCode, PhysicalKey};
#[cfg(target_os = "tvos")]
use crate::platform_impl::platform::DEVICE_ID;
#[cfg(target_os = "tvos")]
use crate::platform_impl::KeyEventExtra;
use crate::window::{WindowAttributes, WindowId as RootWindowId};

// Project Avalanche patch T26: on tvOS the view controller must subclass `GCEventViewController` so the controller's
// Menu (B) button does not exit the app. objc2-game-controller 0.2.2 only binds the macOS `GCEventViewController`
// (an `NSViewController`), so the tvOS one is declared here: it is a `UIViewController` subclass in the GameController
// framework, which the generated Xcode project links.
#[cfg(target_os = "tvos")]
mod tvos {
    use objc2::mutability;
    use objc2::{extern_class, ClassType};
    use objc2_foundation::NSObject;
    use objc2_ui_kit::{UIResponder, UIViewController};

    extern_class!(
        #[derive(Debug, PartialEq, Eq, Hash)]
        pub struct GCEventViewController;

        unsafe impl ClassType for GCEventViewController {
            #[inherits(UIResponder, NSObject)]
            type Super = UIViewController;
            type Mutability = mutability::MainThreadOnly;
            const NAME: &'static str = "GCEventViewController";
        }
    );
}

// Project Avalanche patch T26: the superclass is the only difference between the two platforms, so one declaration
// serves both (`declare_class!` takes one `#[inherits]` attribute and no second `#[cfg]` beside it).
#[cfg(not(target_os = "tvos"))]
type ViewControllerSuper = UIViewController;
#[cfg(target_os = "tvos")]
type ViewControllerSuper = tvos::GCEventViewController;

pub struct ViewControllerState {
    #[cfg(not(target_os = "tvos"))]
    prefers_status_bar_hidden: Cell<bool>,
    #[cfg(not(target_os = "tvos"))]
    preferred_status_bar_style: Cell<UIStatusBarStyle>,
    #[cfg(not(target_os = "tvos"))]
    prefers_home_indicator_auto_hidden: Cell<bool>,
    #[cfg(not(target_os = "tvos"))]
    supported_orientations: Cell<UIInterfaceOrientationMask>,
    #[cfg(not(target_os = "tvos"))]
    preferred_screen_edges_deferring_system_gestures: Cell<UIRectEdge>,
}

declare_class!(
    pub(crate) struct WinitViewController;

    unsafe impl ClassType for WinitViewController {
        #[inherits(UIResponder, NSObject)]
        type Super = ViewControllerSuper;
        type Mutability = mutability::MainThreadOnly;
        const NAME: &'static str = "WinitUIViewController";
    }

    impl DeclaredClass for WinitViewController {
        type Ivars = ViewControllerState;
    }

    unsafe impl WinitViewController {
        // Project Avalanche patch T25: autorotation is iOS-only; tvOS has no interface orientation.
        #[cfg(not(target_os = "tvos"))]
        #[method(shouldAutorotate)]
        fn should_autorotate(&self) -> bool {
            true
        }

        #[cfg(not(target_os = "tvos"))]
        #[method(prefersStatusBarHidden)]
        fn prefers_status_bar_hidden(&self) -> bool {
            self.ivars().prefers_status_bar_hidden.get()
        }

        #[cfg(not(target_os = "tvos"))]
        #[method(preferredStatusBarStyle)]
        fn preferred_status_bar_style(&self) -> UIStatusBarStyle {
            self.ivars().preferred_status_bar_style.get()
        }

        #[cfg(not(target_os = "tvos"))]
        #[method(prefersHomeIndicatorAutoHidden)]
        fn prefers_home_indicator_auto_hidden(&self) -> bool {
            self.ivars().prefers_home_indicator_auto_hidden.get()
        }

        #[cfg(not(target_os = "tvos"))]
        #[method(supportedInterfaceOrientations)]
        fn supported_orientations(&self) -> UIInterfaceOrientationMask {
            self.ivars().supported_orientations.get()
        }

        #[cfg(not(target_os = "tvos"))]
        #[method(preferredScreenEdgesDeferringSystemGestures)]
        fn preferred_screen_edges_deferring_system_gestures(&self) -> UIRectEdge {
            self.ivars()
                .preferred_screen_edges_deferring_system_gestures
                .get()
        }

        // Project Avalanche patch T50: the Simulator delivers the Siri Remote as UIKit press events (not a
        // GameController micro gamepad), so translate the remote's presses into the game's keyboard keys: up/down/
        // left/right → arrows, select → Space (A), Menu → Backspace (B), Play/Pause → Enter (Start).
        #[cfg(target_os = "tvos")]
        #[method(pressesBegan:withEvent:)]
        fn presses_began(&self, presses: &NSSet<UIPress>, _event: Option<&UIPressesEvent>) {
            tracing::info!("winit: pressesBegan ({} presses)", presses.into_iter().count());
            self.handle_presses(presses, ElementState::Pressed);
        }

        #[cfg(target_os = "tvos")]
        #[method(pressesEnded:withEvent:)]
        fn presses_ended(&self, presses: &NSSet<UIPress>, _event: Option<&UIPressesEvent>) {
            tracing::info!("winit: pressesEnded ({} presses)", presses.into_iter().count());
            self.handle_presses(presses, ElementState::Released);
        }

        #[cfg(target_os = "tvos")]
        #[method(pressesCancelled:withEvent:)]
        fn presses_cancelled(&self, presses: &NSSet<UIPress>, _event: Option<&UIPressesEvent>) {
            self.handle_presses(presses, ElementState::Released);
        }
    }
);

// Project Avalanche patch T50: the Siri Remote's press types to the game's keyboard keys (see `handle_presses`).
#[cfg(target_os = "tvos")]
fn remote_key(press: &UIPress) -> Option<(KeyCode, NamedKey)> {
    let ty = unsafe { press.r#type() };
    tracing::info!("winit: remote press type {:?}", ty);
    if ty == UIPressType::UpArrow {
        Some((KeyCode::ArrowUp, NamedKey::ArrowUp))
    } else if ty == UIPressType::DownArrow {
        Some((KeyCode::ArrowDown, NamedKey::ArrowDown))
    } else if ty == UIPressType::LeftArrow {
        Some((KeyCode::ArrowLeft, NamedKey::ArrowLeft))
    } else if ty == UIPressType::RightArrow {
        Some((KeyCode::ArrowRight, NamedKey::ArrowRight))
    } else if ty == UIPressType::Select {
        Some((KeyCode::Space, NamedKey::Space))
    } else if ty == UIPressType::Menu {
        Some((KeyCode::Backspace, NamedKey::Backspace))
    } else if ty == UIPressType::PlayPause {
        Some((KeyCode::Enter, NamedKey::Enter))
    } else {
        None
    }
}

impl WinitViewController {
    #[cfg(target_os = "tvos")]
    fn handle_presses(&self, presses: &NSSet<UIPress>, state: ElementState) {
        let window = self.winit_window();
        let window_id = RootWindowId(window.id());
        let mtm = MainThreadMarker::new().unwrap();
        let events = presses.into_iter().filter_map(remote_key).map(|(key_code, named)| {
            EventWrapper::StaticEvent(crate::event::Event::WindowEvent {
                window_id,
                event: WindowEvent::KeyboardInput {
                    device_id: DEVICE_ID,
                    event: KeyEvent {
                        state,
                        logical_key: Key::Named(named),
                        physical_key: PhysicalKey::Code(key_code),
                        platform_specific: KeyEventExtra {},
                        repeat: false,
                        location: KeyLocation::Standard,
                        text: None,
                    },
                    is_synthetic: false,
                },
            })
        });
        app_state::handle_nonuser_events(mtm, events);
    }

    #[cfg(target_os = "tvos")]
    fn winit_window(&self) -> Retained<WinitUIWindow> {
        let view = self.view().unwrap();
        let window = view.window().unwrap();
        unsafe { Retained::cast(window) }
    }

    // Project Avalanche patch T25: status bar is iOS-only.
    #[cfg(not(target_os = "tvos"))]
    pub(crate) fn set_prefers_status_bar_hidden(&self, val: bool) {
        self.ivars().prefers_status_bar_hidden.set(val);
        self.setNeedsStatusBarAppearanceUpdate();
    }

    #[cfg(target_os = "tvos")]
    pub(crate) fn set_prefers_status_bar_hidden(&self, _val: bool) {}

    #[cfg(not(target_os = "tvos"))]
    pub(crate) fn set_preferred_status_bar_style(&self, val: StatusBarStyle) {
        let val = match val {
            StatusBarStyle::Default => UIStatusBarStyle::Default,
            StatusBarStyle::LightContent => UIStatusBarStyle::LightContent,
            StatusBarStyle::DarkContent => UIStatusBarStyle::DarkContent,
        };
        self.ivars().preferred_status_bar_style.set(val);
        self.setNeedsStatusBarAppearanceUpdate();
    }

    #[cfg(target_os = "tvos")]
    pub(crate) fn set_preferred_status_bar_style(&self, _val: StatusBarStyle) {}

    #[cfg(not(target_os = "tvos"))]
    pub(crate) fn set_prefers_home_indicator_auto_hidden(&self, val: bool) {
        self.ivars().prefers_home_indicator_auto_hidden.set(val);
        let os_capabilities = app_state::os_capabilities();
        if os_capabilities.home_indicator_hidden {
            self.setNeedsUpdateOfHomeIndicatorAutoHidden();
        } else {
            os_capabilities.home_indicator_hidden_err_msg("ignoring")
        }
    }

    #[cfg(target_os = "tvos")]
    pub(crate) fn set_prefers_home_indicator_auto_hidden(&self, _val: bool) {}

    #[cfg(not(target_os = "tvos"))]
    pub(crate) fn set_preferred_screen_edges_deferring_system_gestures(&self, val: ScreenEdge) {
        let val = {
            assert_eq!(val.bits() & !ScreenEdge::ALL.bits(), 0, "invalid `ScreenEdge`");
            UIRectEdge(val.bits().into())
        };
        self.ivars().preferred_screen_edges_deferring_system_gestures.set(val);
        let os_capabilities = app_state::os_capabilities();
        if os_capabilities.defer_system_gestures {
            self.setNeedsUpdateOfScreenEdgesDeferringSystemGestures();
        } else {
            os_capabilities.defer_system_gestures_err_msg("ignoring")
        }
    }

    #[cfg(target_os = "tvos")]
    pub(crate) fn set_preferred_screen_edges_deferring_system_gestures(&self, _val: ScreenEdge) {}

    // Project Avalanche patch T25: interface orientation is iOS-only; tvOS is always landscape.
    #[cfg(not(target_os = "tvos"))]
    pub(crate) fn set_supported_interface_orientations(
        &self,
        mtm: MainThreadMarker,
        valid_orientations: ValidOrientations,
    ) {
        let mask = match (valid_orientations, UIDevice::currentDevice(mtm).userInterfaceIdiom()) {
            (ValidOrientations::LandscapeAndPortrait, UIUserInterfaceIdiom::Phone) => {
                UIInterfaceOrientationMask::AllButUpsideDown
            },
            (ValidOrientations::LandscapeAndPortrait, _) => UIInterfaceOrientationMask::All,
            (ValidOrientations::Landscape, _) => UIInterfaceOrientationMask::Landscape,
            (ValidOrientations::Portrait, UIUserInterfaceIdiom::Phone) => {
                UIInterfaceOrientationMask::Portrait
            },
            (ValidOrientations::Portrait, _) => {
                UIInterfaceOrientationMask::Portrait
                    | UIInterfaceOrientationMask::PortraitUpsideDown
            },
        };
        self.ivars().supported_orientations.set(mask);
        #[allow(deprecated)]
        UIViewController::attemptRotationToDeviceOrientation(mtm);
    }

    #[cfg(target_os = "tvos")]
    pub(crate) fn set_supported_interface_orientations(
        &self,
        _mtm: MainThreadMarker,
        _valid_orientations: ValidOrientations,
    ) {
        // tvOS has no interface orientation: always landscape.
    }

    pub(crate) fn new(
        mtm: MainThreadMarker,
        window_attributes: &WindowAttributes,
        view: &UIView,
    ) -> Retained<Self> {
        // These are set properly below, we just to set them to something in the meantime.
        // Project Avalanche patch T25: tvOS has no status bar, home indicator, or orientation state.
        #[cfg(not(target_os = "tvos"))]
        let this = mtm.alloc().set_ivars(ViewControllerState {
            prefers_status_bar_hidden: Cell::new(false),
            preferred_status_bar_style: Cell::new(UIStatusBarStyle::Default),
            prefers_home_indicator_auto_hidden: Cell::new(false),
            supported_orientations: Cell::new(UIInterfaceOrientationMask::All),
            preferred_screen_edges_deferring_system_gestures: Cell::new(UIRectEdge::empty()),
        });
        #[cfg(target_os = "tvos")]
        let this = mtm.alloc().set_ivars(ViewControllerState {});
        let this: Retained<Self> = unsafe { msg_send_id![super(this), init] };

        // Project Avalanche patch T26: on tvOS, disable controller user interaction so the controller's Menu (B)
        // button does not exit the app. The TV button on the Siri Remote still exits.
        #[cfg(target_os = "tvos")]
        unsafe {
            let _: () = msg_send![&*this, setControllerUserInteractionEnabled: false];
        }

        this.set_prefers_status_bar_hidden(
            window_attributes.platform_specific.prefers_status_bar_hidden,
        );

        this.set_preferred_status_bar_style(
            window_attributes.platform_specific.preferred_status_bar_style,
        );

        this.set_supported_interface_orientations(
            mtm,
            window_attributes.platform_specific.valid_orientations,
        );

        this.set_prefers_home_indicator_auto_hidden(
            window_attributes.platform_specific.prefers_home_indicator_hidden,
        );

        this.set_preferred_screen_edges_deferring_system_gestures(
            window_attributes.platform_specific.preferred_screen_edges_deferring_system_gestures,
        );

        this.setView(Some(view));

        this
    }
}
