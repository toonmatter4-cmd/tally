//! Production WASAPI loopback capture of the default output device (spec section 5).
//!
//! - Meeting mode OFF **stops capture AND wipes the ring buffer** immediately.
//! - Panic (`Ctrl+Alt+Z`) stops capture AND wipes the ring buffer immediately.
//! - Long silence (when WASAPI delivers no packets) keeps the buffer time-aligned and does NOT
//!   trigger `DEVICE LOST` while the stream is alive.
//! - Sleep/wake detection: wall-clock jump > 10 s relative to monotonic clock triggers a stream
//!   rebuild (and `main.rs` re-registers hotkeys + resets overlay click-through state).
//! - Never opens an input device, so the microphone is never captured. Audio stays strictly in RAM.

use super::align::TimeAligner;
use super::convert::{Converter, SampleFormat, TARGET_RATE};
use super::level::{to_meter, LevelMeter};
use super::ring_buffer::RingBuffer;
use crate::defaults::{DEFAULT_BUFFER_SECS, MAX_BUFFER_SECS, MIN_BUFFER_SECS};
use crate::diag::{lock, Shared};
use std::collections::VecDeque;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use wasapi::{initialize_mta, DeviceEnumerator, Direction, SampleType, StreamMode};

/// How long to wait for a WASAPI event before treating the iteration as "no data".
const EVENT_TIMEOUT_MS: u32 = 100;
/// How often to check whether the default output device changed.
const DEVICE_POLL: Duration = Duration::from_millis(1000);
/// Reconnect delays after an error, in seconds (the last value repeats).
const BACKOFF_SECS: [u64; 4] = [1, 2, 4, 5];
/// Wall-clock jump vs monotonic clock threshold for sleep/wake detection (spec section 5).
pub const SLEEP_WAKE_JUMP_MS: i64 = 10_000;
/// Silence watchdog threshold when the stream is NOT alive.
pub const WATCHDOG_LOST_MS: u64 = 3_000;

/// Shared control handle letting Meeting mode, Settings, and Panic start/stop capture and
/// read/wipe the real rolling ring buffer safely from any thread.
pub struct AudioControl {
    enabled: AtomicBool,
    buffer_secs: AtomicU32,
    force_reconnect: AtomicBool,
    ring: Mutex<RingBuffer>,
}

impl AudioControl {
    pub fn new(buffer_secs: u32) -> Self {
        let clamped = buffer_secs.clamp(MIN_BUFFER_SECS, MAX_BUFFER_SECS);
        let cap = clamped as usize * TARGET_RATE as usize;
        Self {
            enabled: AtomicBool::new(false),
            buffer_secs: AtomicU32::new(clamped),
            force_reconnect: AtomicBool::new(false),
            ring: Mutex::new(RingBuffer::new(cap)),
        }
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled.load(Ordering::SeqCst)
    }

    /// Turns capture on or off. Turning Meeting mode OFF stops capture AND wipes the buffer.
    pub fn set_enabled(&self, enabled: bool) {
        self.enabled.store(enabled, Ordering::SeqCst);
        if !enabled {
            self.clear();
        }
    }

    pub fn set_buffer_seconds(&self, secs: u32) {
        let clamped = secs.clamp(MIN_BUFFER_SECS, MAX_BUFFER_SECS);
        self.buffer_secs.store(clamped, Ordering::SeqCst);
        let new_cap = clamped as usize * TARGET_RATE as usize;
        let mut ring = lock(&self.ring);
        if ring.capacity() != new_cap {
            let existing = ring.snapshot();
            let mut next = RingBuffer::new(new_cap);
            next.push(&existing);
            *ring = next;
        }
    }

    pub fn buffer_capacity_seconds(&self) -> f32 {
        self.buffer_secs.load(Ordering::SeqCst) as f32
    }

    /// Copies the rolling ring buffer oldest-to-newest for a Listen operation.
    pub fn snapshot(&self) -> Vec<i16> {
        lock(&self.ring).snapshot()
    }

    /// Immediately wipes every audio sample in memory.
    pub fn clear(&self) {
        lock(&self.ring).clear();
    }

