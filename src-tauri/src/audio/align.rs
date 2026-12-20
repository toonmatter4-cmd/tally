//! Keeps the rolling buffer aligned with wall-clock time.
//!
//! WASAPI loopback delivers no packets while nothing is playing. Without correction, 45 s of
//! buffer could cover several minutes of real time. When an iteration brings no data, this adds
//! silence for the time that has passed, so "the last 45 s" always means the last 45 s.

pub struct TimeAligner {
    rate: u32,
    accounted: u64,
    min_gap_samples: u64,
}

impl TimeAligner {
    /// Gaps shorter than this are normal packet jitter and are not filled.
    const MIN_GAP_MS: u64 = 120;

    pub fn new(rate: u32) -> Self {
        Self {
            rate,
            accounted: 0,
            min_gap_samples: u64::from(rate) * Self::MIN_GAP_MS / 1000,
        }
    }

    /// Call when real samples were written to the buffer.
    pub fn on_data(&mut self, samples: usize) {
        self.accounted += samples as u64;
    }

    /// Call when an iteration produced no data. `wall_ms` is the time since the clock started.
    /// Returns how many silent samples to append (0 if the buffer is already up to date).
    pub fn silence_needed(&mut self, wall_ms: u64) -> usize {
        let wall_samples = wall_ms * u64::from(self.rate) / 1000;
        if wall_samples > self.accounted + self.min_gap_samples {
            let n = wall_samples - self.accounted;
            self.accounted = wall_samples;
            n as usize
        } else {
            0
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_silence_is_filled_to_wall_time() {
        let mut a = TimeAligner::new(16_000);
        let mut total = 0usize;
        for tick in 1..=100u64 {
            total += a.silence_needed(tick * 100); // 10 s of 100 ms ticks
        }
        // Everything except the last (unfilled) sub-gap is accounted for.
        assert!(total >= 16_000 * 10 - 16_000 * 120 / 1000, "total {total}");
        assert!(total <= 16_000 * 10);
    }

    #[test]
    fn continuous_data_needs_no_fill() {
        let mut a = TimeAligner::new(16_000);
        for tick in 1..=50u64 {
            a.on_data(1_600); // 100 ms of data per 100 ms tick
            assert_eq!(a.silence_needed(tick * 100), 0);
        }
    }

    #[test]
    fn silence_after_data_fills_only_the_gap() {
        let mut a = TimeAligner::new(16_000);
        a.on_data(16_000); // 1 s of data, wall clock at 1 s
        assert_eq!(a.silence_needed(1_050), 0); // 50 ms gap: jitter
        let n = a.silence_needed(3_000); // 2 s later with no data
        assert_eq!(n, 32_000);
        assert_eq!(a.silence_needed(3_050), 0);
    }

    #[test]
    fn data_ahead_of_wall_clock_never_goes_negative() {
        let mut a = TimeAligner::new(16_000);
        a.on_data(32_000); // 2 s of data, but only 1 s of wall time
        assert_eq!(a.silence_needed(1_000), 0);
        assert_eq!(a.silence_needed(1_900), 0);
        assert!(a.silence_needed(3_000) > 0); // wall clock caught up and passed
    }

    #[test]
    fn downtime_between_sessions_is_filled() {
        let mut a = TimeAligner::new(16_000);
        a.on_data(16_000);
        // Device was lost for 5 s, then a new session starts and its first quiet tick comes in.
        assert_eq!(a.silence_needed(6_000), 80_000);
    }
}
