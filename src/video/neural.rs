use super::*;
use crate::{
    config::Settings,
    experimental::{ContextHandle, Dispatch},
};
use std::time::{Duration, Instant};

pub struct NeuralPicture {
    runtime: ContextHandle,
    mode: Mode,
    source: [Texture; 2],
    field: Texture,
    motion: Texture,
    response: Texture,
    composite: Texture,
    estimate: ID3D11PixelShader,
    export: ID3D11PixelShader,
    blend: ID3D11PixelShader,
    current: usize,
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
                source: [
                    texture(width, height, COLOR)?,
                    texture(width, height, COLOR)?,
                ],
                field: texture(
                    width.div_ceil(16),
                    height.div_ceil(16),
                    DXGI_FORMAT_R16G16B16A16_FLOAT,
                )?,
                motion: texture(width, height, DXGI_FORMAT_R16G16_FLOAT)?,
                response: texture(width, height, COLOR)?,
                composite: texture(source_mode.width, source_mode.height, COLOR)?,
                estimate: pixel(&video.device, s!("estimate"))?,
                export: pixel(&video.device, s!("exportMotion"))?,
                blend: pixel(&video.device, s!("neuralBlend"))?,
                current: 0,
                last: None,
            })
        }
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
        let mode = self.mode;
        let gap = self
            .last
            .map_or(Duration::ZERO, |(_, t)| now.saturating_duration_since(t));
        let reset = self.last.is_none_or(|(prev, _)| !sig.repeats(prev, 45.))
            || gap > Duration::from_millis(250);
        let repeat = !reset && self.last.is_some_and(|(prev, _)| sig.repeats(prev, 0.));
        unsafe {
            if !repeat {
                let prev = self.current;
                self.current = 1 - prev;
                let current = &self.source[self.current];
                video.set_constants(frames.mode, 0, 1);
                video.draw(
                    &video.blit,
                    &current.target,
                    std::slice::from_ref(&anchor.view),
                    full_view(mode.width, mode.height),
                );
                if reset {
                    video
                        .context
                        .ClearRenderTargetView(self.motion.target.as_ref().unwrap(), &[0.; 4]);
                } else {
                    video.set_constants(mode, 0, Quality::Low as u32);
                    video.draw(
                        &self.estimate,
                        &self.field.target,
                        &[self.source[prev].view.clone(), current.view.clone()],
                        full_view(mode.width.div_ceil(16), mode.height.div_ceil(16)),
                    );
                    video.draw(
                        &self.export,
                        &self.motion.target,
                        &[None, None, self.field.view.clone()],
                        full_view(mode.width, mode.height),
                    );
                }
                self.runtime.process(
                    &current.raw,
                    &self.motion.raw,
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
            video.set_constants(frames.mode, 0, strength);
            video.draw(
                &self.blend,
                &self.composite.target,
                &[
                    anchor.view.clone(),
                    self.source[self.current].view.clone(),
                    self.response.view.clone(),
                ],
                full_view(frames.mode.width, frames.mode.height),
            );
            video.context.CopyResource(&anchor.raw, &self.composite.raw);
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

    fn readback(video: &Video, tex: &ID3D11Texture2D) -> Result<Vec<u8>> {
        unsafe {
            let mut desc = D3D11_TEXTURE2D_DESC::default();
            tex.GetDesc(&mut desc);
            desc.Usage = D3D11_USAGE_STAGING;
            desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
            desc.BindFlags = 0;
            let mut staging = None;
            video
                .device
                .CreateTexture2D(&desc, None, Some(&mut staging))?;
            let staging = staging.context("Readback texture")?;
            video.context.CopyResource(&staging, tex);
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            video
                .context
                .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
            let mut bytes = Vec::with_capacity((desc.Width * desc.Height * 4) as usize);
            for y in 0..desc.Height {
                let row = mapped
                    .pData
                    .cast::<u8>()
                    .add(y as usize * mapped.RowPitch as usize);
                bytes.extend_from_slice(std::slice::from_raw_parts(row, (desc.Width * 4) as usize));
            }
            video.context.Unmap(&staging, 0);
            Ok(bytes)
        }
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
