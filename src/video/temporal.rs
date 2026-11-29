use super::*;
use crate::experimental::{ContextHandle, Dispatch};
use std::time::{Duration, Instant};

/// Each temporal effect tracks its own sequence because frame generation can insert samples.
pub(super) struct MotionHistory {
    mode: Mode,
    source: [Texture; 2],
    field: Texture,
    motion: Texture,
    estimate: ID3D11PixelShader,
    export: ID3D11PixelShader,
    index: usize,
}
impl MotionHistory {
    pub(super) fn new(video: &Video, mode: Mode) -> Result<Self> {
        let (w, h) = (mode.width, mode.height);
        unsafe {
            let texture = |w, h, format| Texture::create(&video.device, w, h, format, true);
            Ok(Self {
                mode,
                source: [texture(w, h, COLOR)?, texture(w, h, COLOR)?],
                field: texture(
                    w.div_ceil(16),
                    h.div_ceil(16),
                    DXGI_FORMAT_R16G16B16A16_FLOAT,
                )?,
                motion: texture(w, h, DXGI_FORMAT_R16G16_FLOAT)?,
                estimate: pixel(&video.device, s!("estimate"))?,
                export: pixel(&video.device, s!("exportMotion"))?,
                index: 0,
            })
        }
    }
    pub(super) fn current(&self) -> &Texture {
        &self.source[self.index]
    }
    pub(super) fn motion(&self) -> &ID3D11Texture2D {
        &self.motion.raw
    }
    pub(super) fn advance(
        &mut self,
        video: &Video,
        source: &Texture,
        source_mode: Mode,
        reset: bool,
    ) {
        let previous = self.index;
        self.index = 1 - previous;
        let current = self.current();
        let mode = self.mode;
        let size = (mode.width, mode.height);
        unsafe {
            if size == (source_mode.width, source_mode.height) {
                video.context.CopyResource(&current.raw, &source.raw);
            } else {
                video.scale_texture(source, source_mode, current, size);
            }
            if reset {
                video
                    .context
                    .ClearRenderTargetView(self.motion.target.as_ref().unwrap(), &[0.; 4]);
            } else {
                video.set_constants(mode, 0, Quality::Low as u32);
                video.draw(
                    &self.estimate,
                    &self.field.target,
                    &[self.source[previous].view.clone(), current.view.clone()],
                    full_view(size.0.div_ceil(16), size.1.div_ceil(16)),
                );
                video.draw(
                    &self.export,
                    &self.motion.target,
                    &[None, None, self.field.view.clone()],
                    full_view(size.0, size.1),
                );
            }
        }
    }
}

pub(super) struct Upscaler {
    runtime: ContextHandle,
    history: MotionHistory,
    output: Texture,
    size: (u32, u32),
    last: Option<Instant>,
}

impl Upscaler {
    fn new(video: &Video, input: Mode, size: (u32, u32)) -> Result<Self> {
        Ok(Self {
            runtime: ContextHandle::upscaler(video, input, size)?,
            history: MotionHistory::new(video, input)?,
            output: unsafe { Texture::create(&video.device, size.0, size.1, COLOR, true)? },
            size,
            last: None,
        })
    }
    fn dispatch(
        &mut self,
        video: &Video,
        source: &Texture,
        mode: Mode,
        sharpness: u32,
    ) -> Result<()> {
        let now = Instant::now();
        let delta = self
            .last
            .map_or(self.history.mode.period(), |t| now.duration_since(t));
        let reset = self.last.is_none() || delta > Duration::from_millis(250);
        self.history.advance(video, source, mode, reset);
        self.runtime.set_sharpness(sharpness);
        self.runtime.process(
            &self.history.current().raw,
            self.history.motion(),
            &self.output.raw,
            Dispatch {
                reset,
                delta: delta.clamp(Duration::from_millis(1), Duration::from_millis(250)),
                interpolate: false,
                vsync: false,
            },
        )?;
        self.last = Some(now);
        Ok(())
    }
}

impl Video {
    pub fn reset_temporal_history(&mut self) {
        if let Some(filter) = &mut self.temporal {
            filter.last = None;
        }
    }

    pub fn temporal_error(&self) -> Option<&str> {
        self.temporal_failure.as_deref()
    }
    pub fn temporal_active(&self) -> bool {
        self.temporal.as_ref().is_some_and(|f| f.last.is_some())
    }

    pub(super) fn temporal_image(
        &mut self,
        source: &Texture,
        mode: Mode,
        capture: Mode,
        output: (u32, u32),
        sharpness: u32,
    ) -> Option<ID3D11ShaderResourceView> {
        if self.temporal_failure.is_some() {
            return source.view.clone();
        }
        // Keep the temporal grid stable when NVIDIA VFG uses a smaller working surface.
        let input = Mode {
            width: capture.width.min(output.0),
            height: capture.height.min(output.1),
            ..capture
        };
        let result = (|| -> Result<_> {
            let mut filter = match self.temporal.take() {
                Some(f)
                    if f.size == output
                        && (f.history.mode.width, f.history.mode.height)
                            == (input.width, input.height) =>
                {
                    f
                }
                _ => Upscaler::new(self, input, output)?,
            };
            if filter.last.is_none() || self.fresh_presentation {
                let first = filter.last.is_none();
                filter.dispatch(self, source, mode, sharpness)?;
                if first && !self.temporal_logged {
                    eprintln!(
                        "FSR 3.1.6 temporal upscaling active · {}×{} → {}×{}",
                        input.width, input.height, output.0, output.1
                    );
                    self.temporal_logged = true;
                }
            }
            let view = filter.output.view.clone();
            self.temporal = Some(filter);
            Ok(view)
        })();
        match result {
            Ok(view) => view,
            Err(e) => {
                let message = format!("FSR 3.1.6 unavailable · linear preview · {e:#}");
                eprintln!("{message}");
                self.temporal_failure = Some(message);
                source.view.clone()
            }
        }
    }
}
