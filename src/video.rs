use std::{
    ffi::c_void,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    time::Instant,
};

use anyhow::{Context, Result, bail};
use windows::{
    Win32::{
        Foundation::{HANDLE, HMODULE, HWND},
        Graphics::{
            Direct3D::{
                D3D_DRIVER_TYPE_UNKNOWN, D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST,
                Fxc::{D3DCOMPILE_OPTIMIZATION_LEVEL3, D3DCompile},
                ID3DBlob,
            },
            Direct3D11::*,
            Dxgi::{Common::*, *},
        },
        UI::WindowsAndMessaging::GetClientRect,
    },
    core::{BOOL, Interface, PCSTR, s},
};

use crate::{
    capture::{Format, Frame, Mode, Plane},
    config::{Quality, Scale},
};

mod compare;
mod hdr;
mod nis;
mod replay;
mod scene;
mod temporal;
mod treatment;
mod warp;
pub use compare::Comparison;
pub(crate) use replay::ReplaySource;
pub use scene::Signature;
pub mod neural;

const SHADER: &str = include_str!("video.hlsl");
const FSR_SHADER: &str = concat!(
    include_str!("video.hlsl"),
    "\n#define A_GPU 1\n#define A_HLSL 1\n",
    include_str!("../third_party/fsr1/ffx_a.h"),
    // RCAS normalizes its five taps with this reciprocal. The upstream bit
    // approximation shifts a flat 10-bit patch by multiple PQ code values.
    "\n#define APrxMedRcpF1(x) rcp(x)\n",
    "\n#define FSR_EASU_F 1\n#define FSR_RCAS_F 1\n",
    include_str!("../third_party/fsr1/ffx_fsr1.h"),
    "\n",
    include_str!("fsr.hlsl")
);
const COLOR: DXGI_FORMAT = DXGI_FORMAT_R8G8B8A8_UNORM;

#[derive(Clone)]
pub(crate) struct Texture {
    raw: ID3D11Texture2D,
    view: Option<ID3D11ShaderResourceView>,
    target: Option<ID3D11RenderTargetView>,
}

impl Texture {
    unsafe fn create(
        device: &ID3D11Device,
        width: u32,
        height: u32,
        format: DXGI_FORMAT,
        target: bool,
    ) -> Result<Self> {
        let flags = if target {
            D3D11_BIND_RENDER_TARGET
        } else {
            D3D11_BIND_FLAG(0)
        };
        unsafe { Self::with_bindings(device, width, height, format, flags) }
    }

    unsafe fn with_bindings(
        device: &ID3D11Device,
        width: u32,
        height: u32,
        format: DXGI_FORMAT,
        flags: D3D11_BIND_FLAG,
    ) -> Result<Self> {
        let mut texture = None;
        let desc = D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
            MipLevels: 1,
            ArraySize: 1,
            Format: format,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: (D3D11_BIND_SHADER_RESOURCE.0 | flags.0) as u32,
            ..Default::default()
        };
        unsafe {
            device.CreateTexture2D(&desc, None, Some(&mut texture))?;
            let raw = texture.context("Creating video texture")?;
            let mut view = None;
            device.CreateShaderResourceView(&raw, None, Some(&mut view))?;
            let mut rtv = None;
            if flags.0 & D3D11_BIND_RENDER_TARGET.0 != 0 {
                device.CreateRenderTargetView(&raw, None, Some(&mut rtv))?;
            }
            Ok(Self {
                raw,
                view,
                target: rtv,
            })
        }
    }
}

pub struct Video {
    pub window: HWND,
    pub device: ID3D11Device,
    context: ID3D11DeviceContext,
    swap_chain: IDXGISwapChain2,
    hdr: hdr::Output,
    back_buffer: Option<ID3D11RenderTargetView>,
    replay_view: Option<ID3D11ShaderResourceView>,
    pub bypass_sharpen: bool,
    sharpening: Option<(ID3D11PixelShader, u32, u32)>,
    sharpen_target: Option<(Texture, (u32, u32))>,
    warp: Option<warp::Warp>,
    pub predicting: bool,
    tap: Option<replay::Tap>,
    replay_options: crate::replay::CaptureOptions,
    pub replay_error: Option<String>,
    pub replay_counts: [u64; 2],
    vertices: ID3D11VertexShader,
    blit: ID3D11PixelShader,
    fsr: Option<(ID3D11PixelShader, ID3D11PixelShader)>,
    fsr_target: Option<(Texture, (u32, u32))>,
    nis: Option<nis::Nis>,
    temporal: Option<temporal::Upscaler>,
    temporal_failure: Option<String>,
    temporal_logged: bool,
    pub fresh_presentation: bool,
    convert: ID3D11PixelShader,
    flow: Option<(ID3D11PixelShader, ID3D11PixelShader)>,
    deghost: Option<Deghost>,
    guidance: Option<(ID3D11PixelShader, Texture)>,
    constants: ID3D11Buffer,
    samplers: [Option<ID3D11SamplerState>; 2],
    swap_flags: u32,
    tearing: bool,
    ready: OwnedHandle,
    size: (u32, u32),
    pub adapter: String,
    pub dedicated_memory: u64,
    pub vendor: u32,
    pub luid: [u8; 8],
    frames: Option<Frames>,
    enhanced: Option<(Texture, (u32, u32))>,
    enhancement_input: Option<Texture>,
    treatment: Option<treatment::Treatment>,
    pub protection_paused: bool,
    comparison: Option<compare::References>,
    split_shader: Option<ID3D11PixelShader>,
    last_upload: Option<(usize, u32, u32)>,
}

struct Deghost {
    shader: ID3D11PixelShader,
    surface: Texture,
    size: (u32, u32),
    valid: std::cell::Cell<bool>,
}
impl Deghost {
    fn output<'a>(filter: Option<&'a Self>, raw: &'a Texture) -> &'a Texture {
        filter.filter(|f| f.valid.get()).map_or(raw, |f| &f.surface)
    }
}

