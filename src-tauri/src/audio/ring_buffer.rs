//! Fixed-capacity rolling buffer of 16 kHz mono i16 samples. Lives in memory only.

pub struct RingBuffer {
    data: Vec<i16>,
    write: usize,
    len: usize,
}

impl RingBuffer {
    pub fn new(capacity: usize) -> Self {
        Self {
            data: vec![0; capacity.max(1)],
            write: 0,
            len: 0,
        }
    }

    #[allow(dead_code)] // used from Phase 4 (Listen snapshot)
    pub fn capacity(&self) -> usize {
        self.data.len()
    }

    #[allow(dead_code)] // used from Phase 4 (Listen snapshot)
    pub fn len(&self) -> usize {
        self.len
    }

    #[allow(dead_code)] // used from Phase 4 (Listen snapshot)
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Appends samples, overwriting the oldest ones when full.
    pub fn push(&mut self, samples: &[i16]) {
        let cap = self.data.len();
        let samples = if samples.len() > cap {
            &samples[samples.len() - cap..]
        } else {
            samples
        };
        for &s in samples {
            self.data[self.write] = s;
            self.write = (self.write + 1) % cap;
        }
        self.len = (self.len + samples.len()).min(cap);
    }

    /// Appends `n` samples of silence.
    pub fn push_silence(&mut self, n: usize) {
        let cap = self.data.len();
        let n = n.min(cap);
        for _ in 0..n {
            self.data[self.write] = 0;
            self.write = (self.write + 1) % cap;
        }
        self.len = (self.len + n).min(cap);
    }

    #[allow(dead_code)] // used from Phase 4 (Listen snapshot)
    /// A copy of the contents, oldest sample first.
    pub fn snapshot(&self) -> Vec<i16> {
        let cap = self.data.len();
        let start = (self.write + cap - self.len) % cap;
        (0..self.len)
            .map(|i| self.data[(start + i) % cap])
            .collect()
    }

    pub fn seconds(&self, rate: u32) -> f32 {
        self.len as f32 / rate as f32
    }

    #[allow(dead_code)] // used from Phase 4 (Listen snapshot)
    pub fn clear(&mut self) {
        self.write = 0;
        self.len = 0;
        self.data.iter_mut().for_each(|s| *s = 0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn starts_empty() {
        let rb = RingBuffer::new(8);
        assert!(rb.is_empty());
        assert_eq!(rb.len(), 0);
        assert!(rb.snapshot().is_empty());
        assert_eq!(rb.capacity(), 8);
    }

    #[test]
    fn under_full_snapshot_is_in_order() {
        let mut rb = RingBuffer::new(8);
        rb.push(&[1, 2, 3]);
        assert_eq!(rb.snapshot(), vec![1, 2, 3]);
        assert_eq!(rb.len(), 3);
    }

    #[test]
    fn wraps_and_keeps_newest() {
        let mut rb = RingBuffer::new(4);
        rb.push(&[1, 2, 3]);
        rb.push(&[4, 5, 6]);
        assert_eq!(rb.snapshot(), vec![3, 4, 5, 6]);
        assert_eq!(rb.len(), 4);
    }

    #[test]
    fn push_larger_than_capacity_keeps_last_samples() {
        let mut rb = RingBuffer::new(3);
        rb.push(&[1, 2, 3, 4, 5, 6, 7]);
        assert_eq!(rb.snapshot(), vec![5, 6, 7]);
    }

    #[test]
    fn silence_is_appended_in_order() {
        let mut rb = RingBuffer::new(6);
        rb.push(&[9, 9]);
        rb.push_silence(2);
        rb.push(&[7]);
        assert_eq!(rb.snapshot(), vec![9, 9, 0, 0, 7]);
    }

    #[test]
    fn silence_larger_than_capacity_is_capped() {
        let mut rb = RingBuffer::new(4);
        rb.push(&[1, 2, 3, 4]);
        rb.push_silence(1_000);
        assert_eq!(rb.snapshot(), vec![0, 0, 0, 0]);
    }

    #[test]
    fn seconds_and_clear() {
        let mut rb = RingBuffer::new(32_000);
        rb.push(&vec![1; 16_000]);
        assert!((rb.seconds(16_000) - 1.0).abs() < 1e-6);
        rb.clear();
        assert!(rb.is_empty());
        assert_eq!(rb.seconds(16_000), 0.0);
        assert!(rb.snapshot().is_empty());
    }

    #[test]
    fn forty_five_seconds_fits() {
        let cap = 45 * 16_000;
        let mut rb = RingBuffer::new(cap);
        for _ in 0..50 {
            rb.push(&vec![1; 16_000]);
        }
        assert_eq!(rb.len(), cap);
        assert!((rb.seconds(16_000) - 45.0).abs() < 1e-3);
    }
}
