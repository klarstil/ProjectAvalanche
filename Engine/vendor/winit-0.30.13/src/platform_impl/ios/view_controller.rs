use std::cell::Cell;

use objc2::rc::Retained;
// Project Avalanche patch T26: the tvOS controller-user-interaction property is set with `msg_send!`.
#[cfg(target_os = "tvos")]
use objc2::msg_send;
use objc2::{declare_class, msg_send_id, mutability, ClassType, DeclaredClass};
use objc2_foundation::{MainThreadMarker, NSObject};
// Project Avalanche patch T25: tvOS uses a subset of UIKit; orientation/status-bar APIs are iOS-only.
#[cfg(not(target_os = "tvos"))]
use objc2_ui_kit::{
    UIDevice, UIInterfaceOrientationMask, UIRectEdge, UIStatusBarStyle, UIUserInterfaceIdiom,
};
use objc2_ui_kit::{UIResponder, UIView, UIViewController};

use super::app_state::{self};
use crate::platform::ios::{ScreenEdge, StatusBarStyle, ValidOrientations};
use crate::window::WindowAttributes;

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
    }
);

impl WinitViewController {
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
