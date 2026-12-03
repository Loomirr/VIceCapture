use super::*;
use crate::{
    config::Settings,
    experimental::{ContextHandle, Dispatch},
};
use std::time::{Duration, Instant};

pub struct NeuralPicture {
    runtime: ContextHandle,
    mode: Mode,
    history: temporal::MotionHistory,
    response: Texture,
    composite: Texture,
    blend: ID3D11PixelShader,
    last: Option<(Signature, Instant)>,
}

fn working_size(width: u32, height: u32, limit: u32) -> (u32, u32) {
    let factor = (f64::from(limit) / f64::from(height))
        .min(f64::from(limit) * 16. / 9. / f64::from(width))
        .min(1.);
    let even = |v: u32| ((f64::from(v) * factor / 2.).round() as u32).max(1) * 2;
    (even(width), even(height))
}

impl NeuralPicture {
    pub fn new(video: &Video, source_mode: Mode, settings: &Settings) -> Result<Self> {
        if video.vendor != 0x10de {
            bail!("DLSS 5 requires a supported NVIDIA adapter");
        }
        let (width, height) = working_size(
            source_mode.width,
            source_mode.height,
            settings.neural_height,
        );
        let mode = Mode {
            width,
            height,
            ..source_mode
        };
        let runtime = ContextHandle::new(video, mode, 4, settings)?;
        unsafe {
            let texture = |w, h, format| Texture::create(&video.device, w, h, format, true);
            Ok(Self {
                runtime,
                mode,
                history: temporal::MotionHistory::new(video, mode)?,
                response: texture(width, height, COLOR)?,
                composite: texture(source_mode.width, source_mode.height, COLOR)?,
                blend: pixel(
                    &video.device,
                    if video.frames.as_ref().is_some_and(|f| f.native.is_some()) {
                        if settings.neural_color == crate::config::EffectColor::Sdr {
                            s!("neuralBlendSdrInHdr")
                        } else {
                            s!("neuralBlendHdr")
                        }
                    } else {
                        s!("neuralBlend")
                    },
                )?,
                last: None,
            })
        }
    }

    pub fn reset_history(&mut self) {
        self.last = None;
    }
    pub fn height(&self) -> u32 {
        self.mode.height
    }

