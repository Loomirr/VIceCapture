use super::*;
use crate::config::Hdr;
use std::time::{Duration, Instant};
use windows::core::HRESULT;
unsafe extern "C" {
    fn vice_hdr_open(
        device: *mut c_void,
        context: *mut c_void,
        source: *mut c_void,
        target: *mut c_void,
        enable: u32,
        result: *mut *mut c_void,
    ) -> HRESULT;
    fn vice_hdr_render(handle: *mut c_void) -> HRESULT;
    fn vice_hdr_close(handle: *mut c_void);
}
pub(super) struct Processor(*mut c_void);
impl Drop for Processor {
    fn drop(&mut self) {
        unsafe { vice_hdr_close(self.0) }
    }
}
impl Processor {
    pub(super) fn open(
        video: &Video,
        source: &Texture,
        target: &ID3D11Texture2D,
        enable: bool,
    ) -> Result<Self> {
        let mut handle = std::ptr::null_mut();
        unsafe {
            vice_hdr_open(
                video.device.as_raw(),
                video.context.as_raw(),
                source.raw.as_raw(),
                target.as_raw(),
                u32::from(enable),
                &mut handle,
            )
            .ok()?;
        }
        Ok(Self(handle))
    }
    pub(super) fn render(&self) -> Result<()> {
        unsafe { vice_hdr_render(self.0).ok()? };
        Ok(())
    }
}
pub(super) struct HdrVsr {
    pub anchors: [Texture; 2],
    pub input: (u32, u32),
    pub output: (u32, u32),
    pub pack: ID3D11PixelShader,
    pub unpack: ID3D11PixelShader,
}
pub(super) struct NativeFrames {
    // Preserve original PQ values independently of the 8-bit RGB interface to VFG.
    pub originals: [Texture; 2],
    pub engine: Option<[Texture; 3]>,
    pub neural: Option<[Texture; 2]>,
    pub upscaled: Option<HdrVsr>,
    pub(super) neural_valid: [std::cell::Cell<bool>; 2],
    rtx_valid: [std::cell::Cell<bool>; 2],
}

impl NativeFrames {
    pub fn before_rtx(&self, index: usize) -> &Texture {
        if self.neural_valid[index].get()
            && let Some(pair) = &self.neural
        {
            &pair[index]
        } else {
            &self.originals[index]
        }
    }
    pub fn picture(&self, index: usize, mut mode: Mode) -> (&Texture, Mode) {
        if self.rtx_valid[index].get()
            && let Some(vsr) = &self.upscaled
        {
            (mode.width, mode.height) = vsr.output;
            (&vsr.anchors[index], mode)
        } else {
            (self.before_rtx(index), mode)
        }
    }
    pub fn reset(&self, index: usize) {
        self.neural_valid[index].set(false);
        self.rtx_valid[index].set(false);
    }
}

pub(super) struct Output {
    pub read_view: Option<ID3D11ShaderResourceView>,
    pub last_scale: Option<((u32, u32), Scale)>,
    pub request: Hdr,
    pub active: Hdr,
    pub stage: Option<Texture>,
    pub target: Option<ID3D11RenderTargetView>,
    pub processor: Option<Processor>,
    checked: Option<Instant>,
    display: Option<(isize, bool)>,
    pub status: Option<String>,
}
impl Default for Output {
    fn default() -> Self {
        Self {
            read_view: None,
            last_scale: None,
            request: Hdr::Off,
            active: Hdr::Off,
            stage: None,
            target: None,
            processor: None,
            checked: None,
            display: None,
            status: None,
        }
    }
}
impl Video {
    pub fn configure_hdr(&mut self, request: Hdr) -> Result<()> {
        let frames = self.frames.as_mut().context("Missing capture mode")?;
        frames.native = if request != Hdr::Off && frames.mode.hdr10 {
            let tex = || unsafe {
                Texture::create(
                    &self.device,
                    frames.mode.width,
                    frames.mode.height,
                    DXGI_FORMAT_R10G10B10A2_UNORM,
                    true,
                )
            };
            Some(NativeFrames {
                originals: [tex()?, tex()?],
                engine: None,
                neural: None,
                upscaled: None,
                neural_valid: Default::default(),
                rtx_valid: Default::default(),
            })
        } else {
            None
        };
        self.hdr.request = request;
        self.hdr.checked = None;
        self.hdr.display = None;
        self.hdr.last_scale = None;
        Ok(())
    }

    pub fn configure_hdr_neural(&mut self, enabled: bool) -> Result<()> {
        if let Some(f) = &mut self.frames
            && let Some(n) = &mut f.native
        {
            n.neural_valid = Default::default();
            if enabled && n.neural.is_none() {
                let make = || unsafe {
                    Texture::create(
                        &self.device,
                        f.mode.width,
                        f.mode.height,
                        DXGI_FORMAT_R10G10B10A2_UNORM,
                        true,
                    )
                };
                n.neural = Some([make()?, make()?]);
            } else if !enabled {
                n.neural = None;
            }
        }
        Ok(())
    }

