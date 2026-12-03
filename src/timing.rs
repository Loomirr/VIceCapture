use std::{
    collections::VecDeque,
    io::{BufWriter, Write},
    path::Path,
    time::{Duration, Instant},
};

use crate::capture::CaptureCounts;
use anyhow::Result;
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};

// Windows capture traces and external presentation probes use this same monotonic clock.
fn qpc_seconds() -> Option<f64> {
    let (mut ticks, mut hz) = (0, 0);
    unsafe {
        QueryPerformanceFrequency(&mut hz).ok()?;
        QueryPerformanceCounter(&mut ticks).ok()?;
    }
    (hz > 0).then(|| ticks as f64 / hz as f64)
}

#[derive(Clone, Copy)]
pub struct Input {
    pub arrival: Instant,
    pub sequence: u64,
    pub source_pts: i64,
}

#[derive(Clone, Copy)]
struct Entry {
    input: Input,
    presented: Instant,
    interval: Duration,
    additional_sdk_presents: u32,
    generated: bool,
    rtx: Option<Duration>,
}

#[derive(Clone, Copy, Default)]
pub struct PaceSample {
    pub interval_ms: u16,
    pub generated: bool,
    pub missed: bool,
}

pub const PACE_BINS: usize = 96;
pub type PacePlot = [PaceSample; PACE_BINS];
const LIVE_TIMING_SAMPLES: usize = 4096;

const HITCH_WINDOW: Duration = Duration::from_secs(5);

#[derive(Default)]
pub struct GapHistory {
    last: Option<Instant>,
    gaps: VecDeque<(Instant, Duration)>,
}

impl GapHistory {
    pub fn last(&self) -> Option<Instant> {
        self.last
    }
    pub fn observe(&mut self, now: Instant) -> Option<Duration> {
        let gap = now.saturating_duration_since(self.last.replace(now)?);
        while self
            .gaps
            .front()
            .is_some_and(|(t, _)| now.duration_since(*t) > HITCH_WINDOW)
        {
            self.gaps.pop_front();
        }
        // Only retain intervals that could still be the largest in a five-second window.
        while self.gaps.back().is_some_and(|(_, value)| *value <= gap) {
            self.gaps.pop_back();
        }
        self.gaps.push_back((now, gap));
        Some(gap)
    }

    pub fn peak(&self, now: Instant) -> Option<Duration> {
        self.gaps
            .iter()
            .find(|(t, _)| now.saturating_duration_since(*t) <= HITCH_WINDOW)
            .map(|(_, d)| *d)
    }
}

#[derive(Clone, Copy)]
pub struct FrameRates {
    pub p95_ms: Option<f64>,
    pub input: f64,
    pub game: Option<f64>,
    pub replaced_unique: Option<f64>,
    pub output: f64,
    pub generated: f64,
    pub skipped: f64,
}

impl FrameRates {
    pub fn game_label(self) -> String {
        match self.game {
            Some(0.0) => "No picture change".into(),
            Some(fps) => format!("Est. game {fps:.1} FPS"),
            None => "Game FPS —".into(),
        }
    }
}

pub struct Stats {
    start: Instant,
    start_qpc: Option<f64>,
    window: Instant,
    last_counts: CaptureCounts,
    last_skipped: u64,
    all: Option<Vec<Entry>>,
    window_entries: Vec<Entry>,
    skipped_at: VecDeque<(Instant, u32)>,
    pub captured: u64,
    pub originals: u64,
    pub generated: u64,
    sdk_window: u32,
    pub duplicates: u64,
    pub skipped: u64,
    pub missed: u64,
    pub enhanced: u64,
    full_summary: bool,
    kept: VecDeque<Duration>,
    intervals: VecDeque<Duration>,
    rtx: VecDeque<Duration>,
    output_gaps: GapHistory,
}

impl Stats {
    pub fn new(csv: bool) -> Self {
        let now = Instant::now();
        Self {
            start: now,
            start_qpc: csv.then(qpc_seconds).flatten(),
            window: now,
            last_counts: CaptureCounts::default(),
            last_skipped: 0,
            all: csv.then(Vec::new),
            window_entries: Vec::with_capacity(256),
            skipped_at: VecDeque::new(),
            captured: 0,
            originals: 0,
            generated: 0,
            sdk_window: 0,
            duplicates: 0,
            skipped: 0,
            enhanced: 0,
            missed: 0,
            full_summary: csv,
            kept: VecDeque::new(),
            intervals: VecDeque::new(),
            rtx: VecDeque::new(),
            output_gaps: GapHistory::default(),
        }
    }

