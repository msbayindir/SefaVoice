//! Tray icon and menu (`tray-icon` 0.28). Owner: T011.
//!
//! - Created and pumped on the platform thread (S3 / ADR-007 Ek A: the tray and the message
//!   pump live on the platform thread; the eframe window is hidden, not destroyed, and the app
//!   stops requesting repaints while hidden).
//! - Menu: show, mute (check), deafen (check), quit. Left click on the icon = show. The status
//!   icon colour follows mute/deafen.
//! - T019: the four menu texts come from the app ([`set_labels`], in the app's language, before
//!   the platform thread starts); this crate knows no language. Without them the previous
//!   Turkish texts are used. The texts are fixed when the icon is created (language at launch).
//! - `tray-icon`/`muda` event handlers are process-global; they only post a small command code
//!   to the platform window and return.
//!
//! The menu-id mapping and the icon bitmap are pure and unit-tested on every OS.

/// Tray command.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TrayItem {
    /// Show the main window.
    Show,
    /// Toggle mute.
    ToggleMute,
    /// Toggle deafen.
    ToggleDeafen,
    /// Quit.
    Quit,
}

impl TrayItem {
    /// Menu id.
    pub const fn id(self) -> &'static str {
        match self {
            Self::Show => "sv.show",
            Self::ToggleMute => "sv.mute",
            Self::ToggleDeafen => "sv.deafen",
            Self::Quit => "sv.quit",
        }
    }

    /// From a menu id (`None` for anything else).
    pub fn from_id(id: &str) -> Option<Self> {
        [Self::Show, Self::ToggleMute, Self::ToggleDeafen, Self::Quit]
            .into_iter()
            .find(|i| i.id() == id)
    }

    /// Code posted to the platform window (`wparam`).
    pub const fn code(self) -> usize {
        match self {
            Self::Show => 1,
            Self::ToggleMute => 2,
            Self::ToggleDeafen => 3,
            Self::Quit => 4,
        }
    }

    /// From a posted code.
    pub const fn from_code(c: usize) -> Option<Self> {
        match c {
            1 => Some(Self::Show),
            2 => Some(Self::ToggleMute),
            3 => Some(Self::ToggleDeafen),
            4 => Some(Self::Quit),
            _ => None,
        }
    }
}

/// Menu texts, given by the app (this crate does not choose a language).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrayLabels {
    /// "Show the window".
    pub show: String,
    /// "Mute" (check item).
    pub mute: String,
    /// "Deafen" (check item).
    pub deafen: String,
    /// "Quit".
    pub quit: String,
}

impl Default for TrayLabels {
    /// The texts used before T019 (Turkish).
    fn default() -> Self {
        Self {
            show: "Göster".to_owned(),
            mute: "Sustur".to_owned(),
            deafen: "Sağırlaştır".to_owned(),
            quit: "Çıkış".to_owned(),
        }
    }
}

static LABELS: std::sync::OnceLock<TrayLabels> = std::sync::OnceLock::new();

/// Sets the menu texts for the icon created later in this process (call before the platform
/// thread starts). Only the first call counts; `false` if texts were already set.
pub fn set_labels(labels: TrayLabels) -> bool {
    LABELS.set(labels).is_ok()
}

/// Texts for a new icon: the app's, else the defaults.
#[cfg(any(windows, test))]
fn labels() -> TrayLabels {
    LABELS.get().cloned().unwrap_or_default()
}

/// Icon state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TrayState {
    /// Microphone muted.
    pub muted: bool,
    /// Deafened.
    pub deafened: bool,
}

/// Icon edge length (px).
pub const ICON_SIZE: u32 = 32;

/// RGBA bitmap of the status icon: a filled circle (blue = normal, orange = muted, red =
/// deafened) with a white diagonal bar when muted or deafened.
pub fn icon_rgba(state: TrayState) -> Vec<u8> {
    let (r, g, b) = if state.deafened {
        (0xD0, 0x30, 0x30)
    } else if state.muted {
        (0xE0, 0x8A, 0x1E)
    } else {
        (0x2E, 0x7D, 0xD7)
    };
    let n = ICON_SIZE as i32;
    let c = (n - 1) as f32 / 2.0;
    let radius = c - 1.0;
    let mut v = Vec::with_capacity((ICON_SIZE * ICON_SIZE * 4) as usize);
    for y in 0..n {
        for x in 0..n {
            let dx = x as f32 - c;
            let dy = y as f32 - c;
            let inside = dx * dx + dy * dy <= radius * radius;
            let bar = (state.muted || state.deafened) && (x - y).abs() <= 2 && inside;
            let px = match (inside, bar) {
                (_, true) => [0xFF, 0xFF, 0xFF, 0xFF],
                (true, false) => [r, g, b, 0xFF],
                (false, _) => [0, 0, 0, 0],
            };
            v.extend_from_slice(&px);
        }
    }
    v
}

#[cfg(windows)]
pub(crate) use self::win::Tray;

#[cfg(windows)]
mod win {
    use std::sync::Arc;

