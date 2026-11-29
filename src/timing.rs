use std::{
    io::{BufWriter, Write},
    path::Path,
    time::{Duration, Instant},
};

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
    additional_sdk_presents: u32,
    generated: bool,
    rtx: Option<Duration>,
}

#[derive(Clone, Copy)]
pub struct FrameRates {
    pub input: f64,
    pub unique: f64,
    pub output: f64,
    pub generated: f64,
    pub skipped: f64,
}

pub struct Stats {
    start: Instant,
    start_qpc: Option<f64>,
    window: Instant,
    last_counts: (u64, u64),
    last_skipped: u64,
    all: Option<Vec<Entry>>,
    window_entries: Vec<Entry>,
    pub captured: u64,
    pub originals: u64,
    pub generated: u64,
    sdk_window: u32,
    pub duplicates: u64,
    pub skipped: u64,
    pub missed: u64,
    pub enhanced: u64,
    kept: Vec<Duration>,
    intervals: Vec<Duration>,
    rtx: Vec<Duration>,
    last: Option<Instant>,
}

impl Stats {
    pub fn new(csv: bool) -> Self {
        let now = Instant::now();
        Self {
            start: now,
            start_qpc: csv.then(qpc_seconds).flatten(),
            window: now,
            last_counts: (0, 0),
            last_skipped: 0,
            all: csv.then(Vec::new),
            window_entries: Vec::with_capacity(256),
            captured: 0,
            originals: 0,
            generated: 0,
            sdk_window: 0,
            duplicates: 0,
            skipped: 0,
            enhanced: 0,
            missed: 0,
            kept: Vec::new(),
            intervals: Vec::new(),
            rtx: Vec::new(),
            last: None,
        }
    }

    pub fn submit(&mut self, input: Input, generated: bool, rtx: Option<Duration>) {
        let presented = Instant::now();
        let entry = Entry {
            input,
            presented,
            additional_sdk_presents: 0,
            generated,
            rtx,
        };
        if let Some(duration) = rtx {
            self.enhanced += 1;
            self.rtx.push(duration);
        }
        if let Some(previous) = self.last {
            self.intervals.push(presented.duration_since(previous));
        }
        self.last = Some(presented);
        if generated {
            self.generated += 1;
        } else {
            self.originals += 1;
            self.kept
                .push(presented.saturating_duration_since(input.arrival));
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

    pub fn update(&mut self, counts: (u64, u64)) -> Option<(FrameRates, String)> {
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
        let lag = percentile(&mut sample, 0.95)
            .map_or("—".to_owned(), |lag| format!("{:.1} ms", ms(lag)));
        let seconds = elapsed.as_secs_f64();
        let capture = counts.0.saturating_sub(self.last_counts.0) as f64 / seconds;
        let unique = counts.1.saturating_sub(self.last_counts.1) as f64 / seconds;
        let skipped = self.skipped.saturating_sub(self.last_skipped) as f64 / seconds;
        self.last_skipped = self.skipped;
        self.last_counts = counts;
        self.window_entries.clear();
        self.window = Instant::now();
        Some((
            FrameRates {
                input: capture,
                unique,
                output: fps,
                generated: generated as f64 / seconds,
                skipped,
            },
            format!("Receive → Present p95 {lag}"),
        ))
    }

    pub fn reset_rates(&mut self, counts: (u64, u64)) {
        self.sdk_window = 0;
        self.last_skipped = self.skipped;
        self.last_counts = counts;
        self.window = Instant::now();
        self.window_entries.clear();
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
        let p50 = percentile(&mut self.kept, 0.50);
        let p95 = percentile(&mut self.kept, 0.95);
        if let (Some(p50), Some(p95)) = (p50, p95) {
            println!(
                "Original receive → Present call return: p50 {:.2} ms, p95 {:.2} ms",
                ms(p50),
                ms(p95)
            );
        }
        if let Some(p95) = percentile(&mut self.intervals, 0.95) {
            println!("Present submission interval p95: {:.2} ms", ms(p95));
        }
        if let (Some(p50), Some(p95)) = (
            percentile(&mut self.rtx, 0.50),
            percentile(&mut self.rtx, 0.95),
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

fn percentile(values: &mut [Duration], percentile: f64) -> Option<Duration> {
    if values.is_empty() {
        return None;
    }
    let index = ((values.len() as f64 * percentile).ceil() as usize)
        .saturating_sub(1)
        .min(values.len() - 1);
    Some(*values.select_nth_unstable(index).1)
}
