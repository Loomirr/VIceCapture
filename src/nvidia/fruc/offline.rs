use super::*;
type DevicePtr = u64;
struct Buffers {
    devices: [DevicePtr; 3],
    free: unsafe extern "system" fn(DevicePtr) -> i32,
}
impl Drop for Buffers {
    fn drop(&mut self) {
        for &p in &self.devices {
            if p != 0 {
                unsafe {
                    (self.free)(p);
                }
            }
        }
    }
}
struct Pass {
    // Release the FRUC registrations before the device memory.
    session: Session,
    memory: Buffers,
    upload: unsafe extern "system" fn(DevicePtr, *const u8, usize) -> i32,
    download: unsafe extern "system" fn(*mut u8, DevicePtr, usize) -> i32,
    length: usize,
    previous: Option<u32>,
}
impl Pass {
    fn new(cuda: &Cuda, sdk: Option<&Path>, w: u32, h: u32) -> Result<Self> {
        let length = w as usize * h as usize * 3 / 2;
        unsafe {
            let allocate: unsafe extern "system" fn(*mut DevicePtr, usize) -> i32 =
                symbol(&cuda._driver, b"cuMemAlloc_v2")?;
            let mut memory = Buffers {
                devices: [0; 3],
                free: symbol(&cuda._driver, b"cuMemFree_v2")?,
            };
            for p in &mut memory.devices {
                check(allocate(p, length), "Allocating slow-motion GPU surfaces")?;
            }
            let session = Session::new(sdk, w, h, true, memory.devices.map(|p| p as Handle))?;
            Ok(Self {
                session,
                memory,
                length,
                previous: None,
                upload: symbol(&cuda._driver, b"cuMemcpyHtoD_v2")?,
                download: symbol(&cuda._driver, b"cuMemcpyDtoH_v2")?,
            })
        }
    }
    fn midpoint(&mut self, left: &[u8], right: &[u8], index: u32) -> Result<Vec<u8>> {
        ensure!(
            left.len() == self.length && right.len() == self.length,
            "Unexpected replay surface dimensions"
        );
        let first = index as usize % 2;
        let time = i64::from(index) * 2;
        unsafe {
            if self.previous != Some(index) {
                check(
                    (self.upload)(self.memory.devices[first], left.as_ptr(), self.length),
                    "Uploading first replay frame",
                )?;
                self.session.submit(first, time, time)?;
            }
            check(
                (self.upload)(self.memory.devices[1 - first], right.as_ptr(), self.length),
                "Uploading next replay frame",
            )?;
            self.session.submit(1 - first, time + 2, time + 1)?;
            let mut output = vec![0; self.length];
            check(
                (self.download)(output.as_mut_ptr(), self.memory.devices[2], self.length),
                "Reading interpolated replay frame",
            )?;
            self.previous = Some(index + 1);
            Ok(output)
        }
    }
}
// The export worker owns its CUDA context selection until both passes are destroyed.
pub struct Offline {
    half: Pass,
    quarters: Option<Pass>,
    _current: CurrentCuda,
    _cuda: Cuda,
}
impl Offline {
    pub fn new(luid: [u8; 8], sdk: Option<&Path>, w: u32, h: u32, quarters: bool) -> Result<Self> {
        let cuda = Cuda::new(luid)?;
        let current = cuda.enter()?;
        let half = Pass::new(&cuda, sdk, w, h)?;
        let quarters = quarters.then(|| Pass::new(&cuda, sdk, w, h)).transpose()?;
        Ok(Self {
            half,
            quarters,
            _current: current,
            _cuda: cuda,
        })
    }
    pub fn between(&mut self, left: &[u8], right: &[u8], index: u32) -> Result<Vec<Vec<u8>>> {
        let middle = self.half.midpoint(left, right, index)?;
        if let Some(pass) = &mut self.quarters {
            let first = pass.midpoint(left, &middle, index * 2)?;
            let last = pass.midpoint(&middle, right, index * 2 + 1)?;
            Ok(vec![first, middle, last])
        } else {
            Ok(vec![middle])
        }
    }
}
