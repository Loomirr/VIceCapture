use super::Shot;
use std::{
    collections::VecDeque,
    sync::{
        Arc,
        mpsc::{Receiver, SyncSender, sync_channel},
    },
    time::Instant,
};
use windows::Win32::Storage::Compression::*;

// Both NV12 history and seek thumbnails use the same independently decodable layout.
// NVENC packets and the pixels submitted to the encoder are unaffected.
pub(crate) struct ThumbnailCompressor {
    handle: COMPRESSOR_HANDLE,
    scratch: Vec<u8>,
}

impl Default for ThumbnailCompressor {
    fn default() -> Self {
        let mut handle = COMPRESSOR_HANDLE::default();
        unsafe {
            let _ = CreateCompressor(COMPRESS_ALGORITHM_XPRESS_HUFF, None, &mut handle);
        }
        Self {
            handle,
            scratch: Vec::new(),
        }
    }
}

impl Drop for ThumbnailCompressor {
    fn drop(&mut self) {
        if !self.handle.is_invalid() {
            unsafe {
                let _ = CloseCompressor(self.handle);
            }
        }
    }
}

impl ThumbnailCompressor {
    pub fn store(&mut self, mut nv12: Vec<u8>, width: usize, height: usize) -> Arc<[u8]> {
        if self.handle.is_invalid() {
            return nv12.into();
        }
        differences(&mut nv12, width, height, false);
        if let Some(packed) = self.pack_differences(&nv12, nv12.len() - 1) {
            return packed;
        }
        differences(&mut nv12, width, height, true);
        nv12.into()
    }

    fn pack_differences(&mut self, nv12: &[u8], max_bytes: usize) -> Option<Arc<[u8]>> {
        // A buffer shorter than the original doubles as a lossless raw fallback
        // for high-entropy pictures. No tag or extra allocation is needed.
        self.scratch.resize(max_bytes, 0);
        let mut written = 0;
        let result = unsafe {
            Compress(
                self.handle,
                Some(nv12.as_ptr().cast()),
                nv12.len(),
                Some(self.scratch.as_mut_ptr().cast()),
                self.scratch.len(),
                &mut written,
            )
        };
        result.ok().map(|()| Arc::from(&self.scratch[..written]))
    }
}

struct HistoryResult {
    original: Arc<Shot>,
    packed: Option<Arc<[u8]>>,
}

pub(super) struct HistoryCompressor {
    input: SyncSender<Arc<Shot>>,
    output: Receiver<HistoryResult>,
    through: Option<Instant>,
    busy: bool,
    misses: u8,
}

impl HistoryCompressor {
    pub(super) fn new() -> Self {
        let (input, jobs) = sync_channel::<Arc<Shot>>(1);
        let (results, output) = sync_channel(1);
        // Disconnecting either channel releases the worker after its current picture.
        // The render thread never waits for compression, including on a profile switch.
        let _ = std::thread::Builder::new()
            .name("rewind-nv12-compression".into())
            .spawn(move || {
                use windows::Win32::System::Threading::{
                    GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL,
                };
                unsafe {
                    let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
                }
                let mut codec = ThumbnailCompressor::default();
                if codec.handle.is_invalid() {
                    return;
                }
                let mut work = Vec::new();
                while let Ok(shot) = jobs.recv() {
                    work.clear();
                    work.extend_from_slice(&shot.pixels);
                    differences(&mut work, shot.w as usize, shot.h as usize, false);
                    let packed =
                        codec.pack_differences(&work, work.len() - (work.len() / 32).max(1));
                    if results
                        .send(HistoryResult {
                            original: shot,
                            packed,
                        })
                        .is_err()
                    {
                        break;
                    }
                }
            });
        Self {
            input,
            output,
            through: None,
            busy: false,
            misses: 0,
        }
    }

    pub(super) fn advance(&mut self, frames: &mut VecDeque<Arc<Shot>>) {
        if self.busy {
            let Ok(HistoryResult {
                original: source,
                packed,
            }) = self.output.try_recv()
            else {
                return;
            };
            self.busy = false;
            if let Some(packed) = packed {
                self.misses = 0;
                // Earlier frames in a static run can expire while their shared copy is
                // compressed. Only replace still-retained instances of that same allocation.
                let start = frames.partition_point(|f| f.time < source.time);
                for f in frames
                    .range_mut(start..)
                    .take_while(|f| Arc::ptr_eq(&f.pixels, &source.pixels))
                {
                    Arc::make_mut(f).pixels = packed.clone();
                }
            } else {
                self.misses = self.misses.saturating_add(1);
                if self.misses >= 3 {
                    // Grain/noise that does not shrink gets one probe per half-second.
                    self.through = Some(
                        self.through.unwrap_or(source.time) + std::time::Duration::from_millis(500),
                    );
                }
            }
        }
        let Some(latest) = frames.back() else {
            return;
        };
        let start = self
            .through
            .map_or(0, |t| frames.partition_point(|f| f.time <= t));
        let Some(frame) = frames.get(start) else {
            return;
        };
        // Keep the newest run raw so exact repeat detection remains cheap.
        if Arc::ptr_eq(&frame.pixels, &latest.pixels) {
            return;
        }
        let count = frames
            .range(start..)
            .take_while(|f| Arc::ptr_eq(&f.pixels, &frame.pixels))
            .count();
        self.through = Some(frames[start + count - 1].time);
        if frame.nv12
            && frame.encoded.is_none()
            && frame.w >= 2
            && frame.h >= 2
            && frame.w.is_multiple_of(2)
            && frame.h.is_multiple_of(2)
            && frame.pixels.len() == frame.w as usize * frame.h as usize * 3 / 2
        {
            self.busy = self.input.try_send(frame.clone()).is_ok();
        }
    }
}

