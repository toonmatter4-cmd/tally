//! Level metering for the overlay's level bar.

/// Root-mean-square of a block of samples (0 for an empty block).
pub fn rms(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    (samples.iter().map(|s| s * s).sum::<f32>() / samples.len() as f32).sqrt()
}

/// Maps an RMS value to a 0..1 meter position on a dB scale: -60 dB (or less) is 0, 0 dB is 1.
pub fn to_meter(rms: f32) -> f32 {
    if rms <= 0.0 || !rms.is_finite() {
        return 0.0;
    }
    ((20.0 * rms.log10() + 60.0) / 60.0).clamp(0.0, 1.0)
}

/// Fast attack, slow release smoothing.
pub struct LevelMeter {
    value: f32,
}

impl Default for LevelMeter {
    fn default() -> Self {
        Self::new()
    }
}

impl LevelMeter {
    const RELEASE_MS: f32 = 300.0;

    pub fn new() -> Self {
        Self { value: 0.0 }
    }

    pub fn value(&self) -> f32 {
        self.value
    }

    pub fn update(&mut self, target: f32, dt_ms: f32) -> f32 {
        let target = target.clamp(0.0, 1.0);
        if target >= self.value {
            self.value = target;
        } else {
            let k = (-dt_ms.max(0.0) / Self::RELEASE_MS).exp();
            self.value = target + (self.value - target) * k;
        }
        self.value
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rms_basics() {
        assert_eq!(rms(&[]), 0.0);
        assert_eq!(rms(&[0.0, 0.0]), 0.0);
        assert!((rms(&[0.5, -0.5, 0.5, -0.5]) - 0.5).abs() < 1e-6);
    }

    #[test]
    fn meter_mapping() {
        assert_eq!(to_meter(0.0), 0.0);
        assert_eq!(to_meter(0.0001), 0.0); // -80 dB
        assert!((to_meter(1.0) - 1.0).abs() < 1e-6);
        assert!(to_meter(std::f32::consts::FRAC_1_SQRT_2) > 0.94);
        assert!(to_meter(0.01) > to_meter(0.001)); // monotonic
        assert_eq!(to_meter(f32::NAN), 0.0);
    }

    #[test]
    fn attack_is_instant_release_is_gradual() {
        let mut m = LevelMeter::new();
        assert_eq!(m.update(0.8, 10.0), 0.8);
        let a = m.update(0.0, 100.0);
        let b = m.update(0.0, 100.0);
        assert!(a < 0.8 && a > 0.0);
        assert!(b < a && b > 0.0);
        for _ in 0..100 {
            m.update(0.0, 100.0);
        }
        assert!(m.value() < 0.001);
    }
}