    pub fn apply(
        &mut self,
        video: &Video,
        index: usize,
        strength: u32,
        sig: Signature,
        now: Instant,
    ) -> Result<()> {
        let frames = video.frames.as_ref().context("Missing capture textures")?;
        let anchor = &frames.anchors[index];
        let gap = self
            .last
            .map_or(Duration::ZERO, |(_, t)| now.saturating_duration_since(t));
        let reset = self
            .last
            .as_ref()
            .is_none_or(|(prev, _)| sig.scene_cut(prev))
            || gap > Duration::from_millis(250);
        let repeat = !reset && self.last.is_some_and(|(prev, _)| sig.repeats(prev, 0.));
        unsafe {
            let native = frames.native.as_ref();
            let after_rtx = native.and_then(|n| n.post_rtx(index));
            if !repeat {
                // Upload already produced the tone-mapped capture. Reuse it for inference.
                let input = match (&frames.native, &video.treatment) {
                    (Some(_), Some(t)) => &t.raw[index],
                    _ => anchor,
                };
                let input = if let Some(n) = native
                    && n.converter.is_some()
                    && !n.neural_sdr
                {
                    let (pq, mode) = n.picture(index, frames.mode);
                    video.pq_to_sdr(
                        &pq.view,
                        &self.composite.target,
                        mode,
                        (frames.mode.width, frames.mode.height),
                        false,
                    );
                    &self.composite
                } else {
                    input
                };
                self.history.advance(video, input, frames.mode, reset);
                self.runtime.process(
                    &self.history.current().raw,
                    self.history.motion(),
                    &self.response.raw,
                    Dispatch {
                        reset,
                        delta: gap,
                        interpolate: false,
                        vsync: false,
                    },
                )?;
                self.last = Some((sig, now));
            }
            let output = if let Some(vsr) = after_rtx {
                vsr.post_neural
                    .as_ref()
                    .context("Missing HDR blend target")?
            } else if let Some(n) = native {
                &n.neural.as_ref().context("Missing HDR neural surface")?[index]
            } else {
                &self.composite
            };
            video.set_constants(frames.mode, 0, strength);
            video.draw(
                &self.blend,
                &output.target,
                &[
                    match native {
                        _ if let Some(vsr) = after_rtx => &vsr.anchors[index],
                        Some(n) if !n.neural_sdr => &n.originals[index],
                        Some(_) => video.treatment.as_ref().map_or(anchor, |t| &t.raw[index]),
                        None => anchor,
                    }
                    .view
                    .clone(),
                    self.history.current().view.clone(),
                    self.response.view.clone(),
                ],
                after_rtx.map_or(full_view(frames.mode.width, frames.mode.height), |v| {
                    full_view(v.output.0, v.output.1)
                }),
            );
            if let Some(vsr) = after_rtx {
                video
                    .context
                    .CopyResource(&vsr.anchors[index].raw, &output.raw);
            } else if let Some(n) = native {
                n.neural_valid[index].set(true);
            } else {
                video.context.CopyResource(&anchor.raw, &self.composite.raw);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn limits_working_resolution_without_upscaling() {
        assert_eq!(working_size(3840, 2160, 720), (1280, 720));
        assert_eq!(working_size(1280, 720, 1080), (1280, 720));
        assert_eq!(working_size(2560, 1080, 1080), (1920, 810));
    }

    // This integration check creates a hidden HWND for DXGI and never presents.
    #[test]
    #[ignore = "requires a local NVIDIA neural runtime, effects pack and explicitly selected GPU"]
    fn hidden_neural_capture_round_trip() -> Result<()> {
        use windows::{Win32::UI::WindowsAndMessaging::*, core::w};
        let adapter = std::env::var("VICE_CAPTURE_TEST_ADAPTER")?;
        let settings = Settings {
            width: 1280,
            height: 720,
            neural: true,
            ..Settings::default()
        };
        let mode = Mode::pattern(&settings);
        let window = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("STATIC"),
                w!(""),
                WS_POPUP,
                0,
                0,
                64,
                64,
                None,
                None,
                None,
                None,
            )?
        };
        let result = (|| -> Result<()> {
            let mut video = Video::new(window, Some(&adapter))?;
            video.set_mode(mode)?;
            let mut picture = NeuralPicture::new(&video, mode, &settings)?;
            let start = Instant::now();
            let mut previous = None;
            for (i, (offset, blend)) in [(0, 50), (0, 50), (17, 50), (17, 100), (17, 0)]
                .into_iter()
                .enumerate()
            {
                let mut bytes = Vec::new();
                for y in 0..mode.height {
                    for x in 0..mode.width {
                        bytes.extend_from_slice(&[
                            (x * 255 / mode.width) as u8,
                            (y * 255 / mode.height) as u8,
                            if ((x + offset) / 32 + y / 32) % 2 == 0 {
                                80
                            } else {
                                200
                            },
                            255,
                        ]);
                    }
                }
                let frame = Frame::from_pattern(mode, bytes, i as u64);
                let sig = Video::signature(&frame)?;
                let index = i % 2;
                video.upload(&frame, index)?;
                let tex = video.textures().unwrap()[index];
                let original = readback(&video, tex)?;
                let when = start + Duration::from_millis(i as u64 * 33);
                picture.apply(&video, index, blend, sig, when)?;
                let output = readback(&video, tex)?;
                let changed = original
                    .chunks_exact(4)
                    .zip(output.chunks_exact(4))
                    .filter(|(a, b)| a[..3] != b[..3])
                    .count();
                eprintln!(
                    "{} · frame {} · blend {}% · {changed} changed pixels",
                    video.adapter,
                    i + 1,
                    blend
                );
                if blend == 0 {
                    assert_eq!(changed, 0);
                } else {
                    assert!(changed > original.len() / 400);
                }
                if i == 1 {
                    assert_eq!(picture.last.unwrap().1, start);
                    assert!(previous.as_ref() == Some(&output));
                }
                if i == 2 {
                    assert_eq!(picture.last.unwrap().1, when);
                }
                if i == 3 {
                    let half = previous.as_ref().unwrap();
                    for ((&mid, &full), &source) in half.iter().zip(&output).zip(&original) {
                        assert!(
                            (2 * i32::from(mid) - i32::from(source) - i32::from(full)).abs() <= 2
                        );
                    }
                }
                previous = Some(output);
            }
            Ok(())
        })();
        unsafe {
            DestroyWindow(window)?;
        }
        result
    }
}
