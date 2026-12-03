pub mod encoder;
pub mod fruc;
use std::{
    ffi::{c_char, c_void},
    os::windows::ffi::OsStrExt,
    path::{Path, PathBuf},
    ptr,
};

use anyhow::{Context, Result, bail, ensure};
use libloading::os::windows::{
    LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR, LOAD_LIBRARY_SEARCH_SYSTEM32, LOAD_LIBRARY_SEARCH_USER_DIRS,
    Library,
};
use windows::{
    Win32::{
        Graphics::Direct3D11::ID3D11Texture2D,
        System::LibraryLoader::{AddDllDirectory, RemoveDllDirectory},
    },
    core::{Interface, PCWSTR},
};

use crate::{
    capture::Mode,
    config::{HdrControls, Quality, RtxMode},
    video::{VfgWork, Video},
};

type Handle = *mut c_void;
type Selector = *const c_char;
type Status = i32;
type SetImage = unsafe extern "C" fn(Handle, Selector, *const NvImage) -> Status;
type EffectOperation = unsafe extern "C" fn(Handle) -> Status;
type MapImage = unsafe extern "C" fn(*mut NvImage, Handle) -> Status;
type Transfer =
    unsafe extern "C" fn(*const NvImage, *mut NvImage, f32, Handle, *mut NvImage) -> Status;

// Layout from NVIDIA's NvCVImage API for Windows x64.
#[repr(C)]
#[derive(Default)]
struct NvImage {
    width: u32,
    height: u32,
    pitch: u32,
    format: u32,
    component_type: u32,
    pixel_bytes: u8,
    component_bytes: u8,
    components: u8,
    layout: u8,
    memory: u8,
    colorspace: u8,
    reserved: [u8; 2],
    pixels: *mut c_void,
    delete_ptr: *mut c_void,
    delete_proc: Option<unsafe extern "C" fn(*mut c_void)>,
    buffer_bytes: u64,
}

const _: () = assert!(size_of::<NvImage>() == 64);
const RGBA: u32 = 6;
const RGB10A2: u32 = 13;
const P32: u32 = 11;
const U8: u32 = 1;
const INTERLEAVED: u32 = 0;
const CUDA_MEMORY: u32 = 1;

#[derive(Clone)]
struct VfgSpec {
    dir: PathBuf,
    luid: [u8; 8],
    width: u32,
    height: u32,
    scene_detection: bool,
}

impl VfgSpec {
    fn initialize(
        &self,
        api: &Api,
        cuda: &Cuda,
        quality: Quality,
        multiplier: u32,
        handle: &mut Handle,
        stream: &mut Handle,
    ) -> Result<()> {
        unsafe {
            let mut version = 0;
            check((api.version)(&mut version), "Reading NVIDIA SDK version")?;
            check((cuda.create_stream)(stream, 1), "Creating CUDA stream")?;
            check(
                (api.create)(c"VideoFrameGeneration".as_ptr(), handle),
                "Creating NVIDIA VFG",
            )?;
            check(
                (api.set_stream)(*handle, c"CudaStream".as_ptr(), *stream),
                "Setting CUDA stream",
            )?;
            for (name, value) in [
                (c"InputWidth", self.width),
                (c"InputHeight", self.height),
                (c"Mode", quality as u32),
                (
                    c"AutomaticShotChangeDetectionEnabled",
                    u32::from(self.scene_detection),
                ),
            ] {
                check(
                    (api.set_u32)(*handle, name.as_ptr(), value),
                    "Configuring NVIDIA VFG",
                )?;
            }
            check((api.load)(*handle), "Loading NVIDIA VFG model")?;
            check(
                (api.set_u32)(*handle, c"FrameMultiplier".as_ptr(), multiplier),
                "Selecting NVIDIA VFG multiplier",
            )?;
        }
        Ok(())
    }
}

