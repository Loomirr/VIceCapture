use super::*;
use crate::nvidia::encoder::RecordingFrame;
use crate::replay::{CaptureOptions, Shot};
use std::{collections::VecDeque, time::Instant};

pub(crate) enum ReplaySource {
    Capture,
    Preview {
        area: D3D11_VIEWPORT,
        generated: bool,
        sdr_in_hdr: bool,
    },
}

pub(super) struct Tap {
    size: (u32, u32),
    encoder: Option<crate::nvidia::encoder::Worker>,
    packed: Texture,
    hdr: bool,
    clean: Option<Texture>,
    shader: ID3D11PixelShader,
    slots: Vec<ID3D11Texture2D>,
    pending: VecDeque<(usize, Instant)>,
    next_slot: usize,
    next_time: Option<Instant>,
}
impl Tap {
    fn new(v: &Video, mode: Mode, opt: CaptureOptions) -> Result<Self> {
        let height = if opt.nvenc {
            1080
        } else if opt.hd {
            720
        } else {
            360
        };
        let width = height * 16 / 9;
        let factor = (width as f64 / mode.width as f64).min(height as f64 / mode.height as f64);
        let w = ((mode.width as f64 * factor).round() as u32 / 4 * 4).max(4);
        let h = ((mode.height as f64 * factor).round() as u32 / 2 * 2).max(2);
        unsafe {
            let hdr = opt.hdr && v.hdr.read_view.is_some();
            let rows = (h + h / 2) * if hdr { 3 } else { 1 };
            let packed = Texture::create(&v.device, w / 4, rows, COLOR, true)?;
            let clean = if opt.effects {
                None
            } else {
                Some(Texture::create(&v.device, w, h, COLOR, true)?)
            };
            let mut desc = Default::default();
            packed.raw.GetDesc(&mut desc);
            desc.Usage = D3D11_USAGE_STAGING;
            desc.BindFlags = 0;
            desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
            let mut slots = Vec::new();
            for _ in 0..3 {
                let mut t = None;
                v.device.CreateTexture2D(&desc, None, Some(&mut t))?;
                slots.push(t.context("Replay staging texture")?);
            }
            let shader = pixel_from(
                &v.device,
                concat!(
                    include_str!("../video.hlsl"),
                    "\n",
                    include_str!("replay.hlsl")
                ),
                if hdr {
                    s!("packReplayHdr")
                } else {
                    s!("packReplay")
                },
            )?;
            Ok(Self {
                size: (w, h),
                encoder: opt.nvenc.then(|| {
                    crate::nvidia::encoder::Worker::new(v.luid, w, h, opt.fps(), opt.memory_saver)
                }),
                packed,
                hdr,
                clean,
                slots,
                pending: VecDeque::new(),
                next_slot: 0,
                next_time: None,
                shader,
            })
        }
    }
    fn queue(
        &mut self,
        v: &Video,
        time: Instant,
        viewport: Option<D3D11_VIEWPORT>,
    ) -> Result<bool> {
        let frames = v.frames.as_ref().context("Missing replay input")?;
        let (w, h) = self.size;
        let (view, origin, extent) = if let Some(area) = viewport {
            let origin = (area.TopLeftX.round() as u32) | ((area.TopLeftY.round() as u32) << 16);
            let extent = (area.Width.round() as u32) | ((area.Height.round() as u32) << 16);
            (v.replay_view.clone(), origin, extent)
        } else {
            let Some((_, format, opts)) = v.last_upload else {
                return Ok(false);
            };
            let target = self.clean.as_ref().context("Missing clean replay target")?;
            unsafe {
                v.set_constants(frames.mode, format, opts);
                v.draw(
                    &v.convert,
                    &target.target,
                    &[
                        frames.source[0].view.clone(),
                        frames.source.get(1).and_then(|s| s.view.clone()),
                    ],
                    full_view(w, h),
                );
            }
            (target.view.clone(), 0, w | (h << 16))
        };
        unsafe {
            v.set_constants(
                Mode {
                    width: w,
                    height: h,
                    ..frames.mode
                },
                origin,
                extent,
            );
            v.draw(
                &self.shader,
                &self.packed.target,
                &[
                    view,
                    if self.hdr {
                        v.hdr.read_view.clone()
                    } else {
                        None
                    },
                ],
                full_view(w / 4, (h + h / 2) * if self.hdr { 3 } else { 1 }),
            );
            v.context
                .CopyResource(&self.slots[self.next_slot], &self.packed.raw);
        }
        self.pending.push_back((self.next_slot, time));
        self.next_slot = (self.next_slot + 1) % self.slots.len();
        Ok(true)
    }
    fn read(&mut self, ctx: &ID3D11DeviceContext) -> Result<Option<RecordingFrame>> {
        let Some(&(slot, time)) = self.pending.front() else {
            return Ok(None);
        };
        let tex = &self.slots[slot];
        let mut data = D3D11_MAPPED_SUBRESOURCE::default();
        unsafe {
            if let Err(e) = ctx.Map(
                tex,
                0,
                D3D11_MAP_READ,
                D3D11_MAP_FLAG_DO_NOT_WAIT.0 as u32,
                Some(&mut data),
            ) {
                if e.code() == DXGI_ERROR_WAS_STILL_DRAWING {
                    return Ok(None);
                }
                return Err(e.into());
            }
            let (w, h) = self.size;
            let rows = (h + h / 2) as usize;
            let width = w as usize;
            let pitch = data.RowPitch as usize;
            let copy_rows = |first: usize, rows: usize| {
                let mut bytes = std::sync::Arc::<[u8]>::new_uninit_slice(width * rows);
                // Write directly into the shared replay frame. Every pixel byte is
                // initialized before unmapping, excluding any D3D row padding.
                let dest = std::sync::Arc::get_mut(&mut bytes)
                    .unwrap()
                    .as_mut_ptr()
                    .cast::<u8>();
                let src = data.pData.cast::<u8>().add(first * pitch);
                if pitch == width {
                    std::ptr::copy_nonoverlapping(src, dest, width * rows);
                } else {
                    for y in 0..rows {
                        std::ptr::copy_nonoverlapping(
                            src.add(y * pitch),
                            dest.add(y * width),
                            width,
                        );
                    }
                }
                bytes.assume_init()
            };
            let pixels = copy_rows(0, rows);
            let p010 = self.hdr.then(|| copy_rows(rows, rows * 2));
            ctx.Unmap(tex, 0);
            self.pending.pop_front();
            Ok(Some(RecordingFrame {
                shot: Shot {
                    time,
                    w,
                    h,
                    pixels,
                    nv12: true,
                    encoded: None,
                },
                p010,
            }))
        }
    }
}
impl Video {
    pub fn reset_replay(&mut self, opt: CaptureOptions) {
        self.tap = None;
        self.replay_view = None;
        self.replay_options = opt;
        self.replay_error = None;
    }
    pub fn replay_frame(&mut self) -> Option<Shot> {
        let tap = self.tap.as_mut()?;
        let result = tap
            .read(&self.context)
            .and_then(|image| match &mut tap.encoder {
                Some(encoder) => encoder.poll_frame(image),
                None => Ok(image.map(|i| i.shot)),
            });
        match result {
            Ok(v) => v,
            Err(e) => {
                self.fail_replay(e);
                None
            }
        }
    }
    fn fail_replay(&mut self, e: anyhow::Error) {
        let msg = format!("Replay unavailable · {e:#}");
        eprintln!("{msg}");
        self.replay_error = Some(msg);
        self.replay_options.seconds = 0;
        self.tap = None;
        self.replay_view = None;
    }
    pub fn queue_replay(&mut self, time: Instant, source: ReplaySource) {
        let opt = self.replay_options;
        if !opt.gpu()
            || opt.effects != matches!(source, ReplaySource::Preview { .. })
            || self.frames.is_none()
        {
            return;
        }
        if self.tap.as_ref().is_some_and(|t| {
            t.next_time.is_some_and(|n| {
                time + if opt.record_90 {
                    opt.period() / 2
                } else {
                    std::time::Duration::ZERO
                } < n
            }) || t.pending.len() >= t.slots.len()
        }) {
            return;
        }
        let (area, generated) = match source {
            ReplaySource::Capture => (None, false),
            ReplaySource::Preview {
                area,
                generated,
                sdr_in_hdr,
            } => {
                // Tone mapping is only needed for pictures accepted by the SDR encoder.
                if self.native_hdr_active() {
                    self.stage_native_replay(sdr_in_hdr);
                }
                (Some(area), generated)
            }
        };
        let result = (|| -> Result<()> {
            if area.is_some() && self.replay_view.is_none() {
                unsafe {
                    let back: ID3D11Texture2D = if let Some(stage) = &self.hdr.stage {
                        stage.raw.clone()
                    } else {
                        self.swap_chain.GetBuffer(0)?
                    };
                    self.device.CreateShaderResourceView(
                        &back,
                        None,
                        Some(&mut self.replay_view),
                    )?;
                }
            }
            let want_hdr = opt.hdr && self.hdr.read_view.is_some();
            let mut t = match self.tap.take() {
                Some(t) if t.hdr == want_hdr => t,
                _ => Tap::new(self, self.frames.as_ref().unwrap().mode, opt)?,
            };
            let scheduled = t
                .next_time
                .filter(|n| opt.record_90 && time.saturating_duration_since(*n) < opt.period())
                .unwrap_or(time);
            if t.queue(self, scheduled, area)? {
                let next = t.next_time.unwrap_or(time) + opt.period();
                t.next_time = Some(if next <= time {
                    time + opt.period()
                } else {
                    next
                });
                self.replay_counts[usize::from(generated)] += 1;
            }
            self.tap = Some(t);
            Ok(())
        })();
        if let Err(e) = result {
            self.fail_replay(e);
        }
    }
    pub fn replay_vendor_anchor(&mut self, index: usize, enhanced: bool) -> Result<()> {
        if self.replay_options.effects
            && self.replay_options.seconds > 0
            && self.tap.as_ref().is_none_or(|t| {
                t.next_time.is_none_or(|n| Instant::now() >= n) && t.pending.len() < t.slots.len()
            })
        {
            self.render(
                Some(Image::Anchor(index)),
                if enhanced {
                    Picture::Enhanced
                } else {
                    Picture::Capture
                },
                Scale::Linear,
                0,
                None,
            )?;
        }
        Ok(())
    }
}
