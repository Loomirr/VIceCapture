use super::*;
use crate::config::{Hdr, HdrControls, Settings};
use crate::nvidia::{self, VideoEffect};
use std::time::{Duration, Instant};
use std::{
    cell::RefCell,
    path::{Path, PathBuf},
};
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
pub(super) struct DriverProcessor(*mut c_void);
impl Drop for DriverProcessor {
    fn drop(&mut self) {
        unsafe { vice_hdr_close(self.0) }
    }
}
impl DriverProcessor {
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
// Both capture-side conversion and final display conversion use this instance-local effect.
pub(super) enum Processor {
    Sdk {
        effect: RefCell<Box<VideoEffect>>,
        packed: Texture,
        unpack: ID3D11PixelShader,
        target: Option<ID3D11RenderTargetView>,
        size: (u32, u32),
    },
    Driver(DriverProcessor),
}

impl Processor {
    pub(super) fn open(
        video: &Video,
        source: &Texture,
        target: &ID3D11Texture2D,
        size: (u32, u32),
        sdk_dir: Option<&Path>,
        controls: HdrControls,
    ) -> Result<Self> {
        let create = || -> Result<Self> {
            let dir = sdk_dir.context("Missing NVIDIA VFX runtime directory")?;
            let mut effect = VideoEffect::true_hdr(dir, controls, size, video.luid)?;
            let packed = unsafe { Texture::create(&video.device, size.0, size.1, COLOR, false)? };
            effect.bind([&source.raw, &packed.raw])?;
            let mut view = None;
            unsafe {
                video
                    .device
                    .CreateRenderTargetView(target, None, Some(&mut view))?
            };
            let unpack = unsafe { pixel(&video.device, s!("unpackHdrVsr"))? };
            Ok(Self::Sdk {
                effect: RefCell::new(effect),
                packed,
                unpack,
                target: view,
                size,
            })
        };
        match create() {
            Ok(processor) => Ok(processor),
            Err(e) if controls == HdrControls::default() => {
                eprintln!("NVIDIA TrueHDR SDK unavailable ({e:#}) · using the driver defaults");
                DriverProcessor::open(video, source, target, true).map(Self::Driver)
            }
            Err(e) => Err(e.context("Custom RTX HDR needs the bundled NVIDIA TrueHDR runtime")),
        }
    }

    fn tune(&self, controls: HdrControls) -> Result<()> {
        match self {
            Self::Sdk { effect, .. } => effect.borrow().set_hdr_controls(controls),
            Self::Driver(_) => {
                anyhow::ensure!(
                    controls == HdrControls::default(),
                    "Custom RTX HDR needs the bundled NVIDIA TrueHDR runtime"
                );
                Ok(())
            }
        }
    }

    pub(super) fn render(&self, video: &Video) -> Result<()> {
        match self {
            Self::Sdk {
                effect,
                packed,
                unpack,
                target,
                size,
            } => {
                effect.borrow_mut().process(None)?;
                unsafe {
                    video.draw(
                        unpack,
                        target,
                        std::slice::from_ref(&packed.view),
                        full_view(size.0, size.1),
                    );
                }
                Ok(())
            }
            Self::Driver(driver) => driver.render(),
        }
    }
}

pub(super) struct CaptureConverter {
    pub input: Texture,
    pub output: Texture,
    pub processor: Processor,
}

pub(super) struct HdrVsr {
    pub anchors: [Texture; 2],
    pub input: (u32, u32),
    pub output: (u32, u32),
    pub to_input: ID3D11PixelShader,
    pub from_output: ID3D11PixelShader,
    pub sdr: bool,
    pub post_neural: Option<Texture>,
    pub hdr_detail: Option<ID3D11PixelShader>,
}
pub(super) struct NativeFrames {
    // Preserve original PQ values independently of the 8-bit RGB interface to VFG.
    pub originals: [Texture; 2],
    pub graded: Option<[Texture; 2]>,
    pub(super) grade_valid: [std::cell::Cell<bool>; 2],
    pub converter: Option<CaptureConverter>,
    pub engine: Option<HdrGeneration>,
    pub neural: Option<[Texture; 2]>,
    pub neural_sdr: bool,
    pub upscaled: Option<HdrVsr>,
    pub(super) neural_valid: [std::cell::Cell<bool>; 2],
    rtx_valid: [std::cell::Cell<bool>; 2],
}

pub(super) struct HdrGeneration {
    pub mode: Mode,
    pub surfaces: [Texture; 3],
}

impl NativeFrames {
    pub fn base(&self, index: usize) -> &Texture {
        self.graded
            .as_ref()
            .filter(|_| self.grade_valid[index].get())
            .map_or(&self.originals[index], |g| &g[index])
    }
    pub fn keeps_converted_hdr(&self, vsr: &HdrVsr) -> bool {
        vsr.hdr_detail.is_some() && (self.neural.is_none() || !self.neural_sdr)
    }
    pub fn post_rtx(&self, index: usize) -> Option<&HdrVsr> {
        self.upscaled
            .as_ref()
            .filter(|v| self.rtx_valid[index].get() && self.keeps_converted_hdr(v))
    }
    pub fn before_rtx(&self, index: usize) -> &Texture {
        if self.neural_valid[index].get()
            && let Some(pair) = &self.neural
        {
            &pair[index]
        } else {
            self.base(index)
        }
    }
    pub fn sdr_before_rtx(&self, index: usize) -> bool {
        self.neural_sdr && self.neural_valid[index].get()
    }
    pub fn sdr_picture(&self, index: usize) -> bool {
        self.sdr_before_rtx(index)
            || (self.rtx_valid[index].get()
                && self
                    .upscaled
                    .as_ref()
                    .is_some_and(|v| v.sdr && !self.keeps_converted_hdr(v)))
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
        self.grade_valid[index].set(false);
        self.neural_valid[index].set(false);
        self.rtx_valid[index].set(false);
    }
}

pub(super) struct Output {
    pub read_view: Option<ID3D11ShaderResourceView>,
    pub last_scale: Option<((u32, u32), Scale)>,
    pub request: Hdr,
    pub controls: HdrControls,
    sdk_dir: Option<PathBuf>,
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
            controls: Default::default(),
            sdk_dir: None,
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
    pub fn update_hdr_controls(&mut self, controls: HdrControls) -> Result<()> {
        if let Some(c) = self
            .frames
            .as_ref()
            .and_then(|f| f.native.as_ref())
            .and_then(|n| n.converter.as_ref())
        {
            c.processor.tune(controls)?;
        }
        if let Some(p) = &self.hdr.processor {
            p.tune(controls)?;
        } else if self.hdr.active == Hdr::Off {
            self.hdr.checked = None;
            self.hdr.display = None;
        }
        self.hdr.controls = controls;
        Ok(())
    }