    /// Requests an immediate stream reconnect (e.g. after sleep/wake).
    pub fn request_reconnect(&self) {
        self.force_reconnect.store(true, Ordering::SeqCst);
    }

    fn take_reconnect_request(&self) -> bool {
        self.force_reconnect.swap(false, Ordering::SeqCst)
    }
}

impl Default for AudioControl {
    fn default() -> Self {
        Self::new(DEFAULT_BUFFER_SECS)
    }
}

/// Pure helper (spec section 5): long silence while the WASAPI stream is alive is NORMAL and
/// must NOT trigger `DEVICE LOST`. Only report `DEVICE LOST` when the stream is not alive.
pub fn silence_is_device_lost(ms_since_data: u64, stream_alive: bool) -> bool {
    !stream_alive && ms_since_data >= WATCHDOG_LOST_MS
}

/// Pure helper (spec section 5): detects laptop sleep/wake when the wall clock jumped more
/// than 10 seconds ahead of the monotonic clock between ticks.
pub fn detect_sleep_wake(
    prev_wall_ms: u64,
    prev_mono_ms: u64,
    now_wall_ms: u64,
    now_mono_ms: u64,
) -> bool {
    let wall_dt = now_wall_ms.saturating_sub(prev_wall_ms) as i64;
    let mono_dt = now_mono_ms.saturating_sub(prev_mono_ms) as i64;
    (wall_dt - mono_dt) > SLEEP_WAKE_JUMP_MS
}

#[allow(dead_code)] // used by sleep/wake supervisor wiring
pub fn now_wall_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

enum SessionEnd {
    /// The default output device changed; open the new one right away.
    DeviceChanged,
    /// Meeting mode was turned OFF; stop capture and wipe buffer.
    Disabled,
    /// Sleep/wake or explicit reconnect requested.
    Reconnect,
}

fn es<E: std::fmt::Display>(e: E) -> String {
    e.to_string()
}

/// Starts the supervised capture thread. It rests completely idle while Meeting mode is OFF
/// and restarts itself after errors or panics while Meeting mode is ON.
pub fn spawn(shared: Arc<Shared>, control: Arc<AudioControl>) {
    let for_thread = Arc::clone(&shared);
    let ctrl_thread = Arc::clone(&control);
    let builder = thread::Builder::new().name("tally-audio".to_string());
    if let Err(e) = builder.spawn(move || supervise(&for_thread, &ctrl_thread)) {
        tracing::error!("could not start the audio thread: {e}");
        let mut a = lock(&shared.audio);
        a.state = "failed to start".to_string();
        a.last_error = e.to_string();
    }
}

fn supervise(shared: &Shared, control: &AudioControl) {
    let _ = initialize_mta();
    let clock = Instant::now();
    let mut aligner = TimeAligner::new(TARGET_RATE);
    let mut meter = LevelMeter::new();
    {
        let mut a = lock(&shared.audio);
        a.buffer_capacity_seconds = control.buffer_capacity_seconds();
        a.state = "off".to_string();
    }
    let mut attempt = 0usize;
    loop {
        if !control.is_enabled() {
            {
                let mut a = lock(&shared.audio);
                a.state = "off".to_string();
                a.level = 0.0;
                a.buffer_seconds = 0.0;
                a.buffer_capacity_seconds = control.buffer_capacity_seconds();
            }
            thread::sleep(Duration::from_millis(100));
            continue;
        }

        let outcome = catch_unwind(AssertUnwindSafe(|| {
            run_session(shared, control, &mut aligner, &mut meter, clock)
        }));
        match outcome {
            Ok(Ok(SessionEnd::Disabled)) => {
                control.clear();
                meter = LevelMeter::new();
                aligner = TimeAligner::new(TARGET_RATE);
                let mut a = lock(&shared.audio);
                a.state = "off".to_string();
                a.level = 0.0;
                a.buffer_seconds = 0.0;
                attempt = 0;
            }
            Ok(Ok(SessionEnd::DeviceChanged)) => {
                let mut a = lock(&shared.audio);
                a.device_changes += 1;
                a.recovery_pending = true;
                a.state = "recovering".to_string();
                attempt = 0;
            }
            Ok(Ok(SessionEnd::Reconnect)) => {
                let mut a = lock(&shared.audio);
                a.recovery_pending = true;
                a.state = "recovering".to_string();
                attempt = 0;
            }
            Ok(Err(e)) => {
                tracing::warn!("audio session ended: {e}");
                {
                    let mut a = lock(&shared.audio);
                    a.state = "device_lost".to_string();
                    a.last_error = e;
                    a.level = 0.0;
                }
                let secs = BACKOFF_SECS[attempt.min(BACKOFF_SECS.len() - 1)];
                attempt += 1;
                thread::sleep(Duration::from_secs(secs));
            }
            Err(_) => {
                tracing::error!("audio thread panicked; restarting");
                {
                    let mut a = lock(&shared.audio);
                    a.restarts += 1;
                    a.state = "device_lost".to_string();
                    a.last_error = "audio thread panicked; restarted".to_string();
                }
                thread::sleep(Duration::from_secs(1));
            }
        }
    }
}

