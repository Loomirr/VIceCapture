use crate::{
    Anchor, Scheduled,
    capture::Mode,
    config::{Engine, Quality, Settings},
    video::Video,
};
use anyhow::{Context, Result, bail};
use libloading::os::windows::{
    LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR, LOAD_LIBRARY_SEARCH_SYSTEM32, Library,
};
use std::{
    ffi::{CStr, c_char, c_void},
    os::windows::ffi::OsStrExt,
    path::{Path, PathBuf},
    time::Duration,
};
use windows::{Win32::Graphics::Direct3D11::ID3D11Texture2D, core::Interface};

type Ptr = *mut c_void;
type Create =
    unsafe extern "C" fn(i32, Ptr, Ptr, u32, u32, *const u16, *const u16, *mut c_char, u32) -> Ptr;
type CreateV2 = unsafe extern "C" fn(
    i32,
    Ptr,
    Ptr,
    u32,
    u32,
    *const u16,
    *const u16,
    *const u16,
    *mut c_char,
    u32,
) -> Ptr;
type Frame =
    unsafe extern "C" fn(Ptr, Ptr, Ptr, Ptr, bool, f32, bool, bool, *mut c_char, u32) -> i32;
type CompareFrame = unsafe extern "C" fn(
    Ptr,
    Ptr,
    Ptr,
    Ptr,
    *const u32,
    bool,
    f32,
    bool,
    bool,
    *mut c_char,
    u32,
) -> i32;
type CreateUpscale =
    unsafe extern "C" fn(Ptr, u32, u32, u32, u32, *const u16, *mut c_char, u32) -> Ptr;
type SetSharpness = unsafe extern "C" fn(Ptr, f32);
type Destroy = unsafe extern "C" fn(Ptr);

pub struct ContextHandle {
    handle: Ptr,
    frame: Frame,
    destroy: Destroy,
    sharpen: Option<SetSharpness>,
    compare_frame: Option<CompareFrame>,
    _library: Library,
}
pub struct Vendor {
    sharpened: Option<crate::video::Texture>,
    context: ContextHandle,
    pub engine: Engine,
    last: Option<u64>,
}