    pub fn for_run(csv: bool, timed: Option<Duration>) -> Self {
        Self {
            full_summary: csv || timed.is_some(),
            ..Self::new(csv)
        }
    }

    pub fn submit(&mut self, input: Input, generated: bool, rtx: Option<Duration>) {
        let presented = Instant::now();
        let interval = self.output_gaps.observe(presented);
        let entry = Entry {
            input,
            presented,
            interval: interval.unwrap_or_default(),
            additional_sdk_presents: 0,
            generated,
            rtx,
        };
        if let Some(duration) = rtx {
            self.enhanced += 1;
            record_sample(&mut self.rtx, duration, self.full_summary);
        }
        if let Some(gap) = interval {
            record_sample(&mut self.intervals, gap, self.full_summary);
        }
        if generated {
            self.generated += 1;
        } else {
            self.originals += 1;
            record_sample(
                &mut self.kept,
                presented.saturating_duration_since(input.arrival),
                self.full_summary,
            );
        }
        if let Some(all) = &mut self.all {
            all.push(entry);
        }
        self.window_entries.push(entry);
    }

    // The proxy swap chain reports a presentation count, without per-midpoint timestamps.
    pub fn sdk_outputs(&mut self, additional: u32) {
        self.generated += u64::from(additional);
        self.sdk_window += additional;
        if let Some(entry) = self.all.as_mut().and_then(|rows| rows.last_mut()) {
            entry.additional_sdk_presents = additional;
        }
    }
    pub fn skip(&mut self, count: u32) {
        if count != 0 {
            self.skipped += u64::from(count);
            self.skipped_at.push_back((Instant::now(), count));
        }
    }

    fn plot(&self, elapsed: Duration) -> PacePlot {
        let mut bins = [PaceSample::default(); PACE_BINS];
        let bin = |when: Instant| {
            let fraction =
                when.saturating_duration_since(self.window).as_secs_f64() / elapsed.as_secs_f64();
            ((fraction * PACE_BINS as f64) as usize).min(PACE_BINS - 1)
        };
        for entry in &self.window_entries {
            let sample = &mut bins[bin(entry.presented)];
            let ms = entry.interval.as_millis().min(u16::MAX as u128) as u16;
            if ms >= sample.interval_ms {
                sample.interval_ms = ms;
                sample.generated = entry.generated;
            }
        }
        for &(when, _) in &self.skipped_at {
            if when >= self.window {
                bins[bin(when)].missed = true;
            }
        }
        bins
    }

    pub fn update(
        &mut self,
        counts: impl FnOnce() -> CaptureCounts,
        draw_plot: bool,
    ) -> Option<(FrameRates, String, Option<PacePlot>)> {
        let elapsed = self.window.elapsed();
        if elapsed < Duration::from_secs(1) {
            return None;
        }
        let additional = std::mem::take(&mut self.sdk_window) as usize;
        let fps = (self.window_entries.len() + additional) as f64 / elapsed.as_secs_f64();
        let generated = self
            .window_entries
            .iter()
            .filter(|entry| entry.generated)
            .count()
            + additional;
        let mut sample: Vec<_> = self
            .window_entries
            .iter()
            .filter(|entry| !entry.generated)
            .map(|entry| {
                entry
                    .presented
                    .saturating_duration_since(entry.input.arrival)
            })
            .collect();
        let p95_ms = percentile(&mut sample, 0.95).map(ms);
        let lag = p95_ms.map_or("—".to_owned(), |ms| format!("{ms:.1} ms"));
        let seconds = elapsed.as_secs_f64();
        let counts = counts();
        let received = counts.received.saturating_sub(self.last_counts.received);
        let sampled = counts.sampled.saturating_sub(self.last_counts.sampled);
        let changed = counts.changed.saturating_sub(self.last_counts.changed);
        let replaced = counts
            .replaced_unique
            .saturating_sub(self.last_counts.replaced_unique);
        let capture = received as f64 / seconds;
        let game = (received > 0 && received == sampled).then_some(changed as f64 / seconds);
        let replaced_unique = game.map(|_| replaced as f64 / seconds);
        let skipped = self.skipped.saturating_sub(self.last_skipped) as f64 / seconds;
        self.last_skipped = self.skipped;
        self.last_counts = counts;
        let plot = draw_plot.then(|| self.plot(elapsed));
        self.window_entries.clear();
        let now = Instant::now();
        while self
            .skipped_at
            .front()
            .is_some_and(|(t, _)| now.duration_since(*t) > HITCH_WINDOW)
        {
            self.skipped_at.pop_front();
        }
        self.window = Instant::now();
        Some((
            FrameRates {
                p95_ms,
                input: capture,
                game,
                replaced_unique,
                output: fps,
                generated: generated as f64 / seconds,
                skipped,
            },
            lag,
            plot,
        ))
    }

