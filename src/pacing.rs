use std::time::{Duration, Instant};

/// Allocate output slots from the time between distinct input pictures.
/// Carry fractional slots between pairs (for example, 24 FPS to 60 FPS).
#[derive(Default)]
pub struct TargetPacing {
    remainder: f64,
    pulldown: Pulldown,
}

#[derive(Default)]
struct Pulldown {
    last: Option<(u8, Duration)>,
    alternations: u8,
    locked: bool,
}

impl Pulldown {
    /// With 3:2 pulldown the window after a three-tick picture is two ticks,
    /// and vice versa. Learn the pattern from PTS without waiting for a capture.
    fn next_period(&mut self, observed: Duration, ticks: f64) -> Option<Duration> {
        let tick_count = ticks.round();
        if !(2.0..=3.0).contains(&tick_count) || (ticks - tick_count).abs() > 0.1 {
            *self = Self::default();
            return None;
        }
        let tick_count = tick_count as u8;
        let previous = self.last.replace((tick_count, observed));
        if let Some((last_count, last_period)) = previous
            && last_count != tick_count
        {
            self.alternations = self.alternations.saturating_add(1);
            // Enter at the start of a complete short/long pair. Over the pair
            // the same source time feeds the target's fractional slot counter.
            self.locked |= self.alternations >= 4 && tick_count == 2;
            if self.locked {
                return Some(last_period);
            }
        } else {
            self.alternations = 0;
            self.locked = false;
        }
        None
    }
}

pub struct SlotPlan {
    pub slots: u32,
    pub display_period: Duration,
}

#[derive(Clone, Copy)]
pub enum OutputRate {
    Fixed(u32),
    Target(u32),
}

pub fn can_submit(ready: Instant, due: Instant, output_work: Duration, deadline: Instant) -> bool {
    ready.max(due) + output_work < deadline
}

pub fn inference_deadline(
    start: Instant,
    cutoff: Instant,
    slot: Duration,
    percent: u32,
) -> Instant {
    if percent < 100 {
        cutoff.min(start + slot * percent / 100)
    } else {
        cutoff
    }
}

/// Bound late source processing to this input period. Reserve room to display
/// each remaining picture before the next real input is due.
pub struct RecoveryWindow {
    end: Instant,
    slots: u32,
    gap: Duration,
}

impl RecoveryWindow {
    pub fn new(arrival: Instant, step: Duration, slots: u32, synced_refresh: u32) -> Self {
        let period = step * slots;
        let gap = if synced_refresh > 0 {
            // A rounded-up 24→60 pair has three slots but only two gaps between its
            // three pictures. Both gaps still need a complete display refresh.
            Duration::from_secs_f64(1. / f64::from(synced_refresh))
                .min(period / slots.saturating_sub(1).max(1))
        } else {
            step / 3
        };
        Self {
            end: arrival + period,
            slots,
            gap,
        }
    }

    pub fn latest(&self, slot: u32) -> Instant {
        self.end - self.gap * (self.slots - slot)
    }

    pub fn deadline(&self, slot: u32, when: Instant, start: Instant, budget: Duration) -> Instant {
        // Only the first dispatch may recover time used preparing capture-side effects.
        let begin = if slot == 1 { when.max(start) } else { when };
        (begin + budget).min(self.latest(slot))
    }

    pub fn next(&self, slot: u32, nominal: Instant, presented: Instant) -> Instant {
        nominal.min(self.latest(slot)).max(presented + self.gap)
    }
}

