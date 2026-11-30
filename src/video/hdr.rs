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
pub(super) struct Output {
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
    pub fn configure_hdr(&mut self, request: Hdr) {
        self.hdr.request = request;
        self.hdr.checked = None;
        self.hdr.display = None;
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
                Hdr::Native => "Native HDR10 · original capture frames · SDR clips".into(),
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
        self.back_buffer = stage.target.clone();
        self.hdr.stage = Some(stage);
        self.hdr.target = Some(rtv);
        Ok(())
    }
    pub(super) fn show_hdr(&mut self, viewport: D3D11_VIEWPORT) -> Result<()> {
        if let Some(processor) = &self.hdr.processor {
            if let Err(err) = processor.render() {
                let size = self.size;
                self.hdr.active = Hdr::Off;
                unsafe {
                    self.resize(size)?;
                }
                self.hdr.status = Some(format!("RTX Video HDR stopped · {err:#} · SDR preview"));
                eprintln!("{}", self.hdr.status.as_ref().unwrap());
                return Ok(());
            }
        } else if self.hdr.active == Hdr::Native
            && let Some(f) = &self.frames
        {
            unsafe {
                self.context
                    .ClearRenderTargetView(self.hdr.target.as_ref().unwrap(), &[0., 0., 0., 1.]);
                self.set_constants(f.mode, 6, self.last_upload.map_or(0, |(_, _, opts)| opts));
                self.draw(
                    &self.convert,
                    &self.hdr.target,
                    &[f.source[0].view.clone(), f.source[1].view.clone()],
                    viewport,
                );
            }
        }
        Ok(())
    }
}