    pub fn configure_hdr(&mut self, settings: &Settings, before_effects: bool) -> Result<()> {
        let request = settings.hdr;
        self.hdr.controls = settings.hdr_controls;
        self.hdr.sdk_dir = if request == Hdr::Rtx {
            let configured = settings
                .rtx_sdk_dir
                .as_deref()
                .or(settings.sdk_dir.as_deref());
            let discovered = settings
                .nvidia_runtimes
                .as_ref()
                .and_then(|r| r.vsr.as_deref());
            nvidia::find_sdk(configured, discovered)
                .ok()
                .filter(|dir| {
                    dir.join("nvVFXTrueHDR.dll").is_file()
                        || dir.join("bin/nvVFXTrueHDR.dll").is_file()
                })
                .or_else(|| nvidia::find_sdk(None, None).ok())
        } else {
            None
        };
        let mode = self.frames.as_ref().context("Missing capture mode")?.mode;
        let converter = if before_effects && !mode.hdr10 && self.vendor == 0x10de {
            let make = || -> Result<CaptureConverter> {
                let input = unsafe {
                    Texture::create(
                        &self.device,
                        mode.width,
                        mode.height,
                        DXGI_FORMAT_B8G8R8A8_UNORM,
                        true,
                    )?
                };
                let output = unsafe {
                    Texture::create(
                        &self.device,
                        mode.width,
                        mode.height,
                        DXGI_FORMAT_R10G10B10A2_UNORM,
                        true,
                    )?
                };
                let processor = Processor::open(
                    self,
                    &input,
                    &output.raw,
                    (mode.width, mode.height),
                    self.hdr.sdk_dir.as_deref(),
                    self.hdr.controls,
                )?;
                Ok(CaptureConverter {
                    input,
                    output,
                    processor,
                })
            };
            match make() {
                Ok(c) => {
                    eprintln!(
                        "NVIDIA RTX Video HDR · SDR capture converted before picture effects"
                    );
                    Some(c)
                }
                Err(e) => {
                    eprintln!(
                        "Capture-side RTX Video HDR unavailable · {e:#} · trying display conversion"
                    );
                    None
                }
            }
        } else {
            None
        };
        let frames = self.frames.as_mut().unwrap();
        frames.native = if request != Hdr::Off && (frames.mode.hdr10 || converter.is_some()) {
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
                graded: None,
                grade_valid: Default::default(),
                converter,
                engine: None,
                neural: None,
                neural_sdr: false,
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

    pub fn configure_hdr_neural(
        &mut self,
        enabled: bool,
        color: crate::config::EffectColor,
    ) -> Result<()> {
        if let Some(f) = &mut self.frames
            && let Some(n) = &mut f.native
        {
            n.neural_valid = Default::default();
            n.neural_sdr = color == crate::config::EffectColor::Sdr;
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

    pub fn hdr_anchors(&self) -> bool {
        self.frames.as_ref().is_some_and(|f| f.native.is_some())
    }

    pub fn converted_anchors(&self) -> bool {
        self.frames
            .as_ref()
            .and_then(|f| f.native.as_ref())
            .is_some_and(|n| n.converter.is_some())
    }
    pub fn hdr_effect_surfaces(&self) -> bool {
        self.frames
            .as_ref()
            .and_then(|f| f.native.as_ref())
            .is_some_and(|n| n.neural.is_some() || n.upscaled.is_some())
    }
    pub fn sync_hdr_engine(&self, index: usize) {
        if let Some(f) = &self.frames
            && let Some(n) = &f.native
            && let Some(engine) = &n.engine
        {
            let (src, mode) = n.picture(index, f.mode);
            self.scale_texture(
                src,
                mode,
                &engine.surfaces[index],
                (engine.mode.width, engine.mode.height),
            );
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
            if n.keeps_converted_hdr(vsr) {
                let input = self
                    .enhancement_input
                    .as_ref()
                    .context("Missing SDR VSR input")?;
                self.set_constants(self.frames.as_ref().unwrap().mode, 0, 100);
                self.draw(
                    vsr.hdr_detail.as_ref().unwrap(),
                    &vsr.anchors[index].target,
                    &[
                        n.base(index).view.clone(),
                        input.view.clone(),
                        out.view.clone(),
                    ],
                    full_view(vsr.output.0, vsr.output.1),
                );
            } else {
                self.draw(
                    &vsr.from_output,
                    &vsr.anchors[index].target,
                    std::slice::from_ref(&out.view),
                    full_view(vsr.output.0, vsr.output.1),
                );
            }
        }
        n.rtx_valid[index].set(true);
        Ok(())
    }

    pub fn hdr_generation_mode(&self) -> Option<Mode> {
        Some(self.frames.as_ref()?.native.as_ref()?.engine.as_ref()?.mode)
    }

    pub fn configure_hdr_generation(&mut self, enabled: bool, height: Option<u32>) -> Result<()> {
        if let Some(f) = &mut self.frames
            && let Some(n) = &mut f.native
        {
            let height = height.unwrap_or(f.mode.height).min(f.mode.height);
            if enabled && n.engine.as_ref().is_none_or(|e| e.mode.height != height) {
                let width = ((u64::from(f.mode.width) * u64::from(height))
                    .div_ceil(u64::from(f.mode.height)) as u32)
                    .next_multiple_of(2);
                let tex = || unsafe { Texture::create(&self.device, width, height, COLOR, true) };
                n.engine = Some(HdrGeneration {
                    mode: Mode {
                        width,
                        height,
                        ..f.mode
                    },
                    surfaces: [tex()?, tex()?, tex()?],
                });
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
        sdr_picture: bool,
    ) {
        unsafe {
            self.set_constants(mode, if sdr_picture { 8 } else { 7 }, 0);
            self.draw(
                &self.convert,
                target,
                std::slice::from_ref(view),
                full_view(size.0, size.1),
            );
        }
    }

    pub(super) fn stage_native_replay(&self, sdr_picture: bool) {
        if self.replay_options.gpu() && self.replay_options.effects {
            self.pq_to_sdr(
                &self.hdr.read_view,
                &self.back_buffer,
                self.frames.as_ref().unwrap().mode,
                self.size,
                sdr_picture,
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
            "{} · {}×{} → {}×{} · {filter}",
            if self.converted_anchors() {
                "RTX Video HDR"
            } else {
                "Native HDR10"
            },
            mode.width,
            mode.height,
            size.0,
            size.1
        );
        eprintln!("{status}");
        self.hdr.status = Some(status);
        self.hdr.last_scale = Some((size, selected));
    }
    pub fn output_filter(&self, selected: Scale) -> Scale {
        if self.native_hdr_active() && selected == Scale::Fsr31 {
            Scale::Fsr1
        } else {
            selected
        }
    }
    pub fn native_hdr_active(&self) -> bool {
        self.hdr.active == Hdr::Native
    }
    pub fn output_hdr(&self) -> Hdr {
        if self.native_hdr_active() && self.converted_anchors() {
            Hdr::Rtx
        } else {
            self.hdr.active
        }
    }
    pub fn hdr_status(&self) -> Option<&str> {
        self.hdr.status.as_deref()
    }
    pub fn display_changed(&mut self) {
        self.hdr.checked = None;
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
        // Window moves and Windows display notifications invalidate the cached HDR state.
        // Fall back to polling if a driver changes HDR without notifying the window.
        let recheck = Duration::from_secs(if self.hdr.display.is_some() { 10 } else { 1 });
        if !changed
            && self
                .hdr
                .checked
                .is_some_and(|t| now.duration_since(t) < recheck)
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
        let native = self.hdr_anchors();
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
                Hdr::Native if self.converted_anchors() => {
                    "RTX Video HDR · before picture effects".into()
                }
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
                Processor::open(
                    self,
                    &stage,
                    &unsafe { chain.GetBuffer(0)? },
                    size,
                    self.hdr.sdk_dir.as_deref(),
                    self.hdr.controls,
                )
                .context("Starting NVIDIA TrueHDR display conversion")?,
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
            && let Err(err) = processor.render(self)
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
