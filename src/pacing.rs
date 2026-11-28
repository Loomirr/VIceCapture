use std::time::Duration;

/// Allocate output slots from the time between distinct input pictures.
/// Carry fractional slots between pairs (for example, 24 FPS to 60 FPS).
#[derive(Default)]
pub struct TargetPacing {
    remainder: f64,
}

impl TargetPacing {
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

#[cfg(test)]
mod tests {
    use super::*;
    fn hz(rate: f64) -> Duration {
        Duration::from_secs_f64(1.0 / rate)
    }

    #[test]
    fn repeated_frames_native_motion_and_refresh_caps() {
        let mut pacing = TargetPacing::default();
        for (feed, unique, target, count) in [
            (60.0, 30.0, 60, 2),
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
    fn fractional_rates_and_inputs_above_target() {
        let mut p = TargetPacing::default();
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
