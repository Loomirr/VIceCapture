use super::*;
mod offline;
pub use offline::Offline;

// The NVEnc wrapper registers the address of each CUDA device pointer.
#[repr(C)]
struct FramePair {
    input: Handle,
    time: i64,
    output: Handle,
    midpoint: i64,
}
type Operation = unsafe extern "system" fn(Handle) -> i32;

struct Session {
    handle: Handle,
    resources: Box<[Handle; 3]>,
    registered: bool,
    init: unsafe extern "system" fn(Handle, i32, i32, bool) -> i32,
    register: unsafe extern "system" fn(Handle, Handle, Handle, Handle) -> i32,
    process: unsafe extern "system" fn(Handle, *mut FramePair) -> i32,
    close: Operation,
    delete: unsafe extern "system" fn(Handle),
    _wrapper: Library,
    _runtime: Library,
}
impl Session {
    // The owner keeps the corresponding CUDA context current during creation,
    // processing and destruction, and keeps all three device allocations alive.
    fn new(sdk: Option<&Path>, w: u32, h: u32, nv12: bool, resources: [Handle; 3]) -> Result<Self> {
        let root = std::env::var_os("VICE_CAPTURE_FRUC_DIR")
            .map(PathBuf::from)
            .or_else(|| {
                std::env::current_exe()
                    .ok()?
                    .parent()
                    .map(|p| p.join("runtime/fruc"))
                    .filter(|p| p.is_dir())
            })
            .or_else(|| sdk?.parent().map(|p| p.join("fruc")))
            .context("NvOFFRUC is missing. Run Set up NvOFFRUC.ps1 from the app folder")?;
        let root = root.canonicalize().with_context(|| {
            format!(
                "Finding {}. Run Set up NvOFFRUC.ps1 from the app folder",
                root.display()
            )
        })?;
        let open = |name: &str| {
            unsafe {
                Library::load_with_flags(
                    root.join(name),
                    LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32,
                )
            }
            .with_context(|| {
                format!(
                    "Loading {name} from {}. Run Set up NvOFFRUC.ps1 from the app folder",
                    root.display()
                )
            })
        };
        let runtime = open("NvOFFRUC.dll")?;
        let wrapper = open("NVEncNVOFFRUC.dll")?;
        unsafe {
            let create: unsafe extern "system" fn(*mut Handle) -> i32 =
                symbol(&wrapper, b"NVEncNVOFFRUCCreate")?;
            let load: Operation = symbol(&wrapper, b"NVEncNVOFFRUCLoad")?;
            let mut s = Self {
                init: symbol(&wrapper, b"NVEncNVOFFRUCCreateFURCHandle")?,
                register: symbol(&wrapper, b"NVEncNVOFFRUCRegisterResource")?,
                process: symbol(&wrapper, b"NVEncNVOFFRUCProc")?,
                close: symbol(&wrapper, b"NVEncNVOFFRUCCloseFURCHandle")?,
                delete: symbol(&wrapper, b"NVEncNVOFFRUCDelete")?,
                handle: ptr::null_mut(),
                registered: false,
                resources: Box::new(resources),
                _wrapper: wrapper,
                _runtime: runtime,
            };
            check(create(&mut s.handle), "Creating NvOFFRUC session")?;
            check(load(s.handle), "Loading NVIDIA optical flow runtime")?;
            s.reset(w, h, nv12)?;
            Ok(s)
        }
    }
    fn reset(&mut self, w: u32, h: u32, nv12: bool) -> Result<()> {
        unsafe {
            if self.registered {
                check((self.close)(self.handle), "Closing FRUC history")?;
                self.registered = false;
            }
            check(
                (self.init)(self.handle, w as i32, h as i32, nv12),
                "Initializing NVIDIA FRUC",
            )?;
            let resources = self.resources.each_mut().map(|p| ptr::from_mut(p).cast());
            check(
                (self.register)(self.handle, resources[0], resources[1], resources[2]),
                "Registering FRUC surfaces",
            )?;
            self.registered = true;
        }
        Ok(())
    }
    fn submit(&mut self, index: usize, time: i64, midpoint: i64) -> Result<()> {
        let mut pair = FramePair {
            input: ptr::from_mut(&mut self.resources[index]).cast(),
            time,
            output: ptr::from_mut(&mut self.resources[2]).cast(),
            midpoint,
        };
        check(
            unsafe { (self.process)(self.handle, &mut pair) },
            "Generating NvOFFRUC picture",
        )
    }
}
impl Drop for Session {
    fn drop(&mut self) {
        unsafe {
            if !self.handle.is_null() {
                if self.registered {
                    (self.close)(self.handle);
                }
                (self.delete)(self.handle);
            }
        }
    }
}
pub struct Fruc {
    api: Api,
    cuda: Cuda,
    session: Option<Session>,
    mapped: [NvImage; 3],
    images: [NvImage; 3],
    textures: [ID3D11Texture2D; 3],
    mode: Mode,
    previous: Option<u64>,
}
impl Fruc {
    pub fn new(video: &Video, mode: Mode, sdk: &Path) -> Result<Box<Self>> {
        ensure!(video.vendor == 0x10de, "NvOFFRUC needs an NVIDIA adapter");
        let api = Api::load(sdk, "nvVFXVideoFrameGeneration.dll", None)?;
        let cuda = Cuda::new(video.luid)?;
        let _current = cuda.enter()?;
        let textures = video
            .textures()
            .context("Missing FRUC textures")?
            .map(Clone::clone);
        let mut f = Box::new(Self {
            api,
            cuda,
            textures,
            session: None,
            mode,
            previous: None,
            mapped: Default::default(),
            images: Default::default(),
        });
        for i in 0..3 {
            unsafe {
                check(
                    (f.api.allocate)(
                        &mut f.images[i],
                        mode.width,
                        mode.height,
                        RGBA,
                        U8,
                        INTERLEAVED,
                        CUDA_MEMORY,
                        1,
                    ),
                    "Allocating FRUC CUDA surface",
                )?;
                ensure!(
                    f.images[i].pitch == mode.width * 4,
                    "NvOFFRUC requires tightly packed RGBA"
                );
                check(
                    (f.api.init_texture)(&mut f.mapped[i], f.textures[i].as_raw()),
                    "Registering FRUC texture",
                )?;
            }
        }
        f.session = Some(Session::new(
            Some(sdk),
            mode.width,
            mode.height,
            false,
            f.images.each_ref().map(|i| i.pixels),
        )?);
        Ok(f)
    }
    fn submit(&mut self, idx: usize, time: i64, midpoint: i64) -> Result<()> {
        self.api.copy_texture(
            &mut self.images[idx],
            &mut self.mapped[idx],
            ptr::null_mut(),
            false,
        )?;
        self.session.as_mut().unwrap().submit(idx, time, midpoint)
    }
    pub fn generate(&mut self, previous: (usize, u64), current: (usize, u64)) -> Result<()> {
        let _ctx = self.cuda.enter()?;
        let start = previous.1 as i64 * 2;
        let end = current.1 as i64 * 2;
        if self.previous != Some(previous.1) {
            if self.previous.is_some_and(|last| last >= previous.1) {
                self.session
                    .as_mut()
                    .unwrap()
                    .reset(self.mode.width, self.mode.height, false)?;
            }
            self.submit(previous.0, start, start)?;
        }
        self.submit(current.0, end, (start + end) / 2)?;
        self.api.copy_texture(
            &mut self.images[2],
            &mut self.mapped[2],
            ptr::null_mut(),
            true,
        )?;
        check(
            unsafe { (self.cuda.synchronize)(ptr::null_mut()) },
            "Synchronizing FRUC output",
        )?;
        self.previous = Some(current.1);
        Ok(())
    }
}
impl Drop for Fruc {
    fn drop(&mut self) {
        if let Ok(_current) = self.cuda.enter() {
            drop(self.session.take());
        }
        self.api.release(
            &self.cuda,
            ptr::null_mut(),
            ptr::null_mut(),
            self.mapped.iter_mut().chain(&mut self.images),
        );
    }
}
