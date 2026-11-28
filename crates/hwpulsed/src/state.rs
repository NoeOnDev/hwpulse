// SPDX-License-Identifier: GPL-3.0-or-later

//! Metric registry, subscriptions and the scheduling decisions.
//!
//! Everything here is synchronous and free of D-Bus, so the scheduling rules
//! (who is read when) are unit-tested with fake providers.

use std::collections::{BTreeMap, HashMap};
use std::time::{Duration, Instant};

use hwpulse_core::{History, MetricDescriptor, MetricId, Sample, Tier, Value};
use hwpulse_providers::{Provider, Readings};

/// Samples kept per numeric metric (10 minutes at one per second).
pub(crate) const HISTORY_CAPACITY: usize = 600;

/// Reads and emissions due within this window are done in the same wake-up,
/// so the daemon wakes once per cycle instead of once per source.
const COALESCE: Duration = Duration::from_millis(50);

/// Fastest and slowest interval a client may ask for.
const MIN_INTERVAL: Duration = Duration::from_millis(250);
const MAX_INTERVAL: Duration = Duration::from_secs(60);

/// How much longer every interval is while saving battery.
pub(crate) const BATTERY_SLOWDOWN: u32 = 2;

/// `interval` stretched by `slowdown`, never beyond [`MAX_INTERVAL`] unless
/// it already was (internal subscriptions).
fn scaled(interval: Duration, slowdown: u32) -> Duration {
    (interval * slowdown).min(interval.max(MAX_INTERVAL))
}

/// Cost statistics of one provider.
#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct ReadStats {
    pub(crate) reads: u64,
    pub(crate) total: Duration,
    pub(crate) max: Duration,
    pub(crate) errors: u64,
}

struct Slot {
    provider: Box<dyn Provider>,
    /// Position in `State::entries` of each of the provider's metrics;
    /// `None` for one whose id another metric already uses.
    index: Vec<Option<usize>>,
    wanted: Vec<bool>,
    /// Effective read interval; `None` when nothing is subscribed.
    interval: Option<Duration>,
    next_due: Option<Instant>,
    last_read: Option<Instant>,
    readings: Readings,
    stats: ReadStats,
}

struct Entry {
    descriptor: MetricDescriptor,
    slot: usize,
    local: usize,
    last: Option<(u64, Value)>,
    history: History,
}

/// One client subscription.
#[derive(Debug, Clone)]
pub(crate) struct Subscription {
    pub(crate) owner: String,
    pub(crate) metrics: Vec<MetricId>,
    pub(crate) interval: Duration,
    next_due: Instant,
    /// `false` for the daemon's own subscriptions (alerts): their metrics
    /// are read, but no `Sample` signal is sent.
    emit: bool,
}

/// Values to send to one subscriber.
#[derive(Debug)]
pub(crate) struct Emission {
    pub(crate) owner: String,
    pub(crate) subscription: u32,
    pub(crate) timestamp_ms: u64,
    pub(crate) values: Vec<(MetricId, Value)>,
}

/// Errors returned to D-Bus clients.
#[derive(Debug, thiserror::Error)]
pub(crate) enum RequestError {
    #[error("no valid metric id in the request")]
    NoMetrics,
    #[error("unknown subscription {0}")]
    UnknownSubscription(u32),
    #[error("unknown metric {0}")]
    UnknownMetric(String),
}

/// The daemon's whole mutable state.
pub(crate) struct State {
    slots: Vec<Slot>,
    entries: Vec<Entry>,
    by_id: HashMap<MetricId, usize>,
    subscriptions: BTreeMap<u32, Subscription>,
    next_subscription: u32,
    /// Subscriptions or the registry changed: recompute what to read.
    dirty: bool,
    /// Every interval is multiplied by this (1, or [`BATTERY_SLOWDOWN`]).
    slowdown: u32,
}

impl State {
    pub(crate) fn new(providers: Vec<Box<dyn Provider>>) -> Self {
        let slots = providers
            .into_iter()
            .map(|provider| Slot {
                provider,
                index: Vec::new(),
                wanted: Vec::new(),
                interval: None,
                next_due: None,
                last_read: None,
                readings: Readings::default(),
                stats: ReadStats::default(),
            })
            .collect();
        let mut state = Self {
            slots,
            entries: Vec::new(),
            by_id: HashMap::new(),
            subscriptions: BTreeMap::new(),
            next_subscription: 1,
            dirty: true,
            slowdown: 1,
        };
        state.refresh();
        state.rebuild();
        state
    }

