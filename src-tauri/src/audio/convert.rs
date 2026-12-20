//! Sample conversion: raw WASAPI bytes -> f32 -> mono -> 16 kHz -> i16.
//! Pure functions, unit-tested without any audio hardware.

pub const TARGET_RATE: u32 = 16_000;

/// The PCM layouts WASAPI shared mode can hand us.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SampleFormat {
    F32,
    I16,
    I24Packed,
    I32,
}

impl SampleFormat {
    /// Maps a WASAPI (container bits, is-float) pair to a format, or `None` if unsupported.
    pub fn from_wasapi(bits: u16, is_float: bool) -> Option<Self> {
        match (bits, is_float) {
            (32, true) => Some(Self::F32),
            (16, false) => Some(Self::I16),
            (24, false) => Some(Self::I24Packed),
            (32, false) => Some(Self::I32),
            _ => None,
        }
    }
}

/// Interleaved little-endian PCM bytes to f32 samples in [-1, 1]. A trailing partial sample is
/// ignored. Non-finite floats become 0.
pub fn bytes_to_f32(bytes: &[u8], format: SampleFormat) -> Vec<f32> {
    match format {
        SampleFormat::F32 => bytes
            .as_chunks::<4>()
            .0
            .iter()
            .map(|&c| {
                let v = f32::from_le_bytes(c);
                if v.is_finite() {
                    v
                } else {
                    0.0
                }
            })
            .collect(),
        SampleFormat::I16 => bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&c| f32::from(i16::from_le_bytes(c)) / 32_768.0)
            .collect(),
        SampleFormat::I24Packed => bytes
            .as_chunks::<3>()
            .0
            .iter()
            .map(|c| {
                let v = i32::from(c[0]) | (i32::from(c[1]) << 8) | (i32::from(c[2]) << 16);
                let v = (v << 8) >> 8; // sign-extend from 24 bits
                v as f32 / 8_388_608.0
            })
            .collect(),
        SampleFormat::I32 => bytes
            .as_chunks::<4>()
            .0
            .iter()
            .map(|&c| i32::from_le_bytes(c) as f32 / 2_147_483_648.0)
            .collect(),
    }
}

/// Averages the channels of each frame. `channels <= 1` returns the input unchanged.
pub fn downmix_to_mono(interleaved: &[f32], channels: usize) -> Vec<f32> {
    if channels <= 1 {
        return interleaved.to_vec();
    }
    interleaved
        .chunks_exact(channels)
        .map(|frame| frame.iter().sum::<f32>() / channels as f32)
        .collect()
}

/// Clamps to [-1, 1] and converts to i16.
pub fn f32_to_i16(x: f32) -> i16 {
    (x.clamp(-1.0, 1.0) * 32_767.0).round() as i16
}

/// Streaming box-filter resampler: every output sample is the average of the input signal over
/// its time interval, which doubles as a simple anti-aliasing filter. State is kept between calls,
/// so splitting the input into chunks gives exactly the same output as one big call.
pub struct Resampler {
    step: f64,
    in_index: u64,
    out_count: u64,
    sum: f64,
}

impl Resampler {
    pub fn new(in_rate: u32, out_rate: u32) -> Self {
        Self {
            step: f64::from(in_rate.max(1)) / f64::from(out_rate.max(1)),
            in_index: 0,
            out_count: 0,
            sum: 0.0,
        }
    }

    pub fn process(&mut self, input: &[f32], out: &mut Vec<f32>) {
        for &s in input {
            let mut start = self.in_index as f64;
            let end = start + 1.0;
            loop {
                let boundary = (self.out_count + 1) as f64 * self.step;
                let seg_end = boundary.min(end);
                self.sum += f64::from(s) * (seg_end - start);
                start = seg_end;
                if boundary <= end {
                    out.push((self.sum / self.step) as f32);
                    self.sum = 0.0;
                    self.out_count += 1;
                    if start >= end {
                        break;
                    }
                } else {
                    break;
                }
            }
            self.in_index += 1;
        }
    }
}

/// What one block of captured audio turned into.
pub struct ConvertedBlock {
    /// 16 kHz mono samples.
    pub samples: Vec<i16>,
    /// RMS of the mono signal at the native rate (0..1), for the level meter.
    pub rms: f32,
    /// Number of input frames consumed.
    pub frames: usize,
}

/// The whole chain for one capture stream.
pub struct Converter {
    format: SampleFormat,
    channels: usize,
    resampler: Resampler,
}

