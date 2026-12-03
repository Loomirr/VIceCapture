use super::*;
use crate::replay::{AccessUnit, Shot, ThumbnailCompressor};
use std::sync::{
    Arc,
    mpsc::{Receiver, SyncSender, TryRecvError, TrySendError, sync_channel},
};
use std::time::{Duration, Instant};

unsafe extern "C" {
    fn vice_encoder_open(
        context: Handle,
        w: u32,
        h: u32,
        fps: u32,
        gop: u32,
        encoder: *mut Handle,
    ) -> i32;
    fn vice_hevc_open(context: Handle, w: u32, h: u32, fps: u32, encoder: *mut Handle) -> i32;
    fn vice_encoder_frame(
        encoder: Handle,
        nv12: *const u8,
        data: *mut *const u8,
        size: *mut u32,
    ) -> i32;
    fn vice_encoder_unlock(encoder: Handle) -> i32;
    fn vice_encoder_next_idr(encoder: Handle);
    fn vice_encoder_close(encoder: Handle);
}
struct Session(Handle);
impl Drop for Session {
    fn drop(&mut self) {
        unsafe { vice_encoder_close(self.0) }
    }
}

// Owned by one encoding thread. Drop the native session before popping and
// releasing the CUDA context. Export can repair a partial GOP independently.
pub(crate) struct H264Encoder {
    frame_bytes: usize,
    session: Session,
    _current: CurrentCuda,
    _cuda: Cuda,
}
impl H264Encoder {
    pub(crate) fn new(adapter: [u8; 8], w: u32, h: u32, fps: u32, gop: u32) -> Result<Self> {
        let cuda = Cuda::new(adapter)?;
        let current = cuda.enter()?;
        let mut session = Session(ptr::null_mut());
        check(
            unsafe { vice_encoder_open(cuda.context, w, h, fps, gop, &mut session.0) },
            "Opening NVIDIA H.264 encoder",
        )?;
        Ok(Self {
            frame_bytes: (w * h * 3 / 2) as usize,
            session,
            _current: current,
            _cuda: cuda,
        })
    }

    pub(crate) fn frame(&mut self, image: &[u8]) -> Result<Vec<u8>> {
        ensure!(
            image.len() == self.frame_bytes,
            "Unexpected NVENC picture size"
        );
        self.session.frame(image)
    }
    pub(crate) fn start_group(&mut self) {
        unsafe { vice_encoder_next_idr(self.session.0) }
    }
}

impl Session {
    fn frame(&self, image: &[u8]) -> Result<Vec<u8>> {
        let mut data = ptr::null();
        let mut len = 0;
        check(
            unsafe { vice_encoder_frame(self.0, image.as_ptr(), &mut data, &mut len) },
            "Encoding replay picture",
        )?;
        let bytes = unsafe { std::slice::from_raw_parts(data, len as usize) }.to_vec();
        check(
            unsafe { vice_encoder_unlock(self.0) },
            "Releasing encoded replay picture",
        )?;
        Ok(bytes)
    }
}

pub(crate) struct RecordingFrame {
    pub shot: Shot,
    pub p010: Option<Arc<[u8]>>,
}