    /// Lets providers pick up hot-plugged devices. Returns `true` when the
    /// set of metrics changed.
    pub(crate) fn refresh(&mut self) -> bool {
        let mut changed = false;
        for slot in &mut self.slots {
            changed |= slot.provider.refresh();
        }
        if changed {
            self.rebuild();
        }
        changed
    }

    /// Rebuilds the metric index, keeping last values and history by id.
    fn rebuild(&mut self) {
        let mut old: HashMap<MetricId, Entry> = self
            .entries
            .drain(..)
            .map(|e| (e.descriptor.id.clone(), e))
            .collect();
        self.by_id.clear();
        for (slot_index, slot) in self.slots.iter_mut().enumerate() {
            let metrics = slot.provider.metrics();
            slot.wanted = vec![false; metrics.len()];
            slot.index = vec![None; metrics.len()];
            for (local, descriptor) in metrics.iter().enumerate() {
                if self.by_id.contains_key(&descriptor.id) {
                    tracing::warn!(id = %descriptor.id, "duplicate metric id; keeping the first");
                    continue;
                }
                slot.index[local] = Some(self.entries.len());
                let (last, history) = match old.remove(&descriptor.id) {
                    Some(entry) => (entry.last, entry.history),
                    None => (None, History::new(HISTORY_CAPACITY)),
                };
                self.by_id.insert(descriptor.id.clone(), self.entries.len());
                self.entries.push(Entry {
                    descriptor: descriptor.clone(),
                    slot: slot_index,
                    local,
                    last,
                    history,
                });
            }
        }
        self.dirty = true;
    }

    /// Whether every provider finished its initial discovery.
    pub(crate) fn ready(&self) -> bool {
        self.slots.iter().all(|s| s.provider.is_ready())
    }

    pub(crate) fn descriptors(&self) -> impl Iterator<Item = &MetricDescriptor> {
        self.entries.iter().map(|e| &e.descriptor)
    }

    pub(crate) fn provider_stats(
        &self,
    ) -> impl Iterator<Item = (&'static str, Tier, usize, ReadStats)> {
        self.slots.iter().map(|s| {
            (
                s.provider.name(),
                s.provider.tier(),
                s.provider.metrics().len(),
                s.stats,
            )
        })
    }

    pub(crate) fn subscribe(
        &mut self,
        owner: &str,
        ids: &[String],
        interval_ms: u32,
        now: Instant,
    ) -> Result<u32, RequestError> {
        // Unknown but valid ids are accepted: a peripheral may come back.
        let metrics: Vec<MetricId> = ids.iter().filter_map(|id| MetricId::new(id).ok()).collect();
        if metrics.is_empty() {
            return Err(RequestError::NoMetrics);
        }
        let interval =
            Duration::from_millis(u64::from(interval_ms)).clamp(MIN_INTERVAL, MAX_INTERVAL);
        let id = self.next_subscription;
        self.next_subscription = self.next_subscription.wrapping_add(1).max(1);
        self.subscriptions.insert(
            id,
            Subscription {
                owner: owner.to_owned(),
                metrics,
                interval,
                next_due: now,
                emit: true,
            },
        );
        self.dirty = true;
        Ok(id)
    }

    /// Replaces the daemon's own subscription named `owner` (not a bus
    /// name, so it never matches a departing client). Empty `metrics`
    /// removes it.
    pub(crate) fn set_internal(
        &mut self,
        owner: &str,
        metrics: Vec<MetricId>,
        interval_ms: u32,
        now: Instant,
    ) {
        self.subscriptions.retain(|_, s| s.owner != owner);
        if !metrics.is_empty() {
            let id = self.next_subscription;
            self.next_subscription = self.next_subscription.wrapping_add(1).max(1);
            self.subscriptions.insert(
                id,
                Subscription {
                    owner: owner.to_owned(),
                    metrics,
                    interval: Duration::from_millis(u64::from(interval_ms))
                        .clamp(MIN_INTERVAL, MAX_INTERVAL),
                    next_due: now,
                    emit: false,
                },
            );
        }
        self.dirty = true;
    }