    pub fn hdr_effect_surfaces(&self) -> bool {
        self.frames
            .as_ref()
            .and_then(|f| f.native.as_ref())
            .is_some_and(|n| n.neural.is_some() || n.upscaled.is_some())
    }
    pub fn reset_hdr_rtx(&self, index: usize) {
        if let Some(n) = self.frames.as_ref().and_then(|f| f.native.as_ref()) {
            n.rtx_valid[index].set(false);
        }
    }
    pub fn sync_hdr_engine(&self, index: usize) {
        if let Some(f) = &self.frames
            && let Some(n) = &f.native
            && let Some(engine) = &n.engine
        {
            let (src, mode) = n.picture(index, f.mode);
            self.scale_texture(src, mode, &engine[index], (f.mode.width, f.mode.height));
        }
    }

    pub fn store_hdr_rtx(&self, index: usize) -> Result<()> {
        let n = self
            .frames
            .as_ref()
            .and_then(|f| f.native.as_ref())
            .context("Missing HDR input")?;
        let vsr = n.upscaled.as_ref().context("Missing HDR RTX history")?;
        let (out, _) = self.enhanced.as_ref().context("Missing RTX output")?;
        unsafe {
            self.draw(
                &vsr.unpack,
                &vsr.anchors[index].target,
                std::slice::from_ref(&out.view),
                full_view(vsr.output.0, vsr.output.1),
            );
        }
        n.rtx_valid[index].set(true);
        Ok(())
    }

    pub fn configure_hdr_generation(&mut self, enabled: bool) -> Result<()> {
        if let Some(f) = &mut self.frames
            && let Some(n) = &mut f.native
        {
            if enabled && n.engine.is_none() {
                let tex = || unsafe {
                    Texture::create(&self.device, f.mode.width, f.mode.height, COLOR, true)
                };
                n.engine = Some([tex()?, tex()?, tex()?]);
            } else if !enabled {
                n.engine = None;
            }
        }
        Ok(())
    }

    pub(super) fn pq_to_sdr(
        &self,
        view: &Option<ID3D11ShaderResourceView>,
        target: &Option<ID3D11RenderTargetView>,
        mode: Mode,
        size: (u32, u32),
    ) {
        unsafe {
            self.set_constants(mode, 7, 0);
            self.draw(
                &self.convert,
                target,
                std::slice::from_ref(view),
                full_view(size.0, size.1),
            );
        }
    }

    pub(super) fn stage_native_replay(&self) {
        if self.replay_options.gpu() && self.replay_options.effects {
            self.pq_to_sdr(
                &self.hdr.read_view,
                &self.back_buffer,
                self.frames.as_ref().unwrap().mode,
                self.size,
            );
        }
    }