struct Frames {
    mode: Mode,
    source: Vec<Texture>,
    anchors: [Texture; 2],
    generated: Texture,
    motion: Texture,
    native: Option<hdr::NativeFrames>,
}

impl Frames {
    fn fg_anchor(&self, index: usize) -> &Texture {
        self.native
            .as_ref()
            .and_then(|n| n.engine.as_ref())
            .map_or(&self.anchors[index], |engine| &engine.surfaces[index])
    }

    fn fg_output(&self) -> &Texture {
        self.native
            .as_ref()
            .and_then(|n| n.engine.as_ref())
            .map_or(&self.generated, |engine| &engine.surfaces[2])
    }
}

/// Direct3D bindings for rate-priority VFG. Enhanced inputs go directly from VSR to CUDA.
pub struct VfgWork {
    mode: Mode,
    surfaces: [Texture; 3],
}

impl VfgWork {
    pub fn new(video: &Video, mode: Mode) -> Result<Self> {
        let frames = video
            .frames
            .as_ref()
            .context("Missing VFG capture textures")?;
        if (mode.width, mode.height) == (frames.mode.width, frames.mode.height) {
            return Ok(Self {
                mode,
                surfaces: [
                    frames.anchors[0].clone(),
                    frames.anchors[1].clone(),
                    frames.generated.clone(),
                ],
            });
        }
        let texture =
            || unsafe { Texture::create(&video.device, mode.width, mode.height, COLOR, true) };
        Ok(Self {
            mode,
            surfaces: [texture()?, texture()?, texture()?],
        })
    }

    pub fn textures(&self) -> [&ID3D11Texture2D; 3] {
        self.surfaces.each_ref().map(|s| &s.raw)
    }

    pub fn stage_anchor(&self, video: &Video, index: usize) -> Result<()> {
        let frames = video.frames.as_ref().context("Missing VFG source")?;
        if (self.mode.width, self.mode.height) == (frames.mode.width, frames.mode.height) {
            return Ok(());
        }
        video.scale_texture(
            &frames.anchors[index],
            frames.mode,
            &self.surfaces[index],
            (self.mode.width, self.mode.height),
        );
        Ok(())
    }
}

pub enum Picture<'a> {
    Capture,
    Enhanced,
    Working(&'a VfgWork),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Image {
    Anchor(usize),
    Generated,
}

#[repr(C)]
struct Constants {
    size: [f32; 2],
    format: u32,
    options: u32,
}

/// Select by metadata before creating a device. A pinned adapter must match exactly.
fn render_adapter(required: Option<&str>) -> Result<IDXGIAdapter> {
    let factory: IDXGIFactory1 = unsafe { CreateDXGIFactory1()? };
    let preferred = factory.cast::<IDXGIFactory6>().ok();
    for index in 0.. {
        let adapter = unsafe {
            match &preferred {
                Some(factory) => factory.EnumAdapterByGpuPreference::<IDXGIAdapter1>(
                    index,
                    DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE,
                ),
                None => factory.EnumAdapters1(index),
            }
        };
        let adapter = match adapter {
            Ok(adapter) => adapter,
            Err(e) if e.code() == DXGI_ERROR_NOT_FOUND => break,
            Err(e) => return Err(e.into()),
        };
        let desc = unsafe { adapter.GetDesc1()? };
        if desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0 {
            continue;
        }
        let length = desc
            .Description
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(desc.Description.len());
        let name = String::from_utf16_lossy(&desc.Description[..length]);
        if required.is_none_or(|value| name.eq_ignore_ascii_case(value.trim())) {
            return Ok(adapter.cast()?);
        }
    }
    match required {
        Some(name) => bail!("Configured graphics adapter '{name}' is unavailable"),
        None => bail!("No hardware graphics adapter found"),
    }
}