impl TargetPacing {
    /// None starts a fresh pair after a discontinuity. Some(0) deliberately drops a capture above target.
    pub fn plan(
        &mut self,
        rate: OutputRate,
        refresh: u32,
        observed: Duration,
        pair: Duration,
        nominal: Duration,
    ) -> Option<SlotPlan> {
        let ticks = observed.as_secs_f64() / nominal.as_secs_f64();
        // Long holds and dropped originals are discontinuities. Show the new original immediately.
        if !(0.65..=8.25).contains(&ticks)
            || observed > Duration::from_millis(100)
            || pair.abs_diff(observed) > nominal.mul_f64(0.55)
        {
            *self = Self::default();
            return None;
        }
        // Sum the actual source PTS for an FPS target. Rounding a slightly slow
        // two-tick pair to 1/30 s on every capture permanently loses that time.
        let predicted = match rate {
            OutputRate::Target(_) => self.pulldown.next_period(observed, ticks),
            OutputRate::Fixed(_) => None,
        };
        let display_period = predicted.unwrap_or(pair);
        let period = predicted.unwrap_or(observed).as_secs_f64();
        let mut slots = match rate {
            OutputRate::Target(fps) => period * f64::from(fps),
            OutputRate::Fixed(multiplier) => f64::from(multiplier),
        };
        if refresh != 0 {
            slots = slots.min(period * f64::from(refresh));
        }
        // Fixed multipliers stay stable across the 59.94/60 family of clocks.
        if matches!(rate, OutputRate::Fixed(_)) && (slots - slots.round()).abs() < 0.012 {
            slots = slots.round();
        }
        let total = slots.clamp(0.0, 8.0) + self.remainder;
        let count = total.round().clamp(0.0, 8.0);
        self.remainder = total - count;
        let slots = match rate {
            OutputRate::Fixed(multiplier) => (count as u32).clamp(1, multiplier),
            OutputRate::Target(_) => count as u32,
        };
        Some(SlotPlan {
            slots,
            display_period,
        })
    }

    #[cfg(test)]
    fn slots(
        &mut self,
        rate: OutputRate,
        refresh: u32,
        observed: Duration,
        pair: Duration,
        nominal: Duration,
    ) -> Option<u32> {
        self.plan(rate, refresh, observed, pair, nominal)
            .map(|plan| plan.slots)
    }
}

/// Require a continuous run of comfortably on-time generated pairs before
/// trying a more expensive model. A failed promotion extends the quiet period.
#[derive(Default)]
pub struct QualityRecovery {
    healthy_since: Option<Instant>,
    last_pair: Option<Instant>,
    next_probe: Option<Instant>,
    promoted_at: Option<Instant>,
    failures: u32,
}

impl QualityRecovery {
    pub fn interrupt(&mut self) {
        self.healthy_since = None;
        self.last_pair = None;
    }

    pub fn observe(&mut self, now: Instant, comfortable: bool) -> bool {
        if !comfortable
            || self
                .last_pair
                .is_none_or(|last| now.duration_since(last) > Duration::from_millis(220))
        {
            self.healthy_since = None;
        }
        self.last_pair = Some(now);
        if !comfortable || self.next_probe.is_some_and(|when| now < when) {
            return false;
        }
        let since = self.healthy_since.get_or_insert(now);
        now.duration_since(*since) >= Duration::from_secs(18)
    }

    pub fn promoted(&mut self, now: Instant) {
        self.promoted_at = Some(now);
        self.next_probe = Some(now + Duration::from_secs(20));
        self.healthy_since = None;
    }

    pub fn failed(&mut self, now: Instant) {
        self.failures = (self.failures + 1).min(4);
        self.next_probe = Some(now + Duration::from_secs(20 << self.failures));
        self.healthy_since = None;
        self.promoted_at = None;
    }

    pub fn demoted(&mut self, now: Instant) {
        if self
            .promoted_at
            .take()
            .is_some_and(|at| now.duration_since(at) <= Duration::from_secs(90))
        {
            self.failed(now);
        } else {
            self.failures = 0;
            self.next_probe = Some(now + Duration::from_secs(10));
            self.healthy_since = None;
        }
    }
}

/// Track missed interpolation deadlines per source pair. A one-off stall should not reload a model.
#[derive(Default)]
pub struct InferenceBudget {
    pressure: u8,
    empty_pairs: u8,
    costly_misses: u64,
    warm_inference: Option<Duration>,
    temporary_limit: Option<(u32, Instant)>,
}

