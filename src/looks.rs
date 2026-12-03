use crate::capture::{Format, Mode, Plane};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::{fs, path::Path};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Look {
    #[default]
    Original,
    Warm,
    Cool,
    Cube,
}

pub struct Lut {
    pub size: u32,
    pub domain: [[f32; 3]; 2],
    pub colors: Vec<[f32; 4]>,
}
impl Lut {
    pub fn load(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        ensure!(
            fs::metadata(path)
                .with_context(|| format!("Opening LUT {}", path.display()))?
                .len()
                <= 32 * 1024 * 1024,
            "LUT exceeds 32 MiB"
        );
        Self::parse(&fs::read_to_string(path)?)
    }
    fn parse(text: &str) -> Result<Self> {
        let mut size = None;
        let mut domain = [[0.; 3], [1.; 3]];
        let mut colors = Vec::new();
        for line in text.trim_start_matches('\u{feff}').lines() {
            let mut words = line.split('#').next().unwrap_or("").split_whitespace();
            let Some(head) = words.next() else { continue };
            let triple = |v: &[&str]| -> Result<[f32; 3]> {
                ensure!(v.len() == 3, "Expected three LUT components");
                let values = [v[0].parse::<f32>()?, v[1].parse()?, v[2].parse()?];
                ensure!(values.iter().all(|x| x.is_finite()), "Non-finite LUT entry");
                Ok(values)
            };
            match head {
                "TITLE" => continue,
                "LUT_3D_SIZE" => {
                    let n = words.next().context("Missing LUT size")?.parse::<u32>()?;
                    ensure!(
                        size.is_none() && (2..=65).contains(&n) && words.next().is_none(),
                        "Expected a single 2–65 point 3D LUT"
                    );
                    size = Some(n);
                    colors.reserve((n * n * n) as usize);
                }
                "DOMAIN_MIN" | "DOMAIN_MAX" => {
                    domain[usize::from(head == "DOMAIN_MAX")] = triple(&words.collect::<Vec<_>>())?
                }
                "LUT_1D_SIZE" => bail!("Choose a 3D LUT"),
                _ => {
                    let n = size.context("Expected LUT_3D_SIZE before color data")?;
                    ensure!(colors.len() < (n * n * n) as usize, "Too many LUT entries");
                    let [r, g, b] =
                        triple(&std::iter::once(head).chain(words).collect::<Vec<_>>())?;
                    colors.push([r, g, b, 1.]);
                }
            }
        }
        let n = size.context("Missing LUT_3D_SIZE")?;
        ensure!(
            colors.len() == (n * n * n) as usize && (0..3).all(|i| domain[0][i] < domain[1][i]),
            "Incomplete LUT or invalid domain"
        );
        Ok(Self {
            size: n,
            domain,
            colors,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MapSample {
    pub rect: [f32; 4],
    edges: [i16; 32],
}
pub fn luma(mode: Mode, p: &Plane<'_>, x: usize, y: usize) -> i16 {
    let x = x.min(mode.width as usize - 1);
    let y = y.min(mode.height as usize - 1);
    let row = p.offset
        + (if p.flipped {
            mode.height as usize - 1 - y
        } else {
            y
        }) * p.stride;
    match mode.format {
        Format::Nv12 => p.data[row + x] as i16,
        Format::P010 => p.data[row + 2 * x + 1] as i16,
        Format::Yuy2 => p.data[row + x * 2] as i16,
        Format::Uyvy => p.data[row + x * 2 + 1] as i16,
        Format::Bgrx => {
            let i = row + x * 4;
            ((u32::from(p.data[i]) * 19
                + u32::from(p.data[i + 1]) * 183
                + u32::from(p.data[i + 2]) * 54)
                >> 8) as i16
        }
        Format::Mjpeg => 0,
    }
}
impl MapSample {
    // Signed inner/outer luma at each of eight probes along the four edges.
    // Keep the coordinates identical to saved border samples.
    fn probes(rect: [f32; 4], m: Mode, p: &Plane<'_>, i: usize, distance: f32) -> [i16; 2] {
        let [l, t, r, b] = rect;
        let sample = |x: f32, y: f32| {
            luma(
                m,
                p,
                (x * m.width as f32) as usize,
                (y * m.height as f32) as usize,
            )
        };
        let k = ((i % 8) as f32 + 0.5) / 8.;
        let (x, y, dx, dy) = match i / 8 {
            0 => (l + (r - l) * k, t, 0., 1.),
            1 => (l + (r - l) * k, b, 0., -1.),
            2 => (l, t + (b - t) * k, 1., 0.),
            _ => (r, t + (b - t) * k, -1., 0.),
        };
        let dx = dx * distance / m.width as f32;
        let dy = dy * distance / m.height as f32;
        [sample(x + dx, y + dy), sample(x - dx, y - dy)]
    }
    pub fn learn(rect: [f32; 4], m: Mode, p: &Plane<'_>) -> Result<Self> {
        ensure!(
            rect.iter().all(|&v| (0.0..=1.0).contains(&v))
                && rect[2] - rect[0] > 0.015
                && rect[3] - rect[1] > 0.015,
            "Draw around the minimap border"
        );
        let edges = std::array::from_fn(|i| {
            let [inside, outside] = Self::probes(rect, m, p, i, 3.);
            inside - outside
        });
        ensure!(
            edges.iter().filter(|e| e.abs() >= 18).count() >= 8,
            "Too little visible border. Draw tightly around the minimap."
        );
        Ok(Self { rect, edges })
    }
    pub fn present(&self, m: Mode, p: &Plane<'_>) -> bool {
        if !valid_region(self.rect) {
            return false;
        }
        let probes: [[i16; 2]; 32] = std::array::from_fn(|i| Self::probes(self.rect, m, p, i, 3.));
        let mut total = 0;
        let mut matching = 0;
        for (a, [inside, outside]) in self.edges.iter().copied().zip(probes) {
            if a.unsigned_abs() >= 18 {
                let b = inside - outside;
                total += 1;
                matching += i32::from(a.signum() == b.signum() && b.abs() >= 12);
            }
        }
        if total >= 8 && matching * 4 >= total * 3 {
            return true;
        }
        // A translucent map can be lighter than one environment and darker
        // than another. Accept a change of polarity only for a four-sided
        // outline learned at this exact position. Isolated texture and menu
        // dividers should not pass as a map.
        if total < 22 {
            return false;
        }
        let mut sides = [0u8; 4];
        for (i, [inside, outside]) in probes.into_iter().enumerate() {
            let edge = (inside - outside).abs();
            if self.edges[i].unsigned_abs() < 18 || edge < 12 {
                continue;
            }
            let [far_in, far_out] = Self::probes(self.rect, m, p, i, 9.);
            let inner_texture = (inside - far_in).abs();
            let outer_texture = (outside - far_out).abs();
            if edge >= inner_texture.min(outer_texture) + 6
                && 2 * edge >= inner_texture + outer_texture
            {
                sides[i / 8] += 1;
            }
        }
        sides.iter().all(|&n| n >= 4)
            && sides.iter().filter(|&&n| n >= 5).count() >= 3
            && sides.iter().sum::<u8>() >= 22
    }
}

pub fn default_subtitle_region() -> [f32; 4] {
    [0.20, 0.66, 0.80, 0.96]
}
pub fn valid_region(r: [f32; 4]) -> bool {
    r.iter().all(|&v| (0.0..=1.0).contains(&v)) && r[2] - r[0] > 0.015 && r[3] - r[1] > 0.015
}
// Require a run of narrow bright strokes with dark neighbors before protecting text.
pub fn subtitle_band(m: Mode, p: &Plane<'_>, region: [f32; 4]) -> [f32; 4] {
    if !valid_region(region) {
        return [0.; 4];
    }
    let w = m.width as usize;
    let h = m.height as usize;
    let dx = (w / 960).max(1);
    let dy = (h / 540).max(1);
    // PQ puts 100-nit white near the middle of the luma range.
    let bright_stroke = if m.hdr10 { 126 } else { 197 };
    let mut minx = w;
    let mut maxx = 0;
    let mut miny = h;
    let mut maxy = 0;
    for y in ((h as f32 * region[1]) as usize..(h as f32 * region[3]) as usize).step_by(dy * 2) {
        let mut first = 0;
        let mut last = 0;
        let mut strokes = 0;
        for x in ((w as f32 * region[0]) as usize..(w as f32 * region[2]) as usize).step_by(dx * 2)
        {
            if luma(m, p, x, y) > bright_stroke
                && (luma(m, p, x.saturating_sub(dx * 2), y) < 80 || luma(m, p, x + dx * 2, y) < 80)
            {
                if x - last > dx * 36 {
                    first = x;
                    strokes = 0;
                }
                if strokes == 0 {
                    first = x;
                }
                last = x;
                strokes += 1;
                if strokes >= 6 && last - first >= dx * 16 {
                    minx = minx.min(first);
                    maxx = maxx.max(last);
                    miny = miny.min(y);
                    maxy = maxy.max(y);
                }
            }
        }
    }
    if maxy <= miny || maxy - miny > h / 7 {
        return [0.; 4];
    }
    [
        minx.saturating_sub(dx * 6) as f32 / w as f32,
        miny.saturating_sub(dy * 6) as f32 / h as f32,
        (maxx + dx * 6) as f32 / w as f32,
        (maxy + dy * 6) as f32 / h as f32,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{capture::game_hud, config::Settings};
    #[test]
    fn minimap_and_subtitles_follow_gameplay_menu_and_return() -> Result<()> {
        let m = Mode::pattern(&Settings {
            width: 640,
            height: 360,
            ..Default::default()
        });
        let mut learned = None;
        for frame in [0, 45, 110, 120] {
            let mut image = vec![40u8; 640 * 360 * 4];
            game_hud(&mut image, 640, 360, frame);
            let p = Plane {
                data: &image,
                stride: 640 * 4,
                offset: 0,
                flipped: false,
            };
            if learned.is_none() {
                learned = Some(MapSample::learn([0.0625, 0.75, 0.25, 337. / 360.], m, &p)?);
            }
            assert_eq!(learned.as_ref().unwrap().present(m, &p), frame != 110);
            assert_eq!(
                subtitle_band(m, &p, default_subtitle_region())[2] > 0.,
                frame != 110
            );
            assert_eq!(subtitle_band(m, &p, [0., 0., 0.5, 0.25]), [0.; 4]);
        }
        Ok(())
    }
    #[test]
    fn minimap_survives_a_brighter_background_and_releases_on_menus() -> Result<()> {
        let (w, h) = (640usize, 360usize);
        let mode = Mode::pattern(&Settings {
            width: w as u32,
            height: h as u32,
            ..Default::default()
        });
        let rect = [0.025, 0.75, 0.25, 0.95];
        let make = |background: u8, map: bool, menu_rows: bool| {
            let mut data = vec![0; w * h * 4];
            for (i, pixel) in data.chunks_exact_mut(4).enumerate() {
                let (x, y) = (i % w, i / w);
                let inside = (16..160).contains(&x) && (270..342).contains(&y);
                let luma = if map && inside {
                    115
                } else if menu_rows && (270..342).contains(&y) {
                    55
                } else {
                    background
                };
                pixel.fill(luma);
            }
            data
        };
        fn plane(data: &[u8], width: usize) -> Plane<'_> {
            Plane {
                data,
                stride: width * 4,
                offset: 0,
                flipped: false,
            }
        }
        let initial = make(35, true, false);
        let learned = MapSample::learn(rect, mode, &plane(&initial, w))?;
        for (bg, map, rows) in [
            (30, true, false),
            (215, true, false),
            (215, false, false),
            (215, false, true),
        ] {
            let data = make(bg, map, rows);
            assert_eq!(learned.present(mode, &plane(&data, w)), map);
        }
        Ok(())
    }
    #[test]
    fn cube_validates_size_data_and_domain() {
        let text = "TITLE \"sample\"\nLUT_3D_SIZE 2\nDOMAIN_MIN -1 0 0\nDOMAIN_MAX 1 1 2\n"
            .to_owned()
            + &"0.2 0.3 0.4 # entry\n".repeat(8);
        assert_eq!(Lut::parse(&text).unwrap().domain[0][0], -1.);
        assert!(Lut::parse(&text.replace("0.2", "NaN")).is_err());
        assert!(Lut::parse(&text.replace("SIZE 2", "SIZE 65")).is_err());
        assert!(Lut::parse(&text.replace("1 1 2", "-2 1 2")).is_err());
    }
}
