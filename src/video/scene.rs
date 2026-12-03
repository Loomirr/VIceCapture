use super::{Format, Frame, Result, Video};

const COLS: usize = 24;
const ROWS: usize = 16;

#[derive(Clone, Copy)]
pub struct Signature {
    luma: [u8; COLS * ROWS],
    chroma: [u8; 2],
}

impl Signature {
    fn luma_difference(&self, previous: &Self) -> f32 {
        self.luma
            .iter()
            .zip(&previous.luma)
            .map(|(&a, &b)| u32::from(a.abs_diff(b)))
            .sum::<u32>() as f32
            / self.luma.len() as f32
    }

    fn chroma_difference(&self, previous: &Self) -> u8 {
        self.chroma[0]
            .abs_diff(previous.chroma[0])
            .max(self.chroma[1].abs_diff(previous.chroma[1]))
    }

    pub fn repeats(&self, previous: Self, threshold: f32) -> bool {
        // Averaging removes small capture noise; allow two more codes for chroma rounding.
        self.luma_difference(&previous) <= threshold
            && f32::from(self.chroma_difference(&previous)) <= threshold + 2.
    }

    pub fn scene_cut(&self, previous: &Self) -> bool {
        if self.chroma_difference(previous) > 40 {
            return true;
        }
        if self.luma_difference(previous) <= 45. {
            return false;
        }
        // A pan across fine detail can change most sample points even though the
        // same scene is visible. Check that broad regions changed brightness too.
        let mut change = 0u32;
        for y in (0..ROWS).step_by(4) {
            for x in (0..COLS).step_by(4) {
                let mut tile = 0i32;
                for row in y..y + 4 {
                    for col in x..x + 4 {
                        let i = row * COLS + col;
                        tile += i32::from(self.luma[i]) - i32::from(previous.luma[i]);
                    }
                }
                change += tile.unsigned_abs();
            }
        }
        change > self.luma.len() as u32 * 30
    }
}

impl Video {
    pub fn signature(frame: &Frame) -> Result<Signature> {
        frame.with_plane(|plane| {
            let width = frame.mode.width as usize;
            let height = frame.mode.height as usize;
            let data = plane.data;
            let mut luma = [0; COLS * ROWS];
            let mut color = [0u32; 2];
            for (i, value) in luma.iter_mut().enumerate() {
                let x = (2 * (i % COLS) + 1) * width / (2 * COLS);
                let y = (2 * (i / COLS) + 1) * height / (2 * ROWS);
                let row = plane.offset + y * plane.stride;
                let format = frame.mode.format;
                *value = match format {
                    Format::P010 => data[row + x * 2 + 1],
                    Format::Nv12 => data[row + x],
                    Format::Yuy2 => data[row + x * 2],
                    Format::Uyvy => data[row + x * 2 + 1],
                    Format::Bgrx => {
                        let rgb = &data[row + x * 4..][..3];
                        ((u16::from(rgb[2]) * 54
                            + u16::from(rgb[1]) * 183
                            + u16::from(rgb[0]) * 19)
                            >> 8) as u8
                    }
                    Format::Mjpeg => unreachable!(),
                };
                // A 6×4 chroma grid distinguishes isoluminant cuts without a full
                // chroma-plane scan or another lock on a Media Foundation buffer.
                if i % COLS % 4 != 2 || i / COLS % 4 != 2 {
                    continue;
                }
                let (cb, cr) = match format {
                    Format::Nv12 => {
                        let uv = plane.offset + (height + y / 2) * plane.stride + (x & !1);
                        (data[uv], data[uv + 1])
                    }
                    Format::P010 => {
                        let uv = plane.offset + (height + y / 2) * plane.stride + (x & !1) * 2;
                        (data[uv + 1], data[uv + 3])
                    }
                    Format::Yuy2 | Format::Uyvy => {
                        let p = row + (x & !1) * 2 + usize::from(format == Format::Yuy2);
                        (data[p], data[p + 2])
                    }
                    Format::Bgrx => {
                        let p = row + x * 4;
                        let chroma = |c| ((255 + i16::from(c) - i16::from(*value)) / 2) as u8;
                        (chroma(data[p]), chroma(data[p + 2]))
                    }
                    Format::Mjpeg => unreachable!(),
                };
                color[0] += u32::from(cb);
                color[1] += u32::from(cr);
            }
            let count = (COLS * ROWS / 16) as u32;
            Ok(Signature {
                luma,
                chroma: color.map(|sum| ((sum + count / 2) / count) as u8),
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capture::Mode;
    use crate::config::Settings;

    #[test]
    fn equal_luma_color_cuts_survive_dedup_in_all_capture_formats() -> Result<()> {
        let w = COLS * 2;
        let h = ROWS * 2;
        let signature = |format, second| {
            let (u, v) = if second { (92, 48) } else { (12, 225) };
            let (bytes, row) = match format {
                Format::Bgrx => (
                    if second {
                        [0, 75, 0, 255]
                    } else {
                        [0, 0, 255, 255]
                    }
                    .repeat(w * h),
                    w * 4,
                ),
                Format::Nv12 => ([vec![64; w * h], [u, v].repeat(w * h / 4)].concat(), w),
                Format::P010 => (
                    [[0, 64].repeat(w * h), [0, u, 0, v].repeat(w * h / 4)].concat(),
                    w * 2,
                ),
                Format::Yuy2 => ([64, u, 64, v].repeat(w * h / 2), w * 2),
                Format::Uyvy => ([u, 64, v, 64].repeat(w * h / 2), w * 2),
                Format::Mjpeg => unreachable!(),
            };
            let mode = Mode {
                width: w as u32,
                height: h as u32,
                format,
                stride: row as i32,
                ..Mode::pattern(&Settings::default())
            };
            Video::signature(&Frame::from_pattern(mode, bytes, 0))
        };
        for format in [
            Format::Bgrx,
            Format::Nv12,
            Format::P010,
            Format::Yuy2,
            Format::Uyvy,
        ] {
            let a = signature(format, false)?;
            let b = signature(format, true)?;
            assert_eq!(a.luma, b.luma);
            assert!(a.repeats(a, 0.16));
            assert!(!a.repeats(b, 0.16), "{format:?} lost a distinct picture");
            assert!(a.scene_cut(&b), "{format:?} missed a color cut");
        }
        Ok(())
    }

    #[test]
    fn textured_pan_keeps_interpolation_while_a_full_frame_flash_cuts() {
        let make = |shift| Signature {
            luma: std::array::from_fn(|i| if (i + shift) % 4 < 2 { 180 } else { 30 }),
            chroma: [128; 2],
        };
        let first = make(0);
        let pan = make(2);
        assert!(!first.repeats(pan, 0.16));
        assert!(!first.scene_cut(&pan));
        assert!(first.scene_cut(&Signature {
            luma: [230; COLS * ROWS],
            chroma: first.chroma
        }));
    }
}