    /// Stretches every read and emission interval by `slowdown` (1 for
    /// normal operation). Slower intervals apply from each source's next
    /// read; faster ones as soon as the shorter interval has elapsed.
    pub(crate) fn set_slowdown(&mut self, slowdown: u32) {
        let slowdown = slowdown.max(1);
        if self.slowdown != slowdown {
            self.slowdown = slowdown;
            self.dirty = true;
        }
    }

    /// Last value of a metric and when it was read (wall clock, ms).
    pub(crate) fn latest(&self, id: &MetricId) -> Option<(u64, Value)> {
        let entry = &self.entries[*self.by_id.get(id)?];
        entry.last.clone()
    }

    pub(crate) fn unsubscribe(&mut self, owner: &str, id: u32) -> Result<(), RequestError> {
        match self.subscriptions.get(&id) {
            Some(s) if s.owner == owner => {
                self.subscriptions.remove(&id);
                self.dirty = true;
                Ok(())
            }
            _ => Err(RequestError::UnknownSubscription(id)),
        }
    }

    /// Drops every subscription of a client that left the bus.
    pub(crate) fn remove_owner(&mut self, owner: &str) -> usize {
        let before = self.subscriptions.len();
        self.subscriptions.retain(|_, s| s.owner != owner);
        let removed = before - self.subscriptions.len();
        if removed > 0 {
            self.dirty = true;
        }
        removed
    }

    /// Recomputes what each provider must read, and how often.
    fn plan(&mut self, now: Instant) {
        for slot in &mut self.slots {
            slot.wanted.fill(false);
            slot.interval = None;
        }
        for subscription in self.subscriptions.values() {
            let interval = scaled(subscription.interval, self.slowdown);
            for id in &subscription.metrics {
                let Some(&index) = self.by_id.get(id) else {
                    continue;
                };
                let entry = &self.entries[index];
                let slot = &mut self.slots[entry.slot];
                slot.wanted[entry.local] = true;
                slot.interval = Some(slot.interval.map_or(interval, |i| i.min(interval)));
            }
        }
        for slot in &mut self.slots {
            match slot.interval {
                Some(interval) => {
                    // Subscribers cannot go below the tier's minimum.
                    let interval = interval.max(slot.provider.tier().min_interval());
                    slot.interval = Some(interval);
                    slot.next_due = Some(match (slot.next_due, slot.last_read) {
                        // A deadline set for a slower subscriber must not
                        // hold back a faster one that has just arrived.
                        (Some(due), Some(read)) => due.min((read + interval).max(now)),
                        (Some(due), None) => due,
                        (None, _) => now,
                    });
                }
                None => {
                    if slot.next_due.take().is_some() {
                        slot.provider.release();
                    }
                }
            }
        }
        self.dirty = false;
    }

    /// Performs every read and emission due at `now` and returns them with
    /// the next instant something will be due (`None`: nothing to do until
    /// a client subscribes).
    pub(crate) fn tick(&mut self, now: Instant, wall_ms: u64) -> (Vec<Emission>, Option<Instant>) {
        if self.dirty {
            self.plan(now);
        }
        let horizon = now + COALESCE;
        for slot_index in 0..self.slots.len() {
            let slot = &self.slots[slot_index];
            if let (Some(due), Some(interval)) = (slot.next_due, slot.interval)
                && due <= horizon
            {
                self.read_slot(slot_index, now, wall_ms);
                self.slots[slot_index].next_due = Some(now + interval);
            }
        }

        let mut emissions = Vec::new();
        let slowdown = self.slowdown;
        for (&id, subscription) in &mut self.subscriptions {
            if !subscription.emit || subscription.next_due > horizon {
                continue;
            }
            let values = subscription
                .metrics
                .iter()
                .filter_map(|metric| {
                    let entry = &self.entries[*self.by_id.get(metric)?];
                    entry
                        .last
                        .as_ref()
                        .map(|(_, v)| (metric.clone(), v.clone()))
                })
                .collect();
            emissions.push(Emission {
                owner: subscription.owner.clone(),
                subscription: id,
                timestamp_ms: wall_ms,
                values,
            });
            let interval = scaled(subscription.interval, slowdown);
            subscription.next_due += interval;
            if subscription.next_due <= now {
                subscription.next_due = now + interval;
            }
        }

        let next = self
            .slots
            .iter()
            .filter_map(|s| s.next_due)
            .chain(
                self.subscriptions
                    .values()
                    .filter(|s| s.emit)
                    .map(|s| s.next_due),
            )
            .min();
        (emissions, next)
    }

