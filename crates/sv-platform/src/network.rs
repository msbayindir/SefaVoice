//! Network interface / address change notifications. Owner: T011.
//!
//! `NotifyIpInterfaceChange` (interface up/down, Wi-Fi ↔ Ethernet) and
//! `NotifyUnicastIpAddressChange` (DHCP renew, new address) for both families. The system calls
//! the callbacks on its own threads; they only post `WM_SV_NETWORK` to the platform window and
//! return (non-blocking). The row contents (interface index, **addresses**) are never read,
//! stored or logged. Bursts are debounced by `sv_engine::events::EventHub` (one
//! `NetworkChanged` after 500 ms of quiet, at most 2 s after the first).

#[cfg(windows)]
pub(crate) use self::win::NetworkRegistration;

#[cfg(windows)]
mod win {
    use windows::Win32::Foundation::{HANDLE, HWND, LPARAM, NO_ERROR, WPARAM};
    use windows::Win32::NetworkManagement::IpHelper::{
        CancelMibChangeNotify2, MIB_IPINTERFACE_ROW, MIB_NOTIFICATION_TYPE,
        MIB_UNICASTIPADDRESS_ROW, NotifyIpInterfaceChange, NotifyUnicastIpAddressChange,
    };
    use windows::Win32::Networking::WinSock::AF_UNSPEC;
    use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

    use crate::message_window::WM_SV_NETWORK;

    /// Registrations; cancelled on drop.
    pub(crate) struct NetworkRegistration {
        handles: Vec<HANDLE>,
    }

    fn post(context: *const core::ffi::c_void) {
        // SAFETY: `context` is the platform window handle value given at registration; posting
        // to a destroyed window fails harmlessly. Non-blocking.
        let _ = unsafe {
            PostMessageW(
                Some(HWND(context.cast_mut())),
                WM_SV_NETWORK,
                WPARAM(0),
                LPARAM(0),
            )
        };
    }

    unsafe extern "system" fn on_interface(
        context: *const core::ffi::c_void,
        _row: *const MIB_IPINTERFACE_ROW,
        _kind: MIB_NOTIFICATION_TYPE,
    ) {
        post(context);
    }

    unsafe extern "system" fn on_address(
        context: *const core::ffi::c_void,
        _row: *const MIB_UNICASTIPADDRESS_ROW,
        _kind: MIB_NOTIFICATION_TYPE,
    ) {
        post(context);
    }

    impl NetworkRegistration {
        /// Registers both notifications; `None` if neither could be registered.
        pub(crate) fn register(hwnd: HWND) -> Option<Self> {
            let mut handles = Vec::with_capacity(2);
            let ctx: *const core::ffi::c_void = hwnd.0.cast_const();
            let mut h = HANDLE::default();
            // SAFETY: the callback is a plain function; the context is the window handle
            // value (not dereferenced). The handle is cancelled on drop.
            if unsafe {
                NotifyIpInterfaceChange(AF_UNSPEC, Some(on_interface), Some(ctx), false, &mut h)
            } == NO_ERROR
            {
                handles.push(h);
            }
            let mut h = HANDLE::default();
            // SAFETY: as above.
            if unsafe {
                NotifyUnicastIpAddressChange(AF_UNSPEC, Some(on_address), Some(ctx), false, &mut h)
            } == NO_ERROR
            {
                handles.push(h);
            }
            (!handles.is_empty()).then_some(Self { handles })
        }
    }

    impl Drop for NetworkRegistration {
        fn drop(&mut self) {
            for h in self.handles.drain(..) {
                // SAFETY: handle from a successful Notify* call, cancelled exactly once. The
                // call waits for running callbacks to finish (they only post a message).
                let _ = unsafe { CancelMibChangeNotify2(h) };
            }
        }
    }
}