// Owns only the SDK model and its private stream. CUDA allocations and D3D
// registration stay with the active viewer, even while a probe is warming.
struct QualityModel {
    api: Api,
    cuda: Cuda,
    effect: Handle,
    stream: Handle,
}
// No concurrent calls. Each operation enters the retained device primary context.
unsafe impl Send for QualityModel {}
impl QualityModel {
    fn load(spec: &VfgSpec, quality: Quality, multiplier: u32) -> Result<Self> {
        let mut model = Self {
            cuda: Cuda::new(spec.luid)?,
            api: Api::load(&spec.dir, "nvVFXVideoFrameGeneration.dll", None)?,
            effect: ptr::null_mut(),
            stream: ptr::null_mut(),
        };
        let _context = model.cuda.enter()?;
        spec.initialize(
            &model.api,
            &model.cuda,
            quality,
            multiplier,
            &mut model.effect,
            &mut model.stream,
        )?;
        Ok(model)
    }
}
impl Drop for QualityModel {
    fn drop(&mut self) {
        self.api
            .release(&self.cuda, self.effect, self.stream, std::iter::empty());
    }
}

struct QualityLoad {
    quality: Quality,
    ready: std::sync::mpsc::Receiver<Result<QualityModel>>,
    retire: std::sync::mpsc::Sender<QualityModel>,
}

pub struct Vfg {
    api: Api,
    cuda: Cuda,
    effect: Handle,
    stream: Handle,
    mapped: [NvImage; 3],
    images: [NvImage; 3],
    textures: [ID3D11Texture2D; 3],
    pub quality: Quality,
    pub height: u32,
    spec: VfgSpec,
    probe: Option<QualityLoad>,
    work: Option<VfgWork>,
    enhanced: [Option<u64>; 2],
    copied: Option<(usize, u64)>,
    multiplier: u32,
}

struct Api {
    create: unsafe extern "C" fn(Selector, *mut Handle) -> Status,
    destroy: unsafe extern "C" fn(Handle),
    version: unsafe extern "C" fn(*mut u32) -> Status,
    set_stream: unsafe extern "C" fn(Handle, Selector, Handle) -> Status,
    set_u32: unsafe extern "C" fn(Handle, Selector, u32) -> Status,
    set_f32: unsafe extern "C" fn(Handle, Selector, f32) -> Status,
    set_image: SetImage,
    load: EffectOperation,
    run: unsafe extern "C" fn(Handle, i32) -> Status,
    init_texture: unsafe extern "C" fn(*mut NvImage, *mut c_void) -> Status,
    allocate: unsafe extern "C" fn(*mut NvImage, u32, u32, u32, u32, u32, u32, u32) -> Status,
    deallocate: unsafe extern "C" fn(*mut NvImage),
    map: MapImage,
    unmap: MapImage,
    transfer: Transfer,
    _effects: Library,
    _feature: Library,
    _image: Library,
    _ngx: Option<Library>,
    _model: Option<Library>,
    _cuda: Option<Library>,
    _directory: DllDirectory,
}

struct DllDirectory(*mut c_void);

impl Drop for DllDirectory {
    fn drop(&mut self) {
        let _ = unsafe { RemoveDllDirectory(self.0) };
    }
}

struct Cuda {
    context: Handle,
    device: i32,
    release: unsafe extern "system" fn(i32) -> Status,
    push: unsafe extern "system" fn(Handle) -> Status,
    pop: unsafe extern "system" fn(*mut Handle) -> Status,
    create_stream: unsafe extern "system" fn(*mut Handle, u32) -> Status,
    destroy_stream: unsafe extern "system" fn(Handle) -> Status,
    synchronize: unsafe extern "system" fn(Handle) -> Status,
    _driver: Library,
}

