use crate::capture::{Format, Frame, Mode, Plane};
#[path = "replay_compression.rs"]
mod compression;
pub(crate) use compression::ThumbnailCompressor;
#[path = "replay_mp4.rs"]
mod mp4;
use anyhow::{Context, Result, ensure};
pub(crate) use mp4::H264Decoder;
use std::{
    collections::VecDeque,
    fs::{self, File},
    io::{BufWriter, Write},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU32, Ordering},
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

#[cfg(test)]
pub(crate) fn verify_slow_export(file: &Path, factor: u32) -> Result<()> {
    mp4::verify_slow(file, factor)
}
#[cfg(test)]
pub(crate) fn verify_export(file: &Path) -> Result<()> {
    mp4::verify(file)
}
#[cfg(test)]
pub(crate) use mp4::media_tests::verify_memory_saver;
const FPS: u32 = 15;
#[cfg(test)]
const PERIOD: Duration = Duration::from_nanos(1_000_000_000 / FPS as u64);
#[derive(Clone)]
pub struct Shot {
    pub time: Instant,
    pub w: u32,
    pub h: u32,
    // BGR/BGRX uses three/four bytes per pixel. NV12 normally uses 3/2;
    // a shorter NV12 buffer holds the losslessly compressed pixels.
    pub pixels: Arc<[u8]>,
    pub nv12: bool,
    pub encoded: Option<Arc<AccessUnit>>,
}
#[derive(Default)]
pub struct AccessUnit {
    pub width: u32,
    pub height: u32,
    pub h264: Vec<u8>,
    pub hdr_hevc: Option<Vec<u8>>,
    // A trim or seek can outlive the ring's leading keyframe. A short, closed
    // GOP owns only its required references, never the rest of the timeline.
    pub previous: Option<Arc<AccessUnit>>,
    pub adapter: [u8; 8],
}
impl Shot {
    fn capture(f: &Frame, full: bool) -> Result<Self> {
        let m = f.mode;
        let scale = if full {
            1.
        } else {
            (640. / m.width as f64).min(360. / m.height as f64).min(1.)
        };
        let w = (m.width as f64 * scale).round().max(1.) as u32;
        let h = (m.height as f64 * scale).round().max(1.) as u32;
        // A screenshot uses a Windows BGRX bitmap. Clean rewind keeps only
        // the three color channels and expands them when painting or saving a BMP.
        let channels = if full { 4 } else { 3 };
        let mut pixels = vec![0; (w * h) as usize * channels];
        f.with_plane(|p| {
            for y in 0..h {
                let sy = ((2 * y + 1) * m.height / (2 * h)).min(m.height - 1);
                let row = if p.flipped { m.height - 1 - sy } else { sy };
                let pos = p.offset + row as usize * p.stride;
                if channels == 4 && w == m.width && m.format == Format::Bgrx {
                    let dest = ((h - 1 - y) * w * 4) as usize;
                    let len = w as usize * 4;
                    pixels[dest..dest + len].copy_from_slice(&p.data[pos..pos + len]);
                    continue;
                }
                for x in 0..w {
                    let sx = (((2 * x + 1) * m.width / (2 * w)).min(m.width - 1)) as usize;
                    let out = ((h - 1 - y) * w + x) as usize * channels;
                    if m.format == Format::Bgrx {
                        pixels[out..out + channels]
                            .copy_from_slice(&p.data[pos + sx * 4..pos + sx * 4 + channels]);
                    } else {
                        pixels[out..out + channels]
                            .copy_from_slice(&yuv(m, &p, pos, sx, sy as usize)[..channels]);
                    }
                }
            }
            Ok(())
        })?;
        Ok(Self {
            time: f.received,
            w,
            h,
            pixels: pixels.into(),
            nv12: false,
            encoded: None,
        })
    }
}
impl Shot {
    fn nv12_pixels(&self) -> Result<std::borrow::Cow<'_, [u8]>> {
        let (w, h) = (self.w as usize, self.h as usize);
        let raw_size = w * h * 3 / 2;
        ensure!(
            self.nv12
                && w >= 2
                && h >= 2
                && w.is_multiple_of(2)
                && h.is_multiple_of(2)
                && self.pixels.len() <= raw_size,
            "Invalid rewind NV12 frame"
        );
        if self.pixels.len() == raw_size {
            return Ok(std::borrow::Cow::Borrowed(&self.pixels));
        }
        Ok(compression::restore(&self.pixels, w, h)
            .context("Could not restore lossless rewind frame")?
            .into())
    }

    pub fn bgrx(&self) -> std::borrow::Cow<'_, [u8]> {
        let (w, h) = (self.w as usize, self.h as usize);
        if !self.nv12 {
            if self.pixels.len() == w * h * 3 {
                let mut expanded = Vec::with_capacity(w * h * 4);
                for bgr in self.pixels.chunks_exact(3) {
                    expanded.extend_from_slice(bgr);
                    expanded.push(255);
                }
                return expanded.into();
            }
            return std::borrow::Cow::Borrowed(&self.pixels);
        }
        let Ok(pixels) = self.nv12_pixels() else {
            return vec![0; w * h * 4].into();
        };
        let (ys, uv) = pixels.split_at(w * h);
        let mut out = vec![0; w * h * 4];
        for y in 0..h {
            for x in 0..w {
                let yy = 298 * (i32::from(ys[y * w + x]) - 16);
                let i = (y / 2) * w + (x & !1);
                let u = i32::from(uv[i]) - 128;
                let v = i32::from(uv[i + 1]) - 128;
                let component = |extra: i32| ((yy + extra + 128_i32) >> 8).clamp(0, 255) as u8;
                let dest = ((h - 1 - y) * w + x) * 4;
                out[dest..dest + 4].copy_from_slice(&[
                    component(541 * u),
                    component(-55 * u - 136 * v),
                    component(459 * v),
                    255,
                ]);
            }
        }
        out.into()
    }
}
fn yuv(m: Mode, p: &Plane<'_>, row: usize, x: usize, y: usize) -> [u8; 4] {
    let d = p.data;
    if m.format == Format::P010 {
        let word = |i| f32::from(u16::from_le_bytes([d[i], d[i + 1]]) >> 6);
        let uv = p.offset + p.stride * (m.height as usize + y / 2) + (x & !1) * 2;
        let y = if m.full_range {
            word(row + x * 2) / 1023.
        } else {
            (word(row + x * 2) - 64.) / 876.
        };
        let span = if m.full_range { 1023. } else { 896. };
        let (u, v) = ((word(uv) - 512.) / span, (word(uv + 2) - 512.) / span);
        let rgb = if m.hdr10 {
            let [r, g, b] = [
                y + 1.4746 * v,
                y - 0.164553 * u - 0.571353 * v,
                y + 1.8814 * u,
            ]
            .map(|x| {
                let p = x.clamp(0., 1.).powf(32. / 2523.);
                10000.
                    * ((p - 3424. / 4096.).max(0.) / (2413. / 128. - 2392. / 128. * p))
                        .powf(16384. / 2610.)
            });
            let k = 100. + 0.2627 * r + 0.678 * g + 0.0593 * b;
            [
                1.66049 * r - 0.58764 * g - 0.07285 * b,
                -0.12455 * r + 1.13290 * g - 0.00835 * b,
                -0.01815 * r - 0.10058 * g + 1.11873 * b,
            ]
            .map(|n| {
                let a = (n / k).clamp(0., 1.);
                if a <= 0.0031308 {
                    12.92 * a
                } else {
                    1.055 * a.powf(1. / 2.4) - 0.055
                }
            })
        } else {
            [
                y + 1.5748 * v,
                y - 0.187324 * u - 0.468124 * v,
                y + 1.8556 * u,
            ]
        };
        let [r, g, b] = rgb.map(|n| (n * 255.).round() as u8);
        return [b, g, r, 255];
    }
    let (l, u, v) = match m.format {
        Format::Nv12 => {
            let uv = p.offset + p.stride * (m.height as usize + y / 2) + (x & !1);
            (d[row + x], d[uv], d[uv + 1])
        }
        Format::Yuy2 => {
            let i = row + (x / 2) * 4;
            (d[i + 2 * (x % 2)], d[i + 1], d[i + 3])
        }
        Format::Uyvy => {
            let i = row + (x / 2) * 4;
            (d[i + 1 + 2 * (x % 2)], d[i], d[i + 2])
        }
        _ => unreachable!(),
    };
    let l = if m.full_range {
        l as f32
    } else {
        (l as f32 - 16.) * 255. / 219.
    };
    let k = if m.full_range { 1. } else { 255. / 224. };
    let u = (u as f32 - 128.) * k;
    let v = (v as f32 - 128.) * k;
    let (r, g, b) = if m.matrix_601 {
        (1.402 * v, -0.344136 * u - 0.714136 * v, 1.772 * u)
    } else {
        (1.5748 * v, -0.187324 * u - 0.468124 * v, 1.8556 * u)
    };
    [
        (l + b).round() as u8,
        (l + g).round() as u8,
        (l + r).round() as u8,
        255,
    ]
}
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Track {
    Game,
    Mic,
}
struct Packet {
    position: Option<u64>,
    discontinuity: bool,
    track: Track,
    start: Instant,
    rate: u32,
    samples: Vec<i16>,
}
impl Packet {
    fn frames(&self) -> usize {
        self.samples.len() / 2
    }
    fn follows(&self, prev: &Self) -> bool {
        if self.discontinuity || self.rate != prev.rate {
            return false;
        }
        if let (Some(at), Some(last)) = (self.position, prev.position) {
            return last.checked_add(prev.frames() as u64) == Some(at);
        }
        let expected =
            prev.start + Duration::from_secs_f64(prev.frames() as f64 / f64::from(prev.rate));
        self.start
            .max(expected)
            .duration_since(self.start.min(expected))
            <= Duration::from_millis(2)
    }
}
struct Audition {
    start: Instant,
    samples: Option<Vec<i16>>,
    cursor: Option<u64>,
}
#[derive(Default)]
pub struct Sound {
    seconds: AtomicU32,
    auditioning: AtomicBool,
    audition: Mutex<Option<Audition>>,
    packets: Mutex<VecDeque<Arc<Packet>>>,
}
impl Sound {
    pub fn preview(&self, start: Instant, samples: Option<Vec<i16>>) {
        *self.audition.lock().unwrap() = Some(Audition {
            start,
            samples,
            cursor: None,
        });
        self.auditioning.store(true, Ordering::Release);
    }
    pub fn end_preview(&self) {
        self.auditioning.store(false, Ordering::Release);
        *self.audition.lock().unwrap() = None;
    }
    pub fn render_preview(
        &self,
        pcm: Option<crate::sound::Pcm>,
        out: &mut [u8],
        rate: u32,
        now: Instant,
    ) -> bool {
        if !self.auditioning.load(Ordering::Acquire) {
            return false;
        }
        let mut guard = self.audition.lock().unwrap();
        let Some(a) = guard.as_mut() else {
            return false;
        };
        if let Some(pcm) = pcm {
            let cursor = a.cursor.get_or_insert_with(|| {
                (now.saturating_duration_since(a.start).as_secs_f64() * f64::from(rate)).round()
                    as u64
            });
            *cursor +=
                pcm.write_preview(out, a.samples.as_deref().unwrap_or_default(), *cursor, rate);
        } else {
            out.fill(0);
        }
        true
    }
    pub fn enabled(&self) -> bool {
        self.seconds.load(Ordering::Relaxed) > 0
    }
    #[cfg(test)]
    pub fn add(&self, start: Instant, rate: u32, samples: Vec<i16>) {
        self.add_track(Track::Game, start, rate, samples);
    }
    pub fn add_track(&self, track: Track, start: Instant, rate: u32, samples: Vec<i16>) {
        self.add_packet(track, start, rate, samples, None, false);
    }
    pub fn add_packet(
        &self,
        track: Track,
        start: Instant,
        rate: u32,
        samples: Vec<i16>,
        position: Option<u64>,
        discontinuity: bool,
    ) {
        let seconds = self.seconds.load(Ordering::Relaxed);
        if seconds == 0 || rate == 0 || samples.len() < 2 {
            return;
        }
        let mut q = self.packets.lock().unwrap();
        while q.front().is_some_and(|p| {
            start.saturating_duration_since(p.start) > Duration::from_secs((seconds + 1) as u64)
        }) || q.len() > (seconds as usize + 2) * 1000
        {
            q.pop_front();
        }
        q.push_back(Arc::new(Packet {
            position,
            discontinuity,
            track,
            start,
            rate,
            samples,
        }));
    }
}
#[derive(Default)]
pub struct Replay {
    seen_through: Option<Instant>,
    frames: VecDeque<Arc<Shot>>,
    compression: Option<compression::HistoryCompressor>,
    next: Option<Instant>,
    settings: CaptureOptions,
    pending: Option<(Instant, Instant)>,
    pub sound: Arc<Sound>,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CaptureOptions {
    pub seconds: u32,
    pub hd: bool,
    pub nvenc: bool,
    pub record_90: bool,
    pub hdr: bool,
    pub memory_saver: bool,
    pub effects: bool,
    pub before: u32,
    pub after: u32,
}
impl CaptureOptions {
    pub fn from_settings(s: &crate::config::Settings) -> Self {
        Self {
            seconds: if s.replay_nvenc && s.replay_seconds > 0 {
                s.nvenc_history
            } else {
                s.replay_seconds
            },
            nvenc: s.replay_nvenc,
            record_90: s.replay_nvenc && s.nvenc_fps == 90,
            hdr: s.replay_hdr && s.replay_nvenc && s.replay_effects,
            memory_saver: s.replay_nvenc && s.replay_memory_saver,
            hd: s.replay_hd,
            effects: s.replay_effects,
            before: if s.replay_nvenc {
                s.nvenc_before
            } else {
                s.clip_before
            },
            after: if s.replay_nvenc {
                s.nvenc_after
            } else {
                s.clip_after
            },
        }
    }
    pub fn fps(self) -> u32 {
        if self.record_90 {
            90
        } else if self.nvenc {
            60
        } else if self.hd {
            30
        } else {
            FPS
        }
    }
    pub fn period(self) -> Duration {
        Duration::from_nanos(1_000_000_000 / self.fps() as u64)
    }
    pub fn gpu(self) -> bool {
        self.seconds > 0 && (self.effects || self.hd || self.nvenc)
    }
}
impl Replay {
    #[cfg(test)]
    pub fn reset(&mut self, seconds: u32) {
        self.configure(CaptureOptions {
            seconds,
            ..Default::default()
        });
    }
    pub fn configure(&mut self, opt: CaptureOptions) -> bool {
        let canceled = self.pending.take().is_some();
        self.settings = opt;
        self.compression = None;
        self.sound.seconds.store(
            if opt.seconds == 0 {
                0
            } else {
                opt.seconds.max(opt.before + opt.after) + 1
            },
            Ordering::Relaxed,
        );
        self.frames.clear();
        self.seen_through = None;
        self.sound.packets.lock().unwrap().clear();
        self.next = None;
        canceled
    }
    pub fn record(&mut self, f: &Frame) -> Result<()> {
        if self.settings.gpu()
            || self.settings.seconds == 0
            || self.next.is_some_and(|n| f.received < n)
        {
            return Ok(());
        }
        let period = self.settings.period();
        let due = self.next.unwrap_or(f.received);
        self.next = Some(if f.received.saturating_duration_since(due) >= period {
            f.received + period
        } else {
            due + period
        });
        self.push(Shot::capture(f, false)?);
        Ok(())
    }
    pub fn push(&mut self, mut shot: Shot) {
        if self.frames.back().is_some_and(|s| {
            (s.w, s.h) != (shot.w, shot.h)
                || s.encoded.as_ref().is_some_and(|p| p.hdr_hevc.is_some())
                    != shot.encoded.as_ref().is_some_and(|p| p.hdr_hevc.is_some())
        }) {
            self.frames.clear();
            self.compression = None;
            self.seen_through = None;
            self.pending = None;
        }
        if self.frames.back().is_some_and(|s| s.time >= shot.time) {
            return;
        }
        if let Some(prev) = self.frames.back() {
            if prev.nv12 == shot.nv12
                && !Arc::ptr_eq(&prev.pixels, &shot.pixels)
                && prev.pixels == shot.pixels
            {
                shot.pixels = Arc::clone(&prev.pixels);
            }
            if let (Some(previous), Some(current)) = (&prev.encoded, &shot.encoded)
                && (previous.width, previous.height) == (current.width, current.height)
                && !Arc::ptr_eq(previous, current)
                && previous.previous.is_none()
                && current.previous.is_none()
                && previous.h264 == current.h264
                && previous.hdr_hevc == current.hdr_hevc
            {
                shot.encoded = Some(previous.clone());
            }
        }
        let sec = self.settings.seconds.max(
            self.settings.before
                + if self.pending.is_some() {
                    self.settings.after + 1
                } else {
                    0
                },
        );
        let oldest = shot.time - Duration::from_secs(sec as u64);
        while self.frames.get(1).is_some_and(|s| s.time <= oldest)
            || self.frames.len() > (sec as usize + 1) * self.settings.fps() as usize
        {
            self.frames.pop_front();
        }
        self.frames.push_back(Arc::new(shot));
        if self.settings.hd
            && !self.settings.nvenc
            && self.settings.seconds > 0
            && self.frames.len() >= 2
        {
            self.compression
                .get_or_insert_with(compression::HistoryCompressor::new)
                .advance(&mut self.frames);
        }
    }
    pub fn hold(&mut self, time: Instant) {
        // GPU readback and NVENC can finish after the next live frame arrives.
        // Advance the review clock without inserting a duplicate ahead of those pictures.
        self.seen_through = Some(time);
        if let Some(compression) = &mut self.compression {
            compression.advance(&mut self.frames);
        }
    }
    fn latest(&self) -> Option<Instant> {
        self.frames
            .back()
            .map(|f| self.seen_through.map_or(f.time, |t| t.max(f.time)))
    }
    fn range(&self, start: Instant, end: Instant) -> Result<Snapshot> {
        let first = self
            .frames
            .front()
            .context("Enable Instant replay in Display and let a few frames arrive")?;
        let start = start.max(first.time);
        ensure!(end > start, "Waiting for enough replay history");
        let a = self
            .frames
            .partition_point(|f| f.time <= start)
            .saturating_sub(1);
        let b = self.frames.partition_point(|f| f.time < end);
        ensure!(b > a, "No pictures in this interval");
        let mut frames = Vec::with_capacity(b - a);
        let period = self.settings.period();
        for i in a..b {
            let shot = &self.frames[i];
            frames.push(shot.clone());
            if self.seen_through.is_some() {
                let until = self.frames.get(i + 1).map_or(end, |f| f.time.min(end));
                let mut at = shot.time.max(start);
                while until.saturating_duration_since(at) >= period * 2 {
                    at += period;
                    frames.push(Arc::new(Shot {
                        time: at,
                        ..(**shot).clone()
                    }));
                }
            }
        }
        Ok(Snapshot {
            frames,
            audio: self
                .sound
                .packets
                .lock()
                .unwrap()
                .iter()
                .filter(|p| {
                    // Include neighboring packets so timestamp jitter cannot clip a trim boundary.
                    p.start < end + Duration::from_millis(20)
                        && p.start
                            + Duration::from_millis(20)
                            + Duration::from_secs_f64((p.samples.len() / 2) as f64 / p.rate as f64)
                            > start
                })
                .cloned()
                .collect(),
            fps: self.settings.fps(),
            start,
            end,
        })
    }
    pub fn snapshot(&self) -> Result<Snapshot> {
        let last = self
            .latest()
            .context("Enable Instant replay in Display and let a few frames arrive")?;
        let end = last + self.settings.period();
        self.range(
            end - self.settings.period() * (self.settings.seconds * self.settings.fps()),
            end,
        )
    }
    pub fn mark(&mut self, now: Instant) -> Result<()> {
        ensure!(
            self.settings.seconds > 0,
            "Enable Instant replay in Display before using F4"
        );
        ensure!(
            self.pending.is_none(),
            "Already capturing the end of a clip"
        );
        ensure!(
            self.latest()
                .is_some_and(|s| now.saturating_duration_since(s) < Duration::from_secs(1)),
            "Waiting for a live picture"
        );
        let end = now + Duration::from_secs(self.settings.after as u64);
        self.pending = Some((now - Duration::from_secs(self.settings.before as u64), end));
        Ok(())
    }
    pub fn take_clip(&mut self, now: Instant, finish: bool) -> Option<Result<Snapshot>> {
        let (start, end) = self.pending?;
        // Give the asynchronous GPU readback and last HDMI audio packet time to arrive.
        if !finish && now < end + Duration::from_millis(100) {
            return None;
        }
        self.pending = None;
        let available = self.latest()? + self.settings.period();
        Some(self.range(start, end.min(available)))
    }
}
#[derive(Clone, Copy)]
pub enum SlowSpeed {
    Half,
    Quarter,
}
impl SlowSpeed {
    pub fn divisor(self) -> u32 {
        match self {
            Self::Half => 2,
            Self::Quarter => 4,
        }
    }
}
#[derive(Default)]
pub struct ExportProgress {
    pub canceled: AtomicBool,
    pub percent: AtomicU32,
}
pub struct SlowMotion {
    pub speed: SlowSpeed,
    pub adapter: [u8; 8],
    pub sdk: Option<PathBuf>,
    pub progress: Arc<ExportProgress>,
}
#[derive(Clone)]
pub struct Snapshot {
    pub frames: Vec<Arc<Shot>>,
    audio: Vec<Arc<Packet>>,
    pub fps: u32,
    pub start: Instant,
    pub end: Instant,
}
impl Snapshot {
    pub fn trim(&self, first: usize, last: usize) -> Result<Self> {
        ensure!(
            first <= last && last < self.frames.len(),
            "Invalid trim selection"
        );
        Ok(Self {
            frames: self.frames[first..=last].to_vec(),
            audio: self.audio.clone(),
            fps: self.fps,
            start: self.frames[first].time.max(self.start),
            end: self
                .frames
                .get(last + 1)
                .map_or(self.end, |f| f.time.min(self.end)),
        })
    }
    pub fn pcm(&self) -> Option<Vec<i16>> {
        self.audio(
            Track::Game,
            self.start,
            (self.end.duration_since(self.start).as_secs_f64() * 48000.).round() as usize,
        )
    }
    fn audio(&self, track: Track, start: Instant, count: usize) -> Option<Vec<i16>> {
        let packets: Vec<_> = self.audio.iter().filter(|p| p.track == track).collect();
        let mut rest = packets.as_slice();
        let mut out = None;
        while !rest.is_empty() {
            let len = rest
                .windows(2)
                .position(|p| !p[1].follows(p[0]))
                .map_or(rest.len(), |i| i + 1);
            let (run, remaining) = rest.split_at(len);
            rest = remaining;
            let first = run[0];
            let last = run[len - 1];
            let frames: usize = run.iter().map(|p| p.frames()).sum();
            let nominal = f64::from(first.rate);
            // Match the device clock over a long continuous take. Packet delivery jitter
            // must never insert silence or overwrite samples between neighboring packets.
            let elapsed = last
                .start
                .saturating_duration_since(first.start)
                .as_secs_f64();
            let measured = (frames - last.frames()) as f64 / elapsed;
            let rate = if elapsed >= 2. && (measured / nominal - 1.).abs() < 0.002 {
                measured
            } else {
                nominal
            };
            let origin = if first.start >= start {
                first.start.duration_since(start).as_secs_f64()
            } else {
                -start.duration_since(first.start).as_secs_f64()
            };
            let offset = (origin * 48000.).round() as i64;
            let begin = offset.max(0) as usize;
            let end = (offset + (frames as f64 * 48000. / rate).round() as i64).max(0) as usize;
            if begin >= end.min(count) {
                continue;
            }
            let samples = out.get_or_insert_with(|| vec![0i16; count * 2]);
            let mut packet = 0;
            let mut base = 0;
            for i in begin..end.min(count) {
                let at = (i as i64 - offset) as f64 * rate / 48000.;
                let j = (at as usize).min(frames - 1);
                while j >= base + run[packet].frames() {
                    base += run[packet].frames();
                    packet += 1;
                }
                let src = &run[packet].samples;
                let k = 2 * (j - base);
                let next = src
                    .get(k + 2..k + 4)
                    .or_else(|| run.get(packet + 1).map(|p| &p.samples[..2]))
                    .unwrap_or(&src[k..k + 2]);
                for c in 0..2 {
                    let a = f64::from(src[k + c]);
                    samples[2 * i + c] = (a + (f64::from(next[c]) - a) * at.fract()).round() as i16;
                }
            }
        }
        out
    }
    pub fn export(&self, folder: &Path, selected: usize, clip: bool) -> Result<PathBuf> {
        self.export_file(folder, selected, clip, None)
    }
    pub fn export_slow(&self, folder: &Path, slow: &SlowMotion) -> Result<PathBuf> {
        self.export_file(folder, 0, true, Some(slow))
    }
    fn export_file(
        &self,
        folder: &Path,
        selected: usize,
        clip: bool,
        slow: Option<&SlowMotion>,
    ) -> Result<PathBuf> {
        fs::create_dir_all(folder)?;
        static SERIAL: AtomicU32 = AtomicU32::new(0);
        let ext = if clip { "mp4" } else { "bmp" };
        let speed_label = slow.map_or("", |s| match s.speed {
            SlowSpeed::Half => "-half-speed",
            SlowSpeed::Quarter => "-quarter-speed",
        });
        let name = format!(
            "VIce-{}-{}{speed_label}.{}",
            SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis(),
            SERIAL.fetch_add(1, Ordering::Relaxed),
            ext
        );
        let hdr = clip
            && slow.is_none()
            && self
                .frames
                .first()
                .and_then(|f| f.encoded.as_ref())
                .is_some_and(|p| p.hdr_hevc.is_some());
        let stem = name.strip_suffix(".mp4").unwrap_or(&name);
        let hdr_dest = folder.join(format!("{stem}-HDR.mp4"));
        let hdr_tmp = hdr_dest.with_extension("partial.mp4");
        let dest = if hdr {
            folder.join(format!("{stem}-SDR.mp4"))
        } else {
            folder.join(name)
        };
        let tmp = dest.with_extension(format!("partial.{ext}"));
        let file = File::create_new(&tmp)?;
        let mut hdr_staged = false;
        let result = (|| {
            if clip {
                drop(file);
                mp4::save(self, &tmp, slow, false)?;
                if hdr {
                    drop(File::create_new(&hdr_tmp)?);
                    hdr_staged = true;
                    mp4::save(self, &hdr_tmp, None, true)?;
                }
            } else {
                let mut w = BufWriter::new(file);
                bmp(
                    &mut w,
                    self.frames.get(selected).context("No selected frame")?,
                )?;
                w.flush()?;
            }
            ensure!(
                !slow.is_some_and(|job| job.progress.canceled.load(Ordering::Relaxed)),
                "Slow-motion export canceled"
            );
            fs::rename(&tmp, &dest)?;
            if hdr {
                if let Err(error) = fs::rename(&hdr_tmp, &hdr_dest) {
                    let _ = fs::remove_file(&dest);
                    return Err(error.into());
                }
                return Ok(hdr_dest);
            }
            Ok(dest)
        })();
        if result.is_err() {
            let _ = fs::remove_file(tmp);
            if hdr_staged {
                let _ = fs::remove_file(hdr_tmp);
            }
        }
        result
    }
}
fn bitmap_info(s: &Shot) -> Vec<u8> {
    let mut v = Vec::new();
    for n in [40, s.w, s.h, 0x00200001, 0, s.w * s.h * 4, 0, 0, 0, 0] {
        v.extend(n.to_le_bytes());
    }
    v
}
fn bmp(w: &mut impl Write, s: &Shot) -> Result<()> {
    if let Some(packet) = &s.encoded {
        return bmp(w, &mp4::decode(s, packet)?);
    }
    w.write_all(b"BM")?;
    w.write_all(&(54 + s.w * s.h * 4).to_le_bytes())?;
    w.write_all(&[0; 4])?;
    w.write_all(&54u32.to_le_bytes())?;
    w.write_all(&bitmap_info(s))?;
    w.write_all(&s.bgrx())?;
    Ok(())
}
pub fn screenshot(f: Frame, folder: &Path) -> Result<PathBuf> {
    let shot = Shot::capture(&f, true)?;
    let time = shot.time;
    drop(f);
    Snapshot {
        frames: vec![Arc::new(shot)],
        audio: vec![],
        fps: FPS,
        start: time,
        end: time + Duration::from_secs_f64(1. / FPS as f64),
    }
    .export(folder, 0, false)
}
pub fn output_dir(custom: &str) -> Result<PathBuf> {
    if !custom.trim().is_empty() {
        let p = PathBuf::from(custom);
        ensure!(p.is_absolute(), "Choose an absolute save folder");
        return Ok(p);
    }
    use windows::Win32::{
        System::Com::CoTaskMemFree,
        UI::Shell::{FOLDERID_Videos, KF_FLAG_DEFAULT, SHGetKnownFolderPath},
    };
    unsafe {
        let p = SHGetKnownFolderPath(&FOLDERID_Videos, KF_FLAG_DEFAULT, None)?;
        let path = p.to_string();
        CoTaskMemFree(Some(p.0.cast()));
        Ok(PathBuf::from(path?).join("VIce Capture"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{capture::Frame, config::Settings};
    #[test]
    fn clip_boundaries_trim_and_short_history() -> Result<()> {
        let origin = Instant::now();
        for (before, after) in [(3, 2), (0, 2), (3, 0), (15, 10)] {
            let mut ring = Replay::default();
            let options = CaptureOptions {
                seconds: 5,
                nvenc: false,
                record_90: false,
                hdr: false,
                memory_saver: false,
                hd: true,
                effects: true,
                before,
                after,
            };
            ring.configure(options);
            let trigger = origin + Duration::from_secs(4);
            for i in 0..=(4 + after) * 30 {
                let time = origin + Duration::from_secs_f64(f64::from(i) / 30.);
                ring.push(Shot {
                    time,
                    w: 4,
                    h: 2,
                    pixels: vec![128; 12].into(),
                    nv12: true,
                    encoded: None,
                });
                if i == 120 {
                    ring.mark(trigger)?;
                    assert!(ring.mark(trigger).is_err());
                }
            }
            let end = trigger + Duration::from_secs(u64::from(after));
            assert!(ring.take_clip(end, false).is_none());
            let clip = ring
                .take_clip(end + Duration::from_secs(1), false)
                .unwrap()?;
            assert_eq!(
                clip.start,
                origin.max(trigger - Duration::from_secs(u64::from(before)))
            );
            assert_eq!(clip.end, end);
            let trimmed = clip.trim(1, 2)?;
            assert_eq!(trimmed.frames.len(), 2);
            assert_eq!(trimmed.start, clip.frames[1].time);
            assert_eq!(trimmed.end, clip.frames[3].time);
            assert!(clip.trim(2, 1).is_err());
            assert!(ring.take_clip(end, true).is_none());
            ring.mark(end)?;
            assert!(ring.configure(options));
        }
        Ok(())
    }

    #[test]
    fn hd_history_preserves_open_snapshots_trim_and_pixels_across_mode_changes() -> Result<()> {
        let mut ring = Replay::default();
        let opt = CaptureOptions {
            seconds: 5,
            hd: true,
            effects: true,
            ..Default::default()
        };
        ring.configure(opt);
        let start = Instant::now();
        let period = opt.period();
        let make = |i: u32, mark: u8| {
            let (w, h) = (128, 72);
            let pixels = (0..w * h * 3 / 2)
                .map(|p| {
                    if p < w * h {
                        (32 + (p % w) / 8 + p / w / 4) as u8 + mark
                    } else if p % 2 == 0 {
                        90 + mark
                    } else {
                        160 - mark
                    }
                })
                .collect::<Vec<u8>>()
                .into();
            Shot {
                time: start + period * i,
                w,
                h,
                pixels,
                nv12: true,
                encoded: None,
            }
        };
        let originals = [make(0, 0), make(1, 0), make(2, 10), make(3, 20)];
        ring.push(originals[0].clone());
        ring.push(originals[1].clone());
        let open = ring.range(start, start + period * 2)?;
        ring.push(originals[2].clone());
        ring.push(originals[3].clone());
        let raw_size = originals[0].pixels.len();
        let deadline = Instant::now() + Duration::from_secs(4);
        while ring.frames[2].pixels.len() == raw_size {
            ensure!(
                Instant::now() < deadline,
                "History worker did not compress both moving pictures"
            );
            ring.hold(start + period * 3);
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(ring.frames[0].pixels.len() < raw_size);
        assert!(Arc::ptr_eq(&ring.frames[0].pixels, &ring.frames[1].pixels));
        assert!(Arc::ptr_eq(&open.frames[0].pixels, &originals[0].pixels));
        assert!(Arc::ptr_eq(&ring.frames[3].pixels, &originals[3].pixels));
        let trimmed = ring.range(start + period, start + period * 3)?;
        assert_eq!(
            (trimmed.start, trimmed.end),
            (start + period, start + period * 3)
        );
        assert_eq!(trimmed.frames.len(), 2);
        for (stored, original) in ring.frames.iter().zip(&originals) {
            assert_eq!(stored.time, original.time);
            assert_eq!(&*stored.nv12_pixels()?, &*original.pixels);
            assert_eq!(stored.bgrx(), original.bgrx());
        }
        // An outstanding result for this timestamp must never replace a new profile's frame.
        ring.push(make(4, 30));
        ring.configure(CaptureOptions { nvenc: true, ..opt });
        let replacement = make(3, 40);
        ring.push(replacement.clone());
        ring.hold(start + period * 4);
        assert!(ring.compression.is_none());
        assert!(Arc::ptr_eq(&ring.frames[0].pixels, &replacement.pixels));
        ring.configure(opt);
        ring.push(make(0, 0));
        ring.push(make(1, 10));
        ring.push(Shot {
            w: 2,
            h: 2,
            pixels: vec![128; 6].into(),
            ..make(2, 0)
        });
        assert!(ring.compression.is_none());
        assert_eq!(ring.frames.len(), 1);
        assert_eq!(&*ring.frames[0].nv12_pixels()?, &[128; 6]);
        Ok(())
    }

    #[test]
    fn live_clock_keeps_delayed_encoder_pictures_and_extends_still_scenes() -> Result<()> {
        let mut ring = Replay::default();
        ring.configure(CaptureOptions {
            seconds: 5,
            nvenc: true,
            record_90: true,
            ..Default::default()
        });
        let start = Instant::now();
        let period = ring.settings.period();
        for i in 0..30u32 {
            ring.hold(start + period * (i + 3));
            ring.push(Shot {
                time: start + period * i,
                w: 4,
                h: 2,
                pixels: vec![i as u8; 12].into(),
                nv12: true,
                encoded: None,
            });
        }
        let clip = ring.snapshot()?;
        assert_eq!(clip.frames.len(), 33);
        for (i, frame) in clip.frames.iter().enumerate() {
            assert_eq!(frame.pixels[0], i.min(29) as u8);
            assert_eq!(frame.time, start + period * i as u32);
        }
        Ok(())
    }

    #[test]
    fn hdmi_pixel_formats_and_full_resolution_screenshots() -> Result<()> {
        let m = Mode::pattern(&Settings {
            width: 1280,
            height: 720,
            ..Default::default()
        });
        let folder = std::env::temp_dir().join(format!("vice-shot-test-{}", std::process::id()));
        let mut b = [20u8, 60, 120, 255].repeat((m.width * m.height) as usize);
        b[..4].copy_from_slice(&[80, 30, 12, 255]);
        let shot = Frame::from_pattern(m, b, 0);
        assert_eq!(Shot::capture(&shot, false)?.w, 640);
        let path = screenshot(shot, &folder)?;
        let bytes = fs::read(&path)?;
        assert_eq!(u32::from_le_bytes(bytes[18..22].try_into()?), 1280);
        let top = 54 + 719 * 1280 * 4;
        assert_eq!(&bytes[top..top + 4], &[80, 30, 12, 255]);
        fs::remove_file(path)?;
        fs::remove_dir(folder)?;
        for (format, data) in [
            (Format::Nv12, vec![16, 235, 16, 235, 128, 128]),
            (Format::Yuy2, vec![16, 128, 235, 128, 16, 128, 235, 128]),
            (Format::Uyvy, vec![128, 16, 128, 235, 128, 16, 128, 235]),
        ] {
            let stride = if format == Format::Nv12 { 2 } else { 4 };
            let mode = Mode {
                width: 2,
                height: 2,
                stride,
                format,
                full_range: false,
                ..m
            };
            let image = Shot::capture(&Frame::from_pattern(mode, data, 1), true)?;
            assert_eq!(&image.pixels[..8], &[0, 0, 0, 255, 255, 255, 255, 255]);
        }
        Ok(())
    }

    #[test]
    fn clean_replay_preserves_rgb_and_shares_only_exact_repeats() -> Result<()> {
        let m = Mode::pattern(&Settings {
            width: 64,
            height: 36,
            ..Default::default()
        });
        let mut source: Vec<u8> = (0..m.width * m.height)
            .flat_map(|i| [(i >> 3) as u8, i as u8, (i / 31) as u8, 255])
            .collect();
        let frame = Frame::from_pattern(m, source.clone(), 0);
        let clean = Shot::capture(&frame, false)?;
        assert_eq!(clean.pixels.len(), (m.width * m.height * 3) as usize);
        assert_eq!(clean.bgrx(), Shot::capture(&frame, true)?.bgrx());
        let mut ring = Replay::default();
        ring.reset(5);
        ring.push(clean.clone());
        let same = Frame::from_pattern(m, source.clone(), 1);
        ring.push(Shot {
            time: clean.time + PERIOD,
            ..Shot::capture(&same, false)?
        });
        assert!(Arc::ptr_eq(&ring.frames[0].pixels, &ring.frames[1].pixels));
        source[0] ^= 1;
        let different = Frame::from_pattern(m, source, 2);
        ring.push(Shot {
            time: clean.time + PERIOD * 2,
            ..Shot::capture(&different, false)?
        });
        assert_eq!(ring.frames.len(), 3);
        assert!(!Arc::ptr_eq(&ring.frames[1].pixels, &ring.frames[2].pixels));
        for (i, value) in [7, 7, 8].into_iter().enumerate() {
            let mut shot = clean.clone();
            shot.time += PERIOD * (i as u32 + 3);
            shot.encoded = Some(Arc::new(AccessUnit {
                width: 1920,
                height: 1080,
                h264: vec![value; 100],
                ..Default::default()
            }));
            ring.push(shot);
        }
        let packet = |i: usize| ring.frames[i].encoded.as_ref().unwrap();
        assert!(Arc::ptr_eq(packet(3), packet(4)));
        assert!(!Arc::ptr_eq(packet(4), packet(5)));
        Ok(())
    }
    #[test]
    fn clip_audio_preserves_real_device_gaps_and_resamples_across_packets() {
        let start = Instant::now();
        let mut ring = Replay::default();
        ring.reset(5);
        for (time, pos, amp) in [(0, 0, 1000), (10, 441, 2000), (30, 1323, 3000)] {
            ring.sound.add_packet(
                Track::Game,
                start + Duration::from_millis(time),
                44100,
                vec![amp; 882],
                Some(pos),
                false,
            );
        }
        let snap = Snapshot {
            frames: vec![],
            audio: ring.sound.packets.lock().unwrap().iter().cloned().collect(),
            fps: 30,
            start,
            end: start + Duration::from_millis(40),
        };
        let out = snap.audio(Track::Game, start, 1920).unwrap();
        assert!((1000..2000).contains(&out[479 * 2]));
        assert_eq!(out[480 * 2], 2000);
        assert!(out[960 * 2..1440 * 2].iter().all(|s| *s == 0));
        assert_eq!(out[1440 * 2], 3000);
    }

    #[test]
    fn scrub_and_export_keep_clean_pixels_and_synchronized_audio() -> Result<()> {
        let d = std::env::temp_dir().join(format!("vice-rewind-test-{}", std::process::id()));
        fs::create_dir_all(&d)?;
        let m = Mode::pattern(&Settings {
            width: 640,
            height: 360,
            ..Default::default()
        });
        let now = Instant::now();
        let mut ring = Replay::default();
        ring.reset(5);
        for i in 0..105 {
            let mut pixels = [i as u8, 17, 50, 255].repeat(640 * 360);
            for y in 0..360 {
                let x = (i as usize * 6 + y / 3) % 580;
                for p in pixels[(y * 640 + x) * 4..(y * 640 + x + 60) * 4].chunks_exact_mut(4) {
                    p.copy_from_slice(&[139, 194, 244, 255]);
                }
            }
            crate::capture::game_hud(&mut pixels, 640, 360, i * 2);
            let mut f = Frame::from_pattern(m, pixels, i);
            f.received = now + PERIOD * i as u32;
            ring.record(&f)?;
        }
        let start = ring.snapshot()?.start;
        ring.sound.add(
            start + Duration::from_millis(100),
            48000,
            (0..4800)
                .flat_map(|i| {
                    let tone = if (i / 48) % 2 == 0 { 999 } else { -999 };
                    [tone, tone]
                })
                .collect(),
        );
        let s = ring.snapshot()?;
        assert_eq!(s.frames.len(), 75);
        assert_eq!(s.frames[0].pixels[0], 30);
        let sound = s.audio(Track::Game, start, 48000).unwrap();
        assert_eq!(sound[9599], 0);
        assert_eq!(sound[9600], 999);
        assert_eq!(sound[19200], 0);
        let trimmed = s.trim(2, 3)?;
        assert_eq!(trimmed.pcm().unwrap()[..2], [-999, -999]);
        let bmp = s.export(&d, 3, false)?;
        let clip = s.export(&d, 0, true)?;
        assert_eq!(fs::read(&bmp)?[54], 33);
        mp4::verify(&clip)?;
        if let Some(out) = std::env::var_os("VICE_REPLAY_QA_EXPORT") {
            fs::copy(&clip, out)?;
        }
        fs::remove_file(bmp)?;
        fs::remove_file(clip)?;
        fs::remove_dir(d)?;
        ring.reset(0);
        assert!(ring.snapshot().is_err());
        assert_eq!(s.frames.len(), 75);
        Ok(())
    }
}
