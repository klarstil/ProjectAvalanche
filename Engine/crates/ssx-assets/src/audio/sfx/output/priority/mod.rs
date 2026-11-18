#[cfg(target_os = "linux")]
mod dbus;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(windows)]
mod windows;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scheduling {
    Normal,
    Audio,
}

impl Scheduling {
    pub(super) fn or_env(self) -> Self {
        match std::env::var("SSX_AUDIO_PRIORITY").as_deref() {
            Ok("normal") if self == Scheduling::Audio => {
                ssx_core::eprintln!("audio: the mixer thread keeps its normal priority (SSX_AUDIO_PRIORITY=normal)");
                Scheduling::Normal
            }
            _ => self,
        }
    }
}

// Project Avalanche tvOS patch S4: on macOS and tvOS the cfg'd calls below are the whole body, so the early return is
// the last thing there (clippy's needless_return); on Linux and Windows it guards them.
#[cfg_attr(not(any(target_os = "linux", windows)), allow(clippy::needless_return))]
pub(crate) fn raise_file_thread() {
    static RAISED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if RAISED.swap(true, std::sync::atomic::Ordering::Relaxed) {
        return;
    }
    #[cfg(target_os = "linux")]
    linux::raise_file_thread();
    #[cfg(windows)]
    windows::raise_file_thread();
}

pub(super) struct Promotion {
    #[cfg(target_os = "linux")]
    grant: Option<linux::Grant>,
    #[cfg(windows)]
    _mmcss: Option<windows::Mmcss>,
}

impl Promotion {
    pub(super) fn start(scheduling: Scheduling) -> Self {
        // Underscored: neither field exists on macOS/tvOS, where the variable is unused.
        let _audio = scheduling == Scheduling::Audio;
        Self {
            #[cfg(target_os = "linux")]
            grant: _audio.then(linux::promote).flatten(),
            #[cfg(windows)]
            _mmcss: _audio.then(windows::promote).flatten(),
        }
    }

    pub(super) fn blocked(&mut self) {
        #[cfg(target_os = "linux")]
        if let Some(grant) = &mut self.grant {
            grant.blocked();
        }
    }

    pub(super) fn check(&mut self) {
        #[cfg(target_os = "linux")]
        if let Some(grant) = &mut self.grant {
            grant.check();
        }
    }
}
