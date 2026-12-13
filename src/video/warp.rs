use super::*;
use crate::config::Settings;

const W: usize = 320;
const H: usize = 180;

// Sparse optical flow on raw luma. Match textured patches across the view so
// a moving character or a single scrolling menu cannot steer the whole frame.
fn pan(old: &[u8], new: &[u8]) -> [f32; 2] {
    let mut votes = Vec::with_capacity(15);
    for y in [36, 90, 144] {
        for x in [32, 96, 160, 224, 288] {
            let center = y * W + x;
            let cost = |dx: i32, dy: i32| {
                let offset = (center as i32 + dy * W as i32 + dx) as usize;
                let mut sum = 0u32;
                for row in (0..12).step_by(2) {
                    // Stagger both axes to avoid locking onto one phase of a 2px grid.
                    for col in (0..12).step_by(2) {
                        let i = (row + (col / 2) % 2) * W + (row / 2) % 2;
                        sum += old[center + i + col].abs_diff(new[offset + i + col]) as u32;
                    }
                }
                sum
            };
            let still = cost(0, 0);
            if still < 36 * 4 {
                continue;
            }
            let mut best = (still, 0, 0);
            let mut second = still;
            for dy in -6..=6 {
                for dx in -9..=9 {
                    if dx == 0 && dy == 0 {
                        continue;
                    }
                    let error = cost(dx, dy);
                    if error < best.0 {
                        second = best.0;
                        best = (error, dx, dy);
                    } else {
                        second = second.min(error);
                    }
                }
            }
            if best.0 < 36 * 18 && best.0 * 5 < still * 4 && best.0 + 12 < second {
                votes.push([best.1, best.2]);
            }
        }
    }
    if votes.len() < 8 {
        return [0.; 2];
    }
    let median = [0, 1].map(|axis| {
        votes.sort_unstable_by_key(|v| v[axis]);
        votes[votes.len() / 2][axis]
    });
    let mut sum = [0, 0];
    let mut count = 0;
    for v in votes {
        if (v[0] - median[0]).abs() <= 1 && (v[1] - median[1]).abs() <= 1 {
            sum[0] += v[0];
            sum[1] += v[1];
            count += 1;
        }
    }
    if count < 8 {
        return [0.; 2];
    }
    [sum[0] as f32 / count as f32, sum[1] as f32 / count as f32]
}

#[test]
fn pan_requires_consistent_background_motion() {
    let texture: Vec<u8> = (0..W * H)
        .map(|i| {
            ((i as u32).wrapping_mul(2654435761).rotate_left(13)
                ^ (i as u32).wrapping_mul(i as u32) >> 5) as u8
        })
        .collect();
    let mut moved = texture.clone();
    assert_eq!(pan(&texture, &moved), [0., 0.]);
    moved[80 * W..120 * W].rotate_right(3);
    assert_eq!(pan(&texture, &moved), [0., 0.]);
    moved.clone_from(&texture);
    moved.rotate_left(2 * W - 3);
    assert_eq!(pan(&texture, &moved), [3., -2.]);
    assert_eq!(pan(&moved, &texture), [-3., 2.]);
}

// Cap the prediction horizon when measured camera motion changes direction or
// speed. With no background motion, local GPU optical flow can still predict.
fn prediction_gain(prior: [f32; 2], motion: [f32; 2], dt: f32) -> f32 {
    let speed = motion[0].hypot(motion[1]);
    let previous_speed = prior[0].hypot(prior[1]);
    let dot = prior[0] * motion[0] + prior[1] * motion[1];
    if previous_speed >= 2.0 && (speed < 0.5 || dot < 0.65 * previous_speed * speed) {
        return 0.2;
    }
    let speed_at_30 = speed * 33.333 / dt.max(4.);
    let cap = (4.5 / speed_at_30.max(4.5)).max(0.35);
    if speed - previous_speed > 4.0 {
        cap.min(0.5)
    } else {
        cap
    }
}

#[test]
fn prediction_tapers_on_camera_turns_and_stops() {
    assert_eq!(prediction_gain([3., 0.], [3., 0.], 33.333), 1.);
    assert_eq!(prediction_gain([3., 0.], [-3., 0.], 33.333), 0.2);
    assert_eq!(prediction_gain([3., 0.], [0., 3.], 33.333), 0.2);
    assert_eq!(prediction_gain([3., 0.], [0., 0.], 33.333), 0.2);
    assert_eq!(prediction_gain([0., 0.], [0., 0.], 33.333), 1.);
    assert!(prediction_gain([7., 0.], [7., 0.], 33.333) < 0.7);
    assert!(prediction_gain([0., 0.], [7., 0.], 33.333) <= 0.5);
}

#[derive(Default)]
pub(super) struct Warp {
    previous: Vec<u8>,
    current: Vec<u8>,
    last_pts: Option<i64>,
    last_pan: [f32; 2],
    prediction_gain: f32,
    shift: [f32; 2],
    generated_only: bool,
    shader: Option<ID3D11PixelShader>,
    scratch: Option<(Texture, (u32, u32), bool)>,
    failed: bool,
    draws: u64,
}