pub struct Worker {
    input: SyncSender<RecordingFrame>,
    output: Receiver<Result<Shot>>,
    dropped: u64,
    encoded: u64,
}
impl Worker {
    pub fn new(luid: [u8; 8], w: u32, h: u32, fps: u32, memory_saver: bool) -> Self {
        let (input, frames) = sync_channel(3);
        let (tx, output) = sync_channel(4);
        std::thread::spawn(move || {
            if let Err(err) = encode(luid, w, h, fps, memory_saver, frames, &tx) {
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
    #[cfg(test)]
    pub fn poll(&mut self, image: Option<Shot>) -> Result<Option<Shot>> {
        self.poll_frame(image.map(|shot| RecordingFrame { shot, p010: None }))
    }
    pub(crate) fn poll_frame(&mut self, image: Option<RecordingFrame>) -> Result<Option<Shot>> {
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

// Review decodes the selected H.264 packet at full size. These smaller pictures
// are only used for immediate feedback while a full-resolution seek is pending.
const THUMBNAIL_INTERVAL: Duration = Duration::from_nanos(1_000_000_000 / 15);

#[derive(Default)]
struct SeekThumbnails {
    previous: Option<(Instant, Arc<[u8]>)>,
    compressor: ThumbnailCompressor,
}

impl SeekThumbnails {
    fn attach(&mut self, shot: &mut Shot) {
        let (w, h) = (shot.w, shot.h);
        let tw = (w.min(320) / 2 * 2).max(2);
        let th = ((u64::from(h) * u64::from(tw) / u64::from(w)) as u32 / 2 * 2).max(2);
        let reuse = self.previous.as_ref().filter(|(at, _)| {
            shot.time
                .checked_duration_since(*at)
                .is_some_and(|dt| dt < THUMBNAIL_INTERVAL)
        });
        let pixels = if let Some((_, pixels)) = reuse {
            Arc::clone(pixels)
        } else {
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
            let pixels = self.compressor.store(proxy, tw as usize, th as usize);
            self.previous = Some((shot.time, pixels.clone()));
            pixels
        };
        shot.w = tw;
        shot.h = th;
        shot.pixels = pixels;
    }
}

fn encode(
    luid: [u8; 8],
    w: u32,
    h: u32,
    fps: u32,
    memory_saver: bool,
    frames: Receiver<RecordingFrame>,
    out: &SyncSender<Result<Shot>>,
) -> Result<()> {
    let gop = if memory_saver { (fps / 2).max(1) } else { 1 };
    let mut encoder = H264Encoder::new(luid, w, h, fps, gop)?;
    eprintln!("NVENC H.264 · {w}×{h} at {fps} FPS");
    let mut thumbnails = SeekThumbnails::default();
    let mut previous = None;
    let mut hdr_encoder: Option<Session> = None;
    for (index, RecordingFrame { mut shot, p010 }) in frames.into_iter().enumerate() {
        ensure!(
            shot.nv12
                && shot.w == w
                && shot.h == h
                && shot.pixels.len() == (w * h * 3 / 2) as usize,
            "Invalid NVENC input"
        );
        let h264 = encoder.frame(&shot.pixels)?;
        let hdr_hevc = if let Some(pixels) = p010 {
            ensure!(
                pixels.len() == (w * h * 3) as usize,
                "Invalid P010 recording frame"
            );
            if hdr_encoder.is_none() {
                let mut hevc = Session(ptr::null_mut());
                check(
                    unsafe { vice_hevc_open(encoder._cuda.context, w, h, fps, &mut hevc.0) },
                    "Opening the 10-bit NVIDIA HEVC encoder",
                )?;
                eprintln!("NVENC HEVC Main10 · {w}×{h} at {fps} FPS · PQ BT.2020");
                hdr_encoder = Some(hevc);
            }
            Some(hdr_encoder.as_ref().unwrap().frame(&pixels)?)
        } else {
            None
        };
        thumbnails.attach(&mut shot);
        shot.encoded = Some(Arc::new(AccessUnit {
            width: w,
            height: h,
            h264,
            hdr_hevc,
            previous: if index.is_multiple_of(gop as usize) {
                None
            } else {
                previous.take()
            },
            adapter: luid,
        }));
        if memory_saver {
            previous = shot.encoded.clone();
        }
        if out.send(Ok(shot)).is_err() {
            break;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fast_rewind_shares_seek_pixels_but_keeps_each_recorded_frame() {
        let start = Instant::now();
        let mut thumbnails = SeekThumbnails::default();
        let mut history: Vec<Shot> = Vec::new();
        let mut unique = 0;
        let mut latest_seek = 0;
        for i in 0..90u8 {
            let time = start + Duration::from_secs_f64(f64::from(i) / 90.);
            let packet = Arc::new(AccessUnit {
                width: 640,
                height: 360,
                h264: vec![i],
                ..Default::default()
            });
            let mut shot = Shot {
                time,
                w: 640,
                h: 360,
                pixels: vec![i; 640 * 360 * 3 / 2].into(),
                nv12: true,
                encoded: Some(packet.clone()),
            };
            thumbnails.attach(&mut shot);
            assert_eq!(shot.time, time);
            assert!(Arc::ptr_eq(shot.encoded.as_ref().unwrap(), &packet));
            assert_eq!((shot.w, shot.h), (320, 180));
            if history.is_empty() || !Arc::ptr_eq(&shot.pixels, &history[latest_seek].pixels) {
                unique += 1;
                let uncompressed = Shot {
                    pixels: vec![i; 320 * 180 * 3 / 2].into(),
                    ..shot.clone()
                };
                assert_eq!(shot.bgrx(), uncompressed.bgrx());
                latest_seek = history.len();
            } else {
                assert!(time - history[latest_seek].time < THUMBNAIL_INTERVAL);
            }
            history.push(shot);
        }
        assert!(
            (14..=16).contains(&unique),
            "{unique} scrub pictures for 90 recorded frames"
        );
    }
}
