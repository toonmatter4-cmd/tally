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

#[cfg(windows)]
pub mod loopback;

#[cfg(not(windows))]
pub mod loopback {
    use crate::diag::Shared;
    use std::sync::Arc;

    /// Audio capture only exists on Windows. Elsewhere the spike does nothing.
    pub fn spawn(_shared: Arc<Shared>) {}
}