impl Video {
    pub fn new(window: HWND, required_adapter: Option<&str>) -> Result<Self> {
        unsafe {
            let mut device = None;
            let mut context = None;
            let selected = render_adapter(required_adapter)?;
            D3D11CreateDevice(
                &selected,
                D3D_DRIVER_TYPE_UNKNOWN,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )
            .context("Creating a Direct3D 11 device")?;
            let device = device.context("No Direct3D 11 device")?;
            let context = context.context("No Direct3D 11 context")?;
            let dxgi: IDXGIDevice = device.cast()?;
            let adapter = dxgi.GetAdapter()?;
            let desc = adapter.GetDesc()?;
            let mut luid = [0; 8];
            luid[..4].copy_from_slice(&desc.AdapterLuid.LowPart.to_le_bytes());
            luid[4..].copy_from_slice(&desc.AdapterLuid.HighPart.to_le_bytes());
            let name = String::from_utf16_lossy(
                &desc.Description[..desc
                    .Description
                    .iter()
                    .position(|&ch| ch == 0)
                    .unwrap_or(desc.Description.len())],
            );
            let factory: IDXGIFactory2 = adapter.GetParent()?;
            let mut allow = BOOL(0);
            let tearing = factory.cast::<IDXGIFactory5>().is_ok_and(|advanced| {
                advanced
                    .CheckFeatureSupport(
                        DXGI_FEATURE_PRESENT_ALLOW_TEARING,
                        (&mut allow as *mut BOOL).cast(),
                        size_of::<BOOL>() as u32,
                    )
                    .is_ok()
                    && allow.as_bool()
            });
            let mut swap_flags = DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT.0 as u32;
            if tearing {
                swap_flags |= DXGI_SWAP_CHAIN_FLAG_ALLOW_TEARING.0 as u32;
            }
            let size = client_size(window);
            let swap_desc = DXGI_SWAP_CHAIN_DESC1 {
                Width: size.0.max(1),
                Height: size.1.max(1),
                Format: COLOR,
                Stereo: false.into(),
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT | DXGI_USAGE_SHADER_INPUT,
                BufferCount: 2,
                Scaling: DXGI_SCALING_STRETCH,
                SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
                AlphaMode: DXGI_ALPHA_MODE_IGNORE,
                Flags: swap_flags,
            };
            let swap_chain: IDXGISwapChain2 = factory
                .CreateSwapChainForHwnd(&device, window, &swap_desc, None, None)?
                .cast()?;
            factory.MakeWindowAssociation(window, DXGI_MWA_NO_ALT_ENTER)?;
            swap_chain.SetMaximumFrameLatency(1)?;
            let handle = swap_chain.GetFrameLatencyWaitableObject();
            if handle.is_invalid() {
                bail!("DXGI did not provide a frame-latency handle");
            }
            let ready = OwnedHandle::from_raw_handle(handle.0);
            let back_buffer = Some(back_buffer(&device, &swap_chain)?);
            let mut vertices = None;
            device.CreateVertexShader(
                &compile(SHADER, s!("fullscreenVertex"), s!("vs_5_0"))?,
                None,
                Some(&mut vertices),
            )?;
            let blit = pixel(&device, s!("display"))?;
            let convert = pixel(&device, s!("convert"))?;
            let mut constants = None;
            device.CreateBuffer(
                &D3D11_BUFFER_DESC {
                    ByteWidth: size_of::<Constants>() as u32,
                    Usage: D3D11_USAGE_DEFAULT,
                    BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                    ..Default::default()
                },
                None,
                Some(&mut constants),
            )?;
            let samplers = [
                sampler(&device, D3D11_FILTER_MIN_MAG_MIP_LINEAR)?,
                sampler(&device, D3D11_FILTER_MIN_MAG_MIP_POINT)?,
            ];
            let vertices = vertices.context("Creating vertex shader")?;
            let constants = constants.context("Creating shader constants")?;
            context.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            context.VSSetShader(&vertices, None);
            context.PSSetSamplers(0, Some(&samplers));
            context.PSSetConstantBuffers(0, Some(&[Some(constants.clone())]));
            Ok(Self {
                window,
                device,
                context,
                swap_chain,
                hdr: Default::default(),
                back_buffer,
                replay_view: None,
                bypass_sharpen: false,
                sharpening: None,
                sharpen_target: None,
                warp: None,
                predicting: false,
                tap: None,
                replay_options: Default::default(),
                replay_error: None,
                replay_counts: [0; 2],
                vertices,
                blit,
                fsr: None,
                fsr_target: None,
                nis: None,
                temporal: None,
                temporal_failure: None,
                temporal_logged: false,
                fresh_presentation: true,
                convert,
                flow: None,
                deghost: None,
                guidance: None,
                constants,
                samplers,
                swap_flags,
                tearing,
                ready,
                size,
                adapter: name,
                dedicated_memory: desc.DedicatedVideoMemory as u64,
                vendor: desc.VendorId,
                luid,
                frames: None,
                enhanced: None,
                enhancement_input: None,
                treatment: None,
                protection_paused: false,
                comparison: None,
                split_shader: None,
                last_upload: None,
            })
        }
    }

    pub fn ready_handle(&self) -> HANDLE {
        HANDLE(self.ready.as_raw_handle())
    }

    pub fn set_mode(&mut self, mode: Mode) -> Result<()> {
        self.tap = None;
        self.warp = None;
        self.deghost = None;
        self.temporal = None;
        self.temporal_failure = None;
        self.temporal_logged = false;
        self.treatment = None;
        self.comparison = None;
        self.last_upload = None;
        unsafe {
            let make = |width, height, format, target| {
                Texture::create(&self.device, width, height, format, target)
            };
            let source = match mode.format {
                Format::P010 => vec![
                    make(mode.width, mode.height, DXGI_FORMAT_R16_UNORM, false)?,
                    make(
                        mode.width / 2,
                        mode.height / 2,
                        DXGI_FORMAT_R16G16_UNORM,
                        false,
                    )?,
                ],
                Format::Nv12 => vec![
                    make(mode.width, mode.height, DXGI_FORMAT_R8_UNORM, false)?,
                    make(
                        mode.width / 2,
                        mode.height / 2,
                        DXGI_FORMAT_R8G8_UNORM,
                        false,
                    )?,
                ],
                Format::Yuy2 | Format::Uyvy => {
                    vec![make(mode.width / 2, mode.height, COLOR, false)?]
                }
                Format::Bgrx => vec![make(
                    mode.width,
                    mode.height,
                    DXGI_FORMAT_B8G8R8A8_UNORM,
                    false,
                )?],
                Format::Mjpeg => bail!("MJPEG must be decoded before rendering"),
            };
            let rgb = || make(mode.width, mode.height, COLOR, true);
            self.guidance = None;
            self.frames = Some(Frames {
                mode,
                source,
                native: None,
                anchors: [rgb()?, rgb()?],
                generated: rgb()?,
                motion: make(
                    mode.width.div_ceil(16),
                    mode.height.div_ceil(16),
                    DXGI_FORMAT_R16G16B16A16_FLOAT,
                    true,
                )?,
            });
        }
        Ok(())
    }

