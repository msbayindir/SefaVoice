//! Suspend / resume notifications (`PBT_APMSUSPEND`, `PBT_APMRESUMEAUTOMATIC`,
//! `PBT_APMRESUMESUSPEND`). Owner: T011.
//!
//! A message-only window does not receive broadcast messages, so `WM_POWERBROADCAST` is not
//! relied on. Instead `RegisterSuspendResumeNotification(DEVICE_NOTIFY_CALLBACK)` is used: the
//! system calls [`win`]'s callback on one of its threads; the callback only posts the event
//! code to the platform window (`PostMessageW`, non-blocking) and returns. Duplicate resume
//! notifications are merged by `sv_engine::events::EventHub`. Whether the callback is
//! delivered on every real sleep / modern-standby path is `DOĞRULANMADI` (T011-GC).

/// Power event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PowerEvent {
    /// Going to sleep.
    Suspending,
    /// Back from sleep.
    Resumed,
}

/// `PBT_APMSUSPEND`.
pub const PBT_APMSUSPEND: u32 = 4;
/// `PBT_APMRESUMESUSPEND`.
pub const PBT_APMRESUMESUSPEND: u32 = 7;
/// `PBT_APMRESUMEAUTOMATIC`.
pub const PBT_APMRESUMEAUTOMATIC: u32 = 18;

/// Decodes a `PBT_*` code; other codes (power status, settings) are ignored.
pub const fn decode(pbt: u32) -> Option<PowerEvent> {
    match pbt {
        PBT_APMSUSPEND => Some(PowerEvent::Suspending),
        PBT_APMRESUMESUSPEND | PBT_APMRESUMEAUTOMATIC => Some(PowerEvent::Resumed),
        _ => None,
    }
}

#[cfg(windows)]
pub(crate) use self::win::PowerRegistration;

#[cfg(windows)]
mod win {
    use windows::Win32::Foundation::{HANDLE, HWND, LPARAM, WPARAM};
    use windows::Win32::System::Power::{
        DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS, HPOWERNOTIFY, RegisterSuspendResumeNotification,
        UnregisterSuspendResumeNotification,
    };
    use windows::Win32::UI::WindowsAndMessaging::{DEVICE_NOTIFY_CALLBACK, PostMessageW};

    use crate::message_window::WM_SV_POWER;

    /// Registration; unregistered on drop.
    pub(crate) struct PowerRegistration {
        handle: HPOWERNOTIFY,
        // Must outlive the registration (the system keeps the pointer).
        _params: Box<DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS>,
    }

    unsafe extern "system" fn callback(
        context: *const core::ffi::c_void,
        kind: u32,
        _setting: *const core::ffi::c_void,
    ) -> u32 {
        if super::decode(kind).is_some() {
            // SAFETY: `context` is the platform window handle value stored at registration;
            // posting to a destroyed window fails harmlessly. Non-blocking.
            let _ = unsafe {
                PostMessageW(
                    Some(HWND(context.cast_mut())),
                    WM_SV_POWER,
                    WPARAM(kind as usize),
                    LPARAM(0),
                )
            };
        }
        0
    }

    impl PowerRegistration {
        /// Registers; events are posted to `hwnd` as `WM_SV_POWER(wparam = PBT_*)`.
        pub(crate) fn register(hwnd: HWND) -> Option<Self> {
            let params = Box::new(DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS {
                Callback: Some(callback),
                Context: hwnd.0,
            });
            // SAFETY: `params` is heap-allocated and kept alive in the returned registration
            // until after `UnregisterSuspendResumeNotification`.
            let handle = unsafe {
                RegisterSuspendResumeNotification(
                    HANDLE((&raw const *params).cast_mut().cast()),
                    DEVICE_NOTIFY_CALLBACK,
                )
            }
            .ok()?;
            Some(Self {
                handle,
                _params: params,
            })
        }
    }

    impl Drop for PowerRegistration {
        fn drop(&mut self) {
            // SAFETY: handle from a successful registration, unregistered exactly once; the
            // parameters box is dropped after this returns.
            let _ = unsafe { UnregisterSuspendResumeNotification(self.handle) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decode_pbt_codes() {
        assert_eq!(decode(PBT_APMSUSPEND), Some(PowerEvent::Suspending));
        assert_eq!(decode(PBT_APMRESUMESUSPEND), Some(PowerEvent::Resumed));
        assert_eq!(decode(PBT_APMRESUMEAUTOMATIC), Some(PowerEvent::Resumed));
        assert_eq!(decode(10), None); // PBT_APMPOWERSTATUSCHANGE
        assert_eq!(decode(0x8013), None); // PBT_POWERSETTINGCHANGE
    }
}
