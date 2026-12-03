use super::*;
#[cfg(test)]
#[path = "treatment_tests.rs"]
mod tests;
use crate::{
    config::Settings,
    looks::{Look, Lut, MapSample, subtitle_band},
};
#[derive(Clone, Copy, Default)]
#[repr(C)]
struct Params {
    map: [f32; 4],
    text: [f32; 4],
    grade: [f32; 4],
    low: [f32; 4],
    high: [f32; 4],
    deband: [f32; 4],
}
#[repr(u32)]
#[derive(Clone, Copy)]
pub(super) enum HudOutput {
    Sdr,
    OriginalPq,
    SdrInHdr,
}
pub(super) struct Treatment {
    pub(super) raw: [Texture; 2],
    grade: ID3D11PixelShader,
    hdr_grade: Option<ID3D11PixelShader>,
    pub(super) scaler: ID3D11PixelShader,
    hud: ID3D11PixelShader,
    buffer: ID3D11Buffer,
    lut: Option<Texture>,
    params: [Params; 2],
    sample: Option<MapSample>,
    subtitles: bool,
    region: [f32; 4],
    sdk: Option<Texture>,
}
impl Treatment {
    pub(super) fn observe(&mut self, index: usize, mode: Mode, p: &Plane<'_>) {
        self.params[index].map = self
            .sample
            .as_ref()
            .filter(|s| s.present(mode, p))
            .map_or([0.; 4], |s| s.rect);
        self.params[index].text = if self.subtitles {
            subtitle_band(mode, p, self.region)
        } else {
            [0.; 4]
        };
    }
    pub(super) fn smart(&self, v: &Video) -> bool {
        if self.params[0].grade[0] == 0. {
            return false;
        }
        self.bind(v, &self.params[0]);
        true
    }
    fn bind(&self, v: &Video, params: &Params) {
        unsafe {
            v.context.UpdateSubresource(
                &self.buffer,
                0,
                None,
                (params as *const Params).cast(),
                0,
                0,
            );
            v.context
                .PSSetConstantBuffers(1, Some(&[Some(self.buffer.clone())]));
        }
    }
    pub(super) fn capture(&self, v: &Video, frames: &Frames, index: usize) {
        let p = &self.params[index];
        unsafe {
            if p.grade[0] > 0. || p.grade[2] > 0. || p.deband[0] > 0. {
                self.bind(v, p);
                v.set_constants(frames.mode, 0, 0);
                v.draw(
                    &self.grade,
                    &frames.anchors[index].target,
                    &[
                        self.raw[index].view.clone(),
                        self.lut.as_ref().and_then(|x| x.view.clone()),
                    ],
                    full_view(frames.mode.width, frames.mode.height),
                );
                if let Some(n) = &frames.native
                    && let (Some(shader), Some(graded)) = (&self.hdr_grade, &n.graded)
                {
                    v.set_constants(frames.mode, u32::from(n.converter.is_some()), 0);
                    v.draw(
                        shader,
                        &graded[index].target,
                        &[
                            n.originals[index].view.clone(),
                            self.raw[index].view.clone(),
                            frames.anchors[index].view.clone(),
                        ],
                        full_view(frames.mode.width, frames.mode.height),
                    );
                    n.grade_valid[index].set(true);
                }
            } else {
                v.context
                    .CopyResource(&frames.anchors[index].raw, &self.raw[index].raw);
            }
        }
    }
}
impl Video {
    pub fn configure_treatment(&mut self, s: &Settings) -> Result<()> {
        use crate::config::Sharpen;
        self.sharpening = None;
        if s.sharpen != Sharpen::Off && s.sharpen_strength > 0 {
            let shader = unsafe {
                pixel_from(
                    &self.device,
                    concat!(
                        include_str!("../video.hlsl"),
                        "\n",
                        include_str!("sharpen.hlsl")
                    ),
                    if s.sharpen == Sharpen::Cas {
                        s!("finalCas")
                    } else {
                        s!("finalLuma")
                    },
                )
            }?;
            self.sharpening = Some((
                shader,
                s.sharpen_strength,
                (s.sharpen_radius & 255) | (s.sharpen_threshold << 8),
            ));
        } else {
            self.sharpen_target = None;
        }
        let had_treatment = self.treatment.take().is_some();
        let Some(f) = &mut self.frames else {
            return Ok(());
        };
        let has_grade = s.smart_strength > 0
            || s.deband_strength > 0
            || (s.color_look != Look::Original && s.color_strength > 0);
        if let Some(n) = &mut f.native {
            n.grade_valid = Default::default();
            if has_grade && n.graded.is_none() {
                let make = || unsafe {
                    Texture::create(
                        &self.device,
                        f.mode.width,
                        f.mode.height,
                        DXGI_FORMAT_R10G10B10A2_UNORM,
                        true,
                    )
                };
                n.graded = Some([make()?, make()?]);
            } else if !has_grade {
                n.graded = None;
            }
        }
        let f = self.frames.as_ref().unwrap();
        let protect_hud = s.protect_subtitles || (s.protect_map && s.map_sample.is_some());
        if !has_grade && !protect_hud {
            if had_treatment {
                self.restore_capture();
            }
            return Ok(());
        }
        let src = concat!(
            include_str!("../video.hlsl"),
            "\n",
            include_str!("treatment.hlsl")
        );
        unsafe {
            let raw = || Texture::create(&self.device, f.mode.width, f.mode.height, COLOR, true);
            let mut buf = None;
            self.device.CreateBuffer(
                &D3D11_BUFFER_DESC {
                    ByteWidth: size_of::<Params>() as u32,
                    Usage: D3D11_USAGE_DEFAULT,
                    BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                    ..Default::default()
                },
                None,
                Some(&mut buf),
            )?;
            let mut p = Params {
                deband: [s.deband_strength as f32 / 100., 0., 0., 0.],
                grade: [
                    s.smart_strength as f32 / 100.,
                    s.color_strength as f32 / 100.,
                    if s.color_strength == 0 {
                        0.
                    } else {
                        s.color_look as u32 as f32
                    },
                    0.,
                ],
                ..Default::default()
            };
            let lut = if s.color_look == Look::Cube && s.color_strength > 0 {
                let lut = Lut::load(&s.cube_path)?;
                let tex = Texture::create(
                    &self.device,
                    lut.size,
                    lut.size * lut.size,
                    DXGI_FORMAT_R32G32B32A32_FLOAT,
                    false,
                )?;
                self.context.UpdateSubresource(
                    &tex.raw,
                    0,
                    None,
                    lut.colors.as_ptr().cast(),
                    lut.size * 16,
                    0,
                );
                p.grade[3] = lut.size as f32;
                p.low[..3].copy_from_slice(&lut.domain[0]);
                p.high[..3].copy_from_slice(&lut.domain[1]);
                Some(tex)
            } else {
                None
            };
            self.treatment = Some(Treatment {
                raw: [raw()?, raw()?],
                grade: pixel_from(&self.device, src, s!("gradeCapture"))?,
                hdr_grade: if has_grade && f.native.is_some() {
                    Some(pixel_from(&self.device, src, s!("gradeHdrCapture"))?)
                } else {
                    None
                },
                scaler: pixel_from(&self.device, src, s!("adaptiveScale"))?,
                hud: pixel_from(&self.device, src, s!("retainHud"))?,
                buffer: buf.context("Creating picture constants")?,
                lut,
                params: [p; 2],
                sample: s.map_sample.clone().filter(|_| s.protect_map),
                subtitles: s.protect_subtitles,
                region: s.subtitle_region,
                sdk: None,
            });
            // A still capture can be redrawn before the next upload after changing a look.
            if let (Some(t), Some((i, format, options))) = (&self.treatment, self.last_upload) {
                self.draw_capture(f, &t.raw[i], format, options);
                self.restore_capture();
            }
        }
        Ok(())
    }
    pub(super) fn retain_hud(
        &self,
        index: usize,
        target: &Option<ID3D11RenderTargetView>,
        viewport: D3D11_VIEWPORT,
        output: HudOutput,
    ) -> bool {
        let Some(t) = &self.treatment else {
            return false;
        };
        let mut p = t.params[index];
        if let Some((latest, _, _)) = self.last_upload
            && latest != index
        {
            // Never carry a vanished HUD into an interpolated menu or cut.
            if t.params[latest].map[2] == 0. {
                p.map = [0.; 4];
            }
            if t.params[latest].text[2] == 0. {
                p.text = [0.; 4];
            }
        }
        if self.protection_paused || (p.map[2] == 0. && p.text[2] == 0.) {
            return false;
        }
        t.bind(self, &p);
        let frames = self.frames.as_ref().unwrap();
        let pq = match output {
            HudOutput::OriginalPq => frames
                .native
                .as_ref()
                .and_then(|n| n.originals[index].view.clone()),
            _ => None,
        };
        unsafe {
            self.set_constants(frames.mode, output as u32, 0);
            self.draw(&t.hud, target, &[t.raw[index].view.clone(), pq], viewport);
        }
        true
    }
    pub fn detected_hud(&self) -> (bool, bool) {
        if self.protection_paused {
            return (false, false);
        }
        self.treatment
            .as_ref()
            .zip(self.last_upload)
            .map_or((false, false), |(t, (i, _, _))| {
                (t.params[i].map[2] != 0., t.params[i].text[2] != 0.)
            })
    }

    pub fn presentation_mask(
        &mut self,
        split: Option<Comparison>,
        index: usize,
    ) -> Result<Option<(ID3D11Texture2D, [u32; 4])>> {
        let mut reference = split.map(|s| self.sdk_reference(s, index)).transpose()?;
        let Some(t) = &mut self.treatment else {
            return Ok(reference);
        };
        if self.protection_paused || (t.params[index].map[2] == 0. && t.params[index].text[2] == 0.)
        {
            return Ok(reference);
        }
        let m = self.frames.as_ref().unwrap().mode;
        if t.sdk.is_none() {
            t.sdk = Some(unsafe { Texture::create(&self.device, m.width, m.height, COLOR, true)? });
        }
        let target = t.sdk.as_ref().unwrap().clone();
        unsafe {
            self.context
                .ClearRenderTargetView(target.target.as_ref().unwrap(), &[0.; 4]);
        }
        self.retain_hud(
            index,
            &target.target,
            full_view(m.width, m.height),
            HudOutput::Sdr,
        );
        if let Some(s) = split {
            self.draw_reference(s, index, &target.target, full_view(m.width, m.height));
        }
        reference = Some((target.raw, [0, 0, m.width, m.height]));
        Ok(reference)
    }
}