    pub fn upload(&mut self, frame: &Frame, index: usize) -> Result<()> {
        if let Some(filter) = &self.deghost {
            filter.valid.set(false);
        }
        let (format, options) = frame.with_plane(|plane| unsafe {
            let frames = self
                .frames
                .as_ref()
                .context("Capture format is not initialized")?;
            if let Some(t) = &mut self.treatment {
                t.observe(index, frames.mode, &plane);
            }
            self.upload_planes(frames, &plane);
            let format = match frame.mode.format {
                Format::Bgrx => 0,
                Format::Nv12 => 1,
                Format::P010 => {
                    if frame.mode.hdr10 {
                        4
                    } else {
                        5
                    }
                }
                Format::Yuy2 => 2,
                Format::Uyvy => 3,
                Format::Mjpeg => unreachable!(),
            };
            let options = u32::from(frame.mode.full_range)
                | (u32::from(frame.mode.matrix_601) << 1)
                | (u32::from(plane.flipped) << 2);
            let raw = self
                .treatment
                .as_ref()
                .map_or(&frames.anchors[index], |t| &t.raw[index]);
            self.draw_capture(frames, raw, format, options);
            if let Some(native) = &frames.native {
                if let Some(c) = &native.converter {
                    self.scale_texture(
                        raw,
                        frames.mode,
                        &c.input,
                        (frames.mode.width, frames.mode.height),
                    );
                    c.processor
                        .render(self)
                        .context("Converting SDR capture with NVIDIA RTX Video HDR")?;
                    self.context
                        .CopyResource(&native.originals[index].raw, &c.output.raw);
                } else {
                    self.draw_capture(frames, &native.originals[index], 6, options);
                }
                native.reset(index);
            }
            if let Some(split) = &self.comparison {
                self.context.CopyResource(&split.raw[index].raw, &raw.raw);
            }
            if let Some(t) = &self.treatment {
                t.capture(self, frames, index);
            }
            if frames
                .native
                .as_ref()
                .is_some_and(|n| n.neural.is_none() && n.upscaled.is_none())
            {
                self.sync_hdr_engine(index);
            }
            Ok((format, options))
        })?;
        self.last_upload = Some((index, format, options));
        Ok(())
    }

    fn draw_capture(&self, frames: &Frames, target: &Texture, format: u32, options: u32) {
        unsafe {
            self.set_constants(frames.mode, format, options);
            let views = [
                frames.source[0].view.clone(),
                frames.source.get(1).and_then(|t| t.view.clone()),
            ];
            self.draw(
                &self.convert,
                &target.target,
                &views,
                full_view(frames.mode.width, frames.mode.height),
            );
        }
    }

    unsafe fn upload_planes(&self, frames: &Frames, plane: &Plane<'_>) {
        let pixel_data = plane.data[plane.offset..].as_ptr();
        unsafe {
            self.context.UpdateSubresource(
                &frames.source[0].raw,
                0,
                None,
                pixel_data.cast(),
                plane.stride as u32,
                0,
            );
            if matches!(frames.mode.format, Format::Nv12 | Format::P010) {
                let chroma = pixel_data.add(plane.stride * frames.mode.height as usize);
                self.context.UpdateSubresource(
                    &frames.source[1].raw,
                    0,
                    None,
                    chroma.cast(),
                    plane.stride as u32,
                    0,
                );
            }
        }
    }

    pub fn prepare_deghost(&mut self, enabled: bool, work: Option<&VfgWork>) -> Result<()> {
        let Some(frames) = self.frames.as_ref().filter(|_| enabled) else {
            self.deghost = None;
            return Ok(());
        };
        let mode = work
            .map(|w| w.mode)
            .or(self.hdr_generation_mode())
            .unwrap_or(frames.mode);
        let size = (mode.width, mode.height);
        if let Some(f) = &self.deghost
            && f.size == size
        {
            f.valid.set(false);
            return Ok(());
        }
        self.deghost = None;
        self.deghost = Some(Deghost {
            shader: unsafe { pixel(&self.device, s!("suppressGhost"))? },
            surface: unsafe { Texture::create(&self.device, size.0, size.1, COLOR, true)? },
            size,
            valid: false.into(),
        });
        Ok(())
    }

    pub(super) fn suppress_ghosts(
        &self,
        work: Option<&VfgWork>,
        previous: usize,
        current: usize,
        phase: f32,
        strength: u32,
    ) {
        let (Some(f), Some(frames)) = (&self.deghost, &self.frames) else {
            return;
        };
        let raw = work.map_or_else(|| frames.fg_output(), |w| &w.surfaces[2]);
        // The SDR VSR path transfers enhanced anchors directly into CUDA. Their
        // D3D working surfaces can be stale; sample the current capture textures.
        let previous = frames.fg_anchor(previous);
        let current = frames.fg_anchor(current);
        unsafe {
            self.set_constants(
                Mode {
                    width: f.size.0,
                    height: f.size.1,
                    ..frames.mode
                },
                phase.to_bits(),
                strength,
            );
            self.draw(
                &f.shader,
                &f.surface.target,
                &[
                    raw.view.clone(),
                    previous.view.clone(),
                    current.view.clone(),
                ],
                full_view(f.size.0, f.size.1),
            );
        }
        f.valid.set(true);
    }

    pub fn prepare_flow(&mut self) -> Result<()> {
        if self.flow.is_none() {
            self.flow = Some(unsafe {
                (
                    pixel(&self.device, s!("estimate"))?,
                    pixel(&self.device, s!("synthesize"))?,
                )
            });
        }
        Ok(())
    }

    pub fn clear_guidance(&mut self) {
        self.guidance = None;
    }

    pub fn prepare_guidance(&mut self, mode: Mode) -> Result<()> {
        self.prepare_flow()?;
        if self.guidance.is_none() {
            self.guidance = Some(unsafe {
                (
                    pixel(&self.device, s!("exportMotion"))?,
                    Texture::create(
                        &self.device,
                        mode.width,
                        mode.height,
                        DXGI_FORMAT_R16G16_FLOAT,
                        true,
                    )?,
                )
            });
        }
        Ok(())
    }

    pub fn guidance(
        &self,
        previous: usize,
        current: usize,
        quality: Quality,
    ) -> Result<&ID3D11Texture2D> {
        let f = self.frames.as_ref().context("Missing capture textures")?;
        let (export, target) = self.guidance.as_ref().context("Missing motion guidance")?;
        self.estimate_motion(f, previous, current, quality, false)?;
        unsafe {
            self.draw(
                export,
                &target.target,
                &[None, None, f.motion.view.clone()],
                full_view(f.mode.width, f.mode.height),
            );
        }
        Ok(&target.raw)
    }

