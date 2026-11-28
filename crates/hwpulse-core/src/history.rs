// SPDX-License-Identifier: GPL-3.0-or-later

//! Fixed-size in-memory history of numeric samples.

/// A timestamped numeric sample.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Sample {
    /// Milliseconds since the Unix epoch.
    pub timestamp_ms: u64,
    /// Value in the metric's unit.
    pub value: f64,
}

/// Ring buffer that keeps the most recent samples of one metric.
///
/// Memory is allocated once, whole, with the first sample: a metric nobody
/// reads, or one whose values are text, takes none. After that pushing
/// never allocates. History lives only in RAM so HwPulse never writes to
/// the SSD on its own.
#[derive(Debug, Clone)]
pub struct History {
    samples: Vec<Sample>,
    capacity: usize,
    /// Index where the next sample is written once the buffer is full.
    next: usize,
}

impl History {
    /// Creates an empty history holding at most `capacity` samples
    /// (at least one).
    pub fn new(capacity: usize) -> Self {
        let capacity = capacity.max(1);
        Self {
            samples: Vec::new(),
            capacity,
            next: 0,
        }
    }

    /// Appends a sample, dropping the oldest one when full.
    pub fn push(&mut self, sample: Sample) {
        if self.samples.capacity() == 0 {
            self.samples.reserve_exact(self.capacity);
        }
        if self.samples.len() < self.capacity {
            self.samples.push(sample);
        } else {
            self.samples[self.next] = sample;
            self.next = (self.next + 1) % self.capacity;
        }
    }

    /// Number of stored samples.
    pub fn len(&self) -> usize {
        self.samples.len()
    }

    /// Whether no sample has been stored yet.
    pub fn is_empty(&self) -> bool {
        self.samples.is_empty()
    }

    /// Iterates samples from oldest to newest.
    pub fn iter(&self) -> impl Iterator<Item = &Sample> {
        let (newer, older) = self.samples.split_at(self.next);
        older.iter().chain(newer.iter())
    }

    /// Samples taken at or after `since_ms`, oldest first.
    pub fn since(&self, since_ms: u64) -> impl Iterator<Item = &Sample> {
        self.iter().filter(move |s| s.timestamp_ms >= since_ms)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(t: u64) -> Sample {
        Sample {
            timestamp_ms: t,
            value: t as f64,
        }
    }

    #[test]
    fn keeps_order_before_wrapping() {
        let mut history = History::new(3);
        history.push(sample(1));
        history.push(sample(2));
        let times: Vec<u64> = history.iter().map(|s| s.timestamp_ms).collect();
        assert_eq!(times, [1, 2]);
    }

    #[test]
    fn memory_comes_with_the_first_sample_and_only_then() {
        let mut history = History::new(600);
        assert_eq!(
            history.samples.capacity(),
            0,
            "nothing for an unread metric"
        );
        history.push(sample(1));
        let capacity = history.samples.capacity();
        assert!(capacity >= 600);
        for t in 2..=1000 {
            history.push(sample(t));
        }
        assert_eq!(
            history.samples.capacity(),
            capacity,
            "pushing never allocates"
        );
    }

    #[test]
    fn drops_oldest_when_full() {
        let mut history = History::new(3);
        for t in 1..=5 {
            history.push(sample(t));
        }
        let times: Vec<u64> = history.iter().map(|s| s.timestamp_ms).collect();
        assert_eq!(times, [3, 4, 5]);
        assert_eq!(history.len(), 3);
    }

    #[test]
    fn filters_by_time() {
        let mut history = History::new(10);
        for t in 1..=5 {
            history.push(sample(t * 1000));
        }
        let times: Vec<u64> = history.since(3000).map(|s| s.timestamp_ms).collect();
        assert_eq!(times, [3000, 4000, 5000]);
    }
}