    pub(super) fn update_native_status(
        &mut self,
        size: (u32, u32),
        selected: Scale,
        active: Scale,
    ) {
        if self.hdr.last_scale == Some((size, selected)) {
            return;
        }
        let mode = self.frames.as_ref().unwrap().mode;
        let filter = if selected == active {
            active.label().to_string()
        } else {
            format!("{} ({} is SDR only)", active.label(), selected.label())
        };
        let status = format!(
            "Native HDR10 · {}×{} → {}×{} · {filter}",
            mode.width, mode.height, size.0, size.1
        );
        eprintln!("{status}");
        self.hdr.status = Some(status);
        self.hdr.last_scale = Some((size, selected));
    }
    pub fn output_filter(&self, selected: Scale) -> Scale {
        if self.native_hdr_active() && matches!(selected, Scale::Nis | Scale::Fsr31) {
            Scale::Fsr1
        } else {
            selected
        }
    }
    pub fn native_hdr_active(&self) -> bool {
        self.hdr.active == Hdr::Native
    }
    pub fn hdr_status(&self) -> Option<&str> {
        self.hdr.status.as_deref()
    }
    pub(super) fn refresh_output(&mut self, size: (u32, u32)) -> Result<()> {
        let changed = size != self.size;
        if self.hdr.request == Hdr::Off && self.hdr.active == Hdr::Off {
            self.hdr.status = None;
            return if changed {
                unsafe { self.resize(size) }
            } else {
                Ok(())
            };
        }
        let now = Instant::now();
        if !changed
            && self
                .hdr
                .checked
                .is_some_and(|t| now.duration_since(t) < Duration::from_secs(1))
        {
            return Ok(());
        }
        self.hdr.checked = Some(now);
        let desc = unsafe {
            self.swap_chain
                .GetContainingOutput()
                .and_then(|o| o.cast::<IDXGIOutput6>())
                .and_then(|o| o.GetDesc1())
        }
        .ok();
        let display = desc.map(|d| {
            (
                d.Monitor.0 as isize,
                d.ColorSpace == DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020,
            )
        });
        if !changed && display == self.hdr.display && self.hdr.display.is_some() {
            return Ok(());
        }
        self.hdr.display = display;
        let native = self.frames.as_ref().is_some_and(|f| f.mode.hdr10);
        let want = match self.hdr.request {
            Hdr::Off => Hdr::Off,
            _ if !display.is_some_and(|(_, enabled)| enabled) => Hdr::Off,
            _ if native => Hdr::Native,
            Hdr::Rtx if self.vendor == 0x10de => Hdr::Rtx,
            _ => Hdr::Off,
        };
        let old = self.hdr.active;
        self.hdr.active = want;
        let result = if changed || old != want || want != Hdr::Off {
            unsafe { self.resize(size) }
        } else {
            Ok(())
        };
        self.hdr.status = Some(if let Err(err) = result {
            self.hdr.active = Hdr::Off;
            unsafe {
                self.resize(size)?;
            };
            format!("HDR unavailable · {err:#} · SDR preview")
        } else {
            match want {
                Hdr::Native => "Native HDR10".into(),
                Hdr::Rtx => "RTX Video HDR · SDR clips".into(),
                Hdr::Off if self.hdr.request == Hdr::Off => return Ok(()),
                Hdr::Off if !display.is_some_and(|(_, enabled)| enabled) => {
                    "HDR preview needs Windows HDR enabled on this display".into()
                }
                Hdr::Off
                    if self.hdr.request == Hdr::Native
                        && self
                            .frames
                            .as_ref()
                            .is_some_and(|f| f.mode.format == crate::capture::Format::P010) =>
                {
                    "10-bit input · HDR10 signal unconfirmed · showing SDR".into()
                }
                Hdr::Off if self.hdr.request == Hdr::Native => {
                    "Native HDR needs a P010 HDR capture mode".into()
                }
                _ => "RTX Video HDR needs an NVIDIA adapter".into(),
            }
        });
        if let Some(message) = self.hdr_status() {
            eprintln!("{message}");
        }
        Ok(())
    }
    pub(super) unsafe fn create_output_targets(&mut self, size: (u32, u32)) -> Result<()> {
        let rtv = unsafe { back_buffer(&self.device, &self.swap_chain)? };
        if self.hdr.active == Hdr::Off {
            if let Ok(chain) = self.swap_chain.cast::<IDXGISwapChain3>() {
                unsafe {
                    chain.SetColorSpace1(DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709)?;
                }
            }
            self.back_buffer = Some(rtv);
            return Ok(());
        }
        let chain = self.swap_chain.cast::<IDXGISwapChain3>()?;
        let pq = DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020;
        anyhow::ensure!(
            unsafe { chain.CheckColorSpaceSupport(pq)? }
                & DXGI_SWAP_CHAIN_COLOR_SPACE_SUPPORT_FLAG_PRESENT.0 as u32
                != 0,
            "HDR10 presentation unavailable"
        );
        unsafe {
            chain.SetColorSpace1(pq)?;
        }
        let stage = unsafe {
            Texture::create(
                &self.device,
                size.0,
                size.1,
                DXGI_FORMAT_B8G8R8A8_UNORM,
                true,
            )?
        };
        if self.hdr.active == Hdr::Rtx {
            self.hdr.processor = Some(
                Processor::open(self, &stage, &unsafe { chain.GetBuffer(0)? }, true)
                    .context("NVIDIA TrueHDR driver or output format unsupported")?,
            );
        }
        if self.hdr.active == Hdr::Native {
            let back: ID3D11Texture2D = unsafe { chain.GetBuffer(0)? };
            unsafe {
                self.device
                    .CreateShaderResourceView(&back, None, Some(&mut self.hdr.read_view))?;
            }
        }
        self.back_buffer = stage.target.clone();
        self.hdr.stage = Some(stage);
        self.hdr.target = Some(rtv);
        Ok(())
    }
    pub(super) fn finish_rtx_hdr(&mut self) -> Result<()> {
        if let Some(processor) = &self.hdr.processor
            && let Err(err) = processor.render()
        {
            let size = self.size;
            self.hdr.active = Hdr::Off;
            unsafe {
                self.resize(size)?;
            }
            self.hdr.status = Some(format!("RTX Video HDR stopped · {err:#} · SDR preview"));
            eprintln!("{}", self.hdr.status.as_ref().unwrap());
        }
        Ok(())
    }
}
