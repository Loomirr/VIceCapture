use crate::timing::{Input, Stats};
use std::time::{Duration, Instant};

const WARMUP: Duration = Duration::from_secs(2);
const SAMPLE: Duration = Duration::from_secs(5);
#[derive(Clone, Copy, PartialEq)]
enum Phase {
    Idle,
    Loading,
    Warm(bool),
    Sample(bool),
}
struct ResultRow {
    p95: f64,
    fps: f64,
    missed: u64,
    skipped: u64,
}
impl ResultRow {
    fn label(&self) -> String {
        format!(
            "{:.2} ms p95  ·  {:.1} FPS  ·  {} replaced / {} FG skipped",
            self.p95, self.fps, self.missed, self.skipped
        )
    }
}
pub struct Trial {
    phase: Phase,
    since: Instant,
    ages: Vec<Duration>,
    outputs: u64,
    start_counts: (u64, u64),
    off: Option<ResultRow>,
    pub lines: [String; 3],
}
impl Default for Trial {
    fn default() -> Self {
        Self {
            phase: Phase::Idle,
            since: Instant::now(),
            ages: Vec::new(),
            outputs: 0,
            start_counts: (0, 0),
            off: None,
            lines: [
                "Compare RTX at the current playback settings".into(),
                "—".into(),
                "—".into(),
            ],
        }
    }
}
impl Trial {
    pub fn active(&self) -> bool {
        self.phase != Phase::Idle
    }
    pub fn bypass(&self) -> bool {
        matches!(
            self.phase,
            Phase::Loading | Phase::Warm(false) | Phase::Sample(false)
        )
    }
    pub fn start(&mut self) {
        *self = Self::default();
        self.phase = Phase::Loading;
        self.lines[0] = "Preparing RTX…".into();
    }
    pub fn stop(&mut self, message: &str) {
        self.phase = Phase::Idle;
        self.lines[0] = message.into();
    }
    pub fn record(&mut self, input: Input, generated: bool, enhanced: bool, now: Instant) {
        if self.phase == Phase::Sample(enhanced) {
            self.outputs += 1;
            if !generated {
                self.ages.push(now.saturating_duration_since(input.arrival));
            }
        }
    }
    // The proxy reports its actual original + generated presents in one call.
    pub fn record_sdk(&mut self, input: Input, enhanced: bool, now: Instant, count: u32) {
        if self.phase == Phase::Sample(enhanced) && count > 0 {
            self.outputs += u64::from(count);
            self.ages.push(now.saturating_duration_since(input.arrival));
        }
    }
    /// Returns true once, when the caller should restore the user's RTX preference.
    pub fn tick(
        &mut self,
        ready: bool,
        loading: bool,
        status: &str,
        signal: bool,
        stats: &Stats,
        now: Instant,
    ) -> bool {
        let elapsed = now.saturating_duration_since(self.since);
        match self.phase {
            Phase::Idle => return false,
            _ if !signal => self.stop("Test stopped · capture signal lost"),
            Phase::Loading if ready => {
                self.phase = Phase::Warm(false);
                self.since = now;
                self.lines[0] = "Warming up · RTX bypassed".into();
            }
            Phase::Loading if !loading || elapsed >= Duration::from_secs(120) => {
                self.stop(&format!("Test unavailable · {status}"))
            }
            Phase::Loading => {}
            _ if !ready => self.stop(&format!("Test stopped · {status}")),
            Phase::Warm(on) if elapsed >= WARMUP => {
                self.phase = Phase::Sample(on);
                self.since = now;
                self.ages.clear();
                self.outputs = 0;
                self.start_counts = (stats.missed, stats.skipped);
                self.lines[0] = format!(
                    "Measuring RTX {} · 5 seconds",
                    if on { "on" } else { "off" }
                );
            }
            Phase::Sample(on) if elapsed >= SAMPLE => {
                if self.ages.is_empty() {
                    self.stop("Insufficient presented original frames");
                    return true;
                }
                let i = (self.ages.len() * 95).div_ceil(100) - 1;
                let p95 = self.ages.select_nth_unstable(i).1.as_secs_f64() * 1000.;
                let row = ResultRow {
                    p95,
                    fps: self.outputs as f64 / elapsed.as_secs_f64(),
                    missed: stats.missed.saturating_sub(self.start_counts.0),
                    skipped: stats.skipped.saturating_sub(self.start_counts.1),
                };
                self.lines[if on { 2 } else { 1 }] = row.label();
                if on {
                    let delta = row.p95 - self.off.as_ref().unwrap().p95;
                    self.stop(&format!("RTX latency change  {delta:+.2} ms p95"));
                } else {
                    self.off = Some(row);
                    self.since = now;
                    self.phase = Phase::Warm(true);
                    self.lines[0] = "Warming up · RTX enabled".into();
                }
            }
            _ => {}
        }
        !self.active()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn compares_original_latency_and_counts_every_output() {
        let mut t = Trial::default();
        let stats = Stats::new(false);
        t.start();
        let start = t.since;
        let tick = |t: &mut Trial, s: u64| {
            t.tick(
                true,
                false,
                "Ready",
                true,
                &stats,
                start + Duration::from_secs(s),
            )
        };
        assert!(!tick(&mut t, 0));
        assert!(t.bypass());
        tick(&mut t, 2);
        for (on, s, latency) in [(false, 3, 1), (true, 10, 4)] {
            let now = start + Duration::from_secs(s);
            let input = Input {
                arrival: now - Duration::from_millis(latency),
                sequence: 1,
                source_pts: 0,
            };
            t.record(input, false, on, now);
            t.record(input, true, on, now + Duration::from_millis(50));
            if !on {
                tick(&mut t, 7);
                assert!(!t.bypass());
                tick(&mut t, 9);
            }
        }
        assert!(tick(&mut t, 14));
        assert!(t.lines[0].contains("+3.00 ms"));
        assert!(t.lines[2].contains("0.4 FPS"));
    }
}
