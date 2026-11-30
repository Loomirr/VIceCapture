use super::*;

// rigaya's NVEncNVOFFRUC C wrapper takes the address of each CUDA device pointer.
#[repr(C)]
struct FramePair {
    input: Handle,
    time: i64,
    output: Handle,
    midpoint: i64,
}
type Operation = unsafe extern "system" fn(Handle) -> i32;

pub struct Fruc {
    api: Api,
    cuda: Cuda,
    _wrapper: Library,
    _runtime: Library,
    init: unsafe extern "system" fn(Handle, i32, i32, bool) -> i32,
    register: unsafe extern "system" fn(Handle, Handle, Handle, Handle) -> i32,
    process: unsafe extern "system" fn(Handle, *mut FramePair) -> i32,
    close: Operation,
    delete: unsafe extern "system" fn(Handle),
    handle: Handle,
    registered: bool,
    mapped: [NvImage; 3],
    images: [NvImage; 3],
    _textures: [ID3D11Texture2D; 3],
    mode: Mode,
    previous: Option<u64>,
}
impl Fruc {
    pub fn new(video: &Video, mode: Mode, sdk: &Path) -> Result<Box<Self>> {
        ensure!(video.vendor == 0x10de, "NvOFFRUC needs an NVIDIA adapter");
        let dir = std::env::var_os("VICE_CAPTURE_FRUC_DIR")
            .map(PathBuf::from)
            .or_else(|| {
                std::env::current_exe()
                    .ok()?
                    .parent()
                    .map(|p| p.join("runtime/fruc"))
                    .filter(|p| p.is_dir())
            })
            .unwrap_or_else(|| sdk.parent().unwrap_or(sdk).join("fruc"));
        let open = |name: &str| {
            unsafe {
                Library::load_with_flags(
                    dir.join(name),
                    LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32,
                )
            }
            .with_context(|| {
                format!(
                    "Loading {name} from {}. Place the x64 NVEnc FRUC runtime in runtime/fruc",
                    dir.display()
                )
            })
        };
        let runtime = open("NvOFFRUC.dll")?;
        let wrapper = open("NVEncNVOFFRUC.dll")?;
        let api = Api::load(sdk, "nvVFXVideoFrameGeneration.dll", None)?;
        let cuda = Cuda::new(video.luid)?;
        let _ctx = cuda.enter()?;
        let textures = video
            .textures()
            .context("Missing FRUC textures")?
            .map(Clone::clone);
        unsafe {
            let create: unsafe extern "system" fn(*mut Handle) -> i32 =
                symbol(&wrapper, b"NVEncNVOFFRUCCreate")?;
            let load: Operation = symbol(&wrapper, b"NVEncNVOFFRUCLoad")?;
            let mut f = Box::new(Self {
                init: symbol(&wrapper, b"NVEncNVOFFRUCCreateFURCHandle")?,
                register: symbol(&wrapper, b"NVEncNVOFFRUCRegisterResource")?,
                process: symbol(&wrapper, b"NVEncNVOFFRUCProc")?,
                close: symbol(&wrapper, b"NVEncNVOFFRUCCloseFURCHandle")?,
                delete: symbol(&wrapper, b"NVEncNVOFFRUCDelete")?,
                _wrapper: wrapper,
                _runtime: runtime,
                api,
                cuda,
                handle: ptr::null_mut(),
                registered: false,
                mapped: Default::default(),
                images: Default::default(),
                _textures: textures,
                mode,
                previous: None,
            });
            check(create(&mut f.handle), "Creating FRUC wrapper")?;
            check(load(f.handle), "Loading NVIDIA optical flow runtime")?;
            for i in 0..3 {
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
                    (f.api.init_texture)(&mut f.mapped[i], f._textures[i].as_raw()),
                    "Registering FRUC texture",
                )?;
            }
            f.restart()?;
            Ok(f)
        }
    }
    fn restart(&mut self) -> Result<()> {
        unsafe {
            if self.registered {
                check((self.close)(self.handle), "Closing FRUC history")?;
                self.registered = false;
            }
            check(
                (self.init)(
                    self.handle,
                    self.mode.width as i32,
                    self.mode.height as i32,
                    false,
                ),
                "Initializing NVIDIA FRUC",
            )?;
            let ptrs = self
                .images
                .each_mut()
                .map(|i| ptr::from_mut(&mut i.pixels).cast());
            check(
                (self.register)(self.handle, ptrs[0], ptrs[1], ptrs[2]),
                "Registering CUDA surfaces with FRUC",
            )?;
            self.registered = true;
            self.previous = None;
            Ok(())
        }
    }
    fn submit(&mut self, idx: usize, time: i64, midpoint: i64) -> Result<()> {
        self.api.copy_texture(
            &mut self.images[idx],
            &mut self.mapped[idx],
            ptr::null_mut(),
            false,
        )?;
        unsafe {
            let mut pair = FramePair {
                input: ptr::from_mut(&mut self.images[idx].pixels).cast(),
                time,
                output: ptr::from_mut(&mut self.images[2].pixels).cast(),
                midpoint,
            };
            check(
                (self.process)(self.handle, &mut pair),
                "Interpolating with NVIDIA optical flow",
            )
        }
    }
    pub fn generate(&mut self, previous: (usize, u64), current: (usize, u64)) -> Result<()> {
        let _ctx = self.cuda.enter()?;
        let start = previous.1 as i64 * 2;
        let end = current.1 as i64 * 2;
        if self.previous != Some(previous.1) {
            if self.previous.is_some_and(|last| last >= previous.1) {
                self.restart()?;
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
        if let Ok(_ctx) = self.cuda.enter() {
            unsafe {
                if !self.handle.is_null() {
                    if self.registered {
                        (self.close)(self.handle);
                    }
                    (self.delete)(self.handle);
                }
            }
        }
        self.api.release(
            &self.cuda,
            ptr::null_mut(),
            ptr::null_mut(),
            self.mapped.iter_mut().chain(&mut self.images),
        );
    }
}
