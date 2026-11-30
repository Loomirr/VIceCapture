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
        atomic::{AtomicU32, Ordering},
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

pub const FPS: u32 = 15;
const PERIOD: Duration = Duration::from_nanos(1_000_000_000 / FPS as u64);
pub struct Shot {
    pub time: Instant,
    pub w: u32,
    pub h: u32,
    pub pixels: Vec<u8>,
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
            pixels,
        })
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
#[derive(Default)]
pub struct Sound {
    seconds: AtomicU32,
    packets: Mutex<VecDeque<Arc<Packet>>>,
}
impl Sound {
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
        }) || q.len() > 4096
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
    pub sound: Arc<Sound>,
}
impl Replay {
    pub fn reset(&mut self, seconds: u32) {
        self.sound.seconds.store(seconds, Ordering::Relaxed);
        self.frames.clear();
        self.sound.packets.lock().unwrap().clear();
        self.next = None;
    }
    pub fn record(&mut self, f: &Frame) -> Result<()> {
        let seconds = self.sound.seconds.load(Ordering::Relaxed);
        if seconds == 0 || self.next.is_some_and(|n| f.received < n) {
            return Ok(());
        }
        let due = self.next.unwrap_or(f.received);
        self.next = Some(if f.received.saturating_duration_since(due) >= PERIOD {
            f.received + PERIOD
        } else {
            due + PERIOD
        });
        let shot = Shot::capture(f, false)?;
        if self
            .frames
            .back()
            .is_some_and(|s| (s.w, s.h) != (shot.w, shot.h))
        {
            self.frames.clear();
        }
        while self.frames.front().is_some_and(|s| {
            shot.time.saturating_duration_since(s.time) >= Duration::from_secs(seconds as u64)
        }) || self.frames.len() >= (seconds * FPS) as usize
        {
            self.frames.pop_front();
        }
        self.frames.push_back(Arc::new(shot));
        Ok(())
    }
    pub fn snapshot(&self) -> Result<Snapshot> {
        ensure!(
            !self.frames.is_empty(),
            "Enable Instant replay in Display and let a few frames arrive"
        );
        Ok(Snapshot {
            frames: self.frames.iter().cloned().collect(),
            audio: self.sound.packets.lock().unwrap().iter().cloned().collect(),
        })
    }
}
#[derive(Clone)]
pub struct Snapshot {
    pub frames: Vec<Arc<Shot>>,
    audio: Vec<Arc<Packet>>,
}
impl Snapshot {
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
        fs::create_dir_all(folder)?;
        static SERIAL: AtomicU32 = AtomicU32::new(0);
        let ext = if clip { "mp4" } else { "bmp" };
        let name = format!(
            "VIce-{}-{}.{}",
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
                mp4::save(self, &tmp)?;
            } else {
                let mut w = BufWriter::new(file);
                bmp(
                    &mut w,
                    self.frames.get(selected).context("No selected frame")?,
                )?;
                w.flush()?;
            }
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
    w.write_all(b"BM")?;
    w.write_all(&(54 + s.pixels.len() as u32).to_le_bytes())?;
    w.write_all(&[0; 4])?;
    w.write_all(&54u32.to_le_bytes())?;
    w.write_all(&bitmap_info(s))?;
    w.write_all(&s.pixels)?;
    Ok(())
}
pub fn screenshot(f: Frame, folder: &Path) -> Result<PathBuf> {
    let shot = Shot::capture(&f, true)?;
    drop(f);
    Snapshot {
        frames: vec![Arc::new(shot)],
        audio: vec![],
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
        let start = ring.frames.front().unwrap().time;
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