impl Cuda {
    fn new(luid: [u8; 8]) -> Result<Self> {
        unsafe {
            let driver = Library::load_with_flags("nvcuda.dll", LOAD_LIBRARY_SEARCH_SYSTEM32)?;
            let init: unsafe extern "system" fn(u32) -> Status = symbol(&driver, b"cuInit")?;
            let count: unsafe extern "system" fn(*mut i32) -> Status =
                symbol(&driver, b"cuDeviceGetCount")?;
            let get: unsafe extern "system" fn(*mut i32, i32) -> Status =
                symbol(&driver, b"cuDeviceGet")?;
            let get_luid: unsafe extern "system" fn(*mut u8, *mut u32, i32) -> Status =
                symbol(&driver, b"cuDeviceGetLuid")?;
            let retain: unsafe extern "system" fn(*mut Handle, i32) -> Status =
                symbol(&driver, b"cuDevicePrimaryCtxRetain")?;
            check(init(0), "Initializing CUDA driver")?;
            let mut devices = 0;
            check(count(&mut devices), "Counting CUDA devices")?;
            let mut matched = None;
            for ordinal in 0..devices {
                let mut device = 0;
                let mut candidate = [0; 8];
                let mut mask = 0;
                check(get(&mut device, ordinal), "Opening CUDA device")?;
                if get_luid(candidate.as_mut_ptr(), &mut mask, device) == 0
                    && candidate == luid
                    && mask != 0
                {
                    matched = Some(device);
                    break;
                }
            }
            let device = matched.context("CUDA could not match the Direct3D graphics adapter")?;
            let mut cuda = Self {
                context: ptr::null_mut(),
                device,
                release: symbol(&driver, b"cuDevicePrimaryCtxRelease_v2")?,
                push: symbol(&driver, b"cuCtxPushCurrent_v2")?,
                pop: symbol(&driver, b"cuCtxPopCurrent_v2")?,
                create_stream: symbol(&driver, b"cuStreamCreate")?,
                destroy_stream: symbol(&driver, b"cuStreamDestroy_v2")?,
                synchronize: symbol(&driver, b"cuStreamSynchronize")?,
                _driver: driver,
            };
            check(
                retain(&mut cuda.context, device),
                "Retaining primary CUDA context",
            )?;
            Ok(cuda)
        }
    }

    fn enter(&self) -> Result<CurrentCuda> {
        check(
            unsafe { (self.push)(self.context) },
            "Selecting CUDA context",
        )?;
        Ok(CurrentCuda(self.pop))
    }
}

impl Drop for Cuda {
    fn drop(&mut self) {
        if !self.context.is_null() {
            unsafe {
                (self.release)(self.device);
            }
        }
    }
}

struct CurrentCuda(unsafe extern "system" fn(*mut Handle) -> Status);

impl Drop for CurrentCuda {
    fn drop(&mut self) {
        unsafe {
            (self.0)(&mut ptr::null_mut());
        }
    }
}