impl Video {
    pub fn warp_draws(&self) -> u64 {
        self.warp.as_ref().map_or(0, |w| w.draws)
    }
    pub(super) fn prediction_hint(&self, mode: Mode) -> u32 {
        let motion = self.warp.as_ref().map_or([0.; 2], |w| w.last_pan);
        let x = (motion[0] * mode.width as f32 / (2 * W) as f32)
            .round()
            .clamp(-127., 127.) as i8;
        let y = (motion[1] * mode.height as f32 / (2 * H) as f32)
            .round()
            .clamp(-127., 127.) as i8;
        (1 << 16) | (u32::from(y as u8) << 8) | u32::from(x as u8)
    }

    pub(super) fn prediction_gain(&self) -> f32 {
        self.warp.as_ref().map_or(1., |w| w.prediction_gain)
    }

    pub fn warp_failed(&self) -> bool {
        self.warp.as_ref().is_some_and(|w| w.failed)
    }
    pub fn reset_warp(&mut self) {
        self.warp = None;
    }
    pub fn track_warp(
        &mut self,
        frame: &Frame,
        settings: &Settings,
        enabled: bool,
        reset: bool,
    ) -> Result<()> {
        if !enabled {
            self.reset_warp();
            return Ok(());
        }
        let warp = self.warp.get_or_insert_with(Warp::default);
        if warp.failed {
            return Ok(());
        }
        let mode = frame.mode;
        warp.current.resize(W * H, 0);
        frame.with_plane(|p| {
            for y in 0..H {
                let sy = (2 * y + 1) * mode.height as usize / (2 * H);
                for x in 0..W {
                    let sx = (2 * x + 1) * mode.width as usize / (2 * W);
                    warp.current[y * W + x] = crate::looks::luma(mode, &p, sx, sy) as u8;
                }
            }
            Ok(())
        })?;
        let dt = warp
            .last_pts
            .replace(frame.timestamp)
            .map_or(0., |t| frame.timestamp.saturating_sub(t) as f32 / 10000.);
        let motion = if reset || !(4.0..=75.0).contains(&dt) {
            [0.; 2]
        } else {
            pan(&warp.previous, &warp.current)
        };
        std::mem::swap(&mut warp.previous, &mut warp.current);
        // Require two agreeing intervals. Drop prediction immediately on a stop,
        // reversal, missing frame or scene cut. Never integrate a prior offset.
        let prior = std::mem::replace(&mut warp.last_pan, motion);
        warp.prediction_gain = if reset {
            0.
        } else {
            prediction_gain(prior, motion, dt)
        };
        warp.shift = [0.; 2];
        warp.generated_only = settings.warp_generated_only;
        if motion[0] * prior[0] + motion[1] * prior[1] > 0.
            && (motion[0] - prior[0]).abs() <= 2.
            && (motion[1] - prior[1]).abs() <= 2.
        {
            let fraction =
                (settings.warp_ms as f32 / dt).min(1.) * settings.warp_strength as f32 / 100.;
            warp.shift = [motion[0] / W as f32, motion[1] / H as f32]
                .map(|v| (v * fraction).clamp(-0.012, 0.012));
        }
        Ok(())
    }
}

impl Warp {
    pub(super) fn target(
        &mut self,
        device: &ID3D11Device,
        size: (u32, u32),
        native: bool,
        image: Image,
    ) -> Option<Texture> {
        if self.failed
            || self.shift == [0.; 2]
            || (self.generated_only && image != Image::Generated)
        {
            return None;
        }
        let mut prepare = || -> Result<Texture> {
            if self.shader.is_none() {
                self.shader = Some(unsafe { pixel(device, s!("predictPan"))? });
            }
            if self
                .scratch
                .as_ref()
                .is_none_or(|(_, dims, hdr)| *dims != size || *hdr != native)
            {
                let format = if native {
                    DXGI_FORMAT_R10G10B10A2_UNORM
                } else {
                    COLOR
                };
                self.scratch = Some((
                    unsafe { Texture::create(device, size.0, size.1, format, true)? },
                    size,
                    native,
                ));
            }
            Ok(self.scratch.as_ref().unwrap().0.clone())
        };
        match prepare() {
            Ok(t) => {
                self.draws += 1;
                Some(t)
            }
            Err(error) => {
                eprintln!("Frame Warp unavailable · {error:#}");
                self.failed = true;
                None
            }
        }
    }
    pub(super) fn draw(
        &self,
        video: &Video,
        source: &Texture,
        destination: &Option<ID3D11RenderTargetView>,
        area: D3D11_VIEWPORT,
    ) {
        unsafe {
            video.set_constants(
                video.frames.as_ref().unwrap().mode,
                self.shift[0].to_bits(),
                self.shift[1].to_bits(),
            );
            video.draw(
                self.shader.as_ref().unwrap(),
                destination,
                std::slice::from_ref(&source.view),
                area,
            );
        }
    }
}
