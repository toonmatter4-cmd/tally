//! Audio capture spike: WASAPI loopback of the default output device.
//!
//! The pure parts (conversion, ring buffer, level meter, time alignment) are unit-tested. Only
//! `loopback` talks to Windows.

#[cfg_attr(not(windows), allow(dead_code))]
pub mod align;
#[cfg_attr(not(windows), allow(dead_code))]
pub mod convert;
#[cfg_attr(not(windows), allow(dead_code))]
pub mod level;
#[cfg_attr(not(windows), allow(dead_code))]
pub mod ring_buffer;
pub mod wav;

#[cfg(windows)]
pub mod loopback;

#[cfg(not(windows))]
pub mod loopback {
    use crate::diag::Shared;
    use std::sync::Arc;

    #[derive(Default)]
    pub struct AudioControl;

    impl AudioControl {
        pub fn new(_buffer_secs: u32) -> Self {
            Self
        }
        pub fn set_enabled(&self, _enabled: bool) {}
        pub fn set_buffer_seconds(&self, _secs: u32) {}
        pub fn snapshot(&self) -> Vec<i16> {
            Vec::new()
        }
        pub fn clear(&self) {}
        pub fn request_reconnect(&self) {}
    }

    /// Audio capture only exists on Windows. Elsewhere capture does nothing.
    pub fn spawn(_shared: Arc<Shared>, _control: Arc<AudioControl>) {}
}
