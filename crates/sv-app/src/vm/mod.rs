//! View models (T012): every UI decision as pure functions of engine/settings state, so it
//! builds and is unit-tested on every OS. The egui code (`ui.rs`, Windows and macOS) only draws
//! what these return and forwards clicks.
//!
//! Rules kept here (and tested):
//! - a value the engine does not measure is shown as [`format::DASH`], never as a constant;
//! - RTT is never labelled as mouth-to-ear delay;
//! - SAS words are bound to the connection generation ([`sas`]);
//! - destructive actions need an explicit second click ([`confirm`]);
//! - no text built here contains an invite, response code, key, IP address or device id
//!   (device *names* are shown, never logged).
//!
//! Every user-visible text lives in [`i18n`] (Turkish and English, T019).
//!
//! Nothing in this module logs.

pub mod beep;
pub mod caps;
pub mod confirm;
pub mod connection;
pub mod devices;
pub mod diag;
pub mod format;
pub mod hotkey;
pub mod i18n;
pub mod look;
pub mod meter;
pub mod mic_test;
pub mod quality;
pub mod repaint;
pub mod sas;
pub mod settings;
pub mod warnings;
pub mod wizard;