    fn estimate_motion(
        &self,
        frames: &Frames,
        previous: usize,
        current: usize,
        quality: Quality,
        predicting: bool,
    ) -> Result<()> {
        let (estimate, _) = self.flow.as_ref().context("Missing motion estimator")?;
        let mode = frames.mode;
        unsafe {
            let hint = if predicting {
                self.prediction_hint(mode)
            } else {
                0
            };
            self.set_constants(mode, hint, quality as u32);
            let tile = if predicting { 20 } else { 16 };
            self.draw(
                estimate,
                &frames.motion.target,
                &[
                    frames.fg_anchor(previous).view.clone(),
                    frames.fg_anchor(current).view.clone(),
                ],
                full_view(mode.width.div_ceil(tile), mode.height.div_ceil(tile)),
            );
        }
        Ok(())
    }

    pub fn optical_flow(
        &self,
        previous: usize,
        current: usize,
        quality: Quality,
        index: u32,
        multiplier: u32,
        estimate_motion: bool,
    ) -> Result<()> {
        let frames = self
            .frames
            .as_ref()
            .context("Capture format is not initialized")?;
        let (_, synthesize) = self
            .flow
            .as_ref()
            .context("Frame generation is not initialized")?;
        let mode = frames.mode;
        let a = frames.fg_anchor(previous).view.clone();
        let b = frames.fg_anchor(current).view.clone();
        unsafe {
            if estimate_motion {
                self.estimate_motion(frames, previous, current, quality, index > multiplier)?;
            }
            let gain = if index > multiplier {
                self.prediction_gain().to_bits()
            } else {
                0
            };
            self.set_constants(mode, (index as f32 / multiplier as f32).to_bits(), gain);
            self.draw(
                synthesize,
                &frames.fg_output().target,
                &[a, b, frames.motion.view.clone()],
                full_view(mode.width, mode.height),
            );
        }
        Ok(())
    }

    pub(crate) fn sdk_color(
        &self,
        index: usize,
        enhanced: bool,
        scratch: &mut Option<Texture>,
    ) -> Result<ID3D11Texture2D> {
        let frames = self.frames.as_ref().context("Missing SDK anchor")?;
        let anchor = if enhanced {
            let (source, size) = self
                .enhanced
                .as_ref()
                .context("Missing enhanced XeSS input")?;
            anyhow::ensure!(
                *size == (frames.mode.width, frames.mode.height),
                "XeSS color and its capture-sized motion field must match"
            );
            source
        } else {
            &frames.anchors[index]
        };
        let Some((post, strength, options)) =
            self.sharpening.as_ref().filter(|_| !self.bypass_sharpen)
        else {
            return Ok(anchor.raw.clone());
        };
        let mode = frames.mode;
        unsafe {
            if scratch.is_none() {
                *scratch = Some(Texture::create(
                    &self.device,
                    mode.width,
                    mode.height,
                    COLOR,
                    true,
                )?);
            }
            let target = scratch.as_ref().unwrap();
            self.set_constants(mode, *strength, *options);
            self.draw(
                post,
                &target.target,
                std::slice::from_ref(&anchor.view),
                full_view(mode.width, mode.height),
            );
            Ok(target.raw.clone())
        }
    }

    pub fn textures(&self) -> Option<[&ID3D11Texture2D; 3]> {
        self.frames.as_ref().map(|frames| {
            [
                &frames.fg_anchor(0).raw,
                &frames.fg_anchor(1).raw,
                &frames.fg_output().raw,
            ]
        })
    }

    pub fn presentation_size(&self) -> (u32, u32) {
        self.size
    }

    pub fn drawable(&self) -> bool {
        let (width, height) = client_size(self.window);
        width > 0 && height > 0
    }

    pub fn enhancement_texture(
        &mut self,
        input: (u32, u32),
        output: (u32, u32),
        packed_hdr: bool,
    ) -> Result<()> {
        let mode = self
            .frames
            .as_ref()
            .context("Preparing RTX input texture")?
            .mode;
        self.clear_enhancement();
        if let Some(native) = self.frames.as_mut().and_then(|f| f.native.as_mut()) {
            let make = || unsafe {
                Texture::create(
                    &self.device,
                    output.0,
                    output.1,
                    DXGI_FORMAT_R10G10B10A2_UNORM,
                    true,
                )
            };
            native.upscaled = Some(hdr::HdrVsr {
                anchors: [make()?, make()?],
                input,
                output,
                to_input: unsafe {
                    pixel(
                        &self.device,
                        if packed_hdr {
                            s!("packHdrVsr")
                        } else {
                            s!("sdrVsrInput")
                        },
                    )?
                },
                from_output: unsafe {
                    pixel(
                        &self.device,
                        if packed_hdr {
                            s!("unpackHdrVsr")
                        } else {
                            s!("sdrVsrOutput")
                        },
                    )?
                },
                sdr: !packed_hdr,
                post_neural: if native.converter.is_some() && !packed_hdr {
                    Some(make()?)
                } else {
                    None
                },
                hdr_detail: if native.converter.is_some() && !packed_hdr {
                    Some(unsafe { pixel(&self.device, s!("neuralBlendHdr"))? })
                } else {
                    None
                },
            });
        }
        self.enhancement_input = Some(unsafe {
            Texture::create(
                &self.device,
                input.0,
                input.1,
                COLOR,
                self.hdr_anchors() || input != (mode.width, mode.height),
            )?
        });
        let (width, height) = output;
        let texture = unsafe { Texture::create(&self.device, width, height, COLOR, false)? };
        self.enhanced = Some((texture, output));
        Ok(())
    }

    pub fn rtx_textures(&self) -> Option<[&ID3D11Texture2D; 2]> {
        Some([
            &self.enhancement_input.as_ref()?.raw,
            &self.enhanced.as_ref()?.0.raw,
        ])
    }