    pub fn reset_rates(&mut self, counts: CaptureCounts) {
        self.sdk_window = 0;
        self.last_skipped = self.skipped;
        self.last_counts = counts;
        self.window = Instant::now();
        self.window_entries.clear();
    }

    pub fn bookmark(
        &self,
        config: &Path,
        capture_gap: Option<Duration>,
        now: Instant,
    ) -> Result<String> {
        use std::time::{SystemTime, UNIX_EPOCH};
        let dir = config.parent().unwrap_or(Path::new(".")).join("hitches");
        std::fs::create_dir_all(&dir)?;
        let timestamp = SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis();
        let file = std::fs::File::create_new(dir.join(format!("hitch-{timestamp}.txt")))?;
        let mut writer = BufWriter::new(file);
        let label =
            |d: Option<Duration>| d.map_or("—".to_owned(), |v| format!("{:.1} ms", ms(v)));
        let skipped: u64 = self
            .skipped_at
            .iter()
            .filter(|(t, _)| now.saturating_duration_since(*t) <= HITCH_WINDOW)
            .map(|(_, n)| u64::from(*n))
            .sum();
        let capture = label(capture_gap);
        let present = label(self.output_gaps.peak(now));
        writeln!(
            writer,
            "VIce Capture · last five seconds\nLongest gap between captured frames: {capture}\nLongest gap between application Present returns: {present}\nSkipped frame-generation slots: {skipped}"
        )?;
        writer.flush()?;
        Ok(format!(
            "Hitch saved · input {capture} · Present {present} · {skipped} skipped"
        ))
    }
    pub fn finish(&mut self, csv: Option<&Path>) -> Result<()> {
        println!(
            "Captured {} · originals {} · generated {} · duplicates {} · replaced {} · skipped FG {}",
            self.captured,
            self.originals,
            self.generated,
            self.duplicates,
            self.missed,
            self.skipped
        );
        if !self.full_summary && self.intervals.len() == LIVE_TIMING_SAMPLES {
            println!(
                "Timing percentiles cover the most recent {LIVE_TIMING_SAMPLES} samples per metric."
            );
        }
        let p50 = percentile(self.kept.make_contiguous(), 0.50);
        let p95 = percentile(self.kept.make_contiguous(), 0.95);
        if let (Some(p50), Some(p95)) = (p50, p95) {
            println!(
                "Original receive → Present call return: p50 {:.2} ms, p95 {:.2} ms",
                ms(p50),
                ms(p95)
            );
        }
        if let Some(p95) = percentile(self.intervals.make_contiguous(), 0.95) {
            println!("Present submission interval p95: {:.2} ms", ms(p95));
        }
        if let (Some(p50), Some(p95)) = (
            percentile(self.rtx.make_contiguous(), 0.50),
            percentile(self.rtx.make_contiguous(), 0.95),
        ) {
            println!(
                "RTX stage (interop + inference): {} frames, p50 {:.2} ms, p95 {:.2} ms",
                self.enhanced,
                ms(p50),
                ms(p95)
            );
        }
        if let (Some(path), Some(entries)) = (csv, &self.all) {
            let mut file = BufWriter::new(std::fs::File::create(path)?);
            writeln!(
                file,
                "sequence,source_pts_100ns,kind,arrival_ms,present_return_ms,receive_to_present_ms,rtx_stage_ms,additional_sdk_presents,arrival_qpc_seconds"
            )?;
            for entry in entries {
                let label = if entry.generated {
                    "generated"
                } else {
                    "original"
                };
                writeln!(
                    file,
                    "{},{},{},{:.4},{:.4},{:.4},{},{},{}",
                    entry.input.sequence,
                    entry.input.source_pts,
                    label,
                    ms(entry.input.arrival.saturating_duration_since(self.start)),
                    ms(entry.presented.saturating_duration_since(self.start)),
                    ms(entry
                        .presented
                        .saturating_duration_since(entry.input.arrival)),
                    entry
                        .rtx
                        .map_or_else(String::new, |duration| format!("{:.4}", ms(duration))),
                    entry.additional_sdk_presents,
                    self.start_qpc.map_or_else(String::new, |start| format!(
                        "{:.7}",
                        start
                            + entry
                                .input
                                .arrival
                                .saturating_duration_since(self.start)
                                .as_secs_f64()
                            - self
                                .start
                                .saturating_duration_since(entry.input.arrival)
                                .as_secs_f64()
                    )),
                )?;
            }
            file.flush()?;
        }
        Ok(())
    }
}

