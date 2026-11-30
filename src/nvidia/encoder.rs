use super::*;
use crate::replay::{AccessUnit, Shot};
use std::sync::{
    Arc,
    mpsc::{Receiver, SyncSender, TryRecvError, TrySendError, sync_channel},
};

unsafe extern "C" {
    fn vice_encoder_open(context: Handle, w: u32, h: u32, fps: u32, encoder: *mut Handle) -> i32;
    fn vice_encoder_frame(
        encoder: Handle,
        nv12: *const u8,
        data: *mut *const u8,
        size: *mut u32,
    ) -> i32;
    fn vice_encoder_unlock(encoder: Handle) -> i32;
    fn vice_encoder_close(encoder: Handle);
}
struct Session(Handle);
impl Drop for Session {
    fn drop(&mut self) {
        unsafe { vice_encoder_close(self.0) }
    }
}

pub struct Worker {
    input: SyncSender<Shot>,
    output: Receiver<Result<Shot>>,
    dropped: u64,
    encoded: u64,
}
impl Worker {
    pub fn new(luid: [u8; 8], w: u32, h: u32, fps: u32) -> Self {
        let (input, frames) = sync_channel(3);
        let (tx, output) = sync_channel(4);
        std::thread::spawn(move || {
            if let Err(err) = encode(luid, w, h, fps, frames, &tx) {
                let _ = tx.send(Err(err));
            }
        });
        Self {
            input,
            output,
            dropped: 0,
            encoded: 0,
        }
    }
    pub fn poll(&mut self, image: Option<Shot>) -> Result<Option<Shot>> {
        if let Some(shot) = image
            && let Err(TrySendError::Full(_)) = self.input.try_send(shot)
        {
            self.dropped += 1;
        }
        match self.output.try_recv() {
            Ok(result) => result.map(|shot| {
                self.encoded += 1;
                Some(shot)
            }),
            Err(TryRecvError::Empty) => Ok(None),
            Err(TryRecvError::Disconnected) => bail!("NVENC replay worker stopped"),
        }
    }
}
impl Drop for Worker {
    fn drop(&mut self) {
        eprintln!(
            "NVENC replay · {} encoded · {} queue drops",
            self.encoded, self.dropped
        );
    }
}
fn encode(
    luid: [u8; 8],
    w: u32,
    h: u32,
    fps: u32,
    frames: Receiver<Shot>,
    out: &SyncSender<Result<Shot>>,
) -> Result<()> {
    let cuda = Cuda::new(luid)?;
    let _ctx = cuda.enter()?;
    let mut encoder = Session(ptr::null_mut());
    check(
        unsafe { vice_encoder_open(cuda.context, w, h, fps, &mut encoder.0) },
        "Opening NVIDIA H.264 encoder",
    )?;
    eprintln!("NVENC H.264 · {w}×{h} at {fps} FPS");
    for mut shot in frames {
        ensure!(
            shot.nv12
                && shot.w == w
                && shot.h == h
                && shot.pixels.len() == (w * h * 3 / 2) as usize,
            "Invalid NVENC input"
        );
        let mut data = ptr::null();
        let mut len = 0;
        check(
            unsafe { vice_encoder_frame(encoder.0, shot.pixels.as_ptr(), &mut data, &mut len) },
            "Encoding replay picture",
        )?;
        let h264 = unsafe { std::slice::from_raw_parts(data, len as usize) }.to_vec();
        check(
            unsafe { vice_encoder_unlock(encoder.0) },
            "Releasing encoded replay picture",
        )?;
        // Keep a small seek proxy so that scrubbing never starts a second decoder on the live GPU.
        let tw = (w.min(320) / 2 * 2).max(2);
        let th = ((u64::from(h) * u64::from(tw) / u64::from(w)) as u32 / 2 * 2).max(2);
        let mut proxy = Vec::with_capacity((tw * th * 3 / 2) as usize);
        for y in 0..th {
            let row = (y * h / th * w) as usize;
            for x in 0..tw {
                proxy.push(shot.pixels[row + (x * w / tw) as usize]);
            }
        }
        for y in 0..th / 2 {
            let row = (w * h + (y * h / th) * w) as usize;
            for x in 0..tw / 2 {
                let index = row + (x * w / tw * 2) as usize;
                proxy.extend_from_slice(&shot.pixels[index..index + 2]);
            }
        }
        shot.encoded = Some(Arc::new(AccessUnit {
            width: w,
            height: h,
            h264,
        }));
        shot.w = tw;
        shot.h = th;
        shot.pixels = proxy.into();
        if out.send(Ok(shot)).is_err() {
            break;
        }
    }
    Ok(())
}