impl Api {
    fn load(dir: &Path, feature_name: &str, model_name: Option<&str>) -> Result<Self> {
        let dir = std::path::absolute(dir)?;
        let dir = if dir.join("NVVideoEffects.dll").is_file() {
            dir
        } else {
            dir.join("bin")
        };
        let wide: Vec<_> = dir.as_os_str().encode_wide().chain([0]).collect();
        let cookie = unsafe { AddDllDirectory(PCWSTR(wide.as_ptr())) };
        if cookie.is_null() {
            return Err(windows::core::Error::from_thread())
                .with_context(|| format!("Opening NVIDIA runtime directory {}", dir.display()));
        }
        let directory = DllDirectory(cookie);
        let open = |name: &str| {
            let path = dir.join(name);
            // Restrict dependency resolution to the supplied SDK directory and Windows' default safe locations.
            unsafe {
                Library::load_with_flags(
                    &path,
                    LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR
                        | LOAD_LIBRARY_SEARCH_SYSTEM32
                        | LOAD_LIBRARY_SEARCH_USER_DIRS,
                )
            }
            .with_context(|| format!("Loading {}", path.display()))
        };
        let cuda = dir
            .join("cudart64_12.dll")
            .is_file()
            .then(|| open("cudart64_12.dll"))
            .transpose()?;
        let image = open("NVCVImage.dll")?;
        let ngx = dir
            .join("nvngxruntime.dll")
            .is_file()
            .then(|| open("nvngxruntime.dll"))
            .transpose()?;
        let effects = open("NVVideoEffects.dll")?;
        let model = model_name.map(open).transpose()?;
        let feature = open(feature_name)?;
        unsafe {
            Ok(Self {
                create: symbol(&effects, b"NvVFX_CreateEffect")?,
                destroy: symbol(&effects, b"NvVFX_DestroyEffect")?,
                version: symbol(&effects, b"NvVFX_GetVersion")?,
                set_stream: symbol(&effects, b"NvVFX_SetCudaStream")?,
                set_u32: symbol(&effects, b"NvVFX_SetU32")?,
                set_f32: symbol(&effects, b"NvVFX_SetF32")?,
                set_image: symbol(&effects, b"NvVFX_SetImage")?,
                load: symbol(&effects, b"NvVFX_Load")?,
                run: symbol(&effects, b"NvVFX_Run")?,
                init_texture: symbol(&image, b"NvCVImage_InitFromD3D11Texture")?,
                allocate: symbol(&image, b"NvCVImage_Alloc")?,
                deallocate: symbol(&image, b"NvCVImage_Dealloc")?,
                map: symbol(&image, b"NvCVImage_MapResource")?,
                unmap: symbol(&image, b"NvCVImage_UnmapResource")?,
                transfer: symbol(&image, b"NvCVImage_Transfer")?,
                _effects: effects,
                _feature: feature,
                _image: image,
                _ngx: ngx,
                _model: model,
                _cuda: cuda,
                _directory: directory,
            })
        }
    }

    fn copy_texture(
        &self,
        sdk: &mut NvImage,
        texture: &mut NvImage,
        stream: Handle,
        output: bool,
    ) -> Result<()> {
        // The mapped RGBA8 array carries the four bytes of each RGB10A2 word.
        // Give Transfer a matching byte view so it copies the word without color conversion.
        let mut bytes;
        let sdk = if sdk.format == RGB10A2 {
            bytes = NvImage {
                format: RGBA,
                component_type: U8,
                components: 4,
                component_bytes: 1,
                pixel_bytes: 4,
                ..*sdk
            };
            ptr::from_mut(&mut bytes)
        } else {
            ptr::from_mut(sdk)
        };
        let texture = ptr::from_mut(texture);
        let (source, destination) = if output {
            (sdk, texture)
        } else {
            (texture, sdk)
        };
        unsafe {
            check((self.map)(texture, stream), "Mapping Direct3D texture")?;
            let transfer = (self.transfer)(source, destination, 1.0, stream, ptr::null_mut());
            let unmap = (self.unmap)(texture, stream);
            check(transfer, "Copying NVIDIA video texture")?;
            check(unmap, "Unmapping Direct3D texture")
        }
    }

    fn release<'a>(
        &self,
        cuda: &Cuda,
        effect: Handle,
        stream: Handle,
        images: impl Iterator<Item = &'a mut NvImage>,
    ) {
        let Ok(_context) = cuda.enter() else { return };
        unsafe {
            if !stream.is_null() {
                (cuda.synchronize)(stream);
            }
            if !effect.is_null() {
                (self.destroy)(effect);
            }
            for image in images {
                if !image.delete_ptr.is_null() || !image.pixels.is_null() {
                    (self.deallocate)(image);
                }
            }
            if !stream.is_null() {
                (cuda.destroy_stream)(stream);
            }
        }
    }
}