    pub fn stage_rtx(&self, image: Image, working: Option<&VfgWork>) -> Result<()> {
        let frames = self
            .frames
            .as_ref()
            .context("Staging RTX input without a video frame")?;
        let input = self
            .enhancement_input
            .as_ref()
            .context("RTX input texture is unavailable")?;
        let (source, mode) = match (image, working) {
            (Image::Anchor(index), _) if let Some(n) = &frames.native => {
                (n.before_rtx(index), frames.mode)
            }
            (Image::Anchor(index), _) => (&frames.anchors[index], frames.mode),
            (Image::Generated, Some(w)) => (&w.surfaces[2], w.mode),
            (Image::Generated, None) => (&frames.generated, frames.mode),
        };
        let source = if image == Image::Generated {
            Deghost::output(self.deghost.as_ref(), source)
        } else {
            source
        };
        // CUDA registers each D3D texture once. Give RTX its own video input GPU resource
        // so NVIDIA frame generation can keep both anchors and its output registered.
        unsafe {
            if let Some(n) = &frames.native
                && let Some(vsr) = &n.upscaled
            {
                if let Image::Anchor(i) = image
                    && n.keeps_converted_hdr(vsr)
                {
                    self.scale_texture(&frames.anchors[i], mode, input, vsr.input);
                    return Ok(());
                }
                if vsr.sdr
                    && let Image::Anchor(i) = image
                {
                    self.set_constants(mode, 0, u32::from(n.sdr_before_rtx(i)));
                }
                self.draw(
                    &vsr.to_input,
                    &input.target,
                    std::slice::from_ref(&source.view),
                    full_view(vsr.input.0, vsr.input.1),
                );
            } else if input.target.is_some() {
                // A requested output below native is downsampled first. VSR then enhances at 1:1.
                let (_, (width, height)) = self.enhanced.as_ref().context("Missing RTX output")?;
                if (mode.width, mode.height) != (*width, *height) {
                    self.scale_texture(source, mode, input, (*width, *height));
                } else {
                    self.context.CopyResource(&input.raw, &source.raw);
                }
            } else {
                self.context.CopyResource(&input.raw, &source.raw);
            }
        }
        Ok(())
    }

    pub fn clear_enhancement(&mut self) {
        if let Some(native) = self.frames.as_mut().and_then(|f| f.native.as_mut()) {
            native.upscaled = None;
        }
        self.enhanced = None;
        self.enhancement_input = None;
    }

    fn scale_texture(&self, source: &Texture, mode: Mode, destination: &Texture, size: (u32, u32)) {
        unsafe {
            self.set_constants(mode, 0, 1);
            self.draw(
                &self.blit,
                &destination.target,
                std::slice::from_ref(&source.view),
                full_view(size.0, size.1),
            );
        }
    }

    pub fn submit(&self, vsync: bool, deadline: Option<Instant>) -> Result<Option<Instant>> {
        unsafe {
            let flags = if !vsync && self.tearing {
                DXGI_PRESENT_ALLOW_TEARING
            } else {
                DXGI_PRESENT(0)
            };
            let submitted = Instant::now();
            if deadline.is_some_and(|limit| submitted >= limit) {
                return Ok(None);
            }
            let result = self.swap_chain.Present(u32::from(vsync), flags);
            result.ok()?;
            Ok((result == windows::core::HRESULT(0)).then_some(submitted))
        }
    }

