// SPDX-License-Identifier: GPL-3.0-or-later

//! Metric registry, subscriptions and the scheduling decisions.
//!
//! Everything here is synchronous and free of D-Bus, so the scheduling rules
//! (who is read when) are unit-tested with fake providers.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::time::{Duration, Instant};

use hwpulse_core::{History, MetricDescriptor, MetricId, Sample, Tier, Value};
use hwpulse_i18n::{tr, trf};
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

/// How long a provider nobody reads keeps its expensive resources (NVML)
/// before releasing them: a page switch or a snapshot followed by a
/// subscription would otherwise unload and reload them at once.
const RELEASE_GRACE: Duration = Duration::from_secs(5);

/// Recently departed clients remembered, to refuse a subscription that
/// arrives after its client left (unique bus names are never reused).
const DEPARTED_MEMORY: usize = 64;

/// Most subscriptions one client may hold. The app and the panel use a
/// few; more is a client subscribing in a loop, and each subscription
/// costs work every cycle.
const MAX_SUBSCRIPTIONS_PER_CLIENT: usize = 32;

/// Most metric ids one request may name: more than any machine offers.
const MAX_METRICS_PER_REQUEST: usize = 1024;

/// Consecutive reads over (or well under) its budget before a provider is
/// read one tier slower (or back at its pace).
const DEMOTE_AFTER: u8 = 5;

/// Longest a read of a tier should take; a provider that keeps going over
/// is read half as often (performance rule 11).
fn read_budget(tier: Tier) -> Duration {
    match tier {
        Tier::Fast => Duration::from_millis(2),
        Tier::Bar | Tier::Event => Duration::from_millis(5),
        Tier::Medium => Duration::from_millis(10),
        Tier::Slow => Duration::from_millis(50),
    }
}

/// The first instant after `after` on the grid of `interval` that starts
/// at `epoch`. Every deadline sits on one shared grid, so a 1 s and a
/// 500 ms subscriber wake the daemon together instead of each at its own
/// phase.
fn next_on_grid(epoch: Instant, after: Instant, interval: Duration) -> Instant {
    let step = interval.as_nanos().max(1);
    let steps = after.saturating_duration_since(epoch).as_nanos() / step + 1;
    u64::try_from(steps * step)
        .ok()
        .and_then(|nanos| epoch.checked_add(Duration::from_nanos(nanos)))
        .unwrap_or(after + interval)
}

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
    /// When to release the provider if still nobody reads it.
    release_at: Option<Instant>,
    /// Consecutive reads over the tier's budget, and well under it.
    slow_reads: u8,
    quick_reads: u8,
    /// Read one tier slower for being too slow.
    demoted: bool,
    /// Reads done, to tell which values the last one produced.
    reads_done: u64,
}

struct Entry {
    descriptor: MetricDescriptor,
    slot: usize,
    local: usize,
    last: Option<(u64, Value)>,
    /// The slot's read that produced `last`: a value the latest read did
    /// not produce (a sleeping GPU is not asked) is not current.
    read: u64,
    /// When `last` was read, in ms of the monotonic clock since the
    /// scheduler started (for the alerts, immune to clock changes).
    read_ms: u64,
    history: History,
}

/// One client subscription.
#[derive(Debug, Clone)]
pub(crate) struct Subscription {
    pub(crate) owner: String,
    pub(crate) metrics: Vec<MetricId>,
    pub(crate) interval: Duration,
    /// How often it is really sent: never faster than its metrics are read
    /// (a page of slow metrics asked every 0.5 s gets them every 10 s).
    effective: Duration,
    next_due: Instant,
    /// `false` for the daemon's own subscriptions (alerts): their metrics
    /// are read, but no `Sample` signal is sent.
    emit: bool,
}

/// Values to send to one subscriber, borrowed from the state while its
/// signal is built: nothing is copied on the way out (PLAN rule 8).
pub(crate) struct Emission<'a> {
    pub(crate) owner: &'a str,
    pub(crate) subscription: u32,
    pub(crate) timestamp_ms: u64,
    pub(crate) values: Current<'a>,
}

/// The values of a subscription's metrics that the latest read of their
/// provider produced. A value it did not give again (a sleeping GPU is not
/// asked) is not current, and sending it would draw it as live.
#[derive(Clone, Copy)]
pub(crate) struct Current<'a> {
    metrics: &'a [MetricId],
    entries: &'a [Entry],
    by_id: &'a HashMap<MetricId, usize>,
    slots: &'a [Slot],
}

