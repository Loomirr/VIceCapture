use super::*;
use crate::config::OriginalSide;
use windows::Win32::UI::WindowsAndMessaging::GetParent;

#[derive(Clone, Copy)]
pub struct Comparison {
    pub side: OriginalSide,
    pub percent: u32,
}

pub(super) struct References {
    pub(super) raw: [Texture; 2],
    sdk_mask: Option<Texture>,
}

#[repr(u32)]
enum WipeEncoding {
    Sdr = 0,
    NativePq = 4,
    SdrToPq = 8,
}

impl Video {
    pub fn begin_comparison(&mut self) -> Result<()> {
        let Some(frames) = &self.frames else {
            return Ok(());
        };
        if self.split_shader.is_none() {
            self.split_shader = Some(unsafe { pixel(&self.device, s!("originalWipe"))? });
        }
        let texture = || unsafe {
            Texture::create(
                &self.device,
                frames.mode.width,
                frames.mode.height,
                COLOR,
                true,
            )
        };
        let raw = [texture()?, texture()?];
        // The upload planes still contain the latest real picture, even on a paused console.
        if let Some((index, format, options)) = self.last_upload {
            self.draw_capture(frames, &raw[index], format, options);
        }
        self.comparison = Some(References {
            raw,
            sdk_mask: None,
        });
        Ok(())
    }

    pub fn end_comparison(&mut self) {
        self.comparison = None;
    }

    pub fn restore_capture(&self) {
        if let (Some(frames), Some((index, format, options))) = (&self.frames, self.last_upload) {
            if let Some(n) = &frames.native {
                n.reset(index);
            }
            if let Some(t) = &self.treatment {
                t.capture(self, frames, index);
            } else {
                self.draw_capture(frames, &frames.anchors[index], format, options);
            }
            self.sync_hdr_engine(index);
        }
    }

    fn split_pixel(&self, split: Comparison, width: u32, height: u32) -> u32 {
        let axis = |size: (u32, u32)| {
            if split.side.horizontal_axis() {
                size.0
            } else {
                size.1
            }
        };
        let length = axis((width, height)).max(2);
        // Fill window can crop our presentation child symmetrically inside its parent.
        let child = axis(client_size(self.window)).max(1);
        let visible = unsafe { GetParent(self.window) }
            .ok()
            .map(|p| axis(client_size(p)))
            .unwrap_or(child)
            .min(child);
        let fraction =
            0.5 + (f64::from(split.percent) / 100. - 0.5) * f64::from(visible) / f64::from(child);
        ((f64::from(length) * fraction).round() as u32).clamp(1, length - 1)
    }

    pub(super) fn draw_reference(
        &self,
        split: Comparison,
        index: usize,
        target: &Option<ID3D11RenderTargetView>,
        viewport: D3D11_VIEWPORT,
    ) -> u32 {
        let raw = &self.comparison.as_ref().unwrap().raw[index].view;
        self.draw_wipe(split, raw, target, viewport, WipeEncoding::Sdr)
    }

    pub(super) fn draw_display_reference(
        &self,
        split: Comparison,
        index: usize,
        viewport: D3D11_VIEWPORT,
    ) {
        let frames = self.frames.as_ref().unwrap();
        let raw = &self.comparison.as_ref().unwrap().raw[index].view;
        let (image, target, encoding) = if self.hdr.active == crate::config::Hdr::Off {
            (raw, &self.back_buffer, WipeEncoding::Sdr)
        } else if let Some(native) = frames.native.as_ref().filter(|_| frames.mode.hdr10) {
            (
                &native.originals[index].view,
                &self.hdr.target,
                WipeEncoding::NativePq,
            )
        } else {
            (raw, &self.hdr.target, WipeEncoding::SdrToPq)
        };
        self.draw_wipe(split, image, target, viewport, encoding);
    }

    fn draw_wipe(
        &self,
        split: Comparison,
        reference: &Option<ID3D11ShaderResourceView>,
        target: &Option<ID3D11RenderTargetView>,
        viewport: D3D11_VIEWPORT,
        encoding: WipeEncoding,
    ) -> u32 {
        let width = viewport.Width.round().max(1.) as u32;
        let height = viewport.Height.round().max(1.) as u32;
        let cut = self.split_pixel(split, width, height);
        let frames = self.frames.as_ref().unwrap();
        unsafe {
            self.set_constants(
                Mode {
                    width,
                    height,
                    ..frames.mode
                },
                cut,
                split.side as u32 | encoding as u32,
            );
            self.draw(
                self.split_shader.as_ref().unwrap(),
                target,
                std::slice::from_ref(reference),
                viewport,
            );
        }
        cut
    }

    pub fn sdk_reference(
        &mut self,
        split: Comparison,
        index: usize,
    ) -> Result<(ID3D11Texture2D, [u32; 4])> {
        let frames = self.frames.as_ref().context("Missing comparison frames")?;
        let (w, h) = (frames.mode.width, frames.mode.height);
        let references = self
            .comparison
            .as_mut()
            .context("Missing original capture")?;
        if references.sdk_mask.is_none() {
            references.sdk_mask =
                Some(unsafe { Texture::create(&self.device, w, h, COLOR, true)? });
        }
        let mask = references.sdk_mask.as_ref().unwrap();
        let target = mask.target.clone();
        let tex = mask.raw.clone();
        unsafe {
            self.context
                .ClearRenderTargetView(target.as_ref().unwrap(), &[0.; 4]);
        }
        let cut = self
            .draw_reference(split, index, &target, full_view(w, h))
            .min(if split.side.horizontal_axis() { w } else { h });
        let region = match split.side {
            OriginalSide::Left => [0, 0, cut, h],
            OriginalSide::Right => [cut, 0, w, h],
            OriginalSide::Top => [0, 0, w, cut],
            OriginalSide::Bottom => [0, cut, w, h],
        };
        Ok((tex, region))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        Playback,
        config::{Engine, Settings},
        timing::Stats,
    };
    use std::time::{Duration, Instant};
    use windows::{Win32::UI::WindowsAndMessaging::*, core::w};

