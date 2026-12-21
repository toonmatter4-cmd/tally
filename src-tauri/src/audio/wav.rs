//! Pure-Rust audio helpers for the Listen flow (spec section 5):
//! - Energy-threshold silence trimming (~20 ms RMS frames).
//! - Minimum speech duration check (`>= 0.7 s`).
//! - In-memory 16 kHz mono 16-bit PCM WAV encoding (44-byte header, never written to disk).
//! - Exact full-transcript Whisper hallucination filter (never drops a word inside a real sentence).

pub const TARGET_SAMPLE_RATE: u32 = 16_000;
pub const SILENCE_RMS_THRESHOLD: f32 = 0.008;
pub const MIN_SPEECH_MS: u32 = 700;
const FRAME_MS: u32 = 20;

/// Computes the normalized RMS (`0.0..=1.0`) of an `i16` PCM slice.
fn frame_rms(samples: &[i16]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let sum_sq: f64 = samples
        .iter()
        .map(|&s| {
            let v = f64::from(s) / 32_768.0;
            v * v
        })
        .sum();
    (sum_sq / samples.len() as f64).sqrt() as f32
}

/// Trims leading and trailing silence using ~20 ms RMS frames.
/// Returns an empty slice when the entire input is below `threshold`.
pub fn trim_silence(samples: &[i16], sample_rate: u32, threshold: f32) -> &[i16] {
    if samples.is_empty() || sample_rate == 0 {
        return &[];
    }
    let frame_len = ((sample_rate * FRAME_MS) / 1000).max(1) as usize;
    let total_frames = samples.len().div_ceil(frame_len);

    let first_loud = (0..total_frames).find(|&f| {
        let start = f * frame_len;
        let end = (start + frame_len).min(samples.len());
        frame_rms(&samples[start..end]) >= threshold
    });
    let Some(first) = first_loud else {
        return &[];
    };
    let last = (0..total_frames)
        .rev()
        .find(|&f| {
            let start = f * frame_len;
            let end = (start + frame_len).min(samples.len());
            frame_rms(&samples[start..end]) >= threshold
        })
        .unwrap_or(first);

    let start_idx = first * frame_len;
    let end_idx = ((last + 1) * frame_len).min(samples.len());
    &samples[start_idx..end_idx]
}

/// True when `trimmed` contains at least `MIN_SPEECH_MS` (0.7 s) of audio.
pub fn has_enough_speech(trimmed: &[i16], sample_rate: u32) -> bool {
    if sample_rate == 0 {
        return false;
    }
    let min_samples = (u64::from(sample_rate) * u64::from(MIN_SPEECH_MS)) / 1000;
    (trimmed.len() as u64) >= min_samples
}

/// Encodes 16-bit mono PCM samples into a valid 44-byte-header WAV strictly in memory.
pub fn encode_wav_pcm16_mono(samples: &[i16], sample_rate: u32) -> Vec<u8> {
    let data_bytes = (samples.len() * 2) as u32;
    let byte_rate = sample_rate * 2;
    let mut out = Vec::with_capacity(44 + data_bytes as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_bytes).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes()); // PCM fmt chunk size
    out.extend_from_slice(&1u16.to_le_bytes()); // audio format: PCM
    out.extend_from_slice(&1u16.to_le_bytes()); // channels: mono
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&byte_rate.to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes()); // block align
    out.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_bytes.to_le_bytes());
    for &s in samples {
        out.extend_from_slice(&s.to_le_bytes());
    }
    out
}

/// Exact full-transcript known Whisper hallucination phrases (all lowercase, stripped punctuation).
const JUNK_PHRASES: &[&str] = &[
    "",
    "thanks for watching",
    "thank you for watching",
    "thanks for listening",
    "thank you for listening",
    "please subscribe",
    "subscribe",
    "like and subscribe",
    "subtitles by",
    "subtitles by the amara org community",
    "thank you",
    "thanks",
    "you",
    "bye",
];

fn normalize_whole_transcript(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut prev_space = true;
    for ch in raw.chars() {
        if ch.is_alphanumeric() {
            for lc in ch.to_lowercase() {
                out.push(lc);
            }
            prev_space = false;
        } else if ch.is_whitespace() && !prev_space {
            out.push(' ');
            prev_space = true;
        }
    }
    out.trim().to_string()
}

/// Drops a transcript **only** when the **WHOLE** normalized transcript matches a known junk
/// phrase. Never drops a real sentence that merely contains a word like `"subscribe"`.
pub fn is_whisper_hallucination(transcript: &str) -> bool {
    let normalized = normalize_whole_transcript(transcript);
    JUNK_PHRASES.iter().any(|&p| p == normalized)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_valid_16khz_mono_wav_header_and_length() {
        let samples = vec![0i16, 1000, -1000, 32_000];
        let wav = encode_wav_pcm16_mono(&samples, TARGET_SAMPLE_RATE);
        assert_eq!(wav.len(), 44 + samples.len() * 2);
        assert_eq!(&wav[0..4], b"RIFF");
        assert_eq!(&wav[8..12], b"WAVE");
        assert_eq!(&wav[12..16], b"fmt ");
        assert_eq!(u16::from_le_bytes([wav[22], wav[23]]), 1); // mono
        assert_eq!(
            u32::from_le_bytes([wav[24], wav[25], wav[26], wav[27]]),
            TARGET_SAMPLE_RATE
        );
        assert_eq!(u16::from_le_bytes([wav[34], wav[35]]), 16); // 16-bit
        assert_eq!(&wav[36..40], b"data");
        assert_eq!(
            u32::from_le_bytes([wav[40], wav[41], wav[42], wav[43]]),
            (samples.len() * 2) as u32
        );
    }

    #[test]
    fn trims_leading_and_trailing_silence_and_checks_min_speech() {
        let sr = TARGET_SAMPLE_RATE;
        let mut buf = vec![0i16; sr as usize]; // 1 s leading silence
        buf.extend(std::iter::repeat_n(4000i16, (sr as usize) * 2)); // 2 s loud
        buf.extend(std::iter::repeat_n(0i16, sr as usize)); // 1 s trailing silence

        let trimmed = trim_silence(&buf, sr, SILENCE_RMS_THRESHOLD);
        assert_eq!(trimmed.len(), (sr as usize) * 2);
        assert!(has_enough_speech(trimmed, sr));

        // All silence -> empty -> not enough speech.
        let silent = vec![0i16; (sr as usize) * 3];
        let t_silent = trim_silence(&silent, sr, SILENCE_RMS_THRESHOLD);
        assert!(t_silent.is_empty());
        assert!(!has_enough_speech(t_silent, sr));

        // Short 0.4 s burst -> not enough speech (< 0.7 s).
        let short = vec![4000i16; ((sr as usize) * 4) / 10];
        let t_short = trim_silence(&short, sr, SILENCE_RMS_THRESHOLD);
        assert!(!has_enough_speech(t_short, sr));
    }

    #[test]
    fn hallucination_filter_matches_whole_phrase_only() {
        assert!(is_whisper_hallucination(""));
        assert!(is_whisper_hallucination("   ...  "));
        assert!(is_whisper_hallucination("Thanks for watching!"));
        assert!(is_whisper_hallucination("Thank you for watching."));
        assert!(is_whisper_hallucination("Subscribe!"));
        assert!(is_whisper_hallucination("Like and subscribe."));

        // Real sentences containing a junk word MUST pass through untouched!
        assert!(!is_whisper_hallucination(
            "How do I subscribe to the premium plan?"
        ));
        assert!(!is_whisper_hallucination(
            "Thank you for watching the demo — what is the pricing?"
        ));
    }
}