    use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem};
    use tray_icon::{
        Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent,
    };
    use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

    use super::{ICON_SIZE, TrayItem, TrayState, icon_rgba, labels};
    use crate::message_window::WM_SV_TRAY;

    /// Live tray icon (platform thread only).
    pub(crate) struct Tray {
        icon: TrayIcon,
        mute: CheckMenuItem,
        deafen: CheckMenuItem,
        state: TrayState,
    }

    fn post(hwnd: isize, item: TrayItem) {
        // SAFETY: `hwnd` is the platform window handle value; posting to a destroyed window
        // fails harmlessly. Non-blocking.
        let _ = unsafe {
            PostMessageW(
                Some(HWND(hwnd as *mut core::ffi::c_void)),
                WM_SV_TRAY,
                WPARAM(item.code()),
                LPARAM(0),
            )
        };
    }

    fn icon(state: TrayState) -> Option<Icon> {
        Icon::from_rgba(icon_rgba(state), ICON_SIZE, ICON_SIZE).ok()
    }

    impl Tray {
        /// Creates the icon; events are posted to `hwnd` as `WM_SV_TRAY(wparam = code)`.
        pub(crate) fn create(hwnd: HWND) -> Option<Self> {
            let menu = Menu::new();
            let text = labels();
            let show = MenuItem::with_id(TrayItem::Show.id(), &text.show, true, None);
            let mute =
                CheckMenuItem::with_id(TrayItem::ToggleMute.id(), &text.mute, true, false, None);
            let deafen = CheckMenuItem::with_id(
                TrayItem::ToggleDeafen.id(),
                &text.deafen,
                true,
                false,
                None,
            );
            let quit = MenuItem::with_id(TrayItem::Quit.id(), &text.quit, true, None);
            menu.append(&show).ok()?;
            menu.append(&mute).ok()?;
            menu.append(&deafen).ok()?;
            menu.append(&PredefinedMenuItem::separator()).ok()?;
            menu.append(&quit).ok()?;
            let raw = hwnd.0 as isize;
            MenuEvent::set_event_handler(Some(Arc::new(move |e: MenuEvent| {
                if let Some(item) = TrayItem::from_id(e.id.as_ref()) {
                    post(raw, item);
                }
            })));
            TrayIconEvent::set_event_handler(Some(move |e: TrayIconEvent| {
                if let TrayIconEvent::Click {
                    button: MouseButton::Left,
                    button_state: MouseButtonState::Up,
                    ..
                } = e
                {
                    post(raw, TrayItem::Show);
                }
            }));
            let state = TrayState::default();
            let icon = TrayIconBuilder::new()
                .with_menu(Box::new(menu))
                .with_menu_on_left_click(false)
                .with_tooltip("SefaVoice")
                .with_icon(icon(state)?)
                .build()
                .ok()?;
            Some(Self {
                icon,
                mute,
                deafen,
                state,
            })
        }

        /// Reflects mute/deafen in the icon and the check marks.
        pub(crate) fn set_state(&mut self, state: TrayState) {
            if state == self.state {
                return;
            }
            self.state = state;
            self.mute.set_checked(state.muted);
            self.deafen.set_checked(state.deafened);
            let _ = self.icon.set_icon(icon(state));
        }
    }

    impl Drop for Tray {
        fn drop(&mut self) {
            MenuEvent::set_event_handler(None);
            TrayIconEvent::set_event_handler(None::<fn(TrayIconEvent)>);
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn ids_and_codes_round_trip() {
        for i in [
            TrayItem::Show,
            TrayItem::ToggleMute,
            TrayItem::ToggleDeafen,
            TrayItem::Quit,
        ] {
            assert_eq!(TrayItem::from_id(i.id()), Some(i));
            assert_eq!(TrayItem::from_code(i.code()), Some(i));
        }
        assert_eq!(TrayItem::from_id("sv.other"), None);
        assert_eq!(TrayItem::from_code(0), None);
        assert_eq!(TrayItem::from_code(99), None);
    }

    /// T019: defaults are the old Turkish texts; the app's texts are taken once.
    #[test]
    fn labels_from_the_app_are_set_once() {
        let d = TrayLabels::default();
        assert_eq!(
            [d.show.as_str(), &d.mute, &d.deafen, &d.quit],
            ["Göster", "Sustur", "Sağırlaştır", "Çıkış"]
        );
        let en = TrayLabels {
            show: "Show".into(),
            mute: "Mute".into(),
            deafen: "Deafen".into(),
            quit: "Quit".into(),
        };
        // The only test in this binary that sets the process-wide texts.
        assert!(set_labels(en.clone()));
        assert!(
            !set_labels(TrayLabels::default()),
            "only the first call counts"
        );
        assert_eq!(labels(), en);
    }

    #[test]
    fn icon_bitmaps_differ_by_state() {
        let n = (ICON_SIZE * ICON_SIZE * 4) as usize;
        let a = icon_rgba(TrayState::default());
        let m = icon_rgba(TrayState {
            muted: true,
            deafened: false,
        });
        let d = icon_rgba(TrayState {
            muted: true,
            deafened: true,
        });
        assert_eq!(a.len(), n);
        assert_eq!(m.len(), n);
        assert_ne!(a, m);
        assert_ne!(m, d);
        // Corners transparent, centre opaque.
        assert_eq!(a[3], 0);
        let centre = ((ICON_SIZE / 2) * ICON_SIZE + ICON_SIZE / 2 - 4) as usize * 4;
        assert_eq!(a[centre + 3], 0xFF);
    }
}