    fn read_slot(&mut self, slot_index: usize, now: Instant, wall_ms: u64) {
        let slot = &mut self.slots[slot_index];
        slot.readings.clear();
        let started = Instant::now();
        let result = slot.provider.read(&slot.wanted, &mut slot.readings);
        let cost = started.elapsed();
        slot.stats.reads += 1;
        slot.stats.total += cost;
        slot.stats.max = slot.stats.max.max(cost);
        slot.last_read = Some(now);
        if let Err(error) = result {
            slot.stats.errors += 1;
            if slot.stats.errors == 1 {
                tracing::warn!(provider = slot.provider.name(), %error, "read failed");
            } else {
                tracing::debug!(provider = slot.provider.name(), %error, "read failed");
            }
        }
        for (local, value) in slot.readings.iter() {
            let Some(entry) = slot
                .index
                .get(*local)
                .copied()
                .flatten()
                .and_then(|index| self.entries.get_mut(index))
            else {
                continue;
            };
            if let Some(number) = value.as_number() {
                entry.history.push(Sample {
                    timestamp_ms: wall_ms,
                    value: number,
                });
            }
            entry.last = Some((wall_ms, value.clone()));
        }
    }

    /// Latest values of `ids`, reading their providers now if they were not
    /// read within their tier's minimum interval.
    pub(crate) fn snapshot(
        &mut self,
        ids: &[String],
        now: Instant,
        wall_ms: u64,
    ) -> Vec<(MetricId, Value)> {
        let requested: Vec<usize> = ids
            .iter()
            .filter_map(|id| MetricId::new(id).ok())
            .filter_map(|id| self.by_id.get(&id).copied())
            .collect();
        let mut stale_slots: Vec<usize> = requested
            .iter()
            .map(|&i| self.entries[i].slot)
            .filter(|&s| {
                let slot = &self.slots[s];
                slot.last_read
                    .is_none_or(|t| now.duration_since(t) >= slot.provider.tier().min_interval())
            })
            .collect();
        stale_slots.sort_unstable();
        stale_slots.dedup();
        for slot_index in stale_slots {
            // Read the subscribed metrics plus the requested ones.
            let saved = self.slots[slot_index].wanted.clone();
            for &i in &requested {
                if self.entries[i].slot == slot_index {
                    let local = self.entries[i].local;
                    self.slots[slot_index].wanted[local] = true;
                }
            }
            self.read_slot(slot_index, now, wall_ms);
            self.slots[slot_index].wanted = saved;
            // A one-off read must not keep expensive resources (NVML) loaded.
            if self.slots[slot_index].interval.is_none() {
                self.slots[slot_index].provider.release();
            }
        }
        requested
            .into_iter()
            .filter_map(|i| {
                let entry = &self.entries[i];
                entry
                    .last
                    .as_ref()
                    .map(|(_, v)| (entry.descriptor.id.clone(), v.clone()))
            })
            .collect()
    }