impl<'a> Current<'a> {
    pub(crate) fn iter(self) -> impl Iterator<Item = (&'a MetricId, &'a Value)> {
        self.metrics.iter().filter_map(move |metric| {
            let entry = &self.entries[*self.by_id.get(metric)?];
            if entry.read != self.slots[entry.slot].reads_done {
                return None;
            }
            entry.last.as_ref().map(|(_, value)| (metric, value))
        })
    }
}

/// Errors returned to D-Bus clients, which show them: their text is in the
/// user's language.
#[derive(Debug, thiserror::Error)]
pub(crate) enum RequestError {
    #[error("{}", tr("no valid metric id in the request"))]
    NoMetrics,
    #[error("{}", trf("unknown subscription {}", &[.0]))]
    UnknownSubscription(u32),
    #[error("{}", trf("unknown metric {}", &[.0]))]
    UnknownMetric(String),
    #[error("{}", tr("the client left the bus"))]
    ClientGone,
    #[error("{}", trf("more than {} metric ids in one request", &[&MAX_METRICS_PER_REQUEST]))]
    TooManyMetrics,
    #[error("{}", trf("more than {} subscriptions for one client", &[&MAX_SUBSCRIPTIONS_PER_CLIENT]))]
    TooManySubscriptions,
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
    /// The screen is locked or blanked: clients' subscriptions are held
    /// (the daemon's own, for alerts, go on).
    locked: bool,
    /// Clients that left the bus lately, most recent last.
    departed: VecDeque<String>,
    /// Start of the grid every deadline sits on.
    epoch: Option<Instant>,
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
                release_at: None,
                slow_reads: 0,
                quick_reads: 0,
                demoted: false,
                reads_done: 0,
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
            locked: false,
            departed: VecDeque::new(),
            epoch: None,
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
                let (last, read, read_ms, history) = match old.remove(&descriptor.id) {
                    Some(entry) => (entry.last, entry.read, entry.read_ms, entry.history),
                    None => (None, 0, 0, History::new(HISTORY_CAPACITY)),
                };
                self.by_id.insert(descriptor.id.clone(), self.entries.len());
                self.entries.push(Entry {
                    descriptor: descriptor.clone(),
                    slot: slot_index,
                    local,
                    last,
                    read,
                    read_ms,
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
        if ids.len() > MAX_METRICS_PER_REQUEST {
            return Err(RequestError::TooManyMetrics);
        }
        // Unknown but valid ids are accepted: a peripheral may come back.
        let metrics: Vec<MetricId> = ids.iter().filter_map(|id| MetricId::new(id).ok()).collect();
        if metrics.is_empty() {
            return Err(RequestError::NoMetrics);
        }
        // The call and the client's departure are handled concurrently:
        // a client that left before its subscription was recorded must
        // not leave it behind, read for nobody until the daemon restarts.
        if self.departed.iter().any(|gone| gone == owner) {
            return Err(RequestError::ClientGone);
        }
        let held = self
            .subscriptions
            .values()
            .filter(|s| s.owner == owner)
            .count();
        if held >= MAX_SUBSCRIPTIONS_PER_CLIENT {
            return Err(RequestError::TooManySubscriptions);
        }
        let interval =
            Duration::from_millis(u64::from(interval_ms)).clamp(MIN_INTERVAL, MAX_INTERVAL);
        let id = self.next_subscription;
        self.next_subscription = self.next_subscription.wrapping_add(1).max(1);
        self.epoch.get_or_insert(now);
        self.subscriptions.insert(
            id,
            Subscription {
                owner: owner.to_owned(),
                metrics,
                interval,
                effective: interval,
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
            let interval =
                Duration::from_millis(u64::from(interval_ms)).clamp(MIN_INTERVAL, MAX_INTERVAL);
            self.epoch.get_or_insert(now);
            self.subscriptions.insert(
                id,
                Subscription {
                    owner: owner.to_owned(),
                    metrics,
                    interval,
                    effective: interval,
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

    /// Holds clients' subscriptions while the screen is locked or blanked:
    /// nobody sees them. The alert rules keep being read.
    pub(crate) fn set_locked(&mut self, locked: bool) {
        if self.locked != locked {
            self.locked = locked;
            self.dirty = true;
        }
    }

    pub(crate) fn is_locked(&self) -> bool {
        self.locked
    }

    /// Last value of a metric and when it was read, in ms of the monotonic
    /// clock since the scheduler started.
    pub(crate) fn latest(&self, id: &MetricId) -> Option<(u64, Value)> {
        let entry = &self.entries[*self.by_id.get(id)?];
        entry
            .last
            .as_ref()
            .map(|(_, value)| (entry.read_ms, value.clone()))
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
        if self.departed.len() == DEPARTED_MEMORY {
            self.departed.pop_front();
        }
        self.departed.push_back(owner.to_owned());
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
        let held = |s: &Subscription| s.emit && self.locked;
        for subscription in self.subscriptions.values().filter(|s| !held(s)) {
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
                    // Subscribers cannot go below the tier's minimum, and a
                    // provider too slow for its tier is read half as often.
                    let mut interval = interval.max(slot.provider.tier().min_interval());
                    if slot.demoted {
                        interval *= 2;
                    }
                    slot.interval = Some(interval);
                    slot.release_at = None;
                    slot.next_due = Some(match (slot.next_due, slot.last_read) {
                        // A deadline set for a slower subscriber must not
                        // hold back a faster one that has just arrived.
                        (Some(due), Some(read)) => due.min((read + interval).max(now)),
                        (Some(due), None) => due,
                        // Read moments ago (a snapshot just before the
                        // subscription): not again right away.
                        (None, Some(read)) => (read + interval).max(now),
                        (None, None) => now,
                    });
                }
                None => {
                    if slot.next_due.take().is_some() {
                        slot.release_at = Some(now + RELEASE_GRACE);
                    }
                }
            }
        }
        // A subscription is sent no faster than the fastest of its metrics
        // is read: more often would repeat the same values.
        for subscription in self.subscriptions.values_mut() {
            let own = scaled(subscription.interval, self.slowdown);
            let fastest = subscription
                .metrics
                .iter()
                .filter_map(|id| self.by_id.get(id))
                .filter_map(|&index| self.slots[self.entries[index].slot].interval)
                .min();
            subscription.effective = fastest.map_or(own, |read| own.max(read));
        }
        self.dirty = false;
    }

    /// Performs every read due at `now`, hands every emission due to `emit`
    /// and returns the next instant something will be due (`None`: nothing
    /// to do until a client subscribes).
    pub(crate) fn tick(
        &mut self,
        now: Instant,
        wall_ms: u64,
        mut emit: impl FnMut(Emission<'_>),
    ) -> Option<Instant> {
        if self.dirty {
            self.plan(now);
        }
        let epoch = *self.epoch.get_or_insert(now);
        let horizon = now + COALESCE;
        for slot_index in 0..self.slots.len() {
            let slot = &mut self.slots[slot_index];
            if slot.interval.is_none() && slot.release_at.is_some_and(|at| at <= horizon) {
                slot.release_at = None;
                slot.provider.release();
            }
            if let (Some(due), Some(interval)) = (slot.next_due, slot.interval)
                && due <= horizon
            {
                self.read_slot(slot_index, now, wall_ms);
                self.slots[slot_index].next_due = Some(next_on_grid(epoch, due.max(now), interval));
            }
        }

        let locked = self.locked;
        for (&id, subscription) in &mut self.subscriptions {
            if !subscription.emit || locked || subscription.next_due > horizon {
                continue;
            }
            let values = Current {
                metrics: &subscription.metrics,
                entries: &self.entries,
                by_id: &self.by_id,
                slots: &self.slots,
            };
            // Nothing to say (a disconnected peripheral): no signal.
            if values.iter().next().is_some() {
                emit(Emission {
                    owner: &subscription.owner,
                    subscription: id,
                    timestamp_ms: wall_ms,
                    values,
                });
            }
            subscription.next_due = next_on_grid(
                epoch,
                subscription.next_due.max(now),
                subscription.effective,
            );
        }

        self.slots
            .iter()
            .filter_map(|s| s.next_due.or(s.release_at))
            .chain(
                self.subscriptions
                    .values()
                    .filter(|s| s.emit && !locked)
                    .map(|s| s.next_due),
            )
            .min()
    }

    fn read_slot(&mut self, slot_index: usize, now: Instant, wall_ms: u64) {
        let epoch = *self.epoch.get_or_insert(now);
        let read_ms =
            u64::try_from(now.saturating_duration_since(epoch).as_millis()).unwrap_or(u64::MAX);
        let slot = &mut self.slots[slot_index];
        slot.reads_done += 1;
        let read = slot.reads_done;
        slot.readings.clear();
        let started = Instant::now();
        let result = slot.provider.read(&slot.wanted, &mut slot.readings);
        let cost = started.elapsed();
        slot.stats.reads += 1;
        slot.stats.total += cost;
        slot.stats.max = slot.stats.max.max(cost);
        slot.last_read = Some(now);
        let budget = read_budget(slot.provider.tier());
        if cost > budget {
            slot.slow_reads = slot.slow_reads.saturating_add(1);
            slot.quick_reads = 0;
        } else if cost <= budget / 2 {
            slot.quick_reads = slot.quick_reads.saturating_add(1);
            slot.slow_reads = 0;
        } else {
            slot.slow_reads = 0;
            slot.quick_reads = 0;
        }
        if slot.demoted != (slot.slow_reads >= DEMOTE_AFTER)
            && (slot.slow_reads >= DEMOTE_AFTER || slot.quick_reads >= DEMOTE_AFTER)
        {
            slot.demoted = !slot.demoted;
            tracing::info!(
                provider = slot.provider.name(),
                demoted = slot.demoted,
                cost_us = cost.as_micros(),
                "provider read pace changed for its cost"
            );
            self.dirty = true;
        }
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
            entry.read = read;
            entry.read_ms = read_ms;
        }
    }

    /// Current values of `ids`, reading their providers now if they were not
    /// read within their tier's minimum interval. A metric its provider no
    /// longer gives is left out.
    pub(crate) fn snapshot(
        &mut self,
        ids: &[String],
        now: Instant,
        wall_ms: u64,
    ) -> Vec<(MetricId, Value)> {
        let requested: Vec<usize> = ids
            .iter()
            .take(MAX_METRICS_PER_REQUEST)
            .filter_map(|id| MetricId::new(id).ok())
            .filter_map(|id| self.by_id.get(&id).copied())
            .collect();
        // Read again if the last read is old, or did not include one of the
        // metrics asked for (the panel's read of the CPU has no threads).
        let mut stale_slots: Vec<usize> = requested
            .iter()
            .filter(|&&i| {
                let entry = &self.entries[i];
                let slot = &self.slots[entry.slot];
                entry.read != slot.reads_done
                    || slot.last_read.is_none_or(|t| {
                        now.duration_since(t) >= slot.provider.tier().min_interval()
                    })
            })
            .map(|&i| self.entries[i].slot)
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
            // A one-off read must not keep expensive resources (NVML)
            // loaded, but a subscription often follows: release later.
            let slot = &mut self.slots[slot_index];
            if slot.interval.is_none() && slot.release_at.is_none() {
                slot.release_at = Some(now + RELEASE_GRACE);
            }
        }
        // Only what the latest read of each provider gave: a value it did
        // not give again (a GPU that fell asleep) is not the current one.
        requested
            .into_iter()
            .filter_map(|i| {
                let entry = &self.entries[i];
                if entry.read != self.slots[entry.slot].reads_done {
                    return None;
                }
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

    /// An emission copied out of the state, for assertions.
    #[derive(Debug)]
    struct Sent {
        owner: String,
        subscription: u32,
        values: Vec<(MetricId, Value)>,
    }

    impl State {
        fn collect_tick(&mut self, now: Instant, wall_ms: u64) -> (Vec<Sent>, Option<Instant>) {
            let mut sent = Vec::new();
            let next = self.tick(now, wall_ms, |emission| {
                sent.push(Sent {
                    owner: emission.owner.to_owned(),
                    subscription: emission.subscription,
                    values: emission
                        .values
                        .iter()
                        .map(|(id, value)| (id.clone(), value.clone()))
                        .collect(),
                });
            });
            (sent, next)
        }
    }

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
        let (emissions, next) = state.collect_tick(Instant::now(), 0);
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
        let (emissions, next) = state.collect_tick(now, 1);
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
    fn sample_signal_is_what_clients_decode() {
        // What the interface's declared signal (and the clients) use.
        type Declared = (u32, u64, HashMap<String, zbus::OwnedVariant>);
        let (fake, _) = Fake::new("a", Tier::Bar, 3);
        let mut state = State::new(vec![Box::new(fake)]);
        let now = Instant::now();
        let id = state
            .subscribe(":1.5", &ids(&["a.m0", "a.m2"]), 1000, now)
            .unwrap();
        let mut messages = Vec::new();
        state.tick(now, 1234, |emission| {
            messages.push(crate::service::sample_message(&emission).unwrap());
        });
        let [message] = messages.as_slice() else {
            panic!("one sample expected, got {}", messages.len());
        };
        let header = message.header();
        assert_eq!(header.member().unwrap().as_str(), "Sample");
        assert_eq!(header.destination().unwrap().as_str(), ":1.5");
        let body = message.body();
        assert_eq!(body.signature(), <Declared as zbus::Type>::SIGNATURE);
        let (subscription, timestamp_ms, values): Declared = body.deserialize().unwrap();
        assert_eq!((subscription, timestamp_ms), (id, 1234));
        assert_eq!(values.len(), 2);
        for metric in ["a.m0", "a.m2"] {
            assert_eq!(
                hwpulse_proto::value_from_variant(&values[metric]),
                Some(Value::Number(42.0))
            );
        }
    }

    #[test]
    fn internal_subscriptions_read_without_emitting() {
        let (fake, reads) = Fake::new("a", Tier::Bar, 2);
        let mut state = State::new(vec![Box::new(fake)]);
        let now = Instant::now();
        let metric = MetricId::new("a.m1").unwrap();
        state.set_internal("@alerts", vec![metric.clone()], 10_000, now);
        let (emissions, next) = state.collect_tick(now, 7);
        assert!(emissions.is_empty());
        assert_eq!(reads.lock().unwrap().as_slice(), [vec![false, true]]);
        // Read at the scheduler's start: 0 ms on its monotonic clock.
        assert_eq!(state.latest(&metric), Some((0, Value::Number(42.0))));
        // The next wake-up is the provider's read, not an emission.
        assert_eq!(next, Some(now + Duration::from_secs(10)));
        // Replacing it with nothing stops the reads; the provider is
        // released a little later, then nothing is due at all.
        state.set_internal("@alerts", Vec::new(), 10_000, now);
        let (_, next) = state.collect_tick(now, 8);
        assert_eq!(next, Some(now + RELEASE_GRACE));
        let (_, next) = state.collect_tick(now + RELEASE_GRACE, 9);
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
            emitted += state.collect_tick(now, 0).0.len();
            now += Duration::from_millis(250);
        }
        assert_eq!(reads.lock().unwrap().len(), 5, "one read every 2 s");
        assert_eq!(emitted, 5, "one sample every 2 s");

        // Back on mains power: one read per second again.
        state.set_slowdown(1);
        let before = reads.lock().unwrap().len();
        for _ in 0..40 {
            state.collect_tick(now, 0);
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
            state.collect_tick(now, 0);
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
        state.collect_tick(now, 0);
        assert_eq!(state.remove_owner(":1.9"), 1);
        let later = now + Duration::from_secs(1);
        let (_, next) = state.collect_tick(later, 0);
        assert_eq!(next, Some(later + RELEASE_GRACE), "only the release is due");
        assert_eq!(reads.lock().unwrap().len(), 1);
    }

    #[test]
    fn provider_is_released_when_its_last_subscriber_leaves() {
        let (fake, _) = Fake::new("a", Tier::Bar, 1);
        let releases = Arc::clone(&fake.releases);
        let mut state = State::new(vec![Box::new(fake)]);
        let now = Instant::now();
        let id = state.subscribe(":1.1", &ids(&["a.m0"]), 1000, now).unwrap();
        state.collect_tick(now, 0);
        assert_eq!(*releases.lock().unwrap(), 0);
        state.unsubscribe(":1.1", id).unwrap();
        // Not at once: a page switch subscribes again moments later.
        state.collect_tick(now, 0);
        assert_eq!(*releases.lock().unwrap(), 0);
        state.collect_tick(now + RELEASE_GRACE, 0);
        assert_eq!(*releases.lock().unwrap(), 1);
    }

    #[test]
    fn resubscribing_within_the_grace_keeps_the_provider() {
        let (fake, _) = Fake::new("a", Tier::Bar, 1);
        let releases = Arc::clone(&fake.releases);
        let mut state = State::new(vec![Box::new(fake)]);
        let now = Instant::now();
        let id = state.subscribe(":1.1", &ids(&["a.m0"]), 1000, now).unwrap();
        state.collect_tick(now, 0);
        state.unsubscribe(":1.1", id).unwrap();
        state.collect_tick(now, 0);
        let soon = now + Duration::from_secs(1);
        state
            .subscribe(":1.1", &ids(&["a.m0"]), 1000, soon)
            .unwrap();
        state.collect_tick(soon, 0);
        state.collect_tick(now + RELEASE_GRACE, 0);
        assert_eq!(*releases.lock().unwrap(), 0);
    }

    #[test]
    fn one_off_snapshot_releases_unsubscribed_provider() {
        let (fake, _) = Fake::new("a", Tier::Bar, 1);
        let releases = Arc::clone(&fake.releases);
        let mut state = State::new(vec![Box::new(fake)]);
        let now = Instant::now();
        state.snapshot(&ids(&["a.m0"]), now, 0);
        assert_eq!(*releases.lock().unwrap(), 0);
        let (_, next) = state.collect_tick(now, 0);
        assert_eq!(next, Some(now + RELEASE_GRACE));
        state.collect_tick(now + RELEASE_GRACE, 0);
        assert_eq!(*releases.lock().unwrap(), 1);
    }

    #[test]
    fn snapshot_then_subscribe_reads_once() {
        let (fake, reads) = Fake::new("a", Tier::Bar, 1);
        let mut state = State::new(vec![Box::new(fake)]);
        let now = Instant::now();
        state.snapshot(&ids(&["a.m0"]), now, 0);
        state.subscribe(":1.1", &ids(&["a.m0"]), 1000, now).unwrap();
        // The first sample goes out at once with the snapshot's value…
        let (emissions, _) = state.collect_tick(now, 0);
        assert_eq!(emissions.len(), 1);
        assert_eq!(reads.lock().unwrap().len(), 1, "no second read");
        // …and the next read comes one interval after the snapshot.
        state.collect_tick(now + Duration::from_secs(1), 1000);
        assert_eq!(reads.lock().unwrap().len(), 2);
    }

    /// A provider that gives a value only while `awake`.
    struct Sleepy {
        metrics: Vec<MetricDescriptor>,
        awake: Arc<Mutex<bool>>,
    }

    impl Provider for Sleepy {
        fn name(&self) -> &'static str {
            "sleepy"
        }
        fn tier(&self) -> Tier {
            Tier::Bar
        }
        fn metrics(&self) -> &[MetricDescriptor] {
            &self.metrics
        }
        fn read(&mut self, _: &[bool], out: &mut Readings) -> Result<(), ProviderError> {
            if *self.awake.lock().unwrap() {
                out.number(0, 60.0);
            }
            Ok(())
        }
    }

    #[test]
    fn a_value_not_read_again_is_not_sent_as_current() {
        let (fake, _) = Fake::new("gpu", Tier::Bar, 1);
        let awake = Arc::new(Mutex::new(true));
        let sleepy = Sleepy {
            metrics: fake.metrics.clone(),
            awake: Arc::clone(&awake),
        };
        let mut state = State::new(vec![Box::new(sleepy)]);
        let now = Instant::now();
        state
            .subscribe(":1.1", &ids(&["gpu.m0"]), 1000, now)
            .unwrap();
        assert_eq!(state.collect_tick(now, 0).0.len(), 1);
        // The GPU fell asleep: it is not asked, so its last temperature is
        // not current and no sample goes out.
        *awake.lock().unwrap() = false;
        let later = now + Duration::from_secs(1);
        assert!(state.collect_tick(later, 1000).0.is_empty());
        // Its last value is still there for whoever asks for it.
        assert!(state.latest(&MetricId::new("gpu.m0").unwrap()).is_some());
        // But a snapshot is of the current values: a page opened now must
        // not show the temperature of before as live.
        let much_later = later + Duration::from_secs(5);
        assert_eq!(state.snapshot(&ids(&["gpu.m0"]), much_later, 6000).len(), 0);
        *awake.lock().unwrap() = true;
        let awake_again = much_later + Duration::from_secs(5);
        assert_eq!(
            state.snapshot(&ids(&["gpu.m0"]), awake_again, 11_000).len(),
            1
        );
    }

    #[test]
    fn locked_screen_holds_clients_but_not_alerts() {
        let (fake, reads) = Fake::new("a", Tier::Bar, 2);
        let mut state = State::new(vec![Box::new(fake)]);
        let now = Instant::now();
        state.subscribe(":1.5", &ids(&["a.m0"]), 1000, now).unwrap();
        state.set_internal("@alerts", vec![MetricId::new("a.m1").unwrap()], 10_000, now);
        state.set_locked(true);
        let (emissions, next) = state.collect_tick(now, 0);
        assert!(emissions.is_empty());
        assert_eq!(reads.lock().unwrap().as_slice(), [vec![false, true]]);
        assert_eq!(next, Some(now + Duration::from_secs(10)), "alerts only");
        state.set_locked(false);
        let later = now + Duration::from_secs(3);
        let (emissions, _) = state.collect_tick(later, 3000);
        assert_eq!(emissions.len(), 1, "back as soon as it unlocks");
    }

    #[test]
    fn a_client_cannot_pile_up_subscriptions_or_ids() {
        let (fake, _) = Fake::new("a", Tier::Bar, 1);
        let mut state = State::new(vec![Box::new(fake)]);
        let now = Instant::now();
        for _ in 0..MAX_SUBSCRIPTIONS_PER_CLIENT {
            state.subscribe(":1.7", &ids(&["a.m0"]), 1000, now).unwrap();
        }
        assert!(matches!(
            state.subscribe(":1.7", &ids(&["a.m0"]), 1000, now),
            Err(RequestError::TooManySubscriptions)
        ));
        // Another client is not affected, and a freed place can be used.
        assert!(state.subscribe(":1.8", &ids(&["a.m0"]), 1000, now).is_ok());
        state.unsubscribe(":1.7", 1).unwrap();
        assert!(state.subscribe(":1.7", &ids(&["a.m0"]), 1000, now).is_ok());
        let many = vec!["a.m0".to_owned(); MAX_METRICS_PER_REQUEST + 1];
        assert!(matches!(
            state.subscribe(":1.8", &many, 1000, now),
            Err(RequestError::TooManyMetrics)
        ));
    }

    #[test]
    fn a_client_that_left_cannot_subscribe_afterwards() {
        let (fake, reads) = Fake::new("a", Tier::Bar, 1);
        let mut state = State::new(vec![Box::new(fake)]);
        let now = Instant::now();
        // Its departure was handled before its Subscribe call.
        assert_eq!(state.remove_owner(":1.42"), 0);
        assert!(matches!(
            state.subscribe(":1.42", &ids(&["a.m0"]), 1000, now),
            Err(RequestError::ClientGone)
        ));
        let (_, next) = state.collect_tick(now, 0);
        assert!(next.is_none());
        assert!(reads.lock().unwrap().is_empty());
    }

    #[test]
    fn subscribers_share_one_grid() {
        let (fake, _) = Fake::new("a", Tier::Fast, 1);
        let mut state = State::new(vec![Box::new(fake)]);
        let start = Instant::now();
        state
            .subscribe(":1.1", &ids(&["a.m0"]), 1000, start)
            .unwrap();
        state.collect_tick(start, 0);
        // A second client 400 ms later: its next sample lands on the same
        // second as the first client's, not 400 ms after it.
        let later = start + Duration::from_millis(400);
        state
            .subscribe(":1.2", &ids(&["a.m0"]), 1000, later)
            .unwrap();
        let (emissions, next) = state.collect_tick(later, 400);
        assert_eq!(emissions.len(), 1);
        assert_eq!(next, Some(start + Duration::from_secs(1)));
        let (emissions, _) = state.collect_tick(start + Duration::from_secs(1), 1000);
        assert_eq!(emissions.len(), 2, "both in one wake-up");
    }

    #[test]
    fn samples_are_no_faster_than_their_metrics() {
        let (fake, _) = Fake::new("slow", Tier::Slow, 1);
        let mut state = State::new(vec![Box::new(fake)]);
        let start = Instant::now();
        state
            .subscribe(":1.5", &ids(&["slow.m0"]), 500, start)
            .unwrap();
        let mut emitted = 0;
        let mut now = start;
        for _ in 0..40 {
            // 10 s of 250 ms ticks.
            emitted += state.collect_tick(now, 0).0.len();
            now += Duration::from_millis(250);
        }
        assert_eq!(emitted, 1, "every 10 s, not 20 identical samples");
    }

    /// A provider whose every read takes `cost`.
    struct Slow {
        metrics: Vec<MetricDescriptor>,
        cost: Arc<Mutex<Duration>>,
        reads: Arc<Mutex<u32>>,
    }

    impl Provider for Slow {
        fn name(&self) -> &'static str {
            "slow"
        }
        fn tier(&self) -> Tier {
            Tier::Fast
        }
        fn metrics(&self) -> &[MetricDescriptor] {
            &self.metrics
        }
        fn read(&mut self, _: &[bool], out: &mut Readings) -> Result<(), ProviderError> {
            std::thread::sleep(*self.cost.lock().unwrap());
            *self.reads.lock().unwrap() += 1;
            out.number(0, 1.0);
            Ok(())
        }
    }

    #[test]
    fn a_provider_too_slow_for_its_tier_is_read_half_as_often() {
        let (fake, _) = Fake::new("x", Tier::Fast, 1);
        let cost = Arc::new(Mutex::new(Duration::from_millis(3)));
        let reads = Arc::new(Mutex::new(0));
        let slow = Slow {
            metrics: fake.metrics.clone(),
            cost: Arc::clone(&cost),
            reads: Arc::clone(&reads),
        };
        let mut state = State::new(vec![Box::new(slow)]);
        let mut now = Instant::now();
        state.subscribe(":1.1", &ids(&["x.m0"]), 250, now).unwrap();
        let quarter = Duration::from_millis(250);
        // Reads in `ticks` ticks of 250 ms.
        let mut run = |ticks: u32| {
            let before = *reads.lock().unwrap();
            for _ in 0..ticks {
                state.collect_tick(now, 0);
                now += quarter;
            }
            *reads.lock().unwrap() - before
        };
        // Over its 2 ms budget: after five reads at its pace (and the one
        // already planned), half as many.
        assert_eq!(run(u32::from(DEMOTE_AFTER)), u32::from(DEMOTE_AFTER));
        run(2);
        assert_eq!(run(8), 4);
        // Quick again: back to its pace after five quick reads.
        *cost.lock().unwrap() = Duration::ZERO;
        run(12);
        assert_eq!(run(8), 8);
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
    fn snapshot_reads_metrics_the_last_read_left_out() {
        let (fake, reads) = Fake::new("a", Tier::Bar, 2);
        let mut state = State::new(vec![Box::new(fake)]);
        let now = Instant::now();
        // Something reads only the first metric.
        state.subscribe(":1.1", &ids(&["a.m0"]), 1000, now).unwrap();
        state.collect_tick(now, 0);
        // Moments later a snapshot asks for the second: it is read too.
        let values = state.snapshot(&ids(&["a.m1"]), now, 0);
        assert_eq!(values.len(), 1);
        assert_eq!(reads.lock().unwrap().len(), 2);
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
        state.collect_tick(start, 0);
        assert_eq!(reads.lock().unwrap().len(), 1);

        // Two seconds later a client wants the same metric every 250 ms:
        // the provider is read at once, then at the faster pace.
        let now = start + Duration::from_secs(2);
        state.subscribe(":1.6", &ids(&["a.m0"]), 250, now).unwrap();
        let (_, next) = state.collect_tick(now, 2000);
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
        state.collect_tick(start, 0);

        // Read 100 ms ago: a 1 s subscriber gets its first read 900 ms
        // later, not a second read right away.
        let now = start + Duration::from_millis(100);
        state.subscribe(":1.6", &ids(&["a.m0"]), 1000, now).unwrap();
        state.collect_tick(now, 100);
        assert_eq!(reads.lock().unwrap().len(), 1);
        state.collect_tick(start + Duration::from_secs(1), 1000);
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
        state.collect_tick(now, 1);
        let latest = |id: &str| state.latest(&MetricId::new(id).unwrap());
        assert_eq!(latest("a.m0"), Some((0, Value::Number(0.0))));
        assert_eq!(latest("a.m1"), Some((0, Value::Number(2.0))));
        assert_eq!(latest("a.m2"), Some((0, Value::Number(3.0))));
    }
}