impl Vfg {
    pub fn new(
        dir: &Path,
        mode: Mode,
        quality: Quality,
        multiplier: u32,
        scene_detection: bool,
        video: &Video,
        prepare_anchors: bool,
    ) -> Result<Box<Self>> {
        let cuda = Cuda::new(video.luid)?;
        let work = prepare_anchors
            .then(|| VfgWork::new(video, mode))
            .transpose()?;
        let textures = match &work {
            Some(w) => w.textures(),
            None => video
                .textures()
                .context("NVIDIA VFG needs initialized textures")?,
        }
        .map(Clone::clone);
        let api = Api::load(dir, "nvVFXVideoFrameGeneration.dll", None)?;
        let mut effect = Box::new(Self {
            api,
            cuda,
            effect: ptr::null_mut(),
            stream: ptr::null_mut(),
            mapped: Default::default(),
            images: Default::default(),
            textures,
            quality,
            height: mode.height,
            spec: VfgSpec {
                dir: dir.to_owned(),
                luid: video.luid,
                width: mode.width,
                height: mode.height,
                scene_detection,
            },
            probe: None,
            work,
            enhanced: [None; 2],
            copied: None,
            multiplier,
        });
        let _current = effect.cuda.enter()?;
        unsafe {
            let api = &effect.api;
            effect.spec.initialize(
                &effect.api,
                &effect.cuda,
                quality,
                multiplier,
                &mut effect.effect,
                &mut effect.stream,
            )?;
            for index in 0..3 {
                check(
                    (api.allocate)(
                        &mut effect.images[index],
                        mode.width,
                        mode.height,
                        RGBA,
                        U8,
                        INTERLEAVED,
                        CUDA_MEMORY,
                        32,
                    ),
                    "Allocating CUDA image",
                )?;
                check(
                    (api.init_texture)(&mut effect.mapped[index], effect.textures[index].as_raw()),
                    "Registering Direct3D texture with CUDA",
                )?;
            }
            check(
                (api.set_image)(effect.effect, c"DstImage0".as_ptr(), &effect.images[2]),
                "Binding NVIDIA VFG output",
            )?;
        }
        Ok(effect)
    }

    pub fn probing(&self) -> bool {
        self.probe.is_some()
    }

    pub fn cancel_probe(&mut self) {
        self.probe = None;
    }

    pub fn probe(&mut self, quality: Quality) -> Result<()> {
        let (send, ready) = std::sync::mpsc::sync_channel(0);
        let (retire, old) = std::sync::mpsc::channel();
        let spec = self.spec.clone();
        let multiplier = self.multiplier;
        std::thread::Builder::new()
            .name("vfg-quality-probe".into())
            .spawn(move || {
                let result = QualityModel::load(&spec, quality, multiplier);
                // A rendezvous leaves disposal on this worker if playback changes
                // modes before the new model is ready. Retirement is also off-thread.
                if send.send(result).is_ok() {
                    drop(old.recv());
                }
            })?;
        self.probe = Some(QualityLoad {
            quality,
            ready,
            retire,
        });
        Ok(())
    }