#[derive(Default)]
pub struct Composition<'a> {
    pub reference: Option<&'a (ID3D11Texture2D, [u32; 4])>,
    pub enhanced: bool,
}
fn wide(path: &Path) -> Vec<u16> {
    path.as_os_str().encode_wide().chain([0]).collect()
}
fn message(buf: &[c_char]) -> String {
    unsafe { CStr::from_ptr(buf.as_ptr()) }
        .to_string_lossy()
        .into_owned()
}
impl ContextHandle {
    pub fn new(video: &Video, mode: Mode, id: i32, settings: &Settings) -> Result<Self> {
        Self::open(video, mode, id, Some(settings), None)
    }
    pub fn upscaler(video: &Video, mode: Mode, output: (u32, u32)) -> Result<Self> {
        Self::open(video, mode, 5, None, Some(output))
    }
    fn open(
        video: &Video,
        mode: Mode,
        id: i32,
        settings: Option<&Settings>,
        output: Option<(u32, u32)>,
    ) -> Result<Self> {
        let ngx = matches!(id, 1 | 4);
        if ngx && video.vendor != 0x10de {
            bail!("NVIDIA NGX requires an NVIDIA preview GPU");
        }
        let bin = std::env::current_exe()?;
        let base = bin.parent().context("Missing executable directory")?;
        let workspace = base
            .ancestors()
            .take(3)
            .find(|p| p.file_name().is_some_and(|n| n == "target"))
            .and_then(Path::parent);
        let (folder, dll) = std::iter::once(base)
            .chain(workspace)
            .map(|p| p.join("runtime/framegen"))
            .find_map(|dir| {
                let bridges = [
                    "VIceEffectsPortable.dll",
                    "VIceEffects4.dll",
                    "VIceEffects3.dll",
                    "VIceEffects2.dll",
                    "VIceEffects.dll",
                ];
                bridges
                    .into_iter()
                    .filter(|name| !(ngx && *name == "VIceEffectsPortable.dll"))
                    .find(|name| dir.join(name).is_file())
                    .map(|name| (dir, name))
            })
            .with_context(|| {
                if matches!(id, 1 | 4) {
                    "Restore the NVIDIA bridge from the VIce Capture release ZIP"
                } else {
                    "Install the effects pack beside the EXE"
                }
            })?;
        let explicit = settings
            .and_then(|s| s.neural_runtime_dir.clone())
            .or_else(|| std::env::var_os("VICE_CAPTURE_NR_DIR").map(PathBuf::from));
        let found = settings.and_then(|s| s.nvidia_runtimes.as_ref());
        let neural = explicit
            .or_else(|| found.and_then(|r| r.neural.clone()))
            .or_else(|| {
                [
                    folder.parent().map(|p| p.join("neural-rendering")),
                    settings
                        .and_then(|s| s.sdk_dir.as_deref())
                        .and_then(Path::parent)
                        .map(|p| p.join("experimental/nr-original")),
                ]
                .into_iter()
                .flatten()
                .find(|p| p.join("nvngx_dlssnr.dll").is_file())
            });
        let neural = neural.filter(|p| p.join("nvngx_dlssnr.dll").is_file());
        if id == 4 && neural.is_none() {
            bail!("Open Settings → Picture → Set up DLSS 5, or check your neural_runtime_dir");
        }
        let cache = PathBuf::from(
            std::env::var_os("LOCALAPPDATA").context("Missing application cache directory")?,
        )
        .join("VIce Capture")
        .join("NGX");
        let modern = dll != "VIceEffects.dll";
        if id == 4 && !modern {
            bail!("Rebuild the optional effects pack for DLSS 5");
        }
        unsafe {
            let library = Library::load_with_flags(
                folder.join(dll),
                LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32,
            )
            .context("Load the VIce Capture effects bridge")?;
            let frame = *library.get(b"vice_frame_v1\0")?;
            let compare_frame = library
                .get::<CompareFrame>(b"vice_xess_compare_v1\0")
                .ok()
                .map(|sym| *sym);
            let destroy = *library.get(b"vice_destroy_v1\0")?;
            let mut err = [0; 512];
            // Both NGX features share the first session opened on this D3D12 device.
            // Give either initializer the same pair of model directories.
            let fg_dir = settings
                .and_then(|s| s.dlss_fg_runtime_dir.as_deref())
                .or_else(|| found.and_then(|r| r.dlss_fg.as_deref()));
            let dir = wide(if ngx {
                fg_dir.unwrap_or(&folder)
            } else {
                &folder
            });
            let cache = wide(&cache);
            let sharpen = if output.is_some() {
                Some(
                    *library
                        .get::<SetSharpness>(b"vice_upscale_sharpness_v1\0")
                        .context("Rebuild the effects pack for FSR 3.1.6 upscaling")?,
                )
            } else {
                None
            };
            let handle = if let Some((ow, oh)) = output {
                let create: CreateUpscale = *library.get(b"vice_create_upscale_v1\0")?;
                create(
                    video.device.as_raw(),
                    mode.width,
                    mode.height,
                    ow,
                    oh,
                    dir.as_ptr(),
                    err.as_mut_ptr(),
                    err.len() as u32,
                )
            } else if modern {
                let create: CreateV2 = *library.get(b"vice_create_v2\0")?;
                let nr = neural.as_deref().map(wide);
                create(
                    id,
                    video.device.as_raw(),
                    video.window.0,
                    mode.width,
                    mode.height,
                    dir.as_ptr(),
                    cache.as_ptr(),
                    nr.as_ref().map_or(std::ptr::null(), |p| p.as_ptr()),
                    err.as_mut_ptr(),
                    err.len() as u32,
                )
            } else {
                let create: Create = *library.get(b"vice_create_v1\0")?;
                create(
                    id,
                    video.device.as_raw(),
                    video.window.0,
                    mode.width,
                    mode.height,
                    dir.as_ptr(),
                    cache.as_ptr(),
                    err.as_mut_ptr(),
                    err.len() as u32,
                )
            };
            if handle.is_null() {
                bail!("{}", message(&err));
            }
            Ok(Self {
                handle,
                frame,
                destroy,
                sharpen,
                compare_frame,
                _library: library,
            })
        }
    }
    pub fn set_sharpness(&self, value: u32) {
        if let Some(set) = self.sharpen {
            unsafe { set(self.handle, value.min(100) as f32 / 100.) }
        }
    }
    pub fn process(
        &self,
        color: &ID3D11Texture2D,
        motion: &ID3D11Texture2D,
        output: &ID3D11Texture2D,
        options: Dispatch,
    ) -> Result<u32> {
        let mut err = [0; 512];
        let result = unsafe {
            (self.frame)(
                self.handle,
                color.as_raw(),
                motion.as_raw(),
                output.as_raw(),
                options.reset,
                options.delta.as_secs_f32() * 1000.,
                options.interpolate,
                options.vsync,
                err.as_mut_ptr(),
                err.len() as u32,
            )
        };
        if result < 0 {
            bail!("{}", message(&err));
        }
        Ok(result as u32)
    }
}
impl Vendor {
    pub fn new(video: &mut Video, mode: Mode, settings: &Settings) -> Result<Self> {
        video.prepare_guidance(mode)?;
        let engine = settings.engine;
        let id = match engine {
            Engine::Dlss => 1,
            Engine::Fsr31 => 2,
            Engine::Xess => 3,
            _ => bail!("Unknown vendor engine"),
        };
        Ok(Self {
            context: ContextHandle::new(video, mode, id, settings)?,
            sharpened: None,
            engine,
            last: None,
        })
    }
    pub fn label(&self) -> &'static str {
        match self.engine {
            Engine::Dlss => "NVIDIA DLSS FG · up to 2×",
            Engine::Fsr31 => "AMD FSR 3.1 FG · up to 2×",
            _ => "Intel XeSS-FG · up to 2×",
        }
    }
    pub fn reset(&mut self) {
        self.last = None;
    }
    pub fn can_compare(&self) -> bool {
        self.context.compare_frame.is_some()
    }
    fn dispatch(
        &mut self,
        video: &Video,
        previous: usize,
        current: Anchor,
        quality: Quality,
        options: Dispatch,
        composition: Composition<'_>,
    ) -> Result<u32> {
        let motion = video.guidance(previous, current.index, quality)?;
        let tex = video.textures().context("Missing video frames")?;
        let color = if self.engine == Engine::Xess {
            video.sdk_color(current.index, composition.enhanced, &mut self.sharpened)?
        } else {
            tex[current.index].clone()
        };
        let count = if let Some((raw, region)) = composition.reference {
            let compose = self
                .context
                .compare_frame
                .context("Update the effects pack for XeSS comparison")?;
            let mut err = [0; 512];
            let result = unsafe {
                compose(
                    self.context.handle,
                    color.as_raw(),
                    motion.as_raw(),
                    raw.as_raw(),
                    region.as_ptr(),
                    options.reset,
                    options.delta.as_secs_f32() * 1000.,
                    options.interpolate,
                    options.vsync,
                    err.as_mut_ptr(),
                    err.len() as u32,
                )
            };
            if result < 0 {
                bail!("{}", message(&err));
            }
            result as u32
        } else {
            self.context.process(&color, motion, tex[2], options)?
        };
        self.last = Some(current.input.sequence);
        Ok(count)
    }
    pub fn generate(&mut self, video: &Video, pair: &Scheduled, quality: Quality) -> Result<()> {
        let mut opts = Dispatch {
            reset: true,
            delta: pair.step * pair.slots,
            interpolate: true,
            vsync: false,
        };
        if self.last != Some(pair.previous.input.sequence) {
            self.dispatch(
                video,
                pair.previous.index,
                pair.previous,
                quality,
                opts,
                Composition::default(),
            )?;
        }
        opts.reset = false;
        self.dispatch(
            video,
            pair.previous.index,
            pair.anchor,
            quality,
            opts,
            Composition::default(),
        )?;
        Ok(())
    }
    pub fn present(
        &mut self,
        video: &Video,
        previous: Option<Anchor>,
        anchor: Anchor,
        quality: Quality,
        mut options: Dispatch,
        composition: Composition<'_>,
    ) -> Result<u32> {
        options.reset |= previous.is_none_or(|p| self.last != Some(p.input.sequence));
        self.dispatch(
            video,
            previous.unwrap_or(anchor).index,
            anchor,
            quality,
            options,
            composition,
        )
    }
}

#[derive(Clone, Copy)]
pub struct Dispatch {
    pub reset: bool,
    pub delta: Duration,
    pub interpolate: bool,
    pub vsync: bool,
}
impl Drop for ContextHandle {
    fn drop(&mut self) {
        unsafe {
            (self.destroy)(self.handle);
        }
    }
}
