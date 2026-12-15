//! Client-side `ChunkBatchSizeCalculator` pacing.

use std::time::{Duration, Instant};

/// Measures batches on the thread applying their start and finish packets.
pub struct BatchSize {
    nanos_per_chunk: f64,
    old_samples_weight: u32,
    started: Instant,
}

impl Default for BatchSize {
    fn default() -> Self {
        Self {
            nanos_per_chunk: 2_000_000.0,
            old_samples_weight: 1,
            started: Instant::now(),
        }
    }
}

impl BatchSize {
    pub fn start(&mut self) {
        self.started = Instant::now();
    }

    pub fn finished(&mut self, size: i32) {
        self.record(size, self.started.elapsed());
    }

    fn record(&mut self, size: i32, elapsed: Duration) {
        if size > 0 {
            let per_chunk = elapsed.as_nanos() as f64 / f64::from(size);
            let clamped = per_chunk.clamp(self.nanos_per_chunk / 3.0, self.nanos_per_chunk * 3.0);
            let weight = f64::from(self.old_samples_weight);
            self.nanos_per_chunk = (self.nanos_per_chunk * weight + clamped) / (weight + 1.0);
            self.old_samples_weight = (self.old_samples_weight + 1).min(49);
        }
    }

    pub fn desired_chunks_per_tick(&self) -> f32 {
        (7_000_000.0 / self.nanos_per_chunk) as f32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn batch_samples_are_smoothed_and_outliers_clamped() {
        let mut batch = BatchSize::default();
        assert_eq!(batch.desired_chunks_per_tick(), 3.5);
        batch.record(1, Duration::from_millis(100));
        assert_eq!(batch.nanos_per_chunk, 4_000_000.0);
        batch.record(2, Duration::from_millis(4));
        assert!((batch.nanos_per_chunk - 10_000_000.0 / 3.0).abs() < 0.001);
        let before = batch.nanos_per_chunk;
        batch.record(0, Duration::from_secs(1));
        batch.record(-1, Duration::from_secs(1));
        assert_eq!(batch.nanos_per_chunk, before);
    }

    #[test]
    fn sample_weight_is_bounded() {
        let mut batch = BatchSize::default();
        for _ in 0..100 {
            batch.record(1, Duration::ZERO);
        }
        assert_eq!(batch.old_samples_weight, 49);
    }
}