pub(super) fn restore(stored: &[u8], width: usize, height: usize) -> Option<Vec<u8>> {
    let mut handle = DECOMPRESSOR_HANDLE::default();
    unsafe { CreateDecompressor(COMPRESS_ALGORITHM_XPRESS_HUFF, None, &mut handle) }.ok()?;
    let mut raw = vec![0; width * height * 3 / 2];
    let mut written = 0;
    let result = unsafe {
        let result = Decompress(
            handle,
            Some(stored.as_ptr().cast()),
            stored.len(),
            Some(raw.as_mut_ptr().cast()),
            raw.len(),
            Some(&mut written),
        );
        let _ = CloseDecompressor(handle);
        result
    };
    if result.is_err() || written != raw.len() {
        return None;
    }
    differences(&mut raw, width, height, true);
    Some(raw)
}

fn differences(nv12: &mut [u8], width: usize, height: usize, restore: bool) {
    for (y, row) in nv12.chunks_exact_mut(width).enumerate() {
        let step = if y < height { 1 } else { 2 }; // UV is interleaved.
        if restore {
            for x in step..width {
                row[x] = row[x].wrapping_add(row[x - step]);
            }
        } else {
            for x in (step..width).rev() {
                row[x] = row[x].wrapping_sub(row[x - step]);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn noisy_history_backs_off_and_recovers_on_compressible_motion() {
        use std::time::Duration;
        let mut frames = VecDeque::new();
        let mut worker = HistoryCompressor::new();
        let start = Instant::now();
        let mut seed = 23u32;
        let size = 128 * 72 * 3 / 2;
        for i in 0..10 {
            let pixels: Vec<_> = (0..size)
                .map(|_| {
                    if i < 3 {
                        seed ^= seed << 13;
                        seed ^= seed >> 17;
                        seed ^= seed << 5;
                        seed as u8
                    } else {
                        32 + i as u8
                    }
                })
                .collect();
            frames.push_back(Arc::new(Shot {
                time: start + Duration::from_millis(i * 100),
                w: 128,
                h: 72,
                nv12: true,
                encoded: None,
                pixels: pixels.into(),
            }));
        }
        let deadline = Instant::now() + Duration::from_secs(4);
        // Three misses at 0/100/200 ms skip through 700 ms; the 800 ms probe succeeds.
        while frames[8].pixels.len() == size {
            assert!(Instant::now() < deadline);
            worker.advance(&mut frames);
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(worker.misses, 0);
        assert!(frames.iter().take(8).all(|s| s.pixels.len() == size));
        assert_eq!(&*frames[8].nv12_pixels().unwrap(), &vec![40u8; size]);
    }

    #[test]
    fn hd_history_compression_cost_and_lossless_round_trip() {
        let (w, h) = (1280, 720);
        let size = w * h * 3 / 2;
        let mut codec = ThumbnailCompressor::default();
        let mut bytes = 0;
        let mut elapsed = std::time::Duration::ZERO;
        let mut noise = 17u32;
        for shift in 0..12 {
            let raw: Vec<_> = (0..size)
                .map(|i| {
                    noise ^= noise << 13;
                    noise ^= noise >> 17;
                    noise ^= noise << 5;
                    let (x, y) = (i % w, i / w);
                    let tile = (x + shift) / 38 + y / 27;
                    (tile * 31 + y / 3 + (noise as usize & 15)) as u8
                })
                .collect();
            let clock = Instant::now();
            let mut input = raw.clone();
            differences(&mut input, w, h, false);
            let packed = codec.pack_differences(&input, size - size / 32).unwrap();
            elapsed += clock.elapsed();
            bytes += packed.len();
            assert_eq!(restore(&packed, w, h).unwrap(), raw);
        }
        println!(
            "720p NV12 synthetic motion with grain: {bytes} retained / {} raw bytes; {:.2} ms average compression",
            size * 12,
            elapsed.as_secs_f64() * 1000. / 12.
        );
    }

    #[test]
    fn independent_thumbnails_restore_every_byte_and_keep_noise_raw() {
        let (w, h) = (320, 180);
        let mut codec = ThumbnailCompressor::default();
        let mut seed = 115u32;
        let noise: Vec<u8> = (0..w * h * 3 / 2)
            .map(|_| {
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                seed as u8
            })
            .collect();
        let mut packed = Vec::new();
        for picture in 0..450 {
            let raw: Vec<u8> = (0..noise.len())
                .map(|i| {
                    let (x, y) = (i % w, i / w);
                    let tile = ((x + picture) / 22 + y / 17) * 35;
                    (tile + y + usize::from(noise[(i + picture) % noise.len()] >> 4)) as u8
                })
                .collect();
            let stored = codec.store(raw.clone(), w, h);
            assert!(stored.len() < raw.len());
            assert_eq!(restore(&stored, w, h).unwrap(), raw);
            packed.push(stored);
        }
        let retained: usize = packed.iter().map(|p| p.len()).sum();
        let raw = 450 * noise.len();
        println!("30 s of moving NVENC seek previews: {retained} retained vs {raw} raw bytes");
        assert!(retained < raw * 3 / 4);
        assert_eq!(&*codec.store(noise.clone(), w, h), noise.as_slice());
    }
}