    fn hidden_video(test: impl FnOnce(Video) -> Result<()>) -> Result<()> {
        let adapter = std::env::var("VICE_CAPTURE_TEST_ADAPTER")?;
        let hwnd = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("STATIC"),
                w!(""),
                WS_POPUP,
                0,
                0,
                1280,
                720,
                None,
                None,
                None,
                None,
            )?
        };
        let result = Video::new(hwnd, Some(&adapter)).and_then(test);
        unsafe { DestroyWindow(hwnd)? };
        result
    }

    include!("replay_hdr_tests.rs");

    #[test]
    #[ignore = "requires an explicitly selected GPU"]
    fn optical_flow_predicts_a_future_frame_without_a_future_input() -> Result<()> {
        hidden_video(|mut video| {
            let settings = Settings {
                width: 640,
                height: 360,
                ..Default::default()
            };
            let mode = Mode::pattern(&settings);
            video.set_mode(mode)?;
            video.prepare_flow()?;
            let width = mode.width as usize;
            let height = mode.height as usize;
            let picture = |offset: usize, seq| {
                let mut bytes = vec![255; width * height * 4];
                for y in 0..height {
                    for x in 0..width {
                        let sx = (x + width - offset) % width;
                        let i = (y * width + x) * 4;
                        let tile = (sx / 16 + y / 12 * 53) as u32;
                        let shade = (tile
                            .wrapping_mul(0x9e3779b9)
                            .rotate_left(13)
                            .wrapping_mul(0x85ebca6b)
                            >> 25) as u8;
                        bytes[i..i + 3].fill(40 + shade);
                    }
                }
                Frame::from_pattern(mode, bytes, seq)
            };
            let mut first = picture(0, 1);
            first.timestamp = 0;
            let mut second = picture(12, 2);
            second.timestamp = 333333;
            video.track_warp(&first, &settings, true, true)?;
            video.upload(&first, 0)?;
            video.track_warp(&second, &settings, true, false)?;
            video.upload(&second, 1)?;
            video.optical_flow(0, 1, crate::config::Quality::High, 5, 3, true)?;
            let frames = video.frames.as_ref().unwrap();
            let predicted = readback(&video, &frames.generated.raw)?;
            let held = readback(&video, &frames.anchors[1].raw)?;
            video.upload(&picture(20, 3), 0)?;
            let truth = readback(&video, &video.frames.as_ref().unwrap().anchors[0].raw)?;
            let error = |pixels: &[u8]| -> u64 {
                (20..height - 20)
                    .flat_map(|y| (40..width - 40).map(move |x| (y * width + x) * 4))
                    .map(|i| u64::from(pixels[i].abs_diff(truth[i])))
                    .sum()
            };
            let hold_error = error(&held);
            let prediction_error = error(&predicted);
            eprintln!("Hold error {hold_error}, prediction error {prediction_error}");
            assert!(prediction_error * 4 < hold_error * 3);
            assert_eq!(predicted[..4], held[..4]);

            // Reverse the camera and treat the freshly captured frame as the
            // truth for a camera that immediately settles after the turn.
            let mut reverse = picture(0, 3);
            reverse.timestamp = 666666;
            video.track_warp(&reverse, &settings, true, false)?;
            video.upload(&reverse, 0)?;
            video.optical_flow(1, 0, crate::config::Quality::High, 5, 3, true)?;
            let frames = video.frames.as_ref().unwrap();
            let guarded = readback(&video, &frames.generated.raw)?;
            let settled = readback(&video, &frames.anchors[0].raw)?;
            unsafe {
                video.set_constants(mode, (5.0_f32 / 3.).to_bits(), 1.0_f32.to_bits());
                video.draw(
                    &video.flow.as_ref().unwrap().1,
                    &frames.generated.target,
                    &[
                        frames.anchors[1].view.clone(),
                        frames.anchors[0].view.clone(),
                        frames.motion.view.clone(),
                    ],
                    full_view(mode.width, mode.height),
                );
            }
            let unguarded = readback(&video, &frames.generated.raw)?;
            let deviation = |pixels: &[u8]| -> u64 {
                pixels
                    .chunks_exact(4)
                    .zip(settled.chunks_exact(4))
                    .map(|(pixel, reference)| u64::from(pixel[0].abs_diff(reference[0])))
                    .sum()
            };
            let guarded_error = deviation(&guarded);
            let unguarded_error = deviation(&unguarded);
            eprintln!("Quick turn displacement error {unguarded_error} → {guarded_error}");
            assert!(unguarded_error > 0 && guarded_error * 2 < unguarded_error);
            Ok(())
        })
    }

    #[test]
    #[ignore = "requires an explicitly selected GPU"]
    fn camera_warp_predicts_a_pan_and_stops_on_reversal() -> Result<()> {
        hidden_video(|mut video| {
            let mut settings = Settings {
                width: 640,
                height: 360,
                frame_warp: true,
                warp_ms: 10,
                warp_strength: 100,
                ..Default::default()
            };
            let mode = Mode::pattern(&settings);
            video.set_mode(mode)?;
            let fixture = std::env::var("VICE_CAPTURE_TEST_BGRA")
                .ok()
                .map(std::fs::read)
                .transpose()?;
            let picture = |offset: usize, seq: u64| {
                let mut bytes = vec![255; 640 * 360 * 4];
                for y in 0..360 {
                    for x in 0..640 {
                        let sx = (x + 640 - offset) % 640;
                        let i = (y * 640 + x) * 4;
                        if let Some(src) = &fixture {
                            let j = (y * 216 / 360 * 384 + sx * 384 / 640) * 4;
                            bytes[i..i + 3].copy_from_slice(&src[j..j + 3]);
                        } else {
                            bytes[i..i + 3]
                                .fill(((sx / 4 * 127 + y / 4 * 41 + sx / 4 * (y / 4)) % 191) as u8);
                        }
                    }
                }
                let mut f = Frame::from_pattern(mode, bytes, seq);
                f.timestamp = seq as i64 * 300000;
                f
            };
            for (seq, offset) in [0, 12, 24].into_iter().enumerate() {
                let frame = picture(offset, seq as u64);
                video.track_warp(&frame, &settings, true, seq == 0)?;
                video.upload(&frame, 0)?;
                video.render(
                    Some(Image::Anchor(0)),
                    Picture::Capture,
                    Scale::Linear,
                    0,
                    None,
                )?;
                assert_eq!(video.warp_draws(), u64::from(seq == 2));
            }
            let read = |v: &Video| -> Result<Vec<u8>> {
                let tex: ID3D11Texture2D = unsafe { v.swap_chain.GetBuffer(0)? };
                readback(v, &tex)
            };
            let predicted = read(&video)?;
            video.track_warp(&picture(12, 3), &settings, true, false)?;
            video.render(
                Some(Image::Anchor(0)),
                Picture::Capture,
                Scale::Linear,
                0,
                None,
            )?;
            assert_eq!(video.warp_draws(), 1);
            let plain = read(&video)?;
            let mut before = 0u64;
            let mut after = 0u64;
            for y in 80..640 {
                for x in 100..1180 {
                    let i = (y * 1280 + x) * 4;
                    let truth = plain[i - 8 * 4];
                    before += u64::from(plain[i].abs_diff(truth));
                    after += u64::from(predicted[i].abs_diff(truth));
                }
            }
            eprintln!("Pan error before {before}, after {after}");
            assert!(before > 0 && after * 10 < before);
            assert_eq!(&plain[..4], &predicted[..4]);
            settings.warp_generated_only = true;
            for (seq, offset) in [(4, 24), (5, 36), (6, 48)] {
                video.track_warp(&picture(offset, seq), &settings, true, seq == 4)?;
            }
            video.render(
                Some(Image::Anchor(0)),
                Picture::Capture,
                Scale::Linear,
                0,
                None,
            )?;
            assert_eq!(video.warp_draws(), 1);
            unsafe {
                video.context.CopyResource(
                    &video.frames.as_ref().unwrap().generated.raw,
                    &video.frames.as_ref().unwrap().anchors[0].raw,
                );
            }
            video.render(
                Some(Image::Generated),
                Picture::Capture,
                Scale::Linear,
                0,
                None,
            )?;
            assert_eq!(video.warp_draws(), 2);
            Ok(())
        })
    }

    #[test]
    #[ignore = "requires an explicitly selected hardware adapter"]
    fn hidden_picture_grades_menu_masks_and_smart_scaling() -> Result<()> {
        hidden_video(|mut v| {
            let mut s = Settings {
                width: 640,
                height: 360,
                protect_subtitles: true,
                protect_map: true,
                color_look: crate::looks::Look::Cool,
                color_strength: 100,
                smart_strength: 100,
                ..Default::default()
            };
            let m = Mode::pattern(&s);
            let scene = |step: u64| {
                let mut b = [60, 80, 150, 255].repeat(640 * 360);
                for y in 0..360 {
                    for x in 200..400 {
                        let p = (y * 640 + x) * 4;
                        let val = [40, 40, 47, 68, 132, 153, 160, 160][(x / 2) % 8];
                        b[p..p + 3].fill(val);
                    }
                }
                for y in 30..90 {
                    for x in 40..100 {
                        let i = (y * 640 + x) * 4;
                        let value = if x > y + 10 { 210 } else { 45 };
                        b[i..i + 3].fill(value);
                    }
                }
                crate::capture::game_hud(&mut b, 640, 360, step);
                Frame::from_pattern(m, b, step)
            };
            let f = scene(0);
            s.map_sample = Some(f.with_plane(|p| {
                crate::looks::MapSample::learn([0.0625, 0.75, 0.25, 337. / 360.], m, &p)
            })?);
            v.set_mode(m)?;
            v.configure_treatment(&s)?;
            v.upload(&f, 0)?;
            let anchor = readback(&v, &v.frames.as_ref().unwrap().anchors[0].raw)?;
            assert!(anchor[0] < 150 && anchor[2] > 60);
            let (mask, _) = v.presentation_mask(None, 0)?.unwrap();
            let data = readback(&v, &mask)?;
            let alpha = |x, y| data[(y * 640 + x) * 4 + 3];
            assert_eq!(alpha(60usize, 300usize), 255u8);
            assert_eq!(alpha(400, 40), 0);
            assert!(
                data.chunks_exact(4)
                    .skip(315 * 640)
                    .take(14 * 640)
                    .enumerate()
                    .any(|(i, p)| i % 640 > 240 && p[3] == 255)
            );
            v.protection_paused = true;
            assert!(v.presentation_mask(None, 0)?.is_none());
            v.protection_paused = false;
            v.upload(&scene(100), 1)?;
            assert!(v.presentation_mask(None, 1)?.is_none());
            v.upload(&f, 0)?;
            assert!(v.presentation_mask(None, 0)?.is_some());
            s.color_look = crate::looks::Look::Original;
            v.configure_treatment(&s)?;
            v.upload(&f, 0)?;
            let filtered = readback(&v, &v.frames.as_ref().unwrap().anchors[0].raw)?;
            v.render(
                Some(Image::Anchor(0)),
                Picture::Capture,
                Scale::Linear,
                0,
                None,
            )?;
            let back = unsafe { v.swap_chain.GetBuffer::<ID3D11Texture2D>(0)? };
            let adaptive = readback(&v, &back)?;
            s.smart_strength = 0;
            v.configure_treatment(&s)?;
            v.upload(&f, 0)?;
            let direct = readback(&v, &v.frames.as_ref().unwrap().anchors[0].raw)?;
            v.render(
                Some(Image::Anchor(0)),
                Picture::Capture,
                Scale::Linear,
                0,
                None,
            )?;
            let plain = readback(&v, &back)?;
            assert!(
                (90..146).any(|y| (y + 14..y + 28).any(|x| {
                    let i = (y * 1280 + x) * 4;
                    adaptive[i] != plain[i]
                })),
                "Edge-directed scaling must change diagonal interpolation"
            );
            assert_ne!(filtered, direct);
            assert_eq!(&filtered[..4], &direct[..4]);
            let path =
                std::env::temp_dir().join(format!("vice-lut-test-{}.cube", std::process::id()));
            let mut cube = String::from("LUT_3D_SIZE 2\n");
            for b in 0..2 {
                for g in 0..2 {
                    for r in 0..2 {
                        cube += &format!("{} {} {}\n", 1 - r, 1 - g, 1 - b);
                    }
                }
            }
            std::fs::write(&path, cube)?;
            s.cube_path = path.display().to_string();
            s.color_look = crate::looks::Look::Cube;
            let loaded = v.configure_treatment(&s);
            std::fs::remove_file(path)?;
            loaded?;
            v.upload(&f, 0)?;
            let inverted = readback(&v, &v.frames.as_ref().unwrap().anchors[0].raw)?;
            for i in 0..3 {
                assert!((i16::from(inverted[i]) + i16::from(direct[i]) - 255).abs() <= 1);
            }
            Ok(())
        })
    }

    #[test]
    #[ignore = "requires an explicitly selected hardware adapter"]
    fn replay_records_clean_processed_and_generated_pixels_before_compare() -> Result<()> {
        hidden_video(|mut v| {
            let m = Mode::pattern(&Settings {
                width: 640,
                height: 360,
                ..Default::default()
            });
            let options = crate::replay::CaptureOptions {
                seconds: 5,
                hd: true,
                ..Default::default()
            };
            v.set_mode(m)?;
            v.begin_comparison()?;
            v.upload(
                &Frame::from_pattern(m, [25, 70, 153, 255].repeat(640 * 360), 0),
                0,
            )?;
            let check = |v: &mut Video, expected: [u8; 3]| -> Result<()> {
                unsafe {
                    v.context.Flush();
                }
                let limit = Instant::now() + Duration::from_secs(2);
                let shot = loop {
                    if let Some(shot) = v.replay_frame() {
                        break shot;
                    }
                    anyhow::ensure!(
                        Instant::now() < limit,
                        "Missing replay picture: {:?}",
                        v.replay_error
                    );
                    std::thread::yield_now();
                };
                assert_eq!((shot.w, shot.h), (1280, 720));
                let bytes = shot.bgrx();
                for x in [60usize, 1120] {
                    let offset = (300 * 1280 + x) * 4;
                    for (got, want) in bytes[offset..offset + 3].iter().zip(expected) {
                        assert!(
                            got.abs_diff(want) <= 3,
                            "Replay pixel {:?}, expected {expected:?}",
                            &bytes[offset..offset + 3]
                        );
                    }
                }
                Ok(())
            };
            v.reset_replay(options);
            v.queue_replay(Instant::now(), ReplaySource::Capture);
            check(&mut v, [25, 70, 153])?;
            for (image, color, expected) in [
                (Image::Anchor(0), [0., 1., 0., 1.], [0, 255, 0]),
                (Image::Generated, [0., 0., 1., 1.], [255, 0, 0]),
            ] {
                v.reset_replay(crate::replay::CaptureOptions {
                    effects: true,
                    ..options
                });
                let frames = v.frames.as_ref().unwrap();
                let target = if image == Image::Generated {
                    &frames.generated
                } else {
                    &frames.anchors[0]
                };
                unsafe {
                    v.context
                        .ClearRenderTargetView(target.target.as_ref().unwrap(), &color);
                }
                v.render(
                    Some(image),
                    Picture::Capture,
                    Scale::Linear,
                    0,
                    Some(Comparison {
                        side: OriginalSide::Left,
                        percent: 50,
                    }),
                )?;
                check(&mut v, expected)?;
            }
            assert_eq!(v.replay_counts, [2, 1]);
            unsafe {
                v.resize((800, 450))?;
            }
            Ok(())
        })
    }

    #[test]
    #[ignore = "requires an explicitly selected hardware adapter"]
    fn independent_sharpening_changes_soft_detail_and_preserves_flat_colors() -> Result<()> {
        use crate::config::Sharpen;
        hidden_video(|mut v| {
            let mut settings = Settings {
                width: 640,
                height: 360,
                ..Default::default()
            };
            let mode = Mode::pattern(&settings);
            let mut b = [55, 97, 140, 255].repeat(640 * 360);
            for y in 72..288 {
                for x in 128..512 {
                    let value = [61u8, 65, 76, 102, 151, 159, 151, 94][(x / 2) % 8];
                    let i = (y * 640 + x) * 4;
                    b[i..i + 3].fill(value);
                }
            }
            v.set_mode(mode)?;
            v.upload(&Frame::from_pattern(mode, b, 0), 0)?;
            let mut draw = |s: &Settings| -> Result<Vec<u8>> {
                v.configure_treatment(s)?;
                v.render(
                    Some(Image::Anchor(0)),
                    Picture::Capture,
                    Scale::Linear,
                    0,
                    None,
                )?;
                readback(&v, &unsafe {
                    v.swap_chain.GetBuffer::<ID3D11Texture2D>(0)?
                })
            };
            let plain = draw(&settings)?;
            for kind in [Sharpen::Cas, Sharpen::Luma] {
                settings.sharpen = kind;
                settings.sharpen_strength = 0;
                assert_eq!(draw(&settings)?, plain);
                settings.sharpen_strength = 95;
                settings.sharpen_threshold = 0;
                let sharpened = draw(&settings)?;
                assert_eq!(plain[..4], sharpened[..4]);
                assert_ne!(plain, sharpened);
                if kind == Sharpen::Luma {
                    settings.sharpen_radius = 3;
                    assert_ne!(draw(&settings)?, sharpened);
                    settings.sharpen_threshold = 100;
                    assert_eq!(draw(&settings)?, plain);
                }
            }
            Ok(())
        })
    }

    #[test]
    #[ignore = "requires an explicitly selected GPU"]
    fn deghost_preserves_correct_motion_and_removes_blended_edges() -> Result<()> {
        hidden_video(|mut video| {
            let w = 384usize;
            let h = 216usize;
            let mode = Mode::pattern(&Settings {
                width: w as u32,
                height: h as u32,
                ..Default::default()
            });
            video.set_mode(mode)?;
            video.prepare_deghost(true, None)?;
            // Use the same GPU render target and anchor order for reduced VFG and
            // native-size passes. Raw clean replay and anchors must stay untouched.
            let frames = video.frames.as_ref().unwrap();
            let write = |tex: &Texture, data: &[u8]| unsafe {
                video.context.UpdateSubresource(
                    &tex.raw,
                    0,
                    None,
                    data.as_ptr().cast(),
                    (w * 4) as u32,
                    0,
                );
            };
            let mut texture = Vec::new();
            if let Ok(path) = std::env::var("VICE_CAPTURE_TEST_BGRA") {
                texture = std::fs::read(path)?;
                anyhow::ensure!(
                    texture.len() == w * h * 4,
                    "Expected 384×216 RGBA test picture"
                );
            }
            let scene = |xshift: usize| -> Vec<u8> {
                let mut image = vec![255u8; w * h * 4];
                for y in 0..h {
                    for x in 0..w {
                        let i = (y * w + x) * 4;
                        let sx = (x + xshift) % w;
                        let value = if (sx / 4).is_multiple_of(2) { 235 } else { 18 };
                        if !texture.is_empty() {
                            image[i..i + 3]
                                .copy_from_slice(&texture[(y * w + sx) * 4..(y * w + sx) * 4 + 3]);
                        } else {
                            image[i..i + 3].fill(value);
                        }
                    }
                }
                image
            };
            let a = scene(0);
            let b = scene(12);
            let moved = scene(4);
            let mut prediction = moved.clone();
            // A double exposure contaminates the first half of a held foreground.
            for y in 0..h {
                for x in 0..w / 2 {
                    let i = (y * w + x) * 4;
                    for c in 0..3 {
                        prediction[i + c] =
                            ((2 * u32::from(a[i + c]) + u32::from(b[i + c]) + 1) / 3) as u8;
                    }
                }
            }
            write(&frames.anchors[0], &a);
            write(&frames.anchors[1], &b);
            write(frames.fg_output(), &prediction);
            video.suppress_ghosts(None, 0, 1, 1. / 3., 55);
            let result = readback(&video, &video.deghost.as_ref().unwrap().surface.raw)?;
            let mut scores = [0u64; 3];
            for y in 2..h - 2 {
                for x in 2..w - 2 {
                    let i = (y * w + x) * 4;
                    if x < w / 2 - 2 {
                        for c in 0..3 {
                            scores[0] += u64::from(prediction[i + c].abs_diff(a[i + c]));
                            scores[1] += u64::from(result[i + c].abs_diff(a[i + c]));
                        }
                    } else if x > w / 2 + 2 {
                        for c in 0..3 {
                            scores[2] += u64::from(result[i + c].abs_diff(moved[i + c]));
                        }
                    }
                }
            }
            let samples = (h - 4) * (w / 2 - 4) * 3;
            eprintln!(
                "Ghost test · injected edge error {:.3} → {:.3} / 255 · clean moving half error {:.3} / 255",
                scores[0] as f64 / samples as f64,
                scores[1] as f64 / samples as f64,
                scores[2] as f64 / samples as f64
            );
            assert!(scores[1] < scores[0], "Double-exposed edges should improve");
            assert!(
                scores[2] < samples as u64,
                "True moving texture changed substantially"
            );
            assert_eq!(readback(&video, &frames.anchors[0].raw)?, a);
            video.prepare_deghost(false, None)?;
            assert!(video.deghost.is_none());
            Ok(())
        })
    }

    #[test]
    #[ignore = "requires local NVIDIA VFG"]
    fn vfg_quality_worker_swaps_models_without_reregistering_frames() -> Result<()> {
        hidden_video(|mut video| {
            let settings = Settings {
                width: 640,
                height: 360,
                framegen: true,
                engine: Engine::Nvidia,
                quality: crate::config::Quality::Low,
                fg_multiplier: 3,
                ..Default::default()
            };
            let mode = Mode::pattern(&settings);
            video.set_mode(mode)?;
            let crate::Generation::Nvidia(mut vfg) =
                crate::Generation::start(&mut video, mode, &settings, 720)?
            else {
                unreachable!()
            };
            let original = video.textures().unwrap().map(|t| t.as_raw());
            let raw = |level: u8| [level, level, level, 255].repeat(640 * 360);
            video.upload(&Frame::from_pattern(mode, raw(40), 1), 0)?;
            video.upload(&Frame::from_pattern(mode, raw(110), 2), 1)?;
            vfg.generate(&video, (0, 1), (1, 2), 1, 3, false)?;
            vfg.probe(crate::config::Quality::Medium)?;
            let start = Instant::now();
            while !vfg.adopt_probe()? {
                assert!(
                    start.elapsed() < Duration::from_secs(30),
                    "VFG loader timed out"
                );
                std::thread::sleep(Duration::from_millis(20));
            }
            assert_eq!(vfg.quality, crate::config::Quality::Medium);
            assert_eq!(video.textures().unwrap().map(|t| t.as_raw()), original);
            vfg.generate(&video, (0, 1), (1, 2), 2, 3, false)?;
            let data = readback(&video, video.textures().unwrap()[2])?;
            assert!(data[0] >= 38 && data[0] <= 115);
            if let Ok(path) = std::env::var("VICE_CAPTURE_TEST_BGRA") {
                let pixels = std::fs::read(path)?;
                anyhow::ensure!(
                    pixels.len() == 384 * 216 * 4,
                    "Expected 384x216 RGBA fixture"
                );
                let shifted = |shift: usize, bgr: bool| {
                    let mut result = vec![255u8; 640 * 360 * 4];
                    for y in 0..360 {
                        for x in 0..640 {
                            let src = (y * 216 / 360 * 384 + ((x + shift) % 640) * 384 / 640) * 4;
                            let dst = (y * 640 + x) * 4;
                            result[dst..dst + 3].copy_from_slice(&pixels[src..src + 3]);
                            if bgr {
                                result.swap(dst, dst + 2);
                            }
                        }
                    }
                    result
                };
                video.prepare_deghost(true, None)?;
                let mut raw_error = 0u64;
                let mut corrected_error = 0u64;
                let mut held_error = 0u64;
                let mut count = 0;
                for n in 0..4usize {
                    let previous = n % 2;
                    let current = 1 - previous;
                    let seq = n as u64 + 3;
                    if n == 0 {
                        video
                            .upload(&Frame::from_pattern(mode, shifted(0, true), seq), previous)?;
                    }
                    video.upload(
                        &Frame::from_pattern(mode, shifted((n + 1) * 12, true), seq + 1),
                        current,
                    )?;
                    for index in [1u32, 2] {
                        vfg.generate(&video, (previous, seq), (current, seq + 1), index, 3, false)?;
                        let truth = shifted(n * 12 + index as usize * 4, false);
                        let held = shifted((n + usize::from(index == 2)) * 12, false);
                        let raw = readback(&video, video.textures().unwrap()[2])?;
                        video.suppress_ghosts(None, previous, current, index as f32 / 3., 55);
                        let corrected =
                            readback(&video, &video.deghost.as_ref().unwrap().surface.raw)?;
                        for y in 12..348 {
                            for x in 24..616 {
                                for ch in 0..3 {
                                    let pos = (y * 640 + x) * 4 + ch;
                                    raw_error += u64::from(raw[pos].abs_diff(truth[pos]));
                                    corrected_error +=
                                        u64::from(corrected[pos].abs_diff(truth[pos]));
                                    held_error += u64::from(held[pos].abs_diff(truth[pos]));
                                    count += 1;
                                }
                            }
                        }
                    }
                }
                eprintln!(
                    "VFG Medium real texture pan, 8 generated frames, RGB MAE / 255: held {:.4}, VFG {:.4}, VFG + ghost reduction {:.4}",
                    held_error as f64 / count as f64,
                    raw_error as f64 / count as f64,
                    corrected_error as f64 / count as f64
                );
                assert!(raw_error < held_error);
                assert!(
                    corrected_error < raw_error + count / 20,
                    "Correct VFG motion changed substantially"
                );
            }
            Ok(())
        })
    }

    #[test]
    #[ignore = "requires an explicitly selected hardware adapter"]
    fn generated_frames_reject_color_ghosts_and_hard_cuts() -> Result<()> {
        hidden_video(|v| {
            let settings = Settings {
                width: 640,
                height: 360,
                fps: 30.,
                vsync: false,
                framegen: true,
                engine: Engine::OpticalFlow,
                fg_multiplier: 3,
                ..Settings::default()
            };
            let mode = Mode::pattern(&settings);
            let mut p = Playback::new(v);
            p.set_mode(mode, &settings)?;
            let red = [0, 0, 255, 255];
            let green = [0, 75, 0, 255]; // Same Rec.709 luma as red to within one code.
            let background = [32, 32, 32, 255];
            let patch = |color: [u8; 4]| {
                let mut pixels = background.repeat((mode.width * mode.height) as usize);
                for y in 125..235 {
                    for x in 240..400 {
                        let i = (y * mode.width + x) as usize * 4;
                        pixels[i..i + 4].copy_from_slice(&color);
                    }
                }
                pixels
            };
            p.video
                .upload(&Frame::from_pattern(mode, patch(red), 0), 0)?;
            p.video
                .upload(&Frame::from_pattern(mode, patch(green), 1), 1)?;
            for (index, expected) in [(1, [255, 0, 0]), (2, [0, 75, 0])] {
                p.video
                    .optical_flow(0, 1, settings.quality, index, 3, index == 1)?;
                let generated = readback(&p.video, p.video.textures().unwrap()[2])?;
                let center = ((mode.height / 2 * mode.width + mode.width / 2) * 4) as usize;
                assert_eq!(
                    &generated[center..center + 3],
                    &expected,
                    "3× frame {index} blended unrelated colors"
                );
                assert_eq!(&generated[..3], &background[..3]);
            }
            // The live scheduler must display the new anchor immediately when the whole scene cuts.
            let mut metrics = Stats::new(false);
            for (index, color) in [red, green].into_iter().enumerate() {
                let mut frame = Frame::from_pattern(
                    mode,
                    color.repeat((mode.width * mode.height) as usize),
                    index as u64 + 1,
                );
                frame.timestamp = index as i64 * 333333;
                frame.received = Instant::now() + Duration::from_millis(300);
                p.accept(&frame, &settings, &mut metrics)?;
            }
            assert_eq!(metrics.duplicates, 0);
            assert_eq!(metrics.generated, 0);
            assert_eq!(metrics.originals, 2);
            assert!(p.scheduled.is_none());
            Ok(())
        })
    }

    #[test]
    #[ignore = "requires an HDR display and NVIDIA RTX Video HDR"]
    fn generated_hdr_frames_restore_original_map_and_subtitle_pixels() -> Result<()> {
        use crate::{capture::Pattern, config::Hdr, looks::MapSample};
        hidden_video(|mut v| {
            let (w, h) = (1280usize, 720usize);
            for hdr in [Hdr::Native, Hdr::Rtx] {
                let mut s = Settings {
                    width: w as u32,
                    height: h as u32,
                    hdr,
                    protect_subtitles: true,
                    protect_map: true,
                    ..Settings::default()
                };
                let mode = if hdr == Hdr::Native {
                    Pattern::Hdr(1).mode(&s)
                } else {
                    Mode::pattern(&s)
                };
                let scene = |tick| {
                    let mut pixels = [40, 40, 40, 255].repeat(w * h);
                    crate::capture::game_hud(&mut pixels, w, h, tick);
                    if mode.hdr10 {
                        // Controlled neutral P010 capture. White glyphs are ~150 nits,
                        // a normal caption luminance well below the old SDR code cutoff.
                        let mut pq = Vec::with_capacity(w * h * 3);
                        for pixel in pixels.chunks_exact(4) {
                            pq.extend_from_slice(
                                &((64 + 2 * u16::from(pixel[0])) << 6).to_le_bytes(),
                            );
                        }
                        pq.extend((512u16 << 6).to_le_bytes().repeat(w * h / 2));
                        pixels = pq;
                    }
                    Frame::from_pattern(mode, pixels, tick)
                };
                let hud = scene(0);
                s.map_sample = Some(hud.with_plane(|p| {
                    MapSample::learn([1. / 16., 0.75, 0.25, 15. / 16.], mode, &p)
                })?);
                v.set_mode(mode)?;
                v.configure_hdr(&s, hdr == Hdr::Rtx)?;
                v.configure_hdr_generation(true, None)?;
                v.configure_treatment(&s)?;
                v.upload(&hud, 0)?;
                v.upload(&hud, 1)?;
                let frames = v.frames.as_ref().unwrap();
                let original = readback(
                    &v,
                    &frames
                        .native
                        .as_ref()
                        .context("missing PQ anchors")?
                        .originals[0]
                        .raw,
                )?;
                // Inject a visible interpolation error. Exact original PQ codes should be
                // recovered under the detected HUD while the surrounding generated frame survives.
                unsafe {
                    v.context.ClearRenderTargetView(
                        frames.fg_output().target.as_ref().unwrap(),
                        &[0.85, 0., 0.3, 1.],
                    );
                }
                let render = |v: &mut Video| -> Result<Vec<u8>> {
                    v.render(
                        Some(Image::Generated),
                        Picture::Capture,
                        Scale::Linear,
                        0,
                        None,
                    )?;
                    assert!(v.native_hdr_active(), "{:?}", v.hdr_status());
                    readback(v, &unsafe { v.swap_chain.GetBuffer::<ID3D11Texture2D>(0)? })
                };
                let out = render(&mut v)?;
                let pixel = |data: &[u8], x: usize, y: usize| {
                    let i = (w * y + x) * 4;
                    u32::from_le_bytes(data[i..i + 4].try_into().unwrap())
                };
                let tint = pixel(&out, 30, 30);
                for (x, y) in [(120, 600), (484, 637)] {
                    assert_ne!(pixel(&original, x, y), tint);
                    assert_eq!(
                        pixel(&out, x, y),
                        pixel(&original, x, y),
                        "{hdr:?} failed to preserve HUD at {x},{y}"
                    );
                }
                v.upload(&scene(100), 1)?;
                let menu = render(&mut v)?;
                assert_eq!(
                    pixel(&menu, 120, 600),
                    tint,
                    "stale map after menu transition"
                );
                assert_eq!(
                    pixel(&menu, 484, 637),
                    tint,
                    "stale caption after menu transition"
                );
            }
            Ok(())
        })
    }

    #[test]
    #[ignore = "requires local NVIDIA VFG and NvOFFRUC runtimes"]
    fn optical_flow_midpoints_against_a_known_moving_picture() -> Result<()> {
        let sdk = crate::nvidia::find_sdk(None, None)?;
        hidden_video(|mut v| {
            let (w, h) = (1280, 720);
            let mode = Mode::pattern(&Settings {
                width: w,
                height: h,
                ..Default::default()
            });
            v.set_mode(mode)?;
            // An independently moving textured card occludes and reveals a stationary grid.
            let pixels = |t: u32| {
                let mut image = Vec::with_capacity((w * h * 4) as usize);
                for y in 0..h {
                    for x in 0..w {
                        let left = 130 + t * 6;
                        let value = if (left..left + 260).contains(&x) && (170..430).contains(&y) {
                            132 + (((x - left) / 11 + y / 9) % 4) * 22
                        } else {
                            32 + ((x / 32 + y / 24) % 2) * 50
                        };
                        image.extend_from_slice(&[
                            value as u8,
                            (value + 7) as u8,
                            (value + 12) as u8,
                            255,
                        ]);
                    }
                }
                image
            };
            for engine in [Engine::Nvidia, Engine::Nvoffruc] {
                let settings = Settings {
                    framegen: true,
                    engine,
                    sdk_dir: Some(sdk.clone()),
                    quality: crate::config::Quality::Low,
                    fg_multiplier: 2,
                    ..Default::default()
                };
                let mut generator = crate::Generation::start(&mut v, mode, &settings, h)?;
                v.upload(&Frame::from_pattern(mode, pixels(0), 0), 0)?;
                let mut error = 0u64;
                let mut held = 0u64;
                let mut total = 0u64;
                for n in 1..=12u32 {
                    let cur = (n % 2) as usize;
                    let prev = 1 - cur;
                    let before = pixels(n * 2 - 2);
                    let truth = pixels(n * 2 - 1);
                    v.upload(&Frame::from_pattern(mode, pixels(n * 2), u64::from(n)), cur)?;
                    let a = (prev, u64::from(n - 1));
                    let b = (cur, u64::from(n));
                    match &mut generator {
                        crate::Generation::Nvidia(f) => f.generate(&v, a, b, 1, 2, false)?,
                        crate::Generation::Fruc(f) => f.generate(a, b)?,
                        _ => unreachable!(),
                    }
                    let generated = readback(&v, v.textures().unwrap()[2])?;
                    for y in 155..445 {
                        for x in 100..580 {
                            let i = ((y * w + x) * 4) as usize;
                            error += u64::from(generated[i + 1].abs_diff(truth[i + 1]));
                            held += u64::from(before[i + 1].abs_diff(truth[i + 1]));
                            total += 1;
                        }
                    }
                }
                eprintln!(
                    "{engine:?} moving ROI midpoint mean absolute luma-channel error {:.3} / 255, held input {:.3}",
                    error as f64 / total as f64,
                    held as f64 / total as f64
                );
                assert!(
                    error < held,
                    "{engine:?} did not improve upon repeating the older picture"
                );
            }
            Ok(())
        })
    }

    #[test]
    #[ignore = "requires an explicitly selected NVIDIA hardware encoder"]
    fn nvenc_trim_exports_full_resolution_video_still_and_audio() -> Result<()> {
        hidden_video(|v| {
            let mut ring = crate::replay::Replay::default();
            ring.configure(crate::replay::CaptureOptions {
                seconds: 10,
                nvenc: true,
                ..Default::default()
            });
            let (w, h) = (1920, 1080);
            let mut encoder = crate::nvidia::encoder::Worker::new(v.luid, w, h, 60, false);
            let start = Instant::now();
            let raw = |base: u8| {
                let mut data = vec![128u8; (w * h * 3 / 2) as usize];
                data[..(w * h / 2) as usize].fill(base);
                data[(w * h / 2) as usize..(w * h) as usize].fill(188);
                std::sync::Arc::<[u8]>::from(data)
            };
            let colors = [raw(51), raw(83)];
            for i in 0..306 {
                let shot = crate::replay::Shot {
                    time: start + Duration::from_secs_f64(i as f64 / 60.),
                    w,
                    h,
                    pixels: colors[i % 2].clone(),
                    nv12: true,
                    encoded: None,
                };
                let mut received = encoder.poll(Some(shot))?;
                let deadline = Instant::now() + Duration::from_secs(5);
                while received.is_none() {
                    anyhow::ensure!(Instant::now() < deadline, "Encoder timed out");
                    std::thread::sleep(Duration::from_millis(1));
                    received = encoder.poll(None)?;
                }
                ring.push(received.unwrap());
            }
            ring.sound.add(start, 48000, vec![1200; 6 * 48000 * 2]);
            let clip = ring.snapshot()?.trim(2, 303)?;
            let folder =
                std::env::temp_dir().join(format!("vice-nvenc-smoke-{}", std::process::id()));
            let path = clip.export(&folder, 0, true)?;
            crate::replay::verify_export(&path)?;
            let bmp = clip.export(&folder, 0, false)?;
            let data = std::fs::read(&bmp)?;
            assert_eq!(u32::from_le_bytes(data[18..22].try_into()?), w);
            assert_eq!(u32::from_le_bytes(data[22..26].try_into()?), h);
            crate::ui::rewind::verify_nvenc_preview(v.window, clip, &data)?;
            let pixel = |x: u32, y: u32| data[(54 + ((h - 1 - y) * w + x) * 4) as usize];
            assert!(
                pixel(40, 40).abs_diff(41) < 7,
                "Decoded top {}",
                pixel(40, 40)
            );
            assert!(
                pixel(40, 1000).abs_diff(200) < 7,
                "Decoded bottom {}",
                pixel(40, 1000)
            );
            std::fs::remove_file(bmp)?;
            std::fs::remove_file(path)?;
            std::fs::remove_dir(folder)?;
            Ok(())
        })
    }

    #[test]
    #[ignore = "requires an explicitly selected NVIDIA hardware encoder"]
    fn memory_saver_preserves_motion_through_seek_and_mid_gop_export() -> Result<()> {
        hidden_video(|v| crate::replay::verify_memory_saver(v.luid))
    }

    #[test]
    #[ignore = "requires an explicitly selected hardware adapter"]
    fn debanding_smooths_a_banded_ramp_and_preserves_edges() -> Result<()> {
        hidden_video(|mut video| {
            let mut settings = Settings {
                width: 640,
                height: 360,
                ..Default::default()
            };
            let mode = Mode::pattern(&settings);
            video.set_mode(mode)?;
            let mut pixels = Vec::new();
            for _ in 0..360 {
                for x in 0..640 {
                    let value = if x < 480 { 32 + (x / 12) * 4 } else { 226 };
                    pixels.extend_from_slice(&[value as u8, value as u8, value as u8, 255]);
                }
            }
            let frame = Frame::from_pattern(mode, pixels, 0);
            let mut edges = vec![];
            for strength in [0, 50, 100, 100, 0] {
                settings.deband_strength = strength;
                video.configure_treatment(&settings)?;
                if edges.is_empty() {
                    video.upload(&frame, 0)?;
                }
                let bytes = readback(&video, &video.frames.as_ref().unwrap().anchors[0].raw)?;
                let mut jump = 0u64;
                for y in 8..352 {
                    for x in (12..468).step_by(12) {
                        let i = (y * 640 + x) * 4;
                        jump += u64::from(bytes[i].abs_diff(bytes[i - 4]));
                    }
                }
                edges.push(jump);
                assert_eq!(
                    &bytes[479 * 4..481 * 4],
                    &[188, 188, 188, 255, 226, 226, 226, 255]
                );
                assert_eq!(&bytes[510 * 4..511 * 4], &[226, 226, 226, 255]);
            }
            assert!(edges[0] > edges[1] && edges[1] > edges[2]);
            assert_eq!((edges[0], edges[2]), (edges[4], edges[3]));
            eprintln!(
                "Ramp boundary contrast at off / 50 / 100: {:?}",
                &edges[..3]
            );
            Ok(())
        })
    }

    #[test]
    #[ignore = "requires an explicitly selected NVIDIA adapter and the optional NvOFFRUC runtime"]
    fn slow_motion_replay_exports_moving_quarters_audio_and_cuts() -> Result<()> {
        use crate::replay::{CaptureOptions, ExportProgress, Replay, Shot, SlowMotion, SlowSpeed};
        use std::sync::{Arc, atomic::Ordering};
        hidden_video(|v| {
            let mut ring = Replay::default();
            ring.configure(CaptureOptions {
                seconds: 5,
                hd: true,
                ..Default::default()
            });
            let (w, h) = (640u32, 360u32);
            let start = Instant::now();
            for i in 0..24 {
                let mut image = vec![128; (w * h * 3 / 2) as usize];
                let left = 90 + i * 12;
                for y in 0..h {
                    for x in 0..w {
                        let value = if i >= 16 {
                            220
                        } else if (left..left + 96).contains(&x) && (85..205).contains(&y) {
                            160 + ((x - left) / 8 + y / 8) % 4 * 14
                        } else {
                            30 + (x / 24 + y / 20) % 2 * 24
                        };
                        image[(y * w + x) as usize] = value as u8;
                    }
                }
                for uv in image[(w * h) as usize..].chunks_exact_mut(2) {
                    uv.copy_from_slice(&[98, 147]);
                }
                ring.push(Shot {
                    time: start + Duration::from_secs_f64(f64::from(i) / 30.),
                    w,
                    h,
                    pixels: image.into(),
                    nv12: true,
                    encoded: None,
                });
            }
            let sound = (0..48000)
                .flat_map(|i| {
                    let sample =
                        (10000. * (i as f32 * std::f32::consts::TAU * 440. / 48000.).sin()) as i16;
                    [sample, -sample]
                })
                .collect();
            ring.sound.add(start, 48000, sound);
            let clip = ring.snapshot()?.trim(2, 21)?;
            let dir = std::env::temp_dir().join(format!("vice-fruc-test-{}", std::process::id()));
            for speed in [SlowSpeed::Half, SlowSpeed::Quarter] {
                let job = SlowMotion {
                    speed,
                    adapter: v.luid,
                    sdk: None,
                    progress: Arc::new(ExportProgress::default()),
                };
                let out = clip.export_slow(&dir, &job)?;
                crate::replay::verify_slow_export(&out, speed.divisor())?;
                std::fs::remove_file(out)?;
                job.progress.canceled.store(true, Ordering::Relaxed);
                assert!(clip.export_slow(&dir, &job).is_err());
                assert_eq!(std::fs::read_dir(&dir)?.count(), 0);
            }
            std::fs::remove_dir(&dir)?;
            Ok(())
        })
    }

    #[test]
    #[ignore = "requires a selected D3D11 test adapter"]
    fn hdr10_p010_preserves_ten_bit_steps_and_tone_maps_sdr() -> Result<()> {
        hidden_video(|mut v| {
            let mut mode = Mode::pattern(&Settings {
                width: 640,
                height: 360,
                ..Default::default()
            });
            mode.format = crate::capture::Format::P010;
            mode.hdr10 = true;
            mode.full_range = false;
            mode.stride = 1280;
            v.set_mode(mode)?;
            let mut bytes = Vec::new();
            for _ in 0..360 {
                for x in 0..640 {
                    let y = if x < 320 { 64 + x } else { 600 + x / 3 };
                    bytes.extend_from_slice(&((y as u16) << 6).to_le_bytes());
                }
            }
            for _ in 0..640 * 180 {
                bytes.extend_from_slice(&(512u16 << 6).to_le_bytes());
            }
            let f = Frame::from_pattern(mode, bytes, 0);
            v.upload(&f, 0)?;
            let native = unsafe {
                Texture::create(&v.device, 640, 360, DXGI_FORMAT_R10G10B10A2_UNORM, true)?
            };
            let frames = v.frames.as_ref().unwrap();
            v.draw_capture(frames, &native, 6, 0);
            let packed = readback(&v, &native.raw)?;
            for x in [0, 1, 2, 75, 76, 77, 360, 630] {
                let raw = u32::from_le_bytes(packed[x * 4..x * 4 + 4].try_into()?);
                let y = if x < 320 { 64 + x } else { 600 + x / 3 };
                let want = ((y - 64) as f32 * 1023. / 876.).round() as u32;
                assert!(
                    (raw & 1023).abs_diff(want) <= 1 && ((raw >> 10) & 1023).abs_diff(want) <= 1
                );
            }
            let sdr = readback(&v, &frames.anchors[0].raw)?;
            assert!(sdr[4 * 630] > sdr[4 * 100] && sdr[0] == 0);
            Ok(())
        })
    }

    #[test]
    #[ignore = "requires the local NVIDIA VSR and neural runtimes"]
    fn hdr_effects_process_native_anchors() -> Result<()> {
        use crate::capture::{Pattern, pq_pattern_background, pq_pattern_motion};
        hidden_video(|video| {
            let mut s = Settings {
                width: 1280,
                height: 720,
                fps: 60.,
                hdr: crate::config::Hdr::Native,
                rtx_height: 720,
                rtx_strength: 100,
                neural_strength: 100,
                framegen: false,
                ..Default::default()
            };
            let mode = Pattern::Hdr(2).mode(&s);
            let mut p = Playback::new(video);
            p.set_mode(mode, &s)?;
            let mut pixels = pq_pattern_background(1280, 720);
            pq_pattern_motion(&mut pixels, 1280, 720, 3);
            let f = Frame::from_pattern(mode, pixels, 3);
            use crate::config::EffectColor::{MatchInput, Sdr};
            for (neural, rtx, n_color, r_color) in [
                (true, false, MatchInput, MatchInput),
                (false, true, MatchInput, MatchInput),
                (true, true, MatchInput, MatchInput),
                (true, false, Sdr, MatchInput),
                (false, true, MatchInput, Sdr),
                (true, true, Sdr, Sdr),
                (true, true, MatchInput, Sdr),
                (true, true, Sdr, MatchInput),
            ] {
                s.neural_color = n_color;
                s.rtx_color = r_color;
                s.neural = neural;
                s.rtx = rtx;
                p.configure_neural(&s);
                p.configure_rtx(&s);
                let deadline = Instant::now() + Duration::from_secs(25);
                while p.rtx_loading.is_some() && Instant::now() < deadline {
                    p.finish_rtx_load();
                    std::thread::sleep(Duration::from_millis(5));
                }
                assert_eq!(p.neural.is_some(), neural, "{}", p.neural_status);
                assert_eq!(p.rtx.is_some(), rtx, "{}", p.rtx_status);
                p.accept(&f, &s, &mut Stats::new(false))?;
                assert_eq!(p.prepared_rtx.is_some(), rtx, "{}", p.rtx_status);
                let n = p.video.frames.as_ref().unwrap().native.as_ref().unwrap();
                let original = readback(&p.video, &n.originals[0].raw)?;
                let processed = readback(&p.video, &n.picture(0, mode).0.raw)?;
                let code = |b: &[u8]| u32::from_le_bytes(b.try_into().unwrap()) & 0x3fff_ffff;
                let sdr = (neural && n_color == Sdr) || (rtx && r_color == Sdr);
                assert_eq!(n.sdr_picture(0), sdr);
                let mut toolbar = crate::ui::View::new(&s);
                p.toolbar_effects(&mut toolbar, &s);
                for (on, color, state) in [
                    (rtx, r_color, toolbar.rtx),
                    (neural, n_color, toolbar.neural),
                ] {
                    if on {
                        assert!(
                            state
                                == crate::ui::EffectState::Selected(if color == Sdr {
                                    "SDR"
                                } else {
                                    "HDR"
                                })
                        );
                    }
                }
                if sdr {
                    // At the moving bright patch, SDR stays within its 203-nit white
                    // (PQ code 594) and the picture still belongs to the current capture.
                    let red = |bytes: &[u8], x: usize| {
                        let at = (1280 * 255 + x) * 4;
                        code(&bytes[at..at + 4]) & 1023
                    };
                    assert!(
                        (420..=620).contains(&red(&processed, 270)),
                        "SDR bright patch missing ({neural}/{rtx} {n_color:?}/{r_color:?}): {}",
                        red(&processed, 270)
                    );
                    assert!(red(&processed, 770) + 100 < red(&processed, 270));
                    if rtx && r_color == Sdr {
                        let mut moved = pq_pattern_background(1280, 720);
                        pq_pattern_motion(&mut moved, 1280, 720, 30);
                        let newer = Frame::from_pattern(mode, moved, 4);
                        p.accept(&newer, &s, &mut Stats::new(false))?;
                        let n = p.video.frames.as_ref().unwrap().native.as_ref().unwrap();
                        let i = p.previous.unwrap().index;
                        let second = readback(&p.video, &n.picture(i, mode).0.raw)?;
                        assert!(
                            red(&second, 270) + 100 < red(&second, 770),
                            "SDR RTX returned a stale frame"
                        );
                    }
                    continue;
                }
                let mut changed = 0;
                let mut bright = 0;
                let mut light_preserved = 0;
                let mut error = [0u64; 3];
                for (a, b) in original.chunks_exact(4).zip(processed.chunks_exact(4)) {
                    let (a, b) = (code(a), code(b));
                    changed += usize::from(a != b);
                    for (c, sum) in error.iter_mut().enumerate() {
                        *sum +=
                            u64::from(((a >> (10 * c)) & 1023).abs_diff((b >> (10 * c)) & 1023));
                    }
                    if (a & 1023) >= 775 {
                        bright += 1;
                        light_preserved += usize::from((b & 1023) > 715);
                        if !rtx {
                            assert_eq!(a, b, "Neural changed a protected HDR highlight");
                        }
                    }
                }
                assert!(
                    changed > 100,
                    "HDR effect made no meaningful change ({changed} pixels)"
                );
                assert!(
                    bright > 0 && light_preserved * 100 > 85 * bright,
                    "Lost HDR highlights: {light_preserved}/{bright}"
                );
                assert!(
                    error.iter().all(|e| *e < 35 * 1280 * 720),
                    "Unexpected HDR channel shift: {error:?}"
                );
                if rtx && !neural {
                    // Bypass inference to verify the D3D byte carrier is lossless for every channel.
                    p.video.stage_rtx(Image::Anchor(0), None)?;
                    unsafe {
                        p.video.context.CopyResource(
                            &p.video.enhanced.as_ref().unwrap().0.raw,
                            &p.video.enhancement_input.as_ref().unwrap().raw,
                        );
                    }
                    p.video.store_hdr_rtx(0)?;
                    assert!(
                        original == readback(&p.video, &n.picture(0, mode).0.raw)?,
                        "HDR transfer altered 10-bit pixels"
                    );
                    let mut moved = pq_pattern_background(1280, 720);
                    pq_pattern_motion(&mut moved, 1280, 720, 30);
                    p.video.upload(&Frame::from_pattern(mode, moved, 4), 1)?;
                    p.run_rtx(Image::Anchor(1), None)
                        .context("RTX missed second HDR frame")?;
                    let n = p.video.frames.as_ref().unwrap().native.as_ref().unwrap();
                    let second = readback(&p.video, &n.picture(1, mode).0.raw)?;
                    let red = |x| {
                        let i = (1280 * 255 + x) * 4;
                        code(&second[i..i + 4]) & 1023
                    };
                    assert!(
                        red(770usize) > 650 && red(270usize) < 350,
                        "RTX returned the previous capture: {}, {}",
                        red(770usize),
                        red(270usize)
                    );
                }
            }
            Ok(())
        })
    }

    #[test]
    #[ignore = "requires NVIDIA VSR, neural rendering and an HDR display"]
    fn hdr_vsr_keeps_moving_highlights_in_the_submitted_capture() -> Result<()> {
        use crate::capture::{Pattern, pq_pattern_background, pq_pattern_motion};
        use crate::config::EffectColor::{MatchInput, Sdr};
        hidden_video(|video| {
            let mut s = Settings {
                width: 1280,
                height: 720,
                fps: 60.,
                hdr: crate::config::Hdr::Native,
                rtx_height: 720,
                rtx_strength: 100,
                rtx: true,
                neural_strength: 100,
                framegen: false,
                ..Default::default()
            };
            let mut playback = Playback::new(video);
            for (converted, neural, color) in [
                (false, true, Sdr),
                (false, false, MatchInput),
                (true, true, Sdr),
            ] {
                s.neural = neural;
                s.rtx_color = color;
                s.hdr = if converted {
                    crate::config::Hdr::Rtx
                } else {
                    crate::config::Hdr::Native
                };
                let mode = if converted {
                    Mode::pattern(&s)
                } else {
                    Pattern::Hdr(2).mode(&s)
                };
                playback.set_mode(mode, &s)?;
                assert_eq!(playback.video.converted_anchors(), converted);
                let deadline = Instant::now() + Duration::from_secs(25);
                while playback.rtx_loading.is_some() && Instant::now() < deadline {
                    playback.finish_rtx_load();
                    std::thread::sleep(Duration::from_millis(5));
                }
                assert!(playback.rtx.is_some(), "{}", playback.rtx_status);
                assert_eq!(
                    playback.neural.is_some(),
                    neural,
                    "{}",
                    playback.neural_status
                );
                for seq in 0..24 {
                    let right = seq % 2 != 0;
                    let buf = if converted {
                        let mut pixels = [16, 16, 16, 255].repeat(1280 * 720);
                        let x = if right { 700 } else { 200 };
                        for y in 160..390 {
                            for p in pixels[(y * 1280 + x) * 4..(y * 1280 + x + 240) * 4]
                                .chunks_exact_mut(4)
                            {
                                p[..3].fill(245);
                            }
                        }
                        pixels
                    } else {
                        let mut pixels = pq_pattern_background(1280, 720);
                        pq_pattern_motion(&mut pixels, 1280, 720, if right { 30 } else { 3 });
                        pixels
                    };
                    playback.accept(
                        &Frame::from_pattern(mode, buf, seq),
                        &s,
                        &mut Stats::new(false),
                    )?;
                    let i = playback.previous.unwrap().index;
                    let v = &mut playback.video;
                    let n = v.frames.as_ref().unwrap().native.as_ref().unwrap();
                    let measure = |tex: &ID3D11Texture2D, packed: bool| -> Result<[u32; 2]> {
                        let data = readback(v, tex)?;
                        Ok([270, 770].map(|x| {
                            let j = (1280 * 255 + x) * 4;
                            if packed {
                                u32::from_le_bytes(data[j..j + 4].try_into().unwrap()) & 1023
                            } else {
                                u32::from(data[j])
                            }
                        }))
                    };
                    let is_hdr = color == MatchInput;
                    if converted {
                        let [a, b] = measure(&n.originals[i].raw, true)?;
                        assert!(
                            if right { b > a + 100 } else { a > b + 100 },
                            "Stale TrueHDR capture {seq}: {a}, {b}"
                        );
                        let [a, b] = measure(&v.enhanced.as_ref().unwrap().0.raw, false)?;
                        assert!(
                            if right { b > a + 100 } else { a > b + 100 },
                            "Stale SDR VSR during TrueHDR conversion {seq}: {a}, {b}"
                        );
                    }
                    let anchor = measure(&n.picture(i, mode).0.raw, true)?;
                    let (dark, bright) = if right {
                        (anchor[0], anchor[1])
                    } else {
                        (anchor[1], anchor[0])
                    };
                    if !(bright > if is_hdr { 650 } else { 420 }
                        && dark + 100 < bright
                        && (!is_hdr || dark < 350))
                    {
                        anyhow::bail!(
                            "Stale {color:?} capture {seq}, slot {i}: original {:?}, before RTX {:?}, SDK input {:?}, SDK output {:?}, anchor {anchor:?}",
                            measure(&n.originals[i].raw, true)?,
                            measure(&n.before_rtx(i).raw, true)?,
                            measure(&v.enhancement_input.as_ref().unwrap().raw, is_hdr)?,
                            measure(&v.enhanced.as_ref().unwrap().0.raw, is_hdr)?
                        );
                    }
                    v.render(
                        Some(Image::Anchor(i)),
                        Picture::Enhanced,
                        Scale::Linear,
                        0,
                        None,
                    )?;
                    let back: ID3D11Texture2D = unsafe { v.swap_chain.GetBuffer(0)? };
                    let data = readback(v, &back)?;
                    let [a, b] = [270, 770].map(|x| {
                        let j = (1280 * 255 + x) * 4;
                        u32::from_le_bytes(data[j..j + 4].try_into().unwrap()) & 1023
                    });
                    assert!(
                        if right { b > a + 100 } else { a > b + 100 },
                        "Stale preview {color:?} frame {seq}: {a}, {b}"
                    );
                }
            }
            Ok(())
        })
    }

    #[test]
    #[ignore = "requires NVIDIA VFG and an HDR-enabled display"]
    fn native_hdr_generates_two_distinct_pq_frames_and_upscales_to_1440p() -> Result<()> {
        use crate::capture::{Pattern, pq_pattern_background, pq_pattern_motion};
        hidden_video(|video| {
            let (w, h) = (1920, 1080);
            unsafe {
                SetWindowPos(
                    video.window,
                    None,
                    0,
                    0,
                    2560,
                    1440,
                    SWP_NOMOVE | SWP_NOACTIVATE | SWP_NOZORDER,
                )?;
            }
            let mut s = Settings {
                width: w,
                height: h,
                fps: 60.,
                hdr: crate::config::Hdr::Native,
                engine: Engine::Nvidia,
                fg_multiplier: 3,
                framegen: false,
                ..Default::default()
            };
            let mode = Pattern::Hdr(2).mode(&s);
            let mut p = Playback::new(video);
            p.set_mode(mode, &s)?;
            let selected = Settings {
                rtx: true,
                neural: true,
                ..s.clone()
            };
            let mut view = crate::ui::View::new(&selected);
            p.toolbar_effects(&mut view, &selected);
            assert!(view.rtx == crate::ui::EffectState::Selected("Unavailable"));
            assert!(view.neural == crate::ui::EffectState::Selected("Unavailable"));
            let before = s.clone();
            s.framegen = true;
            p.effects_changed(&before, &s)?;
            let base = pq_pattern_background(w as usize, h as usize);
            for i in 0..2 {
                let mut bytes = base.clone();
                pq_pattern_motion(&mut bytes, w as usize, h as usize, i as u64);
                p.video
                    .upload(&Frame::from_pattern(mode, bytes, i as u64), i)?;
            }
            let display = |v: &mut Video, image| -> Result<Vec<u8>> {
                v.render(Some(image), Picture::Capture, Scale::Fsr1, 45, None)?;
                assert!(v.native_hdr_active(), "{:?}", v.hdr_status());
                let back: ID3D11Texture2D = unsafe { v.swap_chain.GetBuffer(0)? };
                readback(v, &back)
            };
            let originals = [
                display(&mut p.video, Image::Anchor(0))?,
                display(&mut p.video, Image::Anchor(1))?,
            ];
            let read = |bytes: &[u8], x: usize, y: usize| {
                let offset = 4 * (y * 2560 + x);
                u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
            };
            let position = |bytes: &[u8]| -> f64 {
                let (mut n, mut sum) = (0, 0);
                for x in 220..1150 {
                    if read(bytes, x, 490) & 1023 > 500 {
                        n += 1;
                        sum += x;
                    }
                }
                assert!(n > 100);
                sum as f64 / n as f64
            };
            let prev = position(&originals[0]);
            let next = position(&originals[1]);
            assert!(next - prev > 20.);
            let mut positions = vec![prev];
            let crate::Generation::Nvidia(engine) = &mut p.generation else {
                anyhow::bail!("HDR VFG failed to start: {:?}", p.fg_error)
            };
            for index in 1..=2 {
                engine.generate(&p.video, (0, 0), (1, 1), index, 3, false)?;
                let generated = display(&mut p.video, Image::Generated)?;
                let position_now = position(&generated);
                assert!(
                    (position_now - (prev + (next - prev) * index as f64 / 3.)).abs() < 4.,
                    "HDR intermediate {index}: {position_now}, endpoints {prev} and {next}"
                );
                positions.push(position_now);
                // Flat tinted patch away from movement must stay in the same HDR color space.
                for bit in [0, 10, 20] {
                    let a = (read(&originals[0], 1850, 1200) >> bit) & 1023u32;
                    let b = (read(&generated, 1850, 1200) >> bit) & 1023u32;
                    assert!(a.abs_diff(b) <= 8, "HDR channel changed from {a} to {b}");
                }
            }
            positions.push(next);
            assert!(positions.windows(2).all(|t| t[1] > t[0] + 2.));
            // Rate priority may resize only the PQ surfaces used for interpolation.
            // Full-resolution originals and the output color space must survive the switch.
            p.configure_generation_at(&s, Some(720));
            let work = p
                .video
                .hdr_generation_mode()
                .context("Missing reduced HDR VFG surfaces")?;
            assert_eq!((work.width, work.height), (1280, 720));
            for (i, expected) in originals.iter().enumerate() {
                p.video.sync_hdr_engine(i);
                assert!(display(&mut p.video, Image::Anchor(i))? == *expected);
            }
            let crate::Generation::Nvidia(engine) = &mut p.generation else {
                anyhow::bail!(
                    "{}: missing adaptive VFG engine",
                    p.fg_error.as_deref().unwrap_or("")
                );
            };
            assert_eq!(engine.height, 720);
            engine.generate(&p.video, (0, 1), (1, 2), 1, 3, false)?;
            let reduced = display(&mut p.video, Image::Generated)?;
            assert!((position(&reduced) - (prev + (next - prev) / 3.)).abs() < 5.);
            for bit in [0, 10, 20] {
                let a = (read(&originals[0], 1850, 1200) >> bit) & 1023u32;
                let b = (read(&reduced, 1850, 1200) >> bit) & 1023u32;
                assert!(a.abs_diff(b) <= 8, "Reduced midpoint changed HDR color");
            }
            let status = p.video.hdr_status().unwrap();
            assert!(status.contains("1920×1080 → 2560×1440") && status.contains("FSR 1"));
            eprintln!("{status}, moving edge centers {positions:.1?}");
            p.effects_changed(&s, &before)?;
            assert!(matches!(p.generation, crate::Generation::Off));
            Ok(())
        })
    }

    #[test]
    #[ignore = "requires HDR output on the selected adapter"]
    fn final_sharpening_keeps_hdr_precision_color_and_flat_highlights() -> Result<()> {
        use crate::capture::{Pattern, pq_pattern_background};
        use crate::config::{Hdr, Sharpen};
        hidden_video(|mut v| {
            let mut s = Settings {
                width: 640,
                height: 360,
                sharpen: Sharpen::Cas,
                sharpen_strength: 90,
                sharpen_threshold: 0,
                ..Default::default()
            };
            let (w, h) = (s.width as usize, s.height as usize);
            let mode = Pattern::Hdr(1).mode(&s);
            let mut pattern = pq_pattern_background(w, h);
            for y in 0..h {
                for x in 0..w {
                    let code = if y < h / 2 {
                        680 + (x / 24 % 16) as u16
                    } else {
                        [405, 426, 456, 495, 525, 541, 538, 517, 472, 431][x % 10]
                    };
                    let i = (y * w + x) * 2;
                    pattern[i..i + 2].copy_from_slice(&(code << 6).to_le_bytes());
                }
            }
            // Give the soft detail a hue so that independent channel clipping is detectable.
            for uv in pattern[(w * h * 2)..].chunks_exact_mut(4) {
                uv[..2].copy_from_slice(&(480u16 << 6).to_le_bytes());
                uv[2..].copy_from_slice(&(560u16 << 6).to_le_bytes());
            }
            let frame = Frame::from_pattern(mode, pattern, 0);
            v.set_mode(mode)?;
            let draw = |v: &mut Video| -> Result<Vec<u8>> {
                v.render(
                    Some(Image::Anchor(0)),
                    Picture::Capture,
                    Scale::Linear,
                    0,
                    None,
                )?;
                let back: ID3D11Texture2D = unsafe { v.swap_chain.GetBuffer(0)? };
                readback(v, &back)
            };
            let chroma = |pixel: &[u8]| {
                let packed = u32::from_le_bytes(pixel.try_into().unwrap());
                let rgb = [0, 10, 20].map(|shift| {
                    let code = f64::from((packed >> shift) & 1023u32) / 1023.;
                    let p = code.powf(32. / 2523.);
                    ((p - 3424. / 4096.).max(0.) / (2413. / 128. - 2392. / 128. * p))
                        .powf(16384. / 2610.)
                });
                rgb.map(|v| v / rgb.iter().sum::<f64>())
            };
            for (output, kind) in [
                (Hdr::Off, Sharpen::Cas),
                (Hdr::Native, Sharpen::Cas),
                (Hdr::Native, Sharpen::Luma),
                (Hdr::Off, Sharpen::Luma),
            ] {
                s.hdr = output;
                s.sharpen = kind;
                v.configure_hdr(&s, false)?;
                v.configure_treatment(&s)?;
                v.upload(&frame, 0)?;
                v.bypass_sharpen = true;
                let baseline = draw(&mut v)?;
                v.bypass_sharpen = false;
                let filtered = draw(&mut v)?;
                let mut desc = D3D11_TEXTURE2D_DESC::default();
                unsafe {
                    v.sharpen_target.as_ref().unwrap().0.raw.GetDesc(&mut desc);
                }
                if output == Hdr::Off {
                    assert_eq!(desc.Format, COLOR);
                    continue;
                }
                assert!(v.native_hdr_active());
                assert_eq!(desc.Format, DXGI_FORMAT_R10G10B10A2_UNORM);
                let stride = desc.Width as usize;
                for x in (12..w - 12).step_by(24) {
                    let i = 4 * (10 * stride + x * stride / w);
                    assert_eq!(
                        &baseline[i..i + 4],
                        &filtered[i..i + 4],
                        "Flat HDR highlight changed"
                    );
                }
                let changes = baseline
                    .chunks_exact(4)
                    .zip(filtered.chunks_exact(4))
                    .skip(stride * desc.Height as usize / 2)
                    .step_by(19)
                    .filter(|(a, b)| a != b);
                let mut count = 0;
                for (a, b) in changes {
                    let (before, after) = (chroma(a), chroma(b));
                    assert!(
                        (0..3).all(|i| (before[i] - after[i]).abs() < 0.012),
                        "{kind:?} shifted HDR chromaticity: {before:?} -> {after:?}"
                    );
                    count += 1;
                }
                assert!(count > 100, "{kind:?} did not sharpen the HDR detail");
            }
            Ok(())
        })
    }

    #[test]
    #[ignore = "requires HDR output on the selected adapter"]
    fn spatial_filters_sharpen_ten_bit_hdr_at_native_smaller_and_larger_sizes() -> Result<()> {
        use crate::capture::Pattern;
        use crate::config::Hdr;
        hidden_video(|video| {
            let (w, h) = (640, 360);
            let s = Settings {
                width: w,
                height: h,
                hdr: Hdr::Native,
                framegen: false,
                ..Default::default()
            };
            let mode = Pattern::Hdr(1).mode(&s);
            let mut p = Playback::new(video);
            p.set_mode(mode, &s)?;
            // Soft detail exercises sharpening. Bright, flat ten-bit steps expose
            // quantization if either the downsample or compute target drops to eight bits.
            let mut data = Vec::with_capacity((w * h * 3) as usize);
            for y in 0..h {
                for x in 0..w {
                    let code = if y < h / 2 {
                        600 + ((x / 20) % 24) as u16 * 7
                    } else {
                        let phase = (x as f32 + y as f32 * 0.25) * std::f32::consts::TAU / 9.0;
                        (358.0 + 110.0 * phase.sin()).round() as u16
                    };
                    data.extend_from_slice(&(code << 6).to_le_bytes());
                }
            }
            for _ in 0..w * h / 2 {
                data.extend_from_slice(&(512u16 << 6).to_le_bytes());
            }
            p.video.upload(&Frame::from_pattern(mode, data, 0), 0)?;
            for (width, height) in [(640, 360), (960, 540), (480, 270)] {
                unsafe {
                    SetWindowPos(
                        p.video.window,
                        None,
                        0,
                        0,
                        width,
                        height,
                        SWP_NOMOVE | SWP_NOACTIVATE | SWP_NOZORDER,
                    )?;
                }
                let pixels = |v: &mut Video, scale, strength| -> Result<Vec<u16>> {
                    v.render(
                        Some(Image::Anchor(0)),
                        Picture::Capture,
                        scale,
                        strength,
                        None,
                    )?;
                    let back = unsafe { v.swap_chain.GetBuffer::<ID3D11Texture2D>(0)? };
                    Ok(readback(v, &back)?
                        .chunks_exact(4)
                        .map(|p| (u32::from_le_bytes(p.try_into().unwrap()) & 1023) as u16)
                        .collect())
                };
                let linear = pixels(&mut p.video, Scale::Linear, 0)?;
                for scale in [Scale::Nis, Scale::Fsr1] {
                    let low = pixels(&mut p.video, scale, 0)?;
                    if scale == Scale::Fsr1 && width <= w as i32 {
                        assert!(
                            low == linear,
                            "FSR 1 at zero sharpness changed un-enlarged pixels"
                        );
                    }
                    let high = pixels(&mut p.video, scale, 100)?;
                    if scale == Scale::Fsr1 {
                        assert_eq!(p.video.fsr_target.is_none(), width <= w as i32);
                    }
                    assert!(p.video.native_hdr_active());
                    assert_eq!(p.video.output_filter(scale), scale);
                    assert!(p.video.hdr_status().unwrap().contains(scale.label()));
                    assert!(
                        low.iter()
                            .zip(&high)
                            .filter(|(a, b)| a.abs_diff(**b) >= 2)
                            .count()
                            > 100
                    );
                    // Uniform HDR patches retain their ten-bit code values through every pass.
                    let stride = width as usize;
                    let mut checked = 0;
                    for y in (10..height as usize - 10).step_by(11) {
                        for x in (10..stride - 10).step_by(11) {
                            let i = y * stride + x;
                            let code = linear[i];
                            if code > 515
                                && (code % 4 == 1 || code % 4 == 2)
                                && (y - 5..=y + 5).all(|row| {
                                    linear[row * stride + x - 5..=row * stride + x + 5]
                                        .iter()
                                        .all(|v| *v == code)
                                })
                            {
                                assert!(
                                    high[i].abs_diff(code) <= 1,
                                    "PQ patch {code} became {}",
                                    high[i]
                                );
                                checked += 1;
                            }
                        }
                    }
                    assert!(
                        checked > 5,
                        "missing bright ten-bit reference patches at {width}×{height}"
                    );
                }
            }
            Ok(())
        })
    }

    #[test]
    #[ignore = "requires the NVIDIA TrueHDR driver, VSR and neural runtime"]
    fn converted_sdr_capture_runs_sdr_vsr_then_hdr_neural() -> Result<()> {
        hidden_video(|video| {
            let mut s = Settings {
                width: 1280,
                height: 720,
                hdr: crate::config::Hdr::Rtx,
                framegen: false,
                rtx: true,
                rtx_color: crate::config::EffectColor::Sdr,
                rtx_height: 1080,
                neural: true,
                neural_strength: 80,
                ..Default::default()
            };
            let mode = Mode::pattern(&s);
            let mut p = Playback::new(video);
            p.set_mode(mode, &s)?;
            assert!(p.video.converted_anchors());
            let deadline = Instant::now() + Duration::from_secs(30);
            while p.rtx_loading.is_some() && Instant::now() < deadline {
                p.finish_rtx_load();
                std::thread::sleep(Duration::from_millis(5));
            }
            assert!(
                p.rtx_before_neural(&s) && p.neural.is_some(),
                "{} / {}",
                p.rtx_status,
                p.neural_status
            );
            let mut data = Vec::new();
            for y in 0..720 {
                for x in 0..1280 {
                    let code = if x > 900 && y > 400 {
                        255
                    } else {
                        ((x / 7 + y / 9) % 190 + 14) as u8
                    };
                    data.extend_from_slice(&[code, code, code, 255]);
                }
            }
            let f = Frame::from_pattern(mode, data, 0);
            p.accept(&f, &s, &mut Stats::new(false))?;
            let n = p.video.frames.as_ref().unwrap().native.as_ref().unwrap();
            assert!(n.post_rtx(0).is_some() && !n.sdr_picture(0));
            let (pic, res) = n.picture(0, mode);
            assert_eq!((res.width, res.height), (1920, 1080));
            let final_pixels = readback(&p.video, &pic.raw)?;
            s.compare_neural = false;
            s.compare_rtx = true;
            p.set_compare(true, &s)?;
            let n = p.video.frames.as_ref().unwrap().native.as_ref().unwrap();
            let rtx_only = readback(&p.video, &n.picture(0, mode).0.raw)?;
            assert!(
                final_pixels
                    .chunks_exact(4)
                    .zip(rtx_only.chunks_exact(4))
                    .filter(|(a, b)| a != b)
                    .count()
                    > 100,
                "HDR neural step did not affect the converted and upscaled picture"
            );
            assert!(
                final_pixels
                    .chunks_exact(4)
                    .any(|p| (u32::from_le_bytes(p.try_into().unwrap()) & 1023) > 600),
                "Lost converted HDR highlights"
            );
            Ok(())
        })
    }

    #[test]
    #[ignore = "requires NVIDIA TrueHDR driver capability"]
    fn rtx_video_hdr_changes_offscreen_hdr10_pixels() -> Result<()> {
        hidden_video(|v| unsafe {
            let (w, h) = (1280, 720);
            let src = Texture::create(&v.device, w, h, DXGI_FORMAT_B8G8R8A8_UNORM, true)?;
            let out = Texture::create(&v.device, w, h, DXGI_FORMAT_R10G10B10A2_UNORM, true)?;
            let mut pixels = Vec::new();
            for y in 0..h {
                for x in 0..w {
                    let val = if x > w * 3 / 4 && y > h / 2 {
                        255
                    } else {
                        (x * 205 / w) as u8
                    };
                    pixels.extend_from_slice(&[val, val, val, 255]);
                }
            }
            v.context
                .UpdateSubresource(&src.raw, 0, None, pixels.as_ptr().cast(), w * 4, 0);
            let read = |enabled| -> Result<Vec<u8>> {
                let proc = super::super::hdr::DriverProcessor::open(&v, &src, &out.raw, enabled)?;
                for _ in 0..3 {
                    proc.render()?;
                }
                readback(&v, &out.raw)
            };
            let off = read(false)?;
            let on = read(true)?;
            let changed = off
                .chunks_exact(4)
                .zip(on.chunks_exact(4))
                .filter(|(a, b)| a != b)
                .count();
            eprintln!("NVIDIA TrueHDR changed {changed} / {} PQ pixels", w * h);
            anyhow::ensure!(
                changed > 100,
                "Driver accepted TrueHDR but produced the same pixels"
            );
            Ok(())
        })
    }

    #[test]
    #[ignore = "requires NVIDIA TrueHDR on the selected hardware adapter"]
    fn truehdr_profile_controls_change_hdr10_pixels() -> Result<()> {
        use crate::config::{Hdr, HdrControls};
        hidden_video(|mut v| {
            let (w, h) = (1280, 720);
            let s = Settings {
                width: w,
                height: h,
                hdr: Hdr::Rtx,
                ..Default::default()
            };
            let mode = Mode::pattern(&s);
            let mut data = Vec::with_capacity((w * h * 4) as usize);
            for _ in 0..h {
                for x in 0..w {
                    let gray = (x * 255 / (w - 1)) as u8;
                    let bgra = if x > w * 7 / 8 {
                        [255, 255, 255, 255]
                    } else if (w * 5 / 8..w * 6 / 8).contains(&x) {
                        [52, 95, 200, 255]
                    } else {
                        [gray, gray, gray, 255]
                    };
                    data.extend_from_slice(&bgra);
                }
            }
            let frame = Frame::from_pattern(mode, data, 0);
            v.set_mode(mode)?;
            v.configure_hdr(&s, true)?;
            let capture = |v: &mut Video, controls| -> Result<Vec<u8>> {
                v.update_hdr_controls(controls)?;
                for _ in 0..3 {
                    v.upload(&frame, 0)?;
                }
                let native = v
                    .frames
                    .as_ref()
                    .unwrap()
                    .native
                    .as_ref()
                    .context("No converted HDR anchor")?;
                readback(v, &native.originals[0].raw)
            };
            let default = HdrControls::default();
            v.upload(&frame, 0)?;
            let original = |v: &Video| {
                readback(
                    v,
                    &v.frames
                        .as_ref()
                        .unwrap()
                        .native
                        .as_ref()
                        .unwrap()
                        .originals[0]
                        .raw,
                )
            };
            let first = original(&v)?;
            let baseline = capture(&mut v, default)?;
            assert!(
                first == baseline,
                "First captured HDR frame must show the current image"
            );
            let black = Frame::from_pattern(mode, [0u8, 0, 0, 255].repeat((w * h) as usize), 1);
            v.upload(&black, 0)?;
            let black_first = original(&v)?;
            v.upload(&black, 0)?;
            let black_second = original(&v)?;
            assert!(
                black_first != baseline && black_first == black_second,
                "Scene cut showed the preceding HDR frame"
            );
            for (name, low, high) in [
                (
                    "peak brightness",
                    HdrControls {
                        peak_nits: 400,
                        ..default
                    },
                    HdrControls {
                        peak_nits: 1600,
                        ..default
                    },
                ),
                (
                    "midtone brightness",
                    HdrControls {
                        middle_gray: 10,
                        ..default
                    },
                    HdrControls {
                        middle_gray: 100,
                        ..default
                    },
                ),
                (
                    "contrast",
                    HdrControls {
                        contrast: 0,
                        ..default
                    },
                    HdrControls {
                        contrast: 200,
                        ..default
                    },
                ),
                (
                    "saturation",
                    HdrControls {
                        saturation: 0,
                        ..default
                    },
                    HdrControls {
                        saturation: 200,
                        ..default
                    },
                ),
            ] {
                let a = capture(&mut v, low)?;
                let b = capture(&mut v, high)?;
                let sample = |pixels: &[u8], x: u32| {
                    let i = ((h / 2 * w + x) * 4) as usize;
                    let word = u32::from_le_bytes(pixels[i..i + 4].try_into().unwrap());
                    [word & 1023, (word >> 10) & 1023, (word >> 20) & 1023]
                };
                let changed = a
                    .chunks_exact(4)
                    .zip(b.chunks_exact(4))
                    .filter(|(a, b)| a != b)
                    .count();
                eprintln!(
                    "{name}: {changed}/{} changed; dark/mid/white/color PQ {:?} -> {:?}",
                    w * h,
                    [w / 8, w / 2, w - 8, 11 * w / 16].map(|x| sample(&a, x)),
                    [w / 8, w / 2, w - 8, 11 * w / 16].map(|x| sample(&b, x))
                );
                let delta = match name {
                    "peak brightness" => sample(&b, w - 8)[1] as i32 - sample(&a, w - 8)[1] as i32,
                    "midtone brightness" => {
                        sample(&b, w / 2)[1] as i32 - sample(&a, w / 2)[1] as i32
                    }
                    "contrast" => sample(&a, w / 8)[1] as i32 - sample(&b, w / 8)[1] as i32,
                    "saturation" => {
                        let chroma = |p: [u32; 3]| p[0] as i32 - p[2] as i32;
                        chroma(sample(&b, 11 * w / 16)) - chroma(sample(&a, 11 * w / 16))
                    }
                    _ => unreachable!(),
                };
                assert!(
                    delta > 10,
                    "{name}: expected patch response, got {delta} PQ codes"
                );
                assert!(
                    changed > (w * h / 20) as usize,
                    "{name} did not change the HDR picture"
                );
            }
            assert!(
                capture(&mut v, default)? == baseline,
                "Restoring the controls must restore the original HDR output"
            );
            Ok(())
        })
    }

    #[test]
    #[ignore = "requires NVIDIA TrueHDR and an HDR-enabled monitor"]
    fn hdr_compare_preserves_sdr_reference_white_before_and_after_effects() -> Result<()> {
        hidden_video(|mut v| {
            let settings = Settings {
                width: 640,
                height: 360,
                hdr: crate::config::Hdr::Rtx,
                hdr_controls: crate::config::HdrControls {
                    peak_nits: 1600,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mode = Mode::pattern(&settings);
            let white = Frame::from_pattern(mode, [255u8; 4].repeat(640 * 360), 1);
            for before_effects in [false, true] {
                v.set_mode(mode)?;
                v.configure_hdr(&settings, before_effects)?;
                v.begin_comparison()?;
                v.upload(&white, 0)?;
                let render = |v: &mut Video, side: Option<OriginalSide>| -> Result<[u32; 3]> {
                    v.render(
                        Some(Image::Anchor(0)),
                        Picture::Capture,
                        Scale::Linear,
                        0,
                        side.map(|side| Comparison { side, percent: 50 }),
                    )?;
                    assert_eq!(
                        v.output_hdr(),
                        crate::config::Hdr::Rtx,
                        "{:?}",
                        v.hdr_status()
                    );
                    let bytes = readback(v, &unsafe { v.swap_chain.GetBuffer(0)? })?;
                    let (w, h) = v.size;
                    Ok([w / 4, 3 * w / 4, w / 2 - 1].map(|x| {
                        let i = ((h / 2 * w + x) * 4) as usize;
                        u32::from_le_bytes(bytes[i..i + 4].try_into().unwrap()) & 1023
                    }))
                };
                let baseline = render(&mut v, None)?;
                assert!(
                    baseline[0] > 620 && baseline[1] > 620,
                    "TrueHDR highlight missing: {baseline:?}"
                );
                let left = render(&mut v, Some(OriginalSide::Left))?;
                let right = render(&mut v, Some(OriginalSide::Right))?;
                assert!(
                    (592..=596).contains(&left[0]) && (592..=596).contains(&right[1]),
                    "Original white must stay at 203 nits, before effects={before_effects}: {left:?} {right:?}"
                );
                assert!(
                    left[1].abs_diff(baseline[1]) <= 1 && right[0].abs_diff(baseline[0]) <= 1,
                    "Comparison changed the processed side: {baseline:?} {left:?} {right:?}"
                );
                assert!(
                    left[2] < 590,
                    "Divider was written as unconverted PQ: {left:?}"
                );
                v.end_comparison();
            }
            Ok(())
        })
    }

    #[test]
    #[ignore = "requires NVIDIA TrueHDR and an HDR-enabled monitor"]
    fn truehdr_display_controls_are_local_to_each_viewer() -> Result<()> {
        use crate::config::{Hdr, HdrControls};
        hidden_video(|mut a| {
            hidden_video(|mut b| {
                let settings = Settings {
                    width: 640,
                    height: 360,
                    hdr: Hdr::Rtx,
                    ..Default::default()
                };
                let mode = Mode::pattern(&settings);
                let frame = pattern(mode, 185);
                for v in [&mut a, &mut b] {
                    v.set_mode(mode)?;
                    v.configure_hdr(&settings, false)?;
                    v.upload(&frame, 0)?;
                }
                let read = |v: &mut Video| -> Result<Vec<u8>> {
                    for _ in 0..3 {
                        v.render(
                            Some(Image::Anchor(0)),
                            Picture::Capture,
                            Scale::Linear,
                            0,
                            None,
                        )?;
                    }
                    assert_eq!(v.hdr.active, Hdr::Rtx, "{:?}", v.hdr_status());
                    readback(v, &unsafe { v.swap_chain.GetBuffer(0)? })
                };
                let first = read(&mut a)?;
                let second = read(&mut b)?;
                a.update_hdr_controls(HdrControls {
                    middle_gray: 100,
                    ..Default::default()
                })?;
                assert!(
                    read(&mut a)? != first,
                    "Display conversion ignored the new controls"
                );
                assert!(
                    read(&mut b)? == second,
                    "Tuning one viewer changed the other viewer"
                );
                Ok(())
            })
        })
    }

    fn pattern(mode: Mode, step: u8) -> Frame {
        let mut data = Vec::with_capacity((mode.width * mode.height * 4) as usize);
        for y in 0..mode.height {
            for x in 0..mode.width {
                data.extend_from_slice(&[(x / 8) as u8, (y / 4) as u8, step, 255]);
            }
        }
        Frame::from_pattern(mode, data, u64::from(step))
    }

    #[test]
    #[ignore = "requires an explicitly selected hardware adapter"]
    fn hidden_split_pixels_and_capture_cadence() -> Result<()> {
        hidden_video(|mut video| {
            let settings = Settings {
                width: 640,
                height: 360,
                ..Settings::default()
            };
            let mode = Mode::pattern(&settings);
            video.set_mode(mode)?;
            video.upload(&pattern(mode, 40), 0)?;
            // Simulate a model that overwrites its input anchor before C is pressed.
            let paint = |v: &Video, index: usize| unsafe {
                v.context.ClearRenderTargetView(
                    v.frames.as_ref().unwrap().anchors[index]
                        .target
                        .as_ref()
                        .unwrap(),
                    &[0., 1., 0., 1.],
                )
            };
            paint(&video, 0);
            video.begin_comparison()?;
            video.upload(&pattern(mode, 80), 1)?;
            paint(&video, 1);
            unsafe {
                video.context.ClearRenderTargetView(
                    video
                        .frames
                        .as_ref()
                        .unwrap()
                        .generated
                        .target
                        .as_ref()
                        .unwrap(),
                    &[0., 0., 1., 1.],
                );
            }
            video.enhancement_texture((mode.width, mode.height), (960, 540), false)?;
            let rgba = [240u8, 8, 16, 255].repeat(960 * 540);
            unsafe {
                video.context.UpdateSubresource(
                    video.rtx_textures().unwrap()[1],
                    0,
                    None,
                    rgba.as_ptr().cast(),
                    960 * 4,
                    0,
                );
            }
            for (side, percent) in [
                (OriginalSide::Left, 50),
                (OriginalSide::Right, 30),
                (OriginalSide::Top, 70),
                (OriginalSide::Bottom, 50),
            ] {
                let split = Comparison { side, percent };
                let (mask, region) = video.sdk_reference(split, 1)?;
                let pixels = readback(&video, &mask)?;
                for (x, y) in [(80, 45), (560, 45), (80, 315), (560, 315)] {
                    let offset = ((y * mode.width + x) * 4) as usize;
                    let inside = x >= region[0] && x < region[2] && y >= region[1] && y < region[3];
                    assert_eq!(pixels[offset + 3], if inside { 255 } else { 0 });
                    if inside {
                        assert_eq!(pixels[offset], 80);
                    }
                }
                for (image, rtx, scale, step, fx) in [
                    (Image::Generated, false, Scale::Linear, 40, [0, 0, 255]),
                    (Image::Anchor(1), false, Scale::Sharp, 80, [0, 255, 0]),
                    (Image::Generated, true, Scale::Fsr1, 40, [240, 8, 16]),
                    (Image::Generated, true, Scale::Nis, 40, [240, 8, 16]),
                ] {
                    video.render(
                        Some(image),
                        if rtx {
                            Picture::Enhanced
                        } else {
                            Picture::Capture
                        },
                        scale,
                        75,
                        Some(split),
                    )?;
                    let back = unsafe { video.swap_chain.GetBuffer::<ID3D11Texture2D>(0)? };
                    let bytes = readback(&video, &back)?;
                    for (x, y) in [(160, 90), (1120, 90), (160, 630), (1120, 630)] {
                        let start = (y * 1280 + x) * 4;
                        let raw = match side {
                            OriginalSide::Left => x < 640,
                            OriginalSide::Right => x >= 384,
                            OriginalSide::Top => y < 504,
                            OriginalSide::Bottom => y >= 360,
                        };
                        let expected = if raw {
                            [step, (y / 8) as u8, (x / 16) as u8]
                        } else {
                            fx
                        };
                        for (a, b) in bytes[start..start + 3].iter().zip(expected) {
                            assert!(
                                a.abs_diff(b) <= 1,
                                "wrong pixel at {x},{y} on {side:?}: {:?} expected {expected:?}",
                                &bytes[start..start + 3]
                            );
                        }
                    }
                }
            }
            video.end_comparison();
            assert!(video.comparison.is_none());
            video.render(
                Some(Image::Anchor(1)),
                Picture::Capture,
                Scale::Linear,
                0,
                None,
            )?;
            let back = unsafe { video.swap_chain.GetBuffer::<ID3D11Texture2D>(0)? };
            assert_eq!(&readback(&video, &back)?[..3], &[0, 255, 0]);
            Ok(())
        })
    }

    // Keep the GPU-only measurement out of the live renderer. The timestamp pair
    // brackets final-picture rendering, including the output blit, without Present.
    #[test]
    #[ignore = "requires an explicitly selected hardware adapter"]
    fn hidden_spatial_filter_gpu_time() -> Result<()> {
        fn query_value<T: Default>(video: &Video, query: &ID3D11Query) -> Result<T> {
            let deadline = Instant::now() + Duration::from_secs(5);
            let mut result = T::default();
            unsafe {
                loop {
                    let hr = (video.context.vtable().GetData)(
                        video.context.as_raw(),
                        query.as_raw(),
                        (&raw mut result).cast(),
                        size_of::<T>() as u32,
                        D3D11_ASYNC_GETDATA_DONOTFLUSH.0 as u32,
                    );
                    hr.ok()?;
                    if hr == windows::Win32::Foundation::S_OK {
                        return Ok(result);
                    }
                    anyhow::ensure!(Instant::now() < deadline, "GPU timestamp timed out");
                    std::thread::sleep(Duration::from_millis(1));
                }
            }
        }
        hidden_video(|mut video| {
            unsafe {
                SetWindowPos(
                    video.window,
                    None,
                    0,
                    0,
                    3840,
                    2160,
                    SWP_NOMOVE | SWP_NOACTIVATE | SWP_NOZORDER,
                )?;
            }
            let mode = Mode::pattern(&Settings {
                width: 2560,
                height: 1440,
                ..Default::default()
            });
            video.set_mode(mode)?;
            video.upload(&pattern(mode, 60), 0)?;
            let query = |kind| -> Result<ID3D11Query> {
                let mut q = None;
                unsafe {
                    video.device.CreateQuery(
                        &D3D11_QUERY_DESC {
                            Query: kind,
                            MiscFlags: 0,
                        },
                        Some(&mut q),
                    )?;
                }
                q.context("Creating GPU timestamp query")
            };
            let (frequency, start, stop) = (
                query(D3D11_QUERY_TIMESTAMP_DISJOINT)?,
                query(D3D11_QUERY_TIMESTAMP)?,
                query(D3D11_QUERY_TIMESTAMP)?,
            );
            const FRAMES: usize = 16;
            for scale in [Scale::Fsr1, Scale::Nis, Scale::Nis, Scale::Fsr1] {
                let draw = |v: &mut Video| {
                    v.render(Some(Image::Anchor(0)), Picture::Capture, scale, 50, None)
                };
                draw(&mut video)?;
                unsafe {
                    video.context.Begin(&frequency);
                    video.context.End(&start);
                }
                for _ in 0..FRAMES {
                    assert!(draw(&mut video)?);
                }
                unsafe {
                    video.context.End(&stop);
                    video.context.End(&frequency);
                    video.context.Flush();
                }
                let clock: D3D11_QUERY_DATA_TIMESTAMP_DISJOINT = query_value(&video, &frequency)?;
                anyhow::ensure!(
                    !clock.Disjoint.as_bool() && clock.Frequency > 0,
                    "GPU clock changed during filter timing"
                );
                let begin: u64 = query_value(&video, &start)?;
                let end: u64 = query_value(&video, &stop)?;
                anyhow::ensure!(end > begin, "Invalid GPU timestamps");
                println!(
                    "{} · 1440p → 4K · {:.3} ms GPU per frame",
                    scale.label(),
                    (end - begin) as f64 * 1000.0 / clock.Frequency as f64 / FRAMES as f64
                );
            }
            Ok(())
        })
    }

    #[test]
    #[ignore = "requires the FSR 3.1.6 effects pack and an explicitly selected GPU"]
    fn hidden_temporal_upscale_pixels_history_and_redraw() -> Result<()> {
        hidden_video(|mut video| {
            let mode = Mode::pattern(&Settings {
                width: 640,
                height: 360,
                ..Default::default()
            });
            video.set_mode(mode)?;
            let draw = |v: &mut Video, filter, strength| -> Result<Vec<u8>> {
                v.render(
                    Some(Image::Anchor(0)),
                    Picture::Capture,
                    filter,
                    strength,
                    None,
                )?;
                let back = unsafe { v.swap_chain.GetBuffer::<ID3D11Texture2D>(0)? };
                readback(v, &back)
            };
            let frame = |shift: u32| {
                let mut pixels = Vec::with_capacity((mode.width * mode.height * 4) as usize);
                for y in 0..mode.height {
                    for x in 0..mode.width {
                        let gray = if x < 40 {
                            64
                        } else if x > 590 {
                            192
                        } else {
                            (128. + 60. * (((x + shift) as f32 + 0.3 * y as f32) * 0.65).sin())
                                as u8
                        };
                        pixels.extend_from_slice(&[gray, gray, gray, 255]);
                    }
                }
                Frame::from_pattern(mode, pixels, u64::from(shift))
            };
            video.upload(&frame(0), 0)?;
            let linear = draw(&mut video, Scale::Linear, 0)?;
            let first = draw(&mut video, Scale::Fsr31, 0)?;
            anyhow::ensure!(video.temporal_active(), "{:?}", video.temporal_error());
            let check_flats = |p: &[u8]| {
                let sample = |x| p[(360usize * 1280 + x) * 4usize];
                assert!(
                    sample(32usize).abs_diff(64) <= 5 && sample(1220usize).abs_diff(192) <= 5,
                    "FSR flat regions read {} and {}",
                    sample(32),
                    sample(1220)
                );
            };
            check_flats(&first);
            let changed = |a: &[u8], b: &[u8]| {
                a.chunks_exact(4)
                    .zip(b.chunks_exact(4))
                    .filter(|(p, q)| p[0].abs_diff(q[0]) >= 2)
                    .count()
            };
            assert!(
                changed(&first, &linear) > 9000,
                "Expected real temporal reconstruction at zero sharpness"
            );
            video.reset_temporal_history();
            let sharp = draw(&mut video, Scale::Fsr31, 100)?;
            assert!(
                changed(&sharp, &first) > 9000,
                "RCAS sharpness should change textured regions"
            );
            video.upload(&frame(3), 0)?;
            video.fresh_presentation = false;
            let redraw = draw(&mut video, Scale::Fsr31, 100)?;
            assert!(
                redraw == sharp,
                "A UI redraw must reuse the last processed sample"
            );
            video.fresh_presentation = true;
            let moved = draw(&mut video, Scale::Fsr31, 100)?;
            check_flats(&moved);
            assert!(
                changed(&moved, &sharp) > 9000,
                "A new moving sample should update the output"
            );
            draw(&mut video, Scale::Linear, 0)?;
            assert!(!video.temporal_active());
            Ok(())
        })
    }

    #[test]
    #[ignore = "requires an explicitly selected hardware adapter"]
    fn hidden_nis_scales_and_sharpens_edges_across_preview_sizes() -> Result<()> {
        hidden_video(|mut video| {
            let mode = Mode::pattern(&Settings {
                width: 640,
                height: 360,
                ..Default::default()
            });
            video.set_mode(mode)?;
            let mut pixels = Vec::new();
            for y in 0..mode.height {
                for x in 0..mode.width {
                    let gray = if x < 32 {
                        96
                    } else {
                        // Soft grating edges exercise NVSharpen. The SDK suppresses ringing on hard steps.
                        let phase = (x as f32 + 0.25 * y as f32) * std::f32::consts::TAU / 9.0;
                        (128.0 + 65.0 * phase.sin()).round() as u8
                    };
                    pixels.extend_from_slice(&[gray, gray, gray, 255]);
                }
            }
            video.upload(&Frame::from_pattern(mode, pixels, 1), 0)?;
            for (w, h) in [(960, 540), (640, 360), (480, 270), (1600, 900), (819, 463)] {
                unsafe {
                    SetWindowPos(
                        video.window,
                        None,
                        0,
                        0,
                        w,
                        h,
                        SWP_NOMOVE | SWP_NOACTIVATE | SWP_NOZORDER,
                    )?;
                }
                let mut render = |scale, strength| -> Result<Vec<u8>> {
                    video.render(
                        Some(Image::Anchor(0)),
                        Picture::Capture,
                        scale,
                        strength,
                        None,
                    )?;
                    let back = unsafe { video.swap_chain.GetBuffer::<ID3D11Texture2D>(0)? };
                    readback(&video, &back)
                };
                let linear = render(Scale::Linear, 0)?;
                let low = render(Scale::Nis, 0)?;
                let high = render(Scale::Nis, 100)?;
                let changes = high
                    .chunks_exact(4)
                    .zip(low.chunks_exact(4))
                    .filter(|(a, b)| a[0].abs_diff(b[0]) >= 2)
                    .count();
                assert!(
                    changes > (w * h / 100) as usize,
                    "sharpness changed only {changes} edge pixels at {w}×{h}"
                );
                let flat = ((h / 2 * w + 4) * 4) as usize;
                assert!(high[flat].abs_diff(96) <= 1 && high[flat + 3] == 255);
                if w > 640 {
                    assert!(low != linear, "upscaling must run at zero sharpness");
                }
            }
            Ok(())
        })
    }

    fn present_split_midpoint(p: &mut Playback, s: &Settings, stats: &mut Stats) -> Result<()> {
        let mode = Mode::pattern(s);
        let before = stats.generated;
        for tick in 0..8u32 {
            let mut pixels = Vec::with_capacity((mode.width * mode.height * 4) as usize);
            for y in 0..mode.height {
                for x in 0..mode.width {
                    let stripe = ((x + tick * 4 + y / 3) / 24) % 2;
                    let detail = 42 + 96 * stripe as u8;
                    pixels.extend_from_slice(&[(x / 8) as u8, detail, (y / 4) as u8, 255]);
                }
            }
            let mut frame = Frame::from_pattern(mode, pixels, u64::from(tick) + 1);
            frame.timestamp = i64::from(tick) * 333333;
            p.accept(&frame, s, stats)?;
            if tick == 0 {
                p.set_compare(true, s)?;
            }
            while stats.generated == before {
                let Some(slot) = p.scheduled.take() else {
                    break;
                };
                std::thread::sleep(slot.wake().saturating_duration_since(Instant::now()));
                p.emit(slot, s, stats)?;
            }
            if stats.generated > before {
                assert!(p.compare && matches!(p.last_image, Some(Image::Generated)));
                return Ok(());
            }
        }
        anyhow::bail!(
            "{:?} did not present a generated split frame after {} skipped slots: {:?}",
            s.engine,
            stats.skipped,
            p.fg_error
        )
    }

    #[test]
    #[ignore = "requires the local NVIDIA VFG, RTX Video and DLSS 5 runtimes"]
    fn hidden_split_nvidia_stack_and_effect_switches() -> Result<()> {
        hidden_video(|video| {
            let mut playback = Playback::new(video);
            let mut settings = Settings {
                width: 1280,
                height: 720,
                fps: 30.,
                vsync: false,
                framegen: true,
                engine: Engine::Nvidia,
                neural: true,
                rtx: true,
                rtx_height: 1080,
                ..Settings::default()
            };
            let mode = Mode::pattern(&settings);
            playback.set_mode(mode, &settings)?;
            assert!(
                matches!(playback.generation, crate::Generation::Nvidia(_)),
                "{:?}",
                playback.fg_error
            );
            assert!(playback.neural.is_some(), "{}", playback.neural_status);
            let timeout = Instant::now() + Duration::from_secs(20);
            while playback.rtx_loading.is_some() && Instant::now() < timeout {
                playback.finish_rtx_load();
                std::thread::sleep(Duration::from_millis(4));
            }
            assert!(playback.rtx.is_some(), "{}", playback.rtx_status);
            let mut metrics = Stats::new(false);
            present_split_midpoint(&mut playback, &settings, &mut metrics)?;
            assert!(
                playback.rtx_status.starts_with("RTX 1080p"),
                "{}",
                playback.rtx_status
            );
            playback.set_compare(false, &settings)?;
            settings.compare_neural = false;
            settings.compare_fg = false;
            settings.compare_rtx = false;
            settings.compare_filter = false;
            playback.set_compare(true, &settings)?;
            let f = pattern(mode, 125);
            let generated = metrics.generated;
            playback.accept(&f, &settings, &mut metrics)?;
            assert!(playback.scheduled.is_none());
            assert_eq!(metrics.generated, generated);
            let pixels = |p: &Playback| {
                let image = &p.video.frames.as_ref().unwrap().anchors[p.previous.unwrap().index];
                readback(&p.video, &image.raw)
            };
            let original = pixels(&playback)?;
            assert_eq!(&original[..4], &[125, 0, 0, 255]);
            assert!(!playback.rtx_visible(&settings));
            playback.set_compare(false, &settings)?;
            let restored = pixels(&playback)?;
            assert!(original != restored, "restoring DLSS 5 on a still capture");
            assert!(playback.rtx_visible(&settings) && playback.interpolating(&settings));
            Ok(())
        })
    }

    #[test]
    #[ignore = "requires the local NVIDIA VFG and RTX Video runtimes"]
    fn hidden_fixed_3x_enhances_once_per_capture() -> Result<()> {
        hidden_video(|video| {
            let mut p = Playback::new(video);
            let mut s = Settings {
                width: 1280,
                height: 720,
                fps: 30.0,
                vsync: false,
                framegen: true,
                engine: Engine::Nvidia,
                fg_multiplier: 3,
                target_fps: crate::config::FrameTarget::Fixed,
                cadence: crate::config::Cadence::Native,
                rtx: true,
                rtx_height: 540,
                compare_rtx: false,
                ..Default::default()
            };
            let mode = Mode::pattern(&s);
            p.set_mode(mode, &s)?;
            let ready = |p: &mut Playback| {
                let timeout = Instant::now() + Duration::from_secs(30);
                while p.rtx_loading.is_some() && Instant::now() < timeout {
                    p.finish_rtx_load();
                    std::thread::sleep(Duration::from_millis(4));
                }
                assert!(p.rtx.is_some(), "{}", p.rtx_status);
            };
            ready(&mut p);
            let mut metrics = Stats::new(false);
            let feed =
                |p: &mut Playback, s: &Settings, step: u8, metrics: &mut Stats| -> Result<()> {
                    let mut f = pattern(mode, step);
                    f.timestamp = i64::from(step) * 333333;
                    f.received = Instant::now() + Duration::from_millis(300);
                    p.accept(&f, s, metrics)?;
                    while let Some(slot) = p.scheduled.take() {
                        p.emit(slot, s, metrics)?;
                    }
                    Ok(())
                };
            for step in 1..=3 {
                feed(&mut p, &s, step, &mut metrics)?;
            }
            assert_eq!(
                (metrics.originals, metrics.generated, metrics.enhanced),
                (3, 4, 3)
            );
            let work = p.generation.working_frames().unwrap();
            assert_eq!((work.mode.width, work.mode.height), (960, 540));
            let generated = readback(&p.video, &work.surfaces[2].raw)?;
            assert!(generated.chunks_exact(4).any(|px| px[1] > 80 && px[2] > 80));
            assert!(p.prepared_rtx.is_some());
            p.set_compare(true, &s)?;
            feed(&mut p, &s, 4, &mut metrics)?;
            assert!(p.prepared_rtx.is_none());
            assert_eq!(metrics.enhanced, 3);
            p.set_compare(false, &s)?;
            feed(&mut p, &s, 5, &mut metrics)?;
            assert_eq!(metrics.enhanced, 4);
            let normal = s.clone();
            s.vfg_rate_priority = false;
            p.effects_changed(&normal, &s)?;
            assert!(p.generation.working_frames().is_none());
            for step in 6..=7 {
                feed(&mut p, &s, step, &mut metrics)?;
            }
            assert!(p.prepared_rtx.is_none());
            assert!(metrics.enhanced >= 8);
            let prior = s.clone();
            s.vfg_rate_priority = true;
            s.rtx_height = mode.height;
            p.effects_changed(&prior, &s)?;
            ready(&mut p);
            let work = p.generation.working_frames().unwrap();
            assert_eq!(
                work.surfaces[2].raw,
                p.video.frames.as_ref().unwrap().generated.raw
            );
            let before = (metrics.enhanced, metrics.generated);
            for step in 8..=9 {
                feed(&mut p, &s, step, &mut metrics)?;
            }
            assert_eq!(
                (metrics.enhanced - before.0, metrics.generated - before.1),
                (2, 2)
            );
            Ok(())
        })
    }

    #[test]
    #[ignore = "requires the optional DLSS and FSR 3.1 frame generation pack"]
    fn hidden_split_offscreen_framegen_engines() -> Result<()> {
        for engine in [Engine::OpticalFlow, Engine::Dlss, Engine::Fsr31] {
            hidden_video(|video| {
                let settings = Settings {
                    width: 1280,
                    height: 720,
                    fps: 30.,
                    vsync: false,
                    framegen: true,
                    engine,
                    ..Settings::default()
                };
                let mode = Mode::pattern(&settings);
                let mut playback = Playback::new(video);
                playback.set_mode(mode, &settings)?;
                assert!(playback.fg_error.is_none(), "{:?}", playback.fg_error);
                let mut metrics = Stats::new(false);
                present_split_midpoint(&mut playback, &settings, &mut metrics)?;
                playback.set_compare(false, &settings)
            })?;
        }
        Ok(())
    }

    #[test]
    #[ignore = "requires the local XeSS-FG and NVIDIA VSR runtimes"]
    fn xess_presents_rtx_enhanced_sdr_anchors_and_real_midpoints() -> Result<()> {
        hidden_video(|video| {
            let mut p = Playback::new(video);
            let mut s = Settings {
                width: 1280,
                height: 720,
                fps: 30.,
                engine: Engine::Xess,
                framegen: true,
                rtx: true,
                rtx_height: 720,
                rtx_strength: 100,
                vsync: false,
                ..Settings::default()
            };
            let mode = Mode::pattern(&s);
            p.set_mode(mode, &s)?;
            assert!(p.owns_presentation(), "{:?}", p.fg_error);
            let deadline = Instant::now() + Duration::from_secs(25);
            while p.rtx_loading.is_some() && Instant::now() < deadline {
                p.finish_rtx_load();
                std::thread::sleep(Duration::from_millis(5));
            }
            assert!(p.rtx.is_some(), "{}", p.rtx_status);
            let mut metrics = Stats::new(false);
            let start = Instant::now();
            let mut changed = false;
            for seq in 1..=7 {
                let mut f = pattern(mode, seq * 20);
                f.timestamp = i64::from(seq) * 333333;
                f.received = start + Duration::from_millis(33 * u64::from(seq));
                p.accept(&f, &s, &mut metrics)?;
                assert!(p.owns_presentation() && p.prepared_rtx.is_some());
                let i = p.previous.unwrap().index;
                let input = p.video.sdk_color(i, true, &mut None)?;
                let raw = p.video.sdk_color(i, false, &mut None)?;
                let a = readback(&p.video, &input)?;
                let b = readback(&p.video, &raw)?;
                changed |= a
                    .chunks_exact(4)
                    .zip(b.chunks_exact(4))
                    .filter(|(a, b)| a[0].abs_diff(b[0]) > 1)
                    .count()
                    > 100;
                if seq == 3 {
                    s.compare_rtx = true;
                    p.set_compare(true, &s)?;
                }
                if seq == 5 {
                    p.set_compare(false, &s)?;
                }
            }
            assert!(changed, "Enhanced XeSS input did not change image detail");
            assert!(metrics.originals >= 6 && metrics.generated >= 3);
            s.compare_rtx = false;
            p.set_compare(true, &s)?;
            assert!(p.prepared_rtx.is_none());
            p.set_compare(false, &s)?;
            assert!(
                p.prepared_rtx.is_some(),
                "VSR did not resume on the paused anchor"
            );
            let before = s.clone();
            s.rtx_height = 1080;
            p.effects_changed(&before, &s)?;
            assert!(p.owns_presentation() && p.rtx.is_none() && p.rtx_status.contains("720p"));
            Ok(())
        })
    }

    #[test]
    #[ignore = "requires the local XeSS-FG pack and an explicitly selected hardware adapter"]
    fn hidden_xess_split_present_and_release() -> Result<()> {
        hidden_video(|video| {
            let mut playback = Playback::new(video);
            let settings = Settings {
                width: 1280,
                height: 720,
                fps: 30.,
                vsync: false,
                framegen: true,
                engine: Engine::Xess,
                ..Settings::default()
            };
            let mode = Mode::pattern(&settings);
            playback.set_mode(mode, &settings)?;
            assert!(playback.owns_presentation(), "{:?}", playback.fg_error);
            let mut metrics = Stats::new(false);
            let start = Instant::now();
            let mut before_split = 0;
            for i in 1..=6 {
                if i == 3 {
                    before_split = metrics.generated;
                }
                if i == 3 || i == 6 {
                    playback.set_compare(i == 3, &settings)?;
                }
                let mut f = pattern(mode, i * 20);
                f.timestamp = i64::from(i) * 333333;
                f.received = start + Duration::from_millis(33 * u64::from(i));
                playback.accept(&f, &settings, &mut metrics)?;
                assert!(playback.owns_presentation(), "{:?}", playback.fg_error);
                if i == 5 {
                    assert!(
                        metrics.generated > before_split,
                        "XeSS did not generate while comparing"
                    );
                }
            }
            assert!(!playback.compare);
            Ok(())
        })
    }
}