    pub(super) fn render(
        &mut self,
        image: Option<Image>,
        picture: Picture<'_>,
        scale: Scale,
        sharpness: u32,
        compare: Option<Comparison>,
    ) -> Result<bool> {
        let size = client_size(self.window);
        if size.0 == 0 || size.1 == 0 {
            return Ok(false);
        }
        unsafe {
            self.refresh_output(size)?;
            let native = self.hdr.active == crate::config::Hdr::Native;
            let surface = if native {
                &self.hdr.target
            } else {
                &self.back_buffer
            }
            .clone();
            let requested_scale = scale;
            let scale = self.output_filter(scale);
            let target = surface
                .as_ref()
                .context("Swap chain backbuffer is unavailable")?;
            self.context.ClearRenderTargetView(
                target,
                if native {
                    &[0., 0., 0., 1.]
                } else {
                    &[0.025, 0.018, 0.034, 1.]
                },
            );
            if scale != Scale::Fsr31 {
                self.temporal = None;
                self.temporal_failure = None;
                self.temporal_logged = false;
            }
            if scale != Scale::Nis {
                self.nis = None;
            }
            if let (Some(image), Some(frames)) = (image, &self.frames) {
                let index = match image {
                    Image::Anchor(i) => i,
                    Image::Generated => self.last_upload.map_or(0, |(i, _, _)| i),
                };
                let sdr_picture = frames.native.as_ref().is_some_and(|n| n.sdr_picture(index));
                let mut texture_size = frames.mode;
                let texture = match (picture, image) {
                    (_, Image::Anchor(i)) if let Some(n) = &frames.native => {
                        let (source, mode) = n.picture(i, frames.mode);
                        if native {
                            texture_size = mode;
                            source
                        } else if !self.hdr_effect_surfaces() {
                            &frames.anchors[i]
                        } else {
                            self.pq_to_sdr(
                                &source.view,
                                &frames.generated.target,
                                mode,
                                (frames.mode.width, frames.mode.height),
                                sdr_picture,
                            );
                            &frames.generated
                        }
                    }
                    (_, Image::Generated) if native => {
                        texture_size = self.hdr_generation_mode().unwrap_or(frames.mode);
                        Deghost::output(self.deghost.as_ref(), frames.fg_output())
                    }
                    (_, Image::Generated) if frames.native.is_some() => {
                        // Windows HDR can change while the engine is still processing PQ inputs.
                        self.pq_to_sdr(
                            &Deghost::output(self.deghost.as_ref(), frames.fg_output()).view,
                            &frames.generated.target,
                            self.hdr_generation_mode().unwrap_or(frames.mode),
                            (frames.mode.width, frames.mode.height),
                            sdr_picture,
                        );
                        &frames.generated
                    }
                    (Picture::Enhanced, _) => {
                        let (texture, (width, height)) = self
                            .enhanced
                            .as_ref()
                            .context("Missing RTX presentation texture")?;
                        texture_size.width = *width;
                        texture_size.height = *height;
                        texture
                    }
                    (Picture::Working(work), Image::Generated) => {
                        texture_size = work.mode;
                        Deghost::output(self.deghost.as_ref(), &work.surfaces[2])
                    }
                    (_, Image::Anchor(index)) => &frames.anchors[index],
                    (_, Image::Generated) => {
                        Deghost::output(self.deghost.as_ref(), &frames.generated)
                    }
                };
                let aspect = frames.mode.width as f32 / frames.mode.height as f32;
                let (w, h) = (size.0 as f32, size.1 as f32);
                let (width, height) = ((h * aspect).min(w), (w / aspect).min(h));
                let output = (width.round().max(1.) as u32, height.round().max(1.) as u32);
                let upscale = scale == Scale::Fsr1
                    && (output.0 > texture_size.width || output.1 > texture_size.height);
                let mut options = match scale {
                    Scale::Nearest => 0,
                    Scale::Linear | Scale::Fsr1 | Scale::Fsr31 | Scale::Nis => 1,
                    Scale::Sharp => 2,
                };
                let (shader, source) = if scale == Scale::Fsr31 {
                    self.fsr_target = None;
                    let source = texture.clone();
                    let view =
                        self.temporal_image(&source, texture_size, frames.mode, output, sharpness);
                    (&self.blit, view)
                } else if scale == Scale::Nis {
                    self.fsr_target = None;
                    let texture = texture.clone();
                    let source = self.nis_image(&texture, texture_size, output, sharpness)?;
                    (&self.blit, source)
                } else if scale == Scale::Fsr1 && (upscale || sharpness > 0) {
                    if self.fsr.is_none() {
                        self.fsr = Some((
                            pixel_from(&self.device, FSR_SHADER, s!("upscaleFsr"))?,
                            pixel_from(&self.device, FSR_SHADER, s!("sharpenFsr"))?,
                        ));
                    }
                    let (easu, rcas) = self.fsr.as_ref().unwrap();
                    let source = if !upscale {
                        self.fsr_target = None;
                        if (texture_size.width, texture_size.height) != output {
                            // Sample the reduced picture on its final pixel grid inside RCAS.
                            options = 3;
                            (texture_size.width, texture_size.height) = output;
                        }
                        texture.view.clone()
                    } else {
                        if self
                            .fsr_target
                            .as_ref()
                            .is_none_or(|(_, size)| *size != output)
                        {
                            let format = if native {
                                DXGI_FORMAT_R10G10B10A2_UNORM
                            } else {
                                COLOR
                            };
                            self.fsr_target = Some((
                                Texture::create(&self.device, output.0, output.1, format, true)?,
                                output,
                            ));
                        }
                        let scratch = &self.fsr_target.as_ref().unwrap().0;
                        self.set_constants(texture_size, output.0, output.1);
                        self.draw(
                            easu,
                            &scratch.target,
                            std::slice::from_ref(&texture.view),
                            full_view(output.0, output.1),
                        );
                        (texture_size.width, texture_size.height) = output;
                        scratch.view.clone()
                    };
                    let filter = if sharpness == 0 { &self.blit } else { rcas };
                    (filter, source)
                } else {
                    self.fsr_target = None;
                    (&self.blit, texture.view.clone())
                };
                let shader = if !native
                    && scale == Scale::Linear
                    && (output.0 > texture_size.width || output.1 > texture_size.height)
                    && let Some(t) = &self.treatment
                    && t.smart(self)
                {
                    &t.scaler
                } else {
                    shader
                };
                self.set_constants(texture_size, sharpness, options);
                let viewport = D3D11_VIEWPORT {
                    TopLeftX: (w - width) * 0.5,
                    TopLeftY: (h - height) * 0.5,
                    Width: width,
                    Height: height,
                    MinDepth: 0.0,
                    MaxDepth: 1.0,
                };
                // Warp the finished preview before restoring the original HUD and compare side.
                let warp_target = self
                    .warp
                    .as_mut()
                    .filter(|_| !self.predicting)
                    .and_then(|warp| warp.target(&self.device, output, native, image));
                let (destination, area) =
                    warp_target.as_ref().map_or((&surface, viewport), |target| {
                        (&target.target, full_view(output.0, output.1))
                    });
                if let Some((post, strength, options)) =
                    self.sharpening.as_ref().filter(|_| !self.bypass_sharpen)
                {
                    if self
                        .sharpen_target
                        .as_ref()
                        .is_none_or(|(_, size)| *size != output)
                    {
                        self.sharpen_target = Some((
                            Texture::create(
                                &self.device,
                                output.0,
                                output.1,
                                if native {
                                    DXGI_FORMAT_R10G10B10A2_UNORM
                                } else {
                                    COLOR
                                },
                                true,
                            )?,
                            output,
                        ));
                    }
                    let scratch = &self.sharpen_target.as_ref().unwrap().0;
                    self.draw(
                        shader,
                        &scratch.target,
                        std::slice::from_ref(&source),
                        full_view(output.0, output.1),
                    );
                    self.set_constants(
                        Mode {
                            width: output.0,
                            height: output.1,
                            ..texture_size
                        },
                        *strength,
                        *options | (u32::from(native) << 16),
                    );
                    self.draw(post, destination, std::slice::from_ref(&scratch.view), area);
                } else {
                    self.draw(shader, destination, std::slice::from_ref(&source), area);
                }
                if let (Some(warp), Some(target)) = (&self.warp, warp_target) {
                    warp.draw(self, &target, &surface, viewport);
                }
                if let Some((latest, _, _)) = self.last_upload {
                    let i = match image {
                        Image::Anchor(i) => i,
                        Image::Generated if self.predicting => latest,
                        Image::Generated => 1 - latest,
                    };
                    let encoding = if !native {
                        treatment::HudOutput::Sdr
                    } else if sdr_picture {
                        treatment::HudOutput::SdrInHdr
                    } else {
                        treatment::HudOutput::OriginalPq
                    };
                    self.retain_hud(i, &surface, viewport, encoding);
                }
                if native {
                    self.update_native_status(output, requested_scale, scale);
                }
                self.finish_rtx_hdr()?;
                self.queue_replay(
                    std::time::Instant::now(),
                    ReplaySource::Preview {
                        area: viewport,
                        generated: image == Image::Generated,
                        sdr_in_hdr: sdr_picture,
                    },
                );
                if let Some(split) = compare
                    && let Some((latest, _, _)) = self.last_upload
                {
                    let reference = match image {
                        Image::Anchor(i) => i,
                        Image::Generated if self.predicting => latest,
                        Image::Generated => 1 - latest,
                    };
                    self.draw_display_reference(split, reference, viewport);
                }
            } else if let Some(target) = &self.hdr.target {
                self.context
                    .ClearRenderTargetView(target, &[0., 0., 0., 1.]);
            }
            Ok(true)
        }
    }