impl InferenceBudget {
    pub fn limit(&mut self, slots: u32, now: Instant) -> u32 {
        if let Some((limit, until)) = self.temporary_limit {
            if now < until {
                return slots.min(limit);
            }
            self.temporary_limit = None;
        }
        slots
    }

    pub fn current_limit(&self) -> Option<(u32, Instant)> {
        self.temporary_limit
    }

    pub fn completed(&mut self) {
        self.pressure = self.pressure.saturating_sub(1);
        self.costly_misses <<= 1;
    }

    pub fn generated(&mut self) {
        self.empty_pairs = 0;
    }

    pub fn measure_warm(&mut self, cost: Duration) {
        self.warm_inference = Some(self.warm_inference.map_or(cost, |old| (old * 3 + cost) / 4));
    }

    pub fn warm_cost(&self, first_dispatch: Duration) -> Duration {
        self.warm_inference.unwrap_or(first_dispatch)
    }

    pub fn missed_all(&mut self, slots: u32, work: Duration, budget: Duration, now: Instant) {
        // A source effect runs before *any* midpoint. Its per-pair cost can exhaust
        // the first deadline even when dividing it by 3 or 4 makes the slot look cheap.
        if slots <= 2 || work < budget.mul_f32(0.8) {
            self.empty_pairs = 0;
            return;
        }
        self.empty_pairs += 1;
        if self.empty_pairs == 5 {
            let next = self.limit(slots - 1, now);
            self.temporary_limit = Some((next, now + Duration::from_secs(2)));
            self.empty_pairs = 0;
        }
    }

    pub fn overloaded(
        &mut self,
        cost: Duration,
        budget: Duration,
        can_lower_quality: bool,
    ) -> bool {
        // Only react to measured work. A late UI wake or a stale captured frame can miss
        // a deadline even when the GPU has ample headroom.
        if cost < budget.mul_f32(0.8) {
            self.completed();
            return false;
        }
        self.pressure += 1;
        self.costly_misses = (self.costly_misses << 1) | u64::from(can_lower_quality);
        // Four measured expensive misses across 64 pairs can keep a target below
        // rate indefinitely even when every isolated miss is followed by good pairs.
        if self.pressure < 5 && !(can_lower_quality && self.costly_misses.count_ones() >= 4) {
            return false;
        }
        self.pressure = 0;
        self.costly_misses = 0;
        true
    }

