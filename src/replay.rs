use crate::capture::{Format, Frame, Mode, Plane};
#[path = "replay_mp4.rs"]
mod mp4;
use anyhow::{Context, Result, ensure};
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
const FPS: u32 = 15;
#[cfg(test)]
const PERIOD: Duration = Duration::from_nanos(1_000_000_000 / FPS as u64);
#[derive(Clone)]
pub struct Shot {
    pub time: Instant,
    pub w: u32,
    pub h: u32,
    pub pixels: Arc<[u8]>,
    pub nv12: bool,
    pub encoded: Option<Arc<AccessUnit>>,
}
pub struct AccessUnit {
    pub width: u32,
    pub height: u32,
    pub h264: Vec<u8>,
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
        let mut pixels = vec![0; (w * h * 4) as usize];
        f.with_plane(|p| {
            for y in 0..h {
                let sy = ((2 * y + 1) * m.height / (2 * h)).min(m.height - 1);
                let row = if p.flipped { m.height - 1 - sy } else { sy };
                let pos = p.offset + row as usize * p.stride;
                if w == m.width && m.format == Format::Bgrx {
                    let dest = ((h - 1 - y) * w * 4) as usize;
                    let len = w as usize * 4;
                    pixels[dest..dest + len].copy_from_slice(&p.data[pos..pos + len]);
                    continue;
                }
                for x in 0..w {
                    let sx = (((2 * x + 1) * m.width / (2 * w)).min(m.width - 1)) as usize;
                    let out = (((h - 1 - y) * w + x) * 4) as usize;
                    if m.format == Format::Bgrx {
                        pixels[out..out + 4]
                            .copy_from_slice(&p.data[pos + sx * 4..pos + sx * 4 + 4]);
                    } else {
                        pixels[out..out + 4].copy_from_slice(&yuv(m, &p, pos, sx, sy as usize));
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
    pub fn bgrx(&self) -> std::borrow::Cow<'_, [u8]> {
        if !self.nv12 {
            return std::borrow::Cow::Borrowed(&self.pixels);
        }
        let (w, h) = (self.w as usize, self.h as usize);
        let (ys, uv) = self.pixels.split_at(w * h);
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
struct Packet {
    start: Instant,
    rate: u32,
    samples: Vec<i16>,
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
    pub fn add(&self, start: Instant, rate: u32, samples: Vec<i16>) {
        let seconds = self.seconds.load(Ordering::Relaxed);
        if seconds == 0 || rate == 0 {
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
            start,
            rate,
            samples,
        }));
    }
}
#[derive(Default)]
pub struct Replay {
    frames: VecDeque<Arc<Shot>>,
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
        if self.nvenc {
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
        self.sound.seconds.store(
            if opt.seconds == 0 {
                0
            } else {
                opt.seconds.max(opt.before + opt.after) + 1
            },
            Ordering::Relaxed,
        );
        self.frames.clear();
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
    pub fn push(&mut self, shot: Shot) {
        if self
            .frames
            .back()
            .is_some_and(|s| (s.w, s.h) != (shot.w, shot.h))
        {
            self.frames.clear();
            self.pending = None;
        }
        if self.frames.back().is_some_and(|s| s.time >= shot.time) {
            return;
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
    }
    pub fn hold(&mut self, time: Instant) {
        if let Some(last) = self.frames.back()
            && time.saturating_duration_since(last.time) >= self.settings.period() * 2
        {
            let mut shot = (**last).clone();
            shot.time = time;
            self.push(shot);
        }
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
        Ok(Snapshot {
            frames: self.frames.range(a..b).cloned().collect(),
            audio: self
                .sound
                .packets
                .lock()
                .unwrap()
                .iter()
                .filter(|p| {
                    p.start < end
                        && p.start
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
            .frames
            .back()
            .context("Enable Instant replay in Display and let a few frames arrive")?;
        let end = last.time + self.settings.period();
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
            self.frames
                .back()
                .is_some_and(|s| now.saturating_duration_since(s.time) < Duration::from_secs(1)),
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
        let available = self.frames.back()?.time + self.settings.period();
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
            self.start,
            (self.end.duration_since(self.start).as_secs_f64() * 48000.).round() as usize,
        )
    }
    fn audio(&self, start: Instant, count: usize) -> Option<Vec<i16>> {
        let end = start + Duration::from_secs_f64(count as f64 / 48000.);
        let mut out = None;
        for p in &self.audio {
            let duration = Duration::from_secs_f64((p.samples.len() / 2) as f64 / p.rate as f64);
            if p.start >= end || p.start + duration <= start {
                continue;
            }
            let dst = p.start.saturating_duration_since(start).as_secs_f64() * 48000.;
            let skip = start.saturating_duration_since(p.start).as_secs_f64() * p.rate as f64;
            let samples = out.get_or_insert_with(|| vec![0i16; count * 2]);
            let dest = dst.round() as usize;
            for i in dest..count {
                let j = ((i - dest) as f64 * p.rate as f64 / 48000. + skip).floor() as usize;
                if j >= p.samples.len() / 2 {
                    break;
                }
                samples[i * 2..i * 2 + 2].copy_from_slice(&p.samples[j * 2..j * 2 + 2]);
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
        let dest = folder.join(name);
        let tmp = dest.with_extension(format!("partial.{ext}"));
        let file = File::create_new(&tmp)?;
        let result = (|| {
            if clip {
                drop(file);
                mp4::save(self, &tmp, slow)?;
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
            Ok(dest)
        })();
        if result.is_err() {
            let _ = fs::remove_file(tmp);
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
        let sound = s.audio(start, 48000).unwrap();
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