    pub(crate) fn history(
        &self,
        id: &str,
        seconds: u32,
        wall_ms: u64,
    ) -> Result<Vec<(u64, f64)>, RequestError> {
        let entry = MetricId::new(id)
            .ok()
            .and_then(|id| self.by_id.get(&id))
            .map(|&i| &self.entries[i])
            .ok_or_else(|| RequestError::UnknownMetric(id.to_owned()))?;
        let since = wall_ms.saturating_sub(u64::from(seconds) * 1000);
        Ok(entry
            .history
            .since(since)
            .map(|s| (s.timestamp_ms, s.value))
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use hwpulse_core::{Category, Unit};
    use hwpulse_providers::ProviderError;

    use super::*;

    /// A provider that counts reads and returns a fixed value.
    struct Fake {
        tier: Tier,
        metrics: Vec<MetricDescriptor>,
        reads: Arc<Mutex<Vec<Vec<bool>>>>,
        releases: Arc<Mutex<u32>>,
    }

    impl Fake {
        fn new(prefix: &str, tier: Tier, count: usize) -> (Self, Arc<Mutex<Vec<Vec<bool>>>>) {
            let reads = Arc::new(Mutex::new(Vec::new()));
            let metrics = (0..count)
                .map(|i| MetricDescriptor {
                    id: MetricId::new(&format!("{prefix}.m{i}")).unwrap(),
                    label: String::new(),
                    unit: Unit::Count,
                    category: Category::Cpu,
                    tier,
                })
                .collect();
            (
                Self {
                    tier,
                    metrics,
                    reads: Arc::clone(&reads),
                    releases: Arc::new(Mutex::new(0)),
                },
                reads,
            )
        }
    }

    impl Provider for Fake {
        fn name(&self) -> &'static str {
            "fake"
        }
        fn tier(&self) -> Tier {
            self.tier
        }
        fn metrics(&self) -> &[MetricDescriptor] {
            &self.metrics
        }
        fn release(&mut self) {
            *self.releases.lock().unwrap() += 1;
        }
        fn read(&mut self, wanted: &[bool], out: &mut Readings) -> Result<(), ProviderError> {
            self.reads.lock().unwrap().push(wanted.to_vec());
            for (i, w) in wanted.iter().enumerate() {
                if *w {
                    out.number(i, 42.0);
                }
            }
            Ok(())
        }
    }

    fn ids(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn nothing_is_read_without_subscribers() {
        let (fake, reads) = Fake::new("a", Tier::Bar, 2);
        let mut state = State::new(vec![Box::new(fake)]);
        let (emissions, next) = state.tick(Instant::now(), 0);
        assert!(emissions.is_empty());
        assert!(next.is_none(), "an idle daemon must not schedule wake-ups");
        assert!(reads.lock().unwrap().is_empty());
    }

    #[test]
    fn reads_only_subscribed_metrics_and_emits_to_owner() {
        let (fake, reads) = Fake::new("a", Tier::Bar, 3);
        let mut state = State::new(vec![Box::new(fake)]);
        let now = Instant::now();
        let id = state.subscribe(":1.5", &ids(&["a.m1"]), 1000, now).unwrap();
        let (emissions, next) = state.tick(now, 1);
        assert_eq!(reads.lock().unwrap().as_slice(), [vec![false, true, false]]);
        assert_eq!(emissions.len(), 1);
        assert_eq!(emissions[0].owner, ":1.5");
        assert_eq!(emissions[0].subscription, id);
        assert_eq!(
            emissions[0].values,
            [(MetricId::new("a.m1").unwrap(), Value::Number(42.0))]
        );
        assert_eq!(next, Some(now + Duration::from_secs(1)));
    }

    #[test]
    fn internal_subscriptions_read_without_emitting() {
        let (fake, reads) = Fake::new("a", Tier::Bar, 2);
        let mut state = State::new(vec![Box::new(fake)]);
        let now = Instant::now();
        let metric = MetricId::new("a.m1").unwrap();
        state.set_internal("@alerts", vec![metric.clone()], 10_000, now);
        let (emissions, next) = state.tick(now, 7);
        assert!(emissions.is_empty());
        assert_eq!(reads.lock().unwrap().as_slice(), [vec![false, true]]);
        assert_eq!(state.latest(&metric), Some((7, Value::Number(42.0))));
        // The next wake-up is the provider's read, not an emission.
        assert_eq!(next, Some(now + Duration::from_secs(10)));
        // Replacing it with nothing stops the reads.
        state.set_internal("@alerts", Vec::new(), 10_000, now);
        let (_, next) = state.tick(now, 8);
        assert!(next.is_none());
    }

    #[test]
    fn battery_slowdown_stretches_reads_and_emissions() {
        let (fake, reads) = Fake::new("a", Tier::Fast, 1);
        let mut state = State::new(vec![Box::new(fake)]);
        let start = Instant::now();
        state
            .subscribe(":1.5", &ids(&["a.m0"]), 1000, start)
            .unwrap();
        state.set_slowdown(BATTERY_SLOWDOWN);
        let mut emitted = 0;
        let mut now = start;
        for _ in 0..40 {
            // 10 s of 250 ms ticks.
            emitted += state.tick(now, 0).0.len();
            now += Duration::from_millis(250);
        }
        assert_eq!(reads.lock().unwrap().len(), 5, "one read every 2 s");
        assert_eq!(emitted, 5, "one sample every 2 s");

        // Back on mains power: one read per second again.
        state.set_slowdown(1);
        let before = reads.lock().unwrap().len();
        for _ in 0..40 {
            state.tick(now, 0);
            now += Duration::from_millis(250);
        }
        let reads_after = reads.lock().unwrap().len() - before;
        assert!(
            (9..=11).contains(&reads_after),
            "back to 1 s: {reads_after}"
        );
    }

    #[test]
    fn tier_minimum_wins_over_faster_subscriptions() {
        let (fake, reads) = Fake::new("slow", Tier::Slow, 1);
        let mut state = State::new(vec![Box::new(fake)]);
        let start = Instant::now();
        state
            .subscribe(":1.5", &ids(&["slow.m0"]), 250, start)
            .unwrap();
        let mut now = start;
        for _ in 0..40 {
            // 10 s of 250 ms ticks.
            state.tick(now, 0);
            now += Duration::from_millis(250);
        }
        assert_eq!(
            reads.lock().unwrap().len(),
            1,
            "slow tier is read at most every 10 s"
        );
    }

    #[test]
    fn leaving_the_bus_stops_reads() {
        let (fake, reads) = Fake::new("a", Tier::Bar, 1);
        let mut state = State::new(vec![Box::new(fake)]);
        let now = Instant::now();
        state.subscribe(":1.9", &ids(&["a.m0"]), 1000, now).unwrap();
        state.tick(now, 0);
        assert_eq!(state.remove_owner(":1.9"), 1);
        let (_, next) = state.tick(now + Duration::from_secs(1), 0);
        assert!(next.is_none());
        assert_eq!(reads.lock().unwrap().len(), 1);
    }

    #[test]
    fn provider_is_released_when_its_last_subscriber_leaves() {
        let (fake, _) = Fake::new("a", Tier::Bar, 1);
        let releases = Arc::clone(&fake.releases);
        let mut state = State::new(vec![Box::new(fake)]);
        let now = Instant::now();
        let id = state.subscribe(":1.1", &ids(&["a.m0"]), 1000, now).unwrap();
        state.tick(now, 0);
        assert_eq!(*releases.lock().unwrap(), 0);
        state.unsubscribe(":1.1", id).unwrap();
        state.tick(now, 0);
        assert_eq!(*releases.lock().unwrap(), 1);
    }

    #[test]
    fn one_off_snapshot_releases_unsubscribed_provider() {
        let (fake, _) = Fake::new("a", Tier::Bar, 1);
        let releases = Arc::clone(&fake.releases);
        let mut state = State::new(vec![Box::new(fake)]);
        state.snapshot(&ids(&["a.m0"]), Instant::now(), 0);
        assert_eq!(*releases.lock().unwrap(), 1);
    }

    #[test]
    fn only_the_owner_can_unsubscribe() {
        let (fake, _) = Fake::new("a", Tier::Bar, 1);
        let mut state = State::new(vec![Box::new(fake)]);
        let id = state
            .subscribe(":1.1", &ids(&["a.m0"]), 1000, Instant::now())
            .unwrap();
        assert!(state.unsubscribe(":1.2", id).is_err());
        assert!(state.unsubscribe(":1.1", id).is_ok());
    }

    #[test]
    fn snapshot_reads_stale_metrics_once() {
        let (fake, reads) = Fake::new("a", Tier::Bar, 2);
        let mut state = State::new(vec![Box::new(fake)]);
        let now = Instant::now();
        let values = state.snapshot(&ids(&["a.m0", "a.unknown"]), now, 5);
        assert_eq!(
            values,
            [(MetricId::new("a.m0").unwrap(), Value::Number(42.0))]
        );
        state.snapshot(&ids(&["a.m0"]), now, 5);
        assert_eq!(reads.lock().unwrap().len(), 1, "a fresh value is reused");
        assert_eq!(state.history("a.m0", 60, 5).unwrap(), [(5, 42.0)]);
    }

    #[test]
    fn invalid_requests_are_rejected() {
        let (fake, _) = Fake::new("a", Tier::Bar, 1);
        let mut state = State::new(vec![Box::new(fake)]);
        assert!(
            state
                .subscribe(":1.1", &ids(&["Not Valid"]), 1000, Instant::now())
                .is_err()
        );
        assert!(state.history("a.nope", 10, 0).is_err());
    }

    #[test]
    fn faster_subscriber_is_not_held_by_a_slower_deadline() {
        let (fake, reads) = Fake::new("a", Tier::Fast, 1);
        let mut state = State::new(vec![Box::new(fake)]);
        let start = Instant::now();
        state
            .subscribe(":1.5", &ids(&["a.m0"]), 60_000, start)
            .unwrap();
        state.tick(start, 0);
        assert_eq!(reads.lock().unwrap().len(), 1);

        // Two seconds later a client wants the same metric every 250 ms:
        // the provider is read at once, then at the faster pace.
        let now = start + Duration::from_secs(2);
        state.subscribe(":1.6", &ids(&["a.m0"]), 250, now).unwrap();
        let (_, next) = state.tick(now, 2000);
        assert_eq!(reads.lock().unwrap().len(), 2);
        assert_eq!(next, Some(now + Duration::from_millis(250)));
    }

    #[test]
    fn faster_subscriber_respects_the_time_since_the_last_read() {
        let (fake, reads) = Fake::new("a", Tier::Fast, 1);
        let mut state = State::new(vec![Box::new(fake)]);
        let start = Instant::now();
        state
            .subscribe(":1.5", &ids(&["a.m0"]), 60_000, start)
            .unwrap();
        state.tick(start, 0);

        // Read 100 ms ago: a 1 s subscriber gets its first read 900 ms
        // later, not a second read right away.
        let now = start + Duration::from_millis(100);
        state.subscribe(":1.6", &ids(&["a.m0"]), 1000, now).unwrap();
        state.tick(now, 100);
        assert_eq!(reads.lock().unwrap().len(), 1);
        state.tick(start + Duration::from_secs(1), 1000);
        assert_eq!(reads.lock().unwrap().len(), 2);
    }

    /// A provider whose values are the metric positions, to tell them apart.
    struct Positions(Vec<MetricDescriptor>);

    impl Provider for Positions {
        fn name(&self) -> &'static str {
            "positions"
        }
        fn tier(&self) -> Tier {
            Tier::Bar
        }
        fn metrics(&self) -> &[MetricDescriptor] {
            &self.0
        }
        fn read(&mut self, wanted: &[bool], out: &mut Readings) -> Result<(), ProviderError> {
            for (i, w) in wanted.iter().enumerate() {
                if *w {
                    out.number(i, i as f64);
                }
            }
            Ok(())
        }
    }

    #[test]
    fn duplicate_id_does_not_shift_the_following_metrics() {
        let descriptor = |id: &str| MetricDescriptor {
            id: MetricId::new(id).unwrap(),
            label: String::new(),
            unit: Unit::Count,
            category: Category::Cpu,
            tier: Tier::Bar,
        };
        let provider = Positions(vec![
            descriptor("a.m0"),
            descriptor("a.m0"),
            descriptor("a.m1"),
            descriptor("a.m2"),
        ]);
        let mut state = State::new(vec![Box::new(provider)]);
        assert_eq!(state.descriptors().count(), 3);
        let now = Instant::now();
        state
            .subscribe(":1.5", &ids(&["a.m0", "a.m1", "a.m2"]), 1000, now)
            .unwrap();
        state.tick(now, 1);
        let latest = |id: &str| state.latest(&MetricId::new(id).unwrap());
        assert_eq!(latest("a.m0"), Some((1, Value::Number(0.0))));
        assert_eq!(latest("a.m1"), Some((1, Value::Number(2.0))));
        assert_eq!(latest("a.m2"), Some((1, Value::Number(3.0))));
    }
}