    unsafe fn resize(&mut self, size: (u32, u32)) -> Result<()> {
        unsafe {
            self.context.ClearState();
            self.back_buffer = None;
            self.hdr.processor = None;
            self.hdr.stage = None;
            self.hdr.target = None;
            self.hdr.read_view = None;
            self.hdr.last_scale = None;
            self.fsr_target = None;
            self.sharpen_target = None;
            self.replay_view = None;
            self.context.Flush();
            self.swap_chain.ResizeBuffers(
                0,
                size.0,
                size.1,
                if self.hdr.active == crate::config::Hdr::Off {
                    COLOR
                } else {
                    DXGI_FORMAT_R10G10B10A2_UNORM
                },
                DXGI_SWAP_CHAIN_FLAG(self.swap_flags as i32),
            )?;
            self.create_output_targets(size)?;
            self.context
                .IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            self.context.VSSetShader(&self.vertices, None);
            self.context.PSSetSamplers(0, Some(&self.samplers));
            self.context
                .PSSetConstantBuffers(0, Some(&[Some(self.constants.clone())]));
        }
        self.size = size;
        Ok(())
    }

    unsafe fn set_constants(&self, mode: Mode, format: u32, options: u32) {
        let data = Constants {
            size: [mode.width as f32, mode.height as f32],
            format,
            options,
        };
        unsafe {
            self.context.UpdateSubresource(
                &self.constants,
                0,
                None,
                (&data as *const Constants).cast(),
                0,
                0,
            );
        }
    }

    unsafe fn draw(
        &self,
        shader: &ID3D11PixelShader,
        target: &Option<ID3D11RenderTargetView>,
        views: &[Option<ID3D11ShaderResourceView>],
        viewport: D3D11_VIEWPORT,
    ) {
        unsafe {
            self.context
                .OMSetRenderTargets(Some(std::slice::from_ref(target)), None);
            self.context.RSSetViewports(Some(&[viewport]));
            self.context.PSSetShader(shader, None);
            self.context.PSSetShaderResources(0, Some(views));
            self.context.Draw(3, 0);
            self.context
                .PSSetShaderResources(0, Some(&[None, None, None]));
            self.context.OMSetRenderTargets(None, None);
        }
    }
}

fn client_size(window: HWND) -> (u32, u32) {
    let mut rect = Default::default();
    let _ = unsafe { GetClientRect(window, &mut rect) };
    (rect.right.max(0) as u32, rect.bottom.max(0) as u32)
}

fn full_view(width: u32, height: u32) -> D3D11_VIEWPORT {
    D3D11_VIEWPORT {
        Width: width as f32,
        Height: height as f32,
        MaxDepth: 1.0,
        ..Default::default()
    }
}

unsafe fn sampler(
    device: &ID3D11Device,
    filter: D3D11_FILTER,
) -> Result<Option<ID3D11SamplerState>> {
    let mut sampler = None;
    unsafe {
        device.CreateSamplerState(
            &D3D11_SAMPLER_DESC {
                Filter: filter,
                AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
                ComparisonFunc: D3D11_COMPARISON_NEVER,
                MaxAnisotropy: 1,
                MaxLOD: f32::MAX,
                ..Default::default()
            },
            Some(&mut sampler),
        )?
    };
    Ok(sampler)
}

unsafe fn back_buffer(
    device: &ID3D11Device,
    swap_chain: &IDXGISwapChain2,
) -> Result<ID3D11RenderTargetView> {
    let mut view = None;
    unsafe {
        let buffer: ID3D11Texture2D = swap_chain.GetBuffer(0)?;
        device.CreateRenderTargetView(&buffer, None, Some(&mut view))?;
    }
    view.context("Creating swap chain backbuffer")
}

unsafe fn pixel(device: &ID3D11Device, entry: PCSTR) -> Result<ID3D11PixelShader> {
    unsafe { pixel_from(device, SHADER, entry) }
}
unsafe fn pixel_from(
    device: &ID3D11Device,
    source: &str,
    entry: PCSTR,
) -> Result<ID3D11PixelShader> {
    let mut shader = None;
    unsafe {
        device.CreatePixelShader(
            &compile(source, entry, s!("ps_5_0"))?,
            None,
            Some(&mut shader),
        )?
    };
    shader.context("Creating pixel shader")
}

fn compile(source: &str, entry: PCSTR, profile: PCSTR) -> Result<Vec<u8>> {
    let mut code = None;
    let mut diagnostics = None;
    unsafe {
        let result = D3DCompile(
            source.as_ptr().cast::<c_void>(),
            source.len(),
            s!("video.hlsl"),
            None,
            None,
            entry,
            profile,
            D3DCOMPILE_OPTIMIZATION_LEVEL3,
            0,
            &mut code,
            Some(&mut diagnostics),
        );
        if let Err(error) = result {
            if let Some(blob) = diagnostics {
                bail!(
                    "{}",
                    String::from_utf8_lossy(blob_bytes(&blob)).trim_end_matches('\0')
                );
            }
            return Err(error.into());
        }
        let code = code.context("Shader compiler returned no bytecode")?;
        Ok(blob_bytes(&code).to_vec())
    }
}

unsafe fn blob_bytes(blob: &ID3DBlob) -> &[u8] {
    unsafe { std::slice::from_raw_parts(blob.GetBufferPointer().cast(), blob.GetBufferSize()) }
}

#[cfg(test)]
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