    pub fn adopt_probe(&mut self) -> Result<bool> {
        let Some(job) = self.probe.as_ref() else {
            return Ok(false);
        };
        let received = match job.ready.try_recv() {
            Err(std::sync::mpsc::TryRecvError::Empty) => return Ok(false),
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                Err(anyhow::anyhow!("VFG quality worker stopped"))
            }
            Ok(result) => result,
        };
        let job = self.probe.take().unwrap();
        let mut candidate = received?;
        let bound = (|| -> Result<()> {
            ensure!(
                candidate.cuda.context == self.cuda.context,
                "Unexpected VFG CUDA context"
            );
            let _context = self.cuda.enter()?;
            unsafe {
                check(
                    (candidate.api.set_u32)(
                        candidate.effect,
                        c"FrameMultiplier".as_ptr(),
                        self.multiplier,
                    ),
                    "Restoring active frame multiplier",
                )?;
                check(
                    (candidate.api.set_image)(
                        candidate.effect,
                        c"DstImage0".as_ptr(),
                        &self.images[2],
                    ),
                    "Binding the existing VFG output",
                )?;
            }
            std::mem::swap(&mut self.effect, &mut candidate.effect);
            std::mem::swap(&mut self.stream, &mut candidate.stream);
            self.quality = job.quality;
            self.copied = None;
            Ok(())
        })();
        let _ = job.retire.send(candidate);
        bound.map(|()| true)
    }

    pub fn reset_inputs(&mut self) {
        self.copied = None;
        self.enhanced = [None; 2];
    }

    pub fn working_frames(&self) -> Option<&VfgWork> {
        self.work.as_ref()
    }

    pub fn generate(
        &mut self,
        video: &Video,
        previous: (usize, u64),
        current: (usize, u64),
        index: u32,
        slots: u32,
        target_mode: bool,
    ) -> Result<()> {
        let _context = self.cuda.enter()?;
        unsafe {
            let api = &self.api;
            if self.copied != Some(current) {
                for anchor in [previous, current] {
                    if self.copied == Some(anchor) || self.enhanced[anchor.0] == Some(anchor.1) {
                        continue;
                    }
                    if let Some(work) = &self.work {
                        work.stage_anchor(video, anchor.0)?;
                    }
                    api.copy_texture(
                        &mut self.images[anchor.0],
                        &mut self.mapped[anchor.0],
                        self.stream,
                        false,
                    )?;
                }
                check(
                    (api.set_image)(self.effect, c"SrcImage0".as_ptr(), &self.images[previous.0]),
                    "Binding previous NVIDIA VFG input",
                )?;
                check(
                    (api.set_image)(self.effect, c"SrcImage1".as_ptr(), &self.images[current.0]),
                    "Binding current NVIDIA VFG input",
                )?;
                self.copied = Some(current);
            }
            // Changing the selector does not require reloading the model or remapping textures.
            let multiplier = if target_mode { 0 } else { slots };
            if multiplier != self.multiplier {
                check(
                    (api.set_u32)(self.effect, c"FrameMultiplier".as_ptr(), multiplier),
                    "Changing NVIDIA VFG output mode",
                )?;
                self.multiplier = multiplier;
            }
            if target_mode {
                check(
                    (api.set_f32)(
                        self.effect,
                        c"Timestep".as_ptr(),
                        index as f32 / slots as f32,
                    ),
                    "Selecting interpolated timestep",
                )?;
            } else {
                check(
                    (api.set_u32)(self.effect, c"FrameIndex".as_ptr(), index),
                    "Selecting interpolated frame",
                )?;
            }
            check((api.run)(self.effect, 0), "Generating NVIDIA VFG frame")?;
            api.copy_texture(&mut self.images[2], &mut self.mapped[2], self.stream, true)?;
            // Unmapping makes this texture available to D3D. Wait for CUDA here so timing and deadline decisions include inference.
            check(
                (self.cuda.synchronize)(self.stream),
                "Synchronizing NVIDIA VFG output",
            )?;
        }
        Ok(())
    }
}

impl Drop for Vfg {
    fn drop(&mut self) {
        self.api.release(
            &self.cuda,
            self.effect,
            self.stream,
            self.mapped.iter_mut().chain(&mut self.images),
        );
    }
}

enum VideoFilter {
    SuperResolution {
        mode: RtxMode,
        strength: u32,
        hdr: bool,
    },
    TrueHdr(HdrControls),
}

pub struct VideoEffect {
    api: Api,
    cuda: Cuda,
    effect: Handle,
    stream: Handle,
    mapped: [NvImage; 2],
    buffers: [NvImage; 2],
    _textures: Option<[ID3D11Texture2D; 2]>,
}

// The loader transfers ownership of the unopened D3D bindings to the render thread.
// Every CUDA operation selects the retained context on its calling thread.
unsafe impl Send for VideoEffect {}

impl VideoEffect {
    pub fn super_resolution(
        dir: &Path,
        mode: RtxMode,
        strength: u32,
        input: (u32, u32),
        output: (u32, u32),
        hdr: bool,
        luid: [u8; 8],
    ) -> Result<Box<Self>> {
        Self::open(
            dir,
            VideoFilter::SuperResolution {
                mode,
                strength,
                hdr,
            },
            input,
            output,
            luid,
        )
    }