fn ms(duration: Duration) -> f64 {
    duration.as_secs_f64() * 1000.0
}

fn record_sample(values: &mut VecDeque<Duration>, sample: Duration, full_summary: bool) {
    if !full_summary && values.len() == LIVE_TIMING_SAMPLES {
        values.pop_front();
    }
    values.push_back(sample);
}

fn percentile(values: &mut [Duration], percentile: f64) -> Option<Duration> {
    if values.is_empty() {
        return None;
    }
    let index = ((values.len() as f64 * percentile).ceil() as usize)
        .saturating_sub(1)
        .min(values.len() - 1);
    Some(*values.select_nth_unstable(index).1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_summary_is_bounded_and_benchmark_samples_are_complete() {
        for (csv, timed) in [
            (false, None),
            (false, Some(Duration::from_secs(60))),
            (true, None),
        ] {
            let mut stats = Stats::for_run(csv, timed);
            let input = Input {
                arrival: Instant::now(),
                sequence: 0,
                source_pts: 0,
            };
            let count = LIVE_TIMING_SAMPLES + 17;
            for i in 0..count {
                stats.submit(input, false, Some(Duration::from_micros(i as u64)));
            }
            let full = csv || timed.is_some();
            let retained = if full { count } else { LIVE_TIMING_SAMPLES };
            assert_eq!(stats.kept.len(), retained);
            assert_eq!(stats.intervals.len(), (count - 1).min(retained));
            assert_eq!(stats.rtx.len(), retained);
            assert_eq!(
                stats.rtx[0],
                Duration::from_micros((count - retained) as u64)
            );
            assert_eq!(stats.originals, count as u64);
            assert_eq!(stats.all.as_ref().map(Vec::len), csv.then_some(count));
        }
    }

    #[test]
    fn cadence_distinguishes_a_still_feed_from_missing_samples() {
        for (sampled, changed, expected) in
            [(60, 30, Some(30.0)), (60, 0, Some(0.0)), (59, 30, None)]
        {
            let mut stats = Stats::new(false);
            stats.window = Instant::now() - Duration::from_secs(1);
            let (rates, _, _) = stats
                .update(
                    || CaptureCounts {
                        received: 60,
                        sampled,
                        changed,
                        replaced_unique: changed.min(5),
                    },
                    false,
                )
                .unwrap();
            assert_eq!(rates.game.map(f64::round), expected);
            assert_eq!(
                rates.replaced_unique.map(f64::round),
                expected.map(|n| n.min(5.))
            );
            assert_eq!(rates.skipped, 0.0);
            if changed == 0 {
                assert_eq!(rates.game_label(), "No picture change");
            }
        }
    }

    #[test]
    fn hitch_report_and_plot_use_only_observed_timing() -> Result<()> {
        let now = Instant::now();
        let mut gaps = GapHistory::default();
        gaps.observe(now - Duration::from_secs(12));
        gaps.observe(now - Duration::from_secs(6));
        gaps.observe(now - Duration::from_millis(5900));
        assert!(gaps.peak(now).is_none());
        gaps.observe(now - Duration::from_millis(5890));
        assert_eq!(
            gaps.peak(now - Duration::from_millis(950)),
            Some(Duration::from_millis(100))
        );
        let mut stats = Stats::new(false);
        stats.window = now - Duration::from_secs(1);
        let input = Input {
            sequence: 1,
            source_pts: 0,
            arrival: now,
        };
        for (when, gap, generated) in [(250, 33, false), (500, 11, true)] {
            stats.window_entries.push(Entry {
                input,
                presented: stats.window + Duration::from_millis(when),
                interval: Duration::from_millis(gap),
                generated,
                additional_sdk_presents: 0,
                rtx: None,
            });
        }
        stats
            .skipped_at
            .push_back((now - Duration::from_millis(250), 2));
        let plot = stats.plot(Duration::from_secs(1));
        assert_eq!(plot[24].interval_ms, 33);
        assert!(plot[48].generated && plot[72].missed);
        let dir = std::env::temp_dir().join(format!("vice-hitch-{}", std::process::id()));
        stats.bookmark(
            &dir.join("settings.json"),
            Some(Duration::from_millis(17)),
            now,
        )?;
        let report = std::fs::read_dir(dir.join("hitches"))?.next().unwrap()?;
        let message = std::fs::read_to_string(report.path())?;
        assert!(message.contains("17.0 ms") && message.contains("slots: 2"));
        std::fs::remove_file(report.path())?;
        std::fs::remove_dir(dir.join("hitches"))?;
        std::fs::remove_dir(dir)?;
        Ok(())
    }
}