fn run_session(
    shared: &Shared,
    control: &AudioControl,
    aligner: &mut TimeAligner,
    meter: &mut LevelMeter,
    clock: Instant,
) -> Result<SessionEnd, String> {
    let enumerator = DeviceEnumerator::new().map_err(es)?;
    let device = enumerator
        .get_default_device(Direction::Render)
        .map_err(es)?;
    let device_id = device.get_id().map_err(es)?;
    let device_name = device.get_friendlyname().map_err(es)?;

    let mut client = device.get_iaudioclient().map_err(es)?;
    let mix = client.get_mixformat().map_err(es)?;
    let channels = usize::from(mix.get_nchannels());
    let rate = mix.get_samplespersec();
    let bits = mix.get_bitspersample();
    let is_float = matches!(mix.get_subformat(), Ok(SampleType::Float));
    let format = SampleFormat::from_wasapi(bits, is_float)
        .ok_or_else(|| format!("unsupported mix format: {bits}-bit, float={is_float}"))?;
    let block_align = mix.get_blockalign() as usize;
    if block_align == 0 || channels == 0 {
        return Err("invalid mix format (zero block align or channels)".to_string());
    }
    let (default_period, _min_period) = client.get_device_period().map_err(es)?;

    // Loopback = initialize a *render* device's client with the Capture direction.
    client
        .initialize_client(
            &mix,
            Direction::Capture,
            StreamMode::EventsShared {
                autoconvert: false,
                buffer_duration_hns: default_period.max(200_000),
            },
            None,
        )
        .map_err(es)?;
    let event = client.set_get_eventhandle().map_err(es)?;
    let capture = client.get_audiocaptureclient().map_err(es)?;
    client.start_stream().map_err(es)?;

    {
        let mut a = lock(&shared.audio);
        a.state = "capturing".to_string();
        a.device_name = device_name;
        a.device_id = device_id.clone();
        a.format = format!(
            "{rate} Hz, {channels} ch, {}",
            if is_float {
                "f32".to_string()
            } else {
                format!("i{bits}")
            }
        );
        a.last_error.clear();
        a.buffer_capacity_seconds = control.buffer_capacity_seconds();
        if a.recovery_pending {
            a.recoveries += 1;
            a.recovery_pending = false;
        }
    }

    let mut converter = Converter::new(format, channels, rate);
    let mut queue: VecDeque<u8> = VecDeque::with_capacity(block_align * 4096);
    let mut last_poll = Instant::now();
    let mut last_tick = Instant::now();
    let mut last_data = Instant::now();

    let outcome: Result<SessionEnd, String> = loop {
        if !control.is_enabled() {
            break Ok(SessionEnd::Disabled);
        }
        if control.take_reconnect_request() {
            break Ok(SessionEnd::Reconnect);
        }
        // A timeout here is normal while nothing is playing (NOT a device failure).
        let _ = event.wait_for_event(EVENT_TIMEOUT_MS);
        let now = Instant::now();
        let dt_ms = now.duration_since(last_tick).as_secs_f32() * 1000.0;
        last_tick = now;

        let mut packets = 0u64;
        let drained: Result<(), String> = (|| {
            while capture.get_next_packet_size().map_err(es)?.unwrap_or(0) > 0 {
                capture.read_from_device_to_deque(&mut queue).map_err(es)?;
                packets += 1;
            }
            Ok(())
        })();
        if let Err(e) = drained {
            break Err(e);
        }

        let frames = queue.len() / block_align;
        let mut a_frames = 0u64;
        let mut a_samples = 0u64;
        let buf_secs;
        if frames > 0 {
            let bytes: Vec<u8> = queue.drain(..frames * block_align).collect();
            let block = converter.process(&bytes);
            let mut ring = lock(&control.ring);
            ring.push(&block.samples);
            buf_secs = ring.seconds(TARGET_RATE);
            drop(ring);
            aligner.on_data(block.samples.len());
            meter.update(to_meter(block.rms), dt_ms);
            a_frames = block.frames as u64;
            a_samples = block.samples.len() as u64;
            last_data = now;
        } else {
            let wall_ms = clock.elapsed().as_millis() as u64;
            let fill = aligner.silence_needed(wall_ms);
            let mut ring = lock(&control.ring);
            if fill > 0 {
                ring.push_silence(fill);
                let mut a = lock(&shared.audio);
                a.silence_inserted_ms += fill as u64 * 1000 / u64::from(TARGET_RATE);
            }
            buf_secs = ring.seconds(TARGET_RATE);
            drop(ring);
            meter.update(0.0, dt_ms);
        }

        let ms_since_data = now.duration_since(last_data).as_millis() as u64;
        if silence_is_device_lost(ms_since_data, true) {
            break Err("audio stream stopped delivering data".to_string());
        }

        {
            let mut a = lock(&shared.audio);
            a.level = meter.value();
            a.buffer_seconds = buf_secs;
            a.buffer_capacity_seconds = control.buffer_capacity_seconds();
            a.packets += packets;
            a.frames_in += a_frames;
            a.samples_out += a_samples;
            a.ms_since_data = ms_since_data;
        }

        if last_poll.elapsed() >= DEVICE_POLL {
            last_poll = Instant::now();
            match enumerator
                .get_default_device(Direction::Render)
                .and_then(|d| d.get_id())
            {
                Ok(id) if id != device_id => break Ok(SessionEnd::DeviceChanged),
                Ok(_) => {}
                Err(e) => break Err(format!("default device lookup failed: {e}")),
            }
        }
    };

    let _ = client.stop_stream();
    outcome
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_silence_with_alive_stream_never_triggers_device_lost() {
        assert!(!silence_is_device_lost(0, true));
        assert!(!silence_is_device_lost(5_000, true));
        assert!(!silence_is_device_lost(300_000, true));
        // Dead stream past threshold DOES trigger device lost.
        assert!(!silence_is_device_lost(1_000, false));
        assert!(silence_is_device_lost(3_000, false));
        assert!(silence_is_device_lost(10_000, false));
    }

    #[test]
    fn detect_sleep_wake_flags_large_wall_clock_jumps_only() {
        assert!(!detect_sleep_wake(1_000, 1_000, 2_000, 2_000));
        assert!(!detect_sleep_wake(1_000, 1_000, 9_000, 2_000));
        assert!(detect_sleep_wake(1_000, 1_000, 15_000, 2_000));
    }

    #[test]
    fn meeting_off_wipes_real_ring_buffer_and_resize_keeps_newest() {
        let ctrl = AudioControl::new(15);
        ctrl.set_enabled(true);
        lock(&ctrl.ring).push(&[100i16; 1_000]);
        assert_eq!(ctrl.snapshot().len(), 1_000);

        ctrl.set_buffer_seconds(30);
        assert_eq!(ctrl.snapshot().len(), 1_000);

        ctrl.set_enabled(false);
        assert!(ctrl.snapshot().is_empty());
    }
}
