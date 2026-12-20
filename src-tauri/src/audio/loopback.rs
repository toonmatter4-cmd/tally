//! WASAPI loopback capture of the default output device (what the speakers play).
//!
//! This is the Phase 0 audio spike. It proves four things: (1) real system playback is captured,
//! (2) samples are converted to 16 kHz mono i16 and stored in the rolling buffer, (3) silence
//! (when WASAPI delivers no packets) keeps the buffer aligned with wall-clock time, and (4) a
//! change of the default output device is detected and capture recovers on its own.
//!
//! The app never opens an input device, so the microphone is never captured. Audio stays in
//! memory; nothing is written to disk.

use super::align::TimeAligner;
use super::convert::{Converter, SampleFormat, TARGET_RATE};
use super::level::{to_meter, LevelMeter};
use super::ring_buffer::RingBuffer;
use crate::diag::{lock, Shared};
use std::collections::VecDeque;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};
use wasapi::{initialize_mta, DeviceEnumerator, Direction, SampleType, StreamMode};

/// Rolling buffer length in seconds (the real app makes this a setting; default 45).
const BUFFER_SECONDS: usize = 45;
/// How long to wait for a WASAPI event before treating the iteration as "no data".
const EVENT_TIMEOUT_MS: u32 = 100;
/// How often to check whether the default output device changed.
const DEVICE_POLL: Duration = Duration::from_millis(1000);
/// Reconnect delays after an error, in seconds (the last value repeats).
const BACKOFF_SECS: [u64; 4] = [1, 2, 4, 5];

enum SessionEnd {
    /// The default output device changed; open the new one right away.
    DeviceChanged,
}

fn es<E: std::fmt::Display>(e: E) -> String {
    e.to_string()
}

/// Starts the capture thread. It restarts itself after errors and panics.
pub fn spawn(shared: Arc<Shared>) {
    let for_thread = Arc::clone(&shared);
    let builder = thread::Builder::new().name("tally-audio".to_string());
    if let Err(e) = builder.spawn(move || supervise(&for_thread)) {
        tracing::error!("could not start the audio thread: {e}");
        let mut a = lock(&shared.audio);
        a.state = "failed to start".to_string();
        a.last_error = e.to_string();
    }
}

fn supervise(shared: &Shared) {
    let _ = initialize_mta();
    let clock = Instant::now();
    let capacity = BUFFER_SECONDS * TARGET_RATE as usize;
    let mut ring = RingBuffer::new(capacity);
    let mut aligner = TimeAligner::new(TARGET_RATE);
    let mut meter = LevelMeter::new();
    {
        let mut a = lock(&shared.audio);
        a.buffer_capacity_seconds = BUFFER_SECONDS as f32;
        a.state = "starting".to_string();
    }
    let mut attempt = 0usize;
    loop {
        let outcome = catch_unwind(AssertUnwindSafe(|| {
            run_session(shared, &mut ring, &mut aligner, &mut meter, clock)
        }));
        match outcome {
            Ok(Ok(SessionEnd::DeviceChanged)) => {
                let mut a = lock(&shared.audio);
                a.device_changes += 1;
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
    ring: &mut RingBuffer,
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
        // A timeout here is normal while nothing is playing.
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
        if frames > 0 {
            let bytes: Vec<u8> = queue.drain(..frames * block_align).collect();
            let block = converter.process(&bytes);
            ring.push(&block.samples);
            aligner.on_data(block.samples.len());
            meter.update(to_meter(block.rms), dt_ms);
            a_frames = block.frames as u64;
            a_samples = block.samples.len() as u64;
            last_data = now;
        } else {
            let wall_ms = clock.elapsed().as_millis() as u64;
            let fill = aligner.silence_needed(wall_ms);
            if fill > 0 {
                ring.push_silence(fill);
                let mut a = lock(&shared.audio);
                a.silence_inserted_ms += fill as u64 * 1000 / u64::from(TARGET_RATE);
            }
            meter.update(0.0, dt_ms);
        }

        {
            let mut a = lock(&shared.audio);
            a.level = meter.value();
            a.buffer_seconds = ring.seconds(TARGET_RATE);
            a.packets += packets;
            a.frames_in += a_frames;
            a.samples_out += a_samples;
            a.ms_since_data = now.duration_since(last_data).as_millis() as u64;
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