impl Converter {
    pub fn new(format: SampleFormat, channels: usize, in_rate: u32) -> Self {
        Self {
            format,
            channels: channels.max(1),
            resampler: Resampler::new(in_rate, TARGET_RATE),
        }
    }

    /// `bytes` must hold whole frames (a multiple of block-align).
    pub fn process(&mut self, bytes: &[u8]) -> ConvertedBlock {
        let interleaved = bytes_to_f32(bytes, self.format);
        let mono = downmix_to_mono(&interleaved, self.channels);
        let rms = super::level::rms(&mono);
        let mut resampled = Vec::with_capacity(mono.len() / 2 + 2);
        self.resampler.process(&mono, &mut resampled);
        ConvertedBlock {
            samples: resampled.into_iter().map(f32_to_i16).collect(),
            rms,
            frames: mono.len(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(rate: u32, freq: f32, amp: f32, secs: f32) -> Vec<f32> {
        let n = (rate as f32 * secs) as usize;
        (0..n)
            .map(|i| amp * (2.0 * std::f32::consts::PI * freq * i as f32 / rate as f32).sin())
            .collect()
    }

    fn rms(v: &[f32]) -> f32 {
        (v.iter().map(|x| x * x).sum::<f32>() / v.len() as f32).sqrt()
    }

    #[test]
    fn format_mapping() {
        assert_eq!(SampleFormat::from_wasapi(32, true), Some(SampleFormat::F32));
        assert_eq!(
            SampleFormat::from_wasapi(16, false),
            Some(SampleFormat::I16)
        );
        assert_eq!(
            SampleFormat::from_wasapi(24, false),
            Some(SampleFormat::I24Packed)
        );
        assert_eq!(
            SampleFormat::from_wasapi(32, false),
            Some(SampleFormat::I32)
        );
        assert_eq!(SampleFormat::from_wasapi(8, false), None);
        assert_eq!(SampleFormat::from_wasapi(16, true), None);
    }

    #[test]
    fn bytes_f32_roundtrip_and_nan_guard() {
        let mut bytes = Vec::new();
        for v in [0.5f32, -0.25, f32::NAN, f32::INFINITY] {
            bytes.extend_from_slice(&v.to_le_bytes());
        }
        assert_eq!(
            bytes_to_f32(&bytes, SampleFormat::F32),
            vec![0.5, -0.25, 0.0, 0.0]
        );
    }

    #[test]
    fn bytes_i16() {
        let mut bytes = Vec::new();
        for v in [0i16, 16_384, -32_768, 32_767] {
            bytes.extend_from_slice(&v.to_le_bytes());
        }
        let out = bytes_to_f32(&bytes, SampleFormat::I16);
        assert_eq!(out[0], 0.0);
        assert_eq!(out[1], 0.5);
        assert_eq!(out[2], -1.0);
        assert!((out[3] - 0.999_97).abs() < 1e-4);
    }

    #[test]
    fn bytes_i24_packed_sign_extension() {
        // +0x400000 = 0.5, -0x400000 = -0.5
        let pos = 0x40_0000i32.to_le_bytes();
        let neg = (-0x40_0000i32).to_le_bytes();
        let bytes = [pos[0], pos[1], pos[2], neg[0], neg[1], neg[2]];
        let out = bytes_to_f32(&bytes, SampleFormat::I24Packed);
        assert!((out[0] - 0.5).abs() < 1e-6);
        assert!((out[1] + 0.5).abs() < 1e-6);
    }

    #[test]
    fn bytes_i32() {
        let mut bytes = Vec::new();
        for v in [0i32, 1_073_741_824, i32::MIN] {
            bytes.extend_from_slice(&v.to_le_bytes());
        }
        let out = bytes_to_f32(&bytes, SampleFormat::I32);
        assert_eq!(out, vec![0.0, 0.5, -1.0]);
    }

    #[test]
    fn partial_trailing_sample_is_ignored() {
        let bytes = [0u8, 0, 0x80, 0x3f, 1, 2]; // one f32 (1.0) + 2 stray bytes
        assert_eq!(bytes_to_f32(&bytes, SampleFormat::F32), vec![1.0]);
    }

    #[test]
    fn downmix_averages_channels() {
        let stereo = [0.5f32, -0.5, 1.0, 0.0, 0.2, 0.4];
        let mono = downmix_to_mono(&stereo, 2);
        assert_eq!(mono.len(), 3);
        assert!((mono[0] - 0.0).abs() < 1e-6);
        assert!((mono[1] - 0.5).abs() < 1e-6);
        assert!((mono[2] - 0.3).abs() < 1e-6);
        assert_eq!(downmix_to_mono(&[0.1, 0.2], 1), vec![0.1, 0.2]);
    }

    #[test]
    fn f32_to_i16_clamps() {
        assert_eq!(f32_to_i16(0.0), 0);
        assert_eq!(f32_to_i16(1.0), 32_767);
        assert_eq!(f32_to_i16(-1.0), -32_767);
        assert_eq!(f32_to_i16(5.0), 32_767);
        assert_eq!(f32_to_i16(-5.0), -32_767);
        assert_eq!(f32_to_i16(f32::NAN), 0);
    }

    #[test]
    fn resample_48k_to_16k_constant_signal() {
        let mut rs = Resampler::new(48_000, 16_000);
        let input = vec![0.5f32; 4800];
        let mut out = Vec::new();
        rs.process(&input, &mut out);
        assert_eq!(out.len(), 1600);
        assert!(out.iter().all(|v| (v - 0.5).abs() < 1e-6));
    }

    #[test]
    fn resample_48k_to_16k_sine_keeps_level_and_length() {
        let input = sine(48_000, 440.0, 0.5, 1.0);
        let mut rs = Resampler::new(48_000, 16_000);
        let mut out = Vec::new();
        rs.process(&input, &mut out);
        assert_eq!(out.len(), 16_000);
        let (a, b) = (rms(&input), rms(&out));
        assert!((a - b).abs() / a < 0.02, "rms in {a} out {b}");
    }

    #[test]
    fn resample_44k1_to_16k_length() {
        let input = sine(44_100, 1000.0, 0.5, 1.0);
        let mut rs = Resampler::new(44_100, 16_000);
        let mut out = Vec::new();
        rs.process(&input, &mut out);
        assert!((15_999..=16_000).contains(&out.len()), "len {}", out.len());
        let (a, b) = (rms(&input), rms(&out));
        assert!((a - b).abs() / a < 0.03, "rms in {a} out {b}");
    }

    #[test]
    fn resample_chunking_gives_identical_output() {
        let input = sine(48_000, 300.0, 0.7, 0.5);
        let mut whole = Vec::new();
        Resampler::new(48_000, 16_000).process(&input, &mut whole);

        let mut chunked = Vec::new();
        let mut rs = Resampler::new(48_000, 16_000);
        let mut i = 0;
        let mut size = 1;
        while i < input.len() {
            let end = (i + size).min(input.len());
            rs.process(&input[i..end], &mut chunked);
            i = end;
            size = size * 7 % 997 + 1;
        }
        assert_eq!(whole, chunked);
    }

    #[test]
    fn resample_same_rate_is_identity() {
        let input = vec![0.1f32, -0.2, 0.3, -0.4];
        let mut out = Vec::new();
        Resampler::new(16_000, 16_000).process(&input, &mut out);
        assert_eq!(out, input);
    }

    #[test]
    fn resample_upsampling_repeats_samples() {
        let input = vec![0.25f32, -0.5];
        let mut out = Vec::new();
        Resampler::new(8_000, 16_000).process(&input, &mut out);
        assert_eq!(out, vec![0.25, 0.25, -0.5, -0.5]);
    }

    #[test]
    fn converter_full_chain_stereo_f32_48k() {
        // One second of a 440 Hz tone, identical in both channels.
        let tone = sine(48_000, 440.0, 0.5, 1.0);
        let mut bytes = Vec::new();
        for s in &tone {
            bytes.extend_from_slice(&s.to_le_bytes());
            bytes.extend_from_slice(&s.to_le_bytes());
        }
        let mut conv = Converter::new(SampleFormat::F32, 2, 48_000);
        let block = conv.process(&bytes);
        assert_eq!(block.frames, 48_000);
        assert_eq!(block.samples.len(), 16_000);
        assert!((block.rms - 0.3536).abs() < 0.01, "rms {}", block.rms);
        let peak = block
            .samples
            .iter()
            .map(|s| s.unsigned_abs())
            .max()
            .unwrap_or(0);
        assert!((15_000..=16_500).contains(&peak), "peak {peak}");
    }

    #[test]
    fn converter_opposite_channels_cancel() {
        let mut bytes = Vec::new();
        for _ in 0..480 {
            bytes.extend_from_slice(&0.5f32.to_le_bytes());
            bytes.extend_from_slice(&(-0.5f32).to_le_bytes());
        }
        let mut conv = Converter::new(SampleFormat::F32, 2, 48_000);
        let block = conv.process(&bytes);
        assert!(block.samples.iter().all(|&s| s == 0));
        assert!(block.rms < 1e-6);
    }
}