    pub fn true_hdr(
        dir: &Path,
        controls: HdrControls,
        size: (u32, u32),
        luid: [u8; 8],
    ) -> Result<Box<Self>> {
        Self::open(dir, VideoFilter::TrueHdr(controls), size, size, luid)
    }

    fn open(
        dir: &Path,
        filter: VideoFilter,
        input: (u32, u32),
        output: (u32, u32),
        luid: [u8; 8],
    ) -> Result<Box<Self>> {
        let cuda = Cuda::new(luid)?;
        let (dll, model, selector) = match filter {
            VideoFilter::SuperResolution { .. } => {
                ("nvVFXVideoSuperRes.dll", "nvngx_vsr.dll", c"VideoSuperRes")
            }
            VideoFilter::TrueHdr(_) => ("nvVFXTrueHDR.dll", "nvngx_truehdr.dll", c"TrueHDR"),
        };
        let api = Api::load(dir, dll, Some(model))?;
        let mut instance = Box::new(Self {
            api,
            cuda,
            effect: ptr::null_mut(),
            stream: ptr::null_mut(),
            mapped: Default::default(),
            buffers: Default::default(),
            _textures: None,
        });
        let _current = instance.cuda.enter()?;
        let api = &instance.api;
        unsafe {
            let mut version = 0;
            check((api.version)(&mut version), "Reading NVIDIA SDK version")?;
            check(
                // Order our transfers with the SDK's default-stream work. A nonblocking
                // stream can copy out the preceding picture even after its own fence.
                (instance.cuda.create_stream)(&mut instance.stream, 0),
                "Creating RTX CUDA stream",
            )?;
            check(
                (api.create)(selector.as_ptr(), &mut instance.effect),
                "Creating NVIDIA video effect",
            )?;
            let hdr_input = matches!(filter, VideoFilter::SuperResolution { hdr: true, .. });
            if hdr_input {
                check(
                    (api.set_u32)(instance.effect, c"ImageEncodingMode".as_ptr(), 1),
                    "Selecting 10-bit RTX encoding",
                )?;
            }
            let hdr_output = hdr_input || matches!(filter, VideoFilter::TrueHdr(_));
            for ((buffer, (width, height)), packed) in instance
                .buffers
                .iter_mut()
                .zip([input, output])
                .zip([hdr_input, hdr_output])
            {
                let (format, component) = if packed { (RGB10A2, P32) } else { (RGBA, U8) };
                check(
                    (api.allocate)(
                        buffer,
                        width,
                        height,
                        format,
                        component,
                        INTERLEAVED,
                        CUDA_MEMORY,
                        32,
                    ),
                    "Allocating RTX CUDA image",
                )?;
            }
            check(
                (api.set_image)(instance.effect, c"SrcImage0".as_ptr(), &instance.buffers[0]),
                "Binding RTX input",
            )?;
            check(
                (api.set_image)(instance.effect, c"DstImage0".as_ptr(), &instance.buffers[1]),
                "Binding RTX output",
            )?;
            check(
                (api.set_stream)(instance.effect, c"CudaStream".as_ptr(), instance.stream),
                "Setting RTX CUDA stream",
            )?;
            match filter {
                VideoFilter::SuperResolution { mode, strength, .. } => {
                    check(
                        (api.set_u32)(instance.effect, c"QualityLevel".as_ptr(), mode.sdk_value()),
                        "Setting RTX quality",
                    )?;
                    check(
                        (api.set_f32)(
                            instance.effect,
                            c"Strength".as_ptr(),
                            strength as f32 / 100.0,
                        ),
                        "Setting RTX strength",
                    )?;
                }
                VideoFilter::TrueHdr(controls) => instance.set_hdr_controls(controls)?,
            }
            check((api.load)(instance.effect), "Loading NVIDIA video effect")?;
        }
        Ok(instance)
    }

