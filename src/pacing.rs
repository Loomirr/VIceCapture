use std::time::{Duration, Instant};

/// Allocate output slots from the time between distinct input pictures.
/// Carry fractional slots between pairs (for example, 24 FPS to 60 FPS).
#[derive(Default)]
pub struct TargetPacing {
    remainder: f64,
}

impl TargetPacing {
    /// Fit a fixed multiplier to the display without losing a whole pair on fractional refresh rates.
    /// A zero refresh leaves presentation uncapped.
    pub fn fixed_slots(
        &mut self,
        multiplier: u32,
        refresh: u32,
        pair: Duration,
        nominal: Duration,
    ) -> u32 {
        if refresh > 0 && pair.as_secs_f64() * f64::from(refresh) + 0.02 < f64::from(multiplier) {
            self.slots(refresh, pair, pair, nominal)
                .clamp(1, multiplier)
        } else {
            multiplier
        }
    }

    pub fn slots(
        &mut self,
        target: u32,
        observed: Duration,
        pair: Duration,
        nominal: Duration,
    ) -> u32 {
        let ticks = observed.as_secs_f64() / nominal.as_secs_f64();
        // Long holds and dropped originals are discontinuities. Show the new original immediately.
        if !(0.65..=8.25).contains(&ticks)
            || observed > Duration::from_millis(100)
            || pair.abs_diff(observed) > nominal.mul_f64(0.55)
        {
            self.remainder = 0.0;
            return 1;
        }
        let period = if (ticks - ticks.round()).abs() <= 0.18 {
            nominal.as_secs_f64() * ticks.round()
        } else {
            observed.as_secs_f64()
        };
        let mut slots = period * f64::from(target);
        // Keep 59.94/29.97 feeds on the same stable cadence as 60/30.
        if (slots - slots.round()).abs() < 0.012 {
            slots = slots.round();
        }
        let total = slots.clamp(0.0, 8.0) + self.remainder;
        let count = total.round().clamp(0.0, 8.0);
        self.remainder = total - count;
        count as u32
    }
}

/// Track missed interpolation deadlines per source pair. A one-off stall should not reload a model.
#[derive(Default)]
pub struct InferenceBudget {
    pressure: u8,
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
    }

    pub fn overloaded(&mut self, cost: Duration, budget: Duration) -> bool {
        // Only react to measured work. A late UI wake or a stale captured frame can miss
        // a deadline even when the GPU has ample headroom.
        if cost < budget.mul_f32(0.8) {
            self.completed();
            return false;
        }
        self.pressure += 1;
        if self.pressure < 5 {
            return false;
        }
        self.pressure = 0;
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
    fn hz(rate: f64) -> Duration {
        Duration::from_secs_f64(1.0 / rate)
    }

    #[test]
    fn budget_ignores_late_wakes_and_probes_again_after_overload() {
        let mut budget = InferenceBudget::default();
        let slot = Duration::from_millis(8);
        for _ in 0..20 {
            assert!(!budget.overloaded(Duration::from_millis(1), slot));
        }
        for _ in 0..4 {
            assert!(!budget.overloaded(slot * 2, slot));
        }
        assert!(budget.overloaded(slot * 2, slot));
        let now = Instant::now();
        budget.back_off(4, slot, slot * 2, now);
        assert_eq!(budget.limit(4, now), 2);
        assert_eq!(budget.limit(1, now), 1);
        assert_eq!(budget.limit(4, now + Duration::from_secs(3)), 4);
    }
    #[test]
    fn repeated_frames_native_motion_and_refresh_caps() {
        let mut pacing = TargetPacing::default();
        for (feed, unique, target, count) in [
            (60.0, 30.0, 60, 2),
            (60.0, 30.0, 90, 3),
            (59.94, 29.97, 90, 3),
            (60.0, 30.0, 120, 4),
            (59.94, 29.97, 120, 4),
            (60.0, 60.0, 60, 1),
            (60.0, 60.0, 120, 2),
        ] {
            for _ in 0..90 {
                assert_eq!(
                    pacing.slots(target, hz(unique), hz(unique), hz(feed)),
                    count
                );
            }
        }
        assert_eq!(pacing.slots(120, hz(1.0), hz(1.0), hz(60.0)), 1);
        assert_eq!(pacing.slots(120, hz(60.0), hz(30.0), hz(60.0)), 1);
    }
    #[test]
    fn fixed_multipliers_fit_the_display_without_discarding_all_generated_slots() {
        let mut p = TargetPacing::default();
        assert_eq!(p.fixed_slots(8, 180, hz(30.0), hz(30.0)), 6);
        assert_eq!(p.fixed_slots(4, 120, hz(29.97), hz(29.97)), 4);
        assert_eq!(p.fixed_slots(8, 0, hz(30.0), hz(30.0)), 8);
        let total: u32 = (0..30)
            .map(|_| p.fixed_slots(4, 100, hz(30.0), hz(30.0)))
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
                    p.slots(90, pair, pair, hz(60.0))
                })
                .sum();
            assert_eq!(count, 90);
        }
        let count: u32 = (0..24)
            .map(|_| p.slots(60, hz(24.0), hz(24.0), hz(24.0)))
            .sum();
        assert_eq!(count, 60);
        let count: u32 = (0..120)
            .map(|_| p.slots(60, hz(120.0), hz(120.0), hz(120.0)))
            .sum();
        assert_eq!(count, 60);
    }
}
