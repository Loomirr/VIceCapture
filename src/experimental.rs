use crate::{
    Anchor, Scheduled,
    capture::Mode,
    config::{Engine, Quality},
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
use windows::core::Interface;

type Ptr = *mut c_void;
type Create =
    unsafe extern "C" fn(i32, Ptr, Ptr, u32, u32, *const u16, *const u16, *mut c_char, u32) -> Ptr;
type Frame =
    unsafe extern "C" fn(Ptr, Ptr, Ptr, Ptr, bool, f32, bool, bool, *mut c_char, u32) -> i32;
type Destroy = unsafe extern "C" fn(Ptr);

pub struct Vendor {
    handle: Ptr,
    frame: Frame,
    destroy: Destroy,
    _library: Library,
    pub engine: Engine,
    last: Option<u64>,
}
fn wide(path: &Path) -> Vec<u16> {
    path.as_os_str().encode_wide().chain([0]).collect()
}
fn message(buf: &[c_char]) -> String {
    unsafe { CStr::from_ptr(buf.as_ptr()) }
        .to_string_lossy()
        .into_owned()
}
impl Vendor {
    pub fn new(video: &mut Video, mode: Mode, engine: Engine) -> Result<Self> {
        video.prepare_guidance(mode)?;
        let bin = std::env::current_exe()?;
        let base = bin.parent().context("Missing executable directory")?;
        // Keep ordinary absolute paths here. NGX can ignore a verbatim Windows path
        // and silently select an older driver-supplied runtime.
        let folder = std::iter::once(base)
            .chain(base.parent().and_then(Path::parent).filter(|_| {
                base.parent()
                    .and_then(Path::file_name)
                    .is_some_and(|p| p == "target")
            }))
            .map(|p| p.join("runtime").join("framegen"))
            .find(|p| p.join("VIceEffects.dll").is_file())
            .context("Install the optional effects pack with python effects/build.py")?;
        let cache = PathBuf::from(
            std::env::var_os("LOCALAPPDATA").context("Missing application cache directory")?,
        )
        .join("VIce Capture")
        .join("NGX");
        let id = match engine {
            Engine::Dlss => 1,
            Engine::Fsr31 => 2,
            Engine::Xess => 3,
            _ => bail!("Unknown vendor engine"),
        };
        unsafe {
            let library = Library::load_with_flags(
                folder.join("VIceEffects.dll"),
                LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32,
            )
            .context("Load VIceEffects.dll")?;
            let create: Create = *library.get(b"vice_create_v1\0")?;
            let frame = *library.get(b"vice_frame_v1\0")?;
            let destroy = *library.get(b"vice_destroy_v1\0")?;
            let mut err = [0; 512];
            let handle = create(
                id,
                video.device.as_raw(),
                video.window.0,
                mode.width,
                mode.height,
                wide(&folder).as_ptr(),
                wide(&cache).as_ptr(),
                err.as_mut_ptr(),
                err.len() as u32,
            );
            if handle.is_null() {
                bail!("{}", message(&err));
            }
            Ok(Self {
                handle,
                frame,
                destroy,
                _library: library,
                engine,
                last: None,
            })
        }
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
    fn dispatch(
        &mut self,
        video: &Video,
        previous: usize,
        current: Anchor,
        quality: Quality,
        options: Dispatch,
    ) -> Result<u32> {
        let motion = video.guidance(previous, current.index, quality)?;
        let tex = video.textures().context("Missing video frames")?;
        let mut err = [0; 512];
        let result = unsafe {
            (self.frame)(
                self.handle,
                tex[current.index].as_raw(),
                motion.as_raw(),
                tex[2].as_raw(),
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
        self.last = Some(current.input.sequence);
        Ok(result as u32)
    }
    pub fn generate(&mut self, video: &Video, pair: &Scheduled, quality: Quality) -> Result<()> {
        let mut opts = Dispatch {
            reset: true,
            delta: pair.step * pair.slots,
            interpolate: true,
            vsync: false,
        };
        if self.last != Some(pair.previous.input.sequence) {
            self.dispatch(video, pair.previous.index, pair.previous, quality, opts)?;
        }
        opts.reset = false;
        self.dispatch(video, pair.previous.index, pair.anchor, quality, opts)?;
        Ok(())
    }
    pub fn present(
        &mut self,
        video: &Video,
        previous: Option<Anchor>,
        anchor: Anchor,
        quality: Quality,
        mut options: Dispatch,
    ) -> Result<u32> {
        options.reset |= previous.is_none_or(|p| self.last != Some(p.input.sequence));
        self.dispatch(
            video,
            previous.unwrap_or(anchor).index,
            anchor,
            quality,
            options,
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
impl Drop for Vendor {
    fn drop(&mut self) {
        unsafe {
            (self.destroy)(self.handle);
        }
    }
}