    pub fn set_hdr_controls(&self, controls: HdrControls) -> Result<()> {
        ensure!(controls.valid(), "RTX HDR controls are out of range");
        let _context = self.cuda.enter()?;
        for (selector, value) in [
            (c"Luminance", controls.peak_nits),
            (c"MiddleGray", controls.middle_gray),
            (c"Contrast", controls.contrast),
            (c"Saturation", controls.saturation),
        ] {
            check(
                unsafe { (self.api.set_u32)(self.effect, selector.as_ptr(), value) },
                "Setting NVIDIA TrueHDR parameter",
            )
            .with_context(|| selector.to_string_lossy().into_owned())?;
        }
        Ok(())
    }

    pub fn bind(&mut self, textures: [&ID3D11Texture2D; 2]) -> Result<()> {
        let _context = self.cuda.enter()?;
        self._textures = Some(textures.map(Clone::clone));
        for (image, texture) in self.mapped.iter_mut().zip(textures) {
            check(
                unsafe { (self.api.init_texture)(image, texture.as_raw()) },
                "Registering RTX Direct3D texture",
            )?;
        }
        Ok(())
    }

    pub fn process(&mut self, mut anchor: Option<(&mut Vfg, usize, u64)>) -> Result<()> {
        let _context = self.cuda.enter()?;
        self.api.copy_texture(
            &mut self.buffers[0],
            &mut self.mapped[0],
            self.stream,
            false,
        )?;
        unsafe {
            check(
                (self.api.run)(self.effect, 0),
                "Running NVIDIA video effect",
            )?;
            if let Some((vfg, index, _)) = anchor.as_mut() {
                // Both effects retain the same primary CUDA context. Feed VFG directly before
                // the existing RTX stream fence, avoiding a round trip through Direct3D.
                let destination = &mut vfg.images[*index];
                let output = &self.buffers[1];
                ensure!(
                    (destination.width, destination.height) == (output.width, output.height),
                    "RTX and VFG working sizes differ"
                );
                check(
                    (self.api.transfer)(output, destination, 1.0, self.stream, ptr::null_mut()),
                    "Copying RTX output into VFG history",
                )?;
            }
        }
        self.api
            .copy_texture(&mut self.buffers[1], &mut self.mapped[1], self.stream, true)?;
        unsafe {
            check(
                (self.cuda.synchronize)(self.stream),
                "Synchronizing RTX video output",
            )?;
        }
        if let Some((vfg, index, sequence)) = anchor {
            vfg.enhanced[index] = Some(sequence);
        }
        Ok(())
    }
}

impl Drop for VideoEffect {
    fn drop(&mut self) {
        self.api.release(
            &self.cuda,
            self.effect,
            self.stream,
            self.mapped.iter_mut().chain(&mut self.buffers),
        );
    }
}

pub fn find_sdk(explicit: Option<&Path>, discovered: Option<&Path>) -> Result<PathBuf> {
    let configured = explicit
        .map(Path::to_path_buf)
        .or_else(|| std::env::var_os("VICE_CAPTURE_NVIDIA_SDK").map(PathBuf::from))
        .or_else(|| discovered.map(Path::to_path_buf));
    if let Some(path) = configured {
        return Ok(path);
    }
    let executable = std::env::current_exe()?;
    let parent = executable
        .parent()
        .context("Executable directory is unavailable")?;
    let dir = parent.join("runtime").join("nvidia-vfg");
    ensure!(
        dir.is_dir(),
        "Restore runtime/nvidia-vfg from the VIce Capture release ZIP or set --sdk-dir"
    );
    Ok(dir)
}

unsafe fn symbol<T: Copy>(library: &Library, name: &[u8]) -> Result<T> {
    unsafe { library.get(name).map(|symbol| *symbol) }
        .with_context(|| format!("Loading {}", String::from_utf8_lossy(name)))
}

fn check(status: Status, action: &str) -> Result<()> {
    if status != 0 {
        bail!("{action} returned NVIDIA status {status}");
    }
    Ok(())
}