    pub fn back_off(&mut self, slots: u32, budget: Duration, cost: Duration, now: Instant) {
        if slots > 2 {
            let affordable = ((budget * slots).as_secs_f64() / cost.as_secs_f64()).floor() as u32;
            self.temporary_limit =
                Some((affordable.clamp(2, slots - 1), now + Duration::from_secs(2)));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use OutputRate::{Fixed, Target};
    fn hz(rate: f64) -> Duration {
        Duration::from_secs_f64(1.0 / rate)
    }

    #[test]
    fn quality_probe_requires_continuous_headroom_and_backs_off_after_a_failed_upgrade() {
        let start = Instant::now();
        let mut recovery = QualityRecovery::default();
        let tick = Duration::from_millis(33);
        for i in 0..540 {
            assert!(!recovery.observe(start + tick * i, true));
        }
        assert!(!recovery.observe(start + tick * 540, false));
        let resumed = start + tick * 541;
        for i in 0..546 {
            assert!(!recovery.observe(resumed + tick * i, true));
        }
        let ready = resumed + tick * 546;
        assert!(recovery.observe(ready, true));
        recovery.promoted(ready);
        recovery.demoted(ready + Duration::from_secs(1));
        for i in 1..1700 {
            assert!(!recovery.observe(ready + tick * i, true));
        }
        for i in 1700..1850 {
            recovery.observe(ready + tick * i, true);
        }
        assert!(recovery.observe(ready + tick * 1850, true));
        assert!(!recovery.observe(ready + Duration::from_secs(200), true));
    }

    #[test]
    fn budget_ignores_late_wakes_and_probes_again_after_overload() {
        let mut budget = InferenceBudget::default();
        let slot = Duration::from_millis(8);
        for _ in 0..20 {
            assert!(!budget.overloaded(Duration::from_millis(1), slot, false));
        }
        for _ in 0..4 {
            assert!(!budget.overloaded(slot * 2, slot, false));
        }
        assert!(budget.overloaded(slot * 2, slot, false));
        let now = Instant::now();
        budget.back_off(4, slot, slot * 2, now);
        assert_eq!(budget.limit(4, now), 2);
        assert_eq!(budget.limit(1, now), 1);
        assert_eq!(budget.limit(4, now + Duration::from_secs(3)), 4);
    }

    #[test]
    fn source_work_that_starves_every_midpoint_probes_a_wider_slot() {
        let now = Instant::now();
        let mut budget = InferenceBudget::default();
        let source = Duration::from_millis(15);
        let step = hz(120.);
        for _ in 0..10 {
            budget.missed_all(4, Duration::from_millis(1), step, now);
        }
        for _ in 0..4 {
            budget.missed_all(4, source, step, now);
        }
        budget.generated();
        for _ in 0..4 {
            budget.missed_all(4, source, step, now);
        }
        assert_eq!(budget.limit(4, now), 4);
        budget.missed_all(4, source, step, now);
        assert_eq!(budget.limit(4, now), 3);
        for _ in 0..5 {
            budget.missed_all(3, source, hz(90.), now);
        }
        assert_eq!(budget.limit(4, now), 2);
        assert_eq!(budget.limit(4, now + Duration::from_secs(3)), 4);
    }

    #[test]
    fn source_effect_recovery_reserves_visible_spacing_and_ends_in_the_input_period() {
        let at = Instant::now();
        let step = Duration::from_millis(16);
        let window = RecoveryWindow::new(at, step, 2, 0);
        let finished = at + Duration::from_millis(26);
        assert!(finished < window.latest(1));
        let original = window.next(2, at + Duration::from_millis(24), finished);
        assert!(original >= finished + step / 3 && original <= at + step * 2);
        let synced = RecoveryWindow::new(at, step, 2, 120);
        assert_eq!(synced.latest(2) - synced.latest(1), hz(120.));
        let fractional = RecoveryWindow::new(at, hz(24.) / 3, 3, 60);
        assert_eq!(fractional.latest(3) - fractional.latest(2), hz(60.));
        assert_eq!(fractional.latest(2) - fractional.latest(1), hz(60.));
        assert!(fractional.latest(1) >= at);
        for slots in 2..=8 {
            let window = RecoveryWindow::new(at, step, slots, 0);
            for i in 1..slots {
                let due = window.next(i + 1, at + Duration::from_secs(1), window.latest(i));
                assert_eq!(due, window.latest(i + 1));
                assert!(due <= at + step * slots && due >= window.latest(i) + step / 3);
            }
        }
    }

    #[test]
    fn late_ready_frames_cannot_consume_the_next_slot_or_original_refresh() {
        let at = Instant::now();
        let step = hz(24.) / 3;
        let window = RecoveryWindow::new(at, step, 3, 60);
        let budget = step;
        let output = Duration::from_millis(2);
        let first = window.deadline(1, at, at + Duration::from_millis(6), budget);
        assert_eq!(first, window.latest(1));
        assert!(can_submit(at + Duration::from_millis(6), at, output, first));
        assert!(!can_submit(first - output, at, output, first));
        assert!(!can_submit(
            first + Duration::from_millis(1),
            at,
            Duration::ZERO,
            first
        ));

        let submitted = first - Duration::from_micros(100);
        let due = window.next(2, at + step, submitted);
        assert_eq!(due - submitted, hz(60.));
        let second = window.deadline(2, due, due, budget);
        assert!(!can_submit(due - output, due, output, second));
        assert!(can_submit(due, due, Duration::from_micros(50), second));
        let last = window.next(3, at + step * 2, due + Duration::from_micros(50));
        assert!(last >= due + Duration::from_micros(50) + hz(60.));
        assert!(last <= at + step * 3);
    }
    #[test]
    fn repeated_frames_native_motion_and_refresh_caps() {
        for (feed, unique, target, count) in [
            (60.0, 30.0, 60, 2),
            (60.0, 30.0, 90, 3),
            (59.94, 29.97, 90, 3),
            (60.0, 30.0, 120, 4),
            (59.94, 29.97, 120, 4),
            (60.0, 60.0, 60, 1),
            (60.0, 60.0, 120, 2),
        ] {
            let mut pacing = TargetPacing::default();
            for _ in 0..90 {
                assert_eq!(
                    pacing.slots(Target(target), 0, hz(unique), hz(unique), hz(feed)),
                    Some(count)
                );
            }
        }
        let mut pacing = TargetPacing::default();
        assert_eq!(
            pacing.slots(Target(120), 0, hz(1.0), hz(1.0), hz(60.0)),
            None
        );
        assert_eq!(
            pacing.slots(Target(120), 0, hz(60.0), hz(30.0), hz(60.0)),
            None
        );
    }
    #[test]
    fn target_follows_elapsed_pts_at_29_8_and_on_two_or_three_capture_ticks() {
        for feed_clock in [60., 59.94] {
            let feed = hz(feed_clock);
            for durations in [
                vec![hz(29.8); 2980],
                [feed * 2, feed * 2, feed * 3, feed * 2].repeat(300),
            ] {
                let mut target = TargetPacing::default();
                let mut fixed = TargetPacing::default();
                let mut elapsed = Duration::ZERO;
                let mut total = 0;
                for pair in durations {
                    let planned = target.slots(Target(90), 120, pair, pair, feed).unwrap();
                    assert!((3..=5).contains(&planned));
                    total += planned;
                    elapsed += pair;
                    assert!((f64::from(total) - elapsed.as_secs_f64() * 90.).abs() <= 0.501);
                    assert_eq!(fixed.slots(Fixed(3), 120, pair, pair, feed), Some(3));
                }
            }
        }
    }

    #[test]
    fn telecine_displays_each_original_before_the_next_picture_and_holds_target() {
        for clock in [60.0, 59.94] {
            let tick = hz(clock);
            for target in [60, 90, 120] {
                let mut pacing = TargetPacing::default();
                let mut elapsed = Duration::ZERO;
                let mut shown = 0;
                for n in 0..244 {
                    let (previous, next) = if n % 2 == 0 {
                        (tick * 2, tick * 3)
                    } else {
                        (tick * 3, tick * 2)
                    };
                    let plan = pacing
                        .plan(Target(target), 0, previous, previous, tick)
                        .unwrap();
                    if n < 4 {
                        assert_eq!(plan.display_period, previous);
                        continue;
                    }
                    assert_eq!(plan.display_period, next);
                    let step = plan.display_period / plan.slots;
                    // The first midpoint can dispatch on arrival. Even with 4 ms of
                    // work, the real anchor clears before the next distinct capture.
                    let last = step * (plan.slots - 1) + Duration::from_millis(4);
                    assert!(last < next);
                    elapsed += next;
                    shown += plan.slots;
                }
                assert!((f64::from(shown) - elapsed.as_secs_f64() * f64::from(target)).abs() < 1.0);
                let repeated = tick * 3;
                assert_eq!(
                    pacing
                        .plan(Target(target), 0, repeated, repeated, tick)
                        .unwrap()
                        .display_period,
                    repeated
                );
                let short = tick * 2;
                assert_eq!(
                    pacing
                        .plan(Target(target), 0, short, short, tick)
                        .unwrap()
                        .display_period,
                    short
                );
            }
            let mut fixed = TargetPacing::default();
            for ticks in [2, 3].repeat(10) {
                let previous = tick * ticks;
                let plan = fixed.plan(Fixed(3), 0, previous, previous, tick).unwrap();
                assert_eq!((plan.slots, plan.display_period), (3, previous));
            }
        }
    }

    #[test]
    fn early_inference_can_finish_within_the_slot_and_respects_a_custom_budget() {
        let start = Instant::now();
        let slot = Duration::from_millis(11);
        let due = start + Duration::from_millis(5);
        let cutoff = due + slot;
        let ready = start + Duration::from_millis(12);
        assert!(ready < inference_deadline(start, cutoff, slot, 100));
        assert!(!can_submit(ready, due, Duration::from_millis(4), cutoff));
        assert!(ready >= inference_deadline(start, cutoff, slot, 75));

        let mut budget = InferenceBudget::default();
        assert_eq!(budget.warm_cost(slot), slot);
        budget.measure_warm(Duration::from_millis(3));
        budget.measure_warm(Duration::from_millis(7));
        assert_eq!(budget.warm_cost(slot), Duration::from_millis(4));
    }

    #[test]
    fn only_rate_priority_with_a_cheaper_model_tracks_sustained_partial_misses() {
        let slot = hz(90.);
        for may_lower in [false, true] {
            let mut budget = InferenceBudget::default();
            for miss in 1..=4 {
                for _ in 0..14 {
                    budget.completed();
                }
                assert_eq!(
                    budget.overloaded(slot, slot, may_lower),
                    may_lower && miss == 4
                );
            }
            for _ in 0..100 {
                assert!(!budget.overloaded(slot / 4, slot, may_lower));
            }
        }
    }

    #[test]
    fn fixed_and_target_modes_follow_slow_game_cadence_and_reject_lost_pictures() {
        let mut p = TargetPacing::default();
        let tick = hz(60.);
        for n in 2..=8 {
            for ticks in [2, 3, 2, 3, 4, 5] {
                assert_eq!(
                    p.slots(Fixed(n), 0, tick * ticks, tick * ticks, tick),
                    Some(n)
                );
            }
            assert_eq!(p.slots(Fixed(n), 0, tick * 2, tick * 4, tick), None);
            assert_eq!(p.slots(Fixed(n), 0, tick * 10, tick * 10, tick), None);
        }
        for target in [60, 90, 120] {
            let output: u32 = (0..20)
                .map(|_| {
                    p.slots(Target(target), 0, tick * 3, tick * 3, tick)
                        .unwrap()
                })
                .sum();
            assert_eq!(output, target);
        }
    }
    #[test]
    fn fixed_multipliers_fit_the_display_without_discarding_all_generated_slots() {
        let mut p = TargetPacing::default();
        assert_eq!(p.slots(Fixed(8), 180, hz(30.), hz(30.), hz(30.)), Some(6));
        assert_eq!(
            p.slots(Fixed(4), 120, hz(29.97), hz(29.97), hz(29.97)),
            Some(4)
        );
        assert_eq!(p.slots(Fixed(8), 0, hz(30.), hz(30.), hz(30.)), Some(8));
        let total: u32 = (0..30)
            .map(|_| p.slots(Fixed(4), 100, hz(30.), hz(30.), hz(30.)).unwrap())
            .sum();
        assert_eq!(total, 100);
    }

    #[test]
    fn fractional_rates_and_inputs_above_target() {
        let mut p = TargetPacing::default();
        for repeats in [vec![1; 60], [2, 3].repeat(12), vec![3; 20]] {
            let count: u32 = repeats
                .into_iter()
                .map(|n| {
                    let pair = hz(60.0) * n;
                    p.slots(Target(90), 0, pair, pair, hz(60.0)).unwrap()
                })
                .sum();
            assert_eq!(count, 90);
        }
        let count: u32 = (0..24)
            .map(|_| {
                p.slots(Target(60), 0, hz(24.0), hz(24.0), hz(24.0))
                    .unwrap()
            })
            .sum();
        assert_eq!(count, 60);
        let count: u32 = (0..120)
            .map(|_| {
                p.slots(Target(60), 0, hz(120.0), hz(120.0), hz(120.0))
                    .unwrap()
            })
            .sum();
        assert_eq!(count, 60);
    }
}
