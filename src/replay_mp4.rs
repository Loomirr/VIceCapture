use super::{Shot, SlowMotion, Snapshot, Track};
#[path = "replay_h264.rs"]
mod h264;
#[cfg(test)]
#[path = "replay_media_tests.rs"]
pub(crate) mod media_tests;
#[path = "replay_tracks.rs"]
mod tracks;
use anyhow::{Context, Result};
use std::sync::{Arc, atomic::Ordering};
use std::{path::Path, time::Duration};
use windows::{
    Win32::Media::MediaFoundation::*,
    core::{GUID, HSTRING},
};
fn video_type(subtype: GUID, w: u32, h: u32, fps: u32) -> Result<IMFMediaType> {
    unsafe {
        let t = MFCreateMediaType()?;
        t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        t.SetGUID(&MF_MT_SUBTYPE, &subtype)?;
        t.SetUINT64(&MF_MT_FRAME_SIZE, ((w as u64) << 32) | h as u64)?;
        t.SetUINT64(&MF_MT_FRAME_RATE, (u64::from(fps) << 32) | 1)?;
        t.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, (1u64 << 32) | 1)?;
        t.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
        t.SetUINT32(&MF_MT_YUV_MATRIX, MFVideoTransferMatrix_BT709.0 as u32)?;
        t.SetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE, MFNominalRange_16_235.0 as u32)?;
        if subtype == MFVideoFormat_HEVC {
            t.SetUINT32(&MF_MT_YUV_MATRIX, MFVideoTransferMatrix_BT2020_10.0 as u32)?;
            t.SetUINT32(&MF_MT_VIDEO_PRIMARIES, MFVideoPrimaries_BT2020.0 as u32)?;
            t.SetUINT32(&MF_MT_TRANSFER_FUNCTION, MFVideoTransFunc_2084.0 as u32)?;
            t.SetUINT32(
                &MF_MT_MPEG2_PROFILE,
                eAVEncH265VProfile_Main_420_10.0 as u32,
            )?;
            t.SetUINT32(&MF_MT_AVG_BITRATE, 400_000 * fps)?;
        }
        if subtype == MFVideoFormat_H264 {
            t.SetUINT32(
                &MF_MT_AVG_BITRATE,
                if fps >= 30 { 5_000_000 } else { 1_800_000 },
            )?;
        }
        Ok(t)
    }
}
fn audio_type(subtype: GUID) -> Result<IMFMediaType> {
    unsafe {
        let t = MFCreateMediaType()?;
        t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
        t.SetGUID(&MF_MT_SUBTYPE, &subtype)?;
        t.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, 2)?;
        t.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, 48000)?;
        t.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
        t.SetUINT32(
            &MF_MT_AUDIO_AVG_BYTES_PER_SECOND,
            if subtype == MFAudioFormat_AAC {
                16000
            } else {
                192000
            },
        )?;
        if subtype == MFAudioFormat_PCM {
            t.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, 4)?;
        }
        Ok(t)
    }
}
fn sample(data: &[u8], time: i64, duration: i64) -> Result<IMFSample> {
    unsafe {
        let buffer = MFCreateMemoryBuffer(data.len() as u32)?;
        let mut ptr = std::ptr::null_mut();
        buffer.Lock(&mut ptr, None, None)?;
        std::ptr::copy_nonoverlapping(data.as_ptr(), ptr, data.len());
        buffer.Unlock()?;
        buffer.SetCurrentLength(data.len() as u32)?;
        let sample = MFCreateSample()?;
        sample.AddBuffer(&buffer)?;
        sample.SetSampleTime(time)?;
        sample.SetSampleDuration(duration)?;
        Ok(sample)
    }
}
// The replay window uses bottom-up BGRX. Pad an odd edge by repeating the last texel.
fn nv12(f: &Shot, w: usize, h: usize, data: &mut [u8]) {
    let (luma, chroma) = data.split_at_mut(w * h);
    let channels = f.pixels.len() / (f.w as usize * f.h as usize);
    for y in (0..h).step_by(2) {
        for x in (0..w).step_by(2) {
            let mut u = 0;
            let mut v = 0;
            for dy in 0..2 {
                let row = (f.h as usize - 1 - (y + dy).min(f.h as usize - 1)) * f.w as usize;
                for dx in 0..2 {
                    let i = (row + (x + dx).min(f.w as usize - 1)) * channels;
                    let (b, g, r) = (
                        f.pixels[i] as i32,
                        f.pixels[i + 1] as i32,
                        f.pixels[i + 2] as i32,
                    );
                    luma[(y + dy) * w + x + dx] =
                        (16 + ((47 * r + 157 * g + 16 * b + 128) >> 8)) as u8;
                    u += -26 * r - 87 * g + 113 * b;
                    v += 112 * r - 102 * g - 10 * b;
                }
            }
            let i = (y / 2) * w + x;
            chroma[i] = (128 + ((u + 512) >> 10)).clamp(16, 240) as u8;
            chroma[i + 1] = (128 + ((v + 512) >> 10)).clamp(16, 240) as u8;
        }
    }
}
pub(super) fn save(s: &Snapshot, path: &Path, slow: Option<&SlowMotion>, hdr: bool) -> Result<()> {
    let _com = crate::platform::Com::init()?;
    let _mf = crate::capture::Foundation::start()?;
    let first = &s.frames[0];
    let coded = first.encoded.as_ref();
    let (w, h) = coded.map_or(((first.w + 1) & !1, (first.h + 1) & !1), |p| {
        (p.width, p.height)
    });
    let count = (s.end.duration_since(s.start).as_secs_f64() * s.fps as f64)
        .round()
        .max(1.) as u32;
    let keep_encoded = coded.is_some() && slow.is_none();
    let sample_at = |frame: u32| ((u64::from(frame) * 48000) / u64::from(s.fps)) as u32;
    let factor = slow.map_or(1, |job| job.speed.divisor());
    let samples = (u64::from(count) * 48000).div_ceil(u64::from(s.fps)) as usize;
    let game = s.audio(Track::Game, s.start, samples);
    let mic = s.audio(Track::Mic, s.start, samples);
    let separate = game.is_some() && mic.is_some();
    let audio = game.as_ref().or(mic.as_ref());
    let sidecar = tracks::Sidecar::new(path);
    unsafe {
        let mut attr = None;
        MFCreateAttributes(&mut attr, 2)?;
        let attr = attr.unwrap();
        attr.SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, 0)?;
        attr.SetUINT32(&MF_SINK_WRITER_DISABLE_THROTTLING, 1)?;
        let writer = MFCreateSinkWriterFromURL(&HSTRING::from(path.as_os_str()), None, &attr)?;
        let codec = if hdr {
            MFVideoFormat_HEVC
        } else {
            MFVideoFormat_H264
        };
        let output_type = video_type(codec, w, h, s.fps)?;
        if slow.is_some() {
            output_type.SetUINT32(
                &MF_MT_AVG_BITRATE,
                (w * h * s.fps / 8).clamp(2_000_000, 20_000_000),
            )?;
        }
        let video = writer.AddStream(&output_type)?;
        writer
            .SetInputMediaType(
                video,
                &video_type(
                    if keep_encoded {
                        codec
                    } else {
                        MFVideoFormat_NV12
                    },
                    w,
                    h,
                    s.fps,
                )?,
                None,
            )
            .context("Connecting the MP4 video stream")?;
        let add_audio = |writer: &IMFSinkWriter| -> Result<u32> {
            let stream = writer.AddStream(&audio_type(MFAudioFormat_AAC)?)?;
            writer
                .SetInputMediaType(stream, &audio_type(MFAudioFormat_PCM)?, None)
                .context("Opening Windows AAC encoder")?;
            Ok(stream)
        };
        let sound = audio.map(|_| add_audio(&writer)).transpose()?;
        let mic_writer = if separate {
            let sink =
                MFCreateSinkWriterFromURL(&HSTRING::from(sidecar.path.as_os_str()), None, &attr)?;
            let stream = add_audio(&sink)?;
            sink.BeginWriting()?;
            Some((sink, stream))
        } else {
            None
        };
        writer.BeginWriting()?;
        let mut input = vec![0; (w * h * 3 / 2) as usize];
        let mut out_index = 0u32;
        let mut emit = |bytes: &[u8], key: bool| -> Result<()> {
            let stamp = |i: u32| i64::from(i) * 10_000_000 / i64::from(s.fps);
            let t = stamp(out_index);
            let d = stamp(out_index + 1) - t;
            let picture = sample(bytes, t, d)?;
            if key {
                picture.SetUINT32(&MFSampleExtension_CleanPoint, 1)?;
            }
            writer.WriteSample(video, &picture)?;
            let start = sample_at(out_index);
            let per = sample_at(out_index + 1) - start;
            if let (Some((sink, stream)), Some(a)) = (&mic_writer, &mic) {
                sink.WriteSample(*stream, &sample(&audio_chunk(a, start, per, factor), t, d)?)?;
            }
            if let (Some(stream), Some(a)) = (sound, audio) {
                let packet = audio_chunk(a, start, per, factor);
                writer.WriteSample(stream, &sample(&packet, t, d)?)?;
            }
            out_index += 1;
            Ok(())
        };
        let source_at = |i: u32| {
            let at = s.start + Duration::from_secs_f64(f64::from(i) / f64::from(s.fps));
            let k = s.frames.partition_point(|f| f.time <= at).saturating_sub(1);
            if (slow.is_some() || s.fps == 90)
                && let Some(next) = s.frames.get(k + 1)
                && next.time.saturating_duration_since(at)
                    < at.saturating_duration_since(s.frames[k].time)
            {
                next
            } else {
                &s.frames[k]
            }
        };
        if hdr {
            for i in 0..count {
                let packet = source_at(i)
                    .encoded
                    .as_ref()
                    .and_then(|p| p.hdr_hevc.as_deref())
                    .context("Missing ten-bit HEVC sample in HDR clip")?;
                emit(packet, true)?;
            }
        } else if let Some(job) = slow {
            let mut flow = crate::nvidia::fruc::Offline::new(
                job.adapter,
                job.sdk.as_deref(),
                w,
                h,
                factor == 4,
            )?;
            let mut decoder = None;
            let mut get_pixels = |shot: &Shot| -> Result<Arc<[u8]>> {
                if let Some(packet) = &shot.encoded {
                    if decoder.is_none() {
                        decoder = Some(H264Decoder::new(w, h)?);
                    }
                    return Ok(decoder.as_ref().unwrap().read(shot, packet)?.pixels);
                }
                if shot.nv12 {
                    return Ok(match shot.nv12_pixels()? {
                        std::borrow::Cow::Borrowed(_) => shot.pixels.clone(),
                        std::borrow::Cow::Owned(raw) => raw.into(),
                    });
                }
                nv12(shot, w as usize, h as usize, &mut input);
                Ok(Arc::from(input.as_slice()))
            };
            let mut anchor = source_at(0);
            let mut left = get_pixels(anchor)?;
            for i in 0..count {
                anyhow::ensure!(
                    !job.progress.canceled.load(Ordering::Relaxed),
                    "Slow-motion export canceled"
                );
                let next = source_at((i + 1).min(count - 1));
                let right = if Arc::ptr_eq(anchor, next) {
                    left.clone()
                } else {
                    get_pixels(next)?
                };
                emit(&left, false)?;
                if Arc::ptr_eq(&left, &right) || left == right || hard_cut(&left, &right, w, h) {
                    for _ in 1..factor {
                        emit(&left, false)?;
                    }
                } else {
                    for picture in flow.between(&left, &right, i)? {
                        emit(&picture, false)?;
                    }
                }
                left = right;
                anchor = next;
                job.progress
                    .percent
                    .store((i + 1) * 99 / count, Ordering::Relaxed);
            }
        } else {
            let mut packets = h264::TrimPackets::default();
            for i in 0..count {
                let f = source_at(i);
                let restored;
                if let Some(packet) = &f.encoded {
                    let (bytes, key) = packets.next(f, packet, s.fps)?;
                    emit(&bytes, key)?;
                    continue;
                }
                let bytes: &[u8] = if f.nv12 {
                    restored = f.nv12_pixels()?;
                    &restored
                } else {
                    nv12(f, w as usize, h as usize, &mut input);
                    &input
                };
                emit(bytes, false)?;
            }
        }
        writer.Finalize().context("Finishing MP4 clip")?;
        drop(writer);
        if let Some((sink, _)) = mic_writer {
            sink.Finalize()?;
            drop(sink);
            tracks::append_mic(path, &sidecar.path)?;
        }
        Ok(())
    }
}
// Compare a coarse grid of luma samples. Interpolating unrelated shots creates a flash.
fn hard_cut(left: &[u8], right: &[u8], w: u32, h: u32) -> bool {
    let mut changed = 0;
    for y in 0..12 {
        for x in 0..16 {
            let p = (((2 * y + 1) * h / 24) * w + (2 * x + 1) * w / 32) as usize;
            changed += u32::from(left[p].abs_diff(right[p]) > 52);
        }
    }
    changed > 144
}
fn audio_chunk(pcm: &[i16], start: u32, per: u32, factor: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity(per as usize * 4);
    if factor == 1 {
        for sample in &pcm[(start * 2) as usize..((start + per) * 2) as usize] {
            out.extend(sample.to_le_bytes());
        }
    } else {
        let last = pcm.len() / 2 - 1;
        for n in start..start + per {
            let i = (n / factor) as usize;
            let frac = (n % factor) as i32;
            for channel in 0..2 {
                let a = i32::from(pcm[i * 2 + channel]);
                let b = i32::from(pcm[(i + 1).min(last) * 2 + channel]);
                let value = (a + (b - a) * frac / factor as i32) as i16;
                out.extend(value.to_le_bytes());
            }
        }
    }
    out
}
// Each saved P-picture retains its closed GOP. Scrubbing can start anywhere,
// including before the oldest displayed frame in the current replay window.
pub(super) fn decode(shot: &Shot, packet: &Arc<super::AccessUnit>) -> Result<Shot> {
    let _com = crate::platform::Com::init()?;
    let _mf = crate::capture::Foundation::start()?;
    H264Decoder::new(packet.width, packet.height)?.read(shot, packet)
}
pub(crate) struct H264Decoder(
    IMFTransform,
    std::cell::RefCell<std::sync::Weak<super::AccessUnit>>,
);
impl H264Decoder {
    pub(crate) fn new(w: u32, h: u32) -> Result<Self> {
        use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
        unsafe {
            let decoder: IMFTransform =
                CoCreateInstance(&CMSH264DecoderMFT, None, CLSCTX_INPROC_SERVER)?;
            decoder.SetInputType(0, &video_type(MFVideoFormat_H264, w, h, 60)?, 0)?;
            if let Ok(attrs) = decoder.GetAttributes() {
                let _ = attrs.SetUINT32(&MF_LOW_LATENCY, 1);
            }
            let s = Self(decoder, Default::default());
            s.set_nv12()?;
            s.0.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
            Ok(s)
        }
    }
    fn set_nv12(&self) -> Result<()> {
        unsafe {
            for i in 0..32 {
                let t = self.0.GetOutputAvailableType(0, i)?;
                if t.GetGUID(&MF_MT_SUBTYPE)? == MFVideoFormat_NV12 {
                    self.0.SetOutputType(0, &t, 0)?;
                    return Ok(());
                }
            }
            anyhow::bail!("Windows H.264 decoder has no NV12 output")
        }
    }
    pub(crate) fn read(&self, shot: &Shot, packet: &Arc<super::AccessUnit>) -> Result<Shot> {
        let (w, h) = (packet.width, packet.height);
        let decoder = &self.0;
        unsafe {
            let prior = self.1.take().upgrade();
            let mut chain = vec![packet];
            let mut resume = false;
            while let Some(prev) = &chain.last().unwrap().previous {
                if prior.as_ref().is_some_and(|p| Arc::ptr_eq(p, prev)) {
                    resume = true;
                    break;
                }
                chain.push(prev);
            }
            if !resume {
                decoder.ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0)?;
                decoder.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;
            }
            // Timestamps are used only to identify the requested picture. They
            // need to advance across successive calls when continuing a GOP.
            let mut index: i64 = 0;
            let mut p = packet.previous.as_ref();
            while let Some(parent) = p {
                index += 1;
                p = parent.previous.as_ref();
            }
            let wanted = index * 166667;
            let mut selected = None;
            for (back, packet) in chain.iter().enumerate().rev() {
                let time = wanted - back as i64 * 166667;
                decoder.ProcessInput(0, &sample(&packet.h264, time, 166667)?, 0)?;
                while let Some(frame) = self.output(w, h)? {
                    if frame.GetSampleTime()? == wanted {
                        selected = Some(frame);
                        break;
                    }
                }
            }
            if selected.is_some() {
                self.1.replace(Arc::downgrade(packet));
            } else {
                decoder.ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0)?;
                decoder.ProcessMessage(MFT_MESSAGE_COMMAND_DRAIN, 0)?;
                while let Some(frame) = self.output(w, h)? {
                    if frame.GetSampleTime()? == wanted {
                        selected = Some(frame);
                        break;
                    }
                }
            }
            self.pixels(shot, selected.context("No decoded replay picture")?, w, h)
        }
    }

    fn output(&self, w: u32, h: u32) -> Result<Option<IMFSample>> {
        use std::mem::ManuallyDrop;
        let decoder = &self.0;
        unsafe {
            for _ in 0..3 {
                let info = decoder.GetOutputStreamInfo(0)?;
                let s = MFCreateSample()?;
                s.AddBuffer(&MFCreateMemoryBuffer(info.cbSize.max(w * h * 3 / 2))?)?;
                let mut slot = MFT_OUTPUT_DATA_BUFFER {
                    pSample: ManuallyDrop::new(Some(s)),
                    ..Default::default()
                };
                let result = decoder.ProcessOutput(0, std::slice::from_mut(&mut slot), &mut 0);
                let output = ManuallyDrop::take(&mut slot.pSample);
                drop(ManuallyDrop::take(&mut slot.pEvents));
                if let Err(ref e) = result
                    && e.code() == MF_E_TRANSFORM_STREAM_CHANGE
                {
                    self.set_nv12()?;
                    continue;
                }
                if matches!(&result, Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT) {
                    return Ok(None);
                }
                result?;
                return Ok(Some(output.context("No decoded replay picture")?));
            }
        }
        anyhow::bail!("Windows could not negotiate the replay frame format")
    }

    fn pixels(&self, shot: &Shot, output: IMFSample, w: u32, h: u32) -> Result<Shot> {
        let decoder = &self.0;
        unsafe {
            let ty = decoder.GetOutputCurrentType(0)?;
            let frame = ty.GetUINT64(&MF_MT_FRAME_SIZE)?;
            let stride = ty
                .GetUINT32(&MF_MT_DEFAULT_STRIDE)
                .unwrap_or((frame >> 32) as u32)
                .max(w) as usize;
            let rows = (frame as u32).max(h) as usize;
            let buf = output.ConvertToContiguousBuffer()?;
            let mut address = std::ptr::null_mut();
            let mut len = 0;
            buf.Lock(&mut address, None, Some(&mut len))?;
            let data = std::slice::from_raw_parts(address, len as usize);
            let packed = (|| -> Result<Vec<u8>> {
                let mut out = Vec::with_capacity((w * h * 3 / 2) as usize);
                for row in (0..h as usize).chain(rows..rows + h as usize / 2) {
                    let at = row * stride;
                    out.extend_from_slice(
                        data.get(at..at + w as usize)
                            .context("Short replay decode")?,
                    );
                }
                Ok(out)
            })();
            buf.Unlock()?;
            Ok(Shot {
                time: shot.time,
                w,
                h,
                pixels: packed?.into(),
                nv12: true,
                encoded: None,
            })
        }
    }
}
#[cfg(test)]
pub(super) fn verify_slow(path: &Path, factor: u32) -> Result<()> {
    let _com = crate::platform::Com::init()?;
    let _mf = crate::capture::Foundation::start()?;
    unsafe {
        let reader = MFCreateSourceReaderFromURL(&HSTRING::from(path.as_os_str()), None)?;
        for (stream, major, format) in [
            (
                MF_SOURCE_READER_FIRST_VIDEO_STREAM,
                MFMediaType_Video,
                MFVideoFormat_NV12,
            ),
            (
                MF_SOURCE_READER_FIRST_AUDIO_STREAM,
                MFMediaType_Audio,
                MFAudioFormat_PCM,
            ),
        ] {
            let video = major == MFMediaType_Video;
            let stream = stream.0 as u32;
            let native = reader.GetNativeMediaType(stream, 0)?;
            if video {
                assert_eq!(native.GetUINT64(&MF_MT_FRAME_SIZE)?, (640u64 << 32) | 360);
                let rate = native.GetUINT64(&MF_MT_FRAME_RATE)?;
                assert_eq!(rate >> 32, (rate as u32 * 30) as u64);
            }
            let t = MFCreateMediaType()?;
            t.SetGUID(&MF_MT_MAJOR_TYPE, &major)?;
            t.SetGUID(&MF_MT_SUBTYPE, &format)?;
            reader.SetCurrentMediaType(stream, None, &t)?;
            let mut count = 0;
            let mut errors = [0.; 4];
            let mut samples = vec![];
            let mut end = 0;
            loop {
                let mut frame = None;
                let mut flags = 0;
                let mut time = 0;
                reader.ReadSample(
                    stream,
                    0,
                    None,
                    Some(&mut flags),
                    Some(&mut time),
                    Some(&mut frame),
                )?;
                if let Some(frame) = frame {
                    end = time + frame.GetSampleDuration()?;
                    let buf = frame.ConvertToContiguousBuffer()?;
                    let mut ptr = std::ptr::null_mut();
                    let mut len = 0;
                    buf.Lock(&mut ptr, None, Some(&mut len))?;
                    let bytes = std::slice::from_raw_parts(ptr, len as usize).to_vec();
                    buf.Unlock()?;
                    if video {
                        let row = &bytes[130 * 640..131 * 640];
                        if count < 14 * factor {
                            let x = row
                                .iter()
                                .enumerate()
                                .filter(|(_, v)| **v > 115)
                                .map(|(x, _)| x)
                                .collect::<Vec<_>>();
                            assert!(!x.is_empty(), "Lost the moving object at frame {count}");
                            let center = x.iter().sum::<usize>() as f64 / x.len() as f64;
                            // Trim starts at anchor 2. Hold the last picture up to the hard cut.
                            let logical = (count as f64 / f64::from(factor)).min(13.);
                            let truth = 90. + (logical + 2.) * 12. + 47.5;
                            if (factor..13 * factor).contains(&count) {
                                errors[(count % factor) as usize] += (center - truth).abs();
                            }
                            if count >= 13 * factor {
                                assert!((center - truth).abs() < 1.5);
                            }
                        } else {
                            assert!(row.iter().all(|&y| y > 210));
                        }
                        let uv = &bytes[640 * 360..];
                        // The decoder may pad the luma plane to a multiple of 16 rows.
                        let mid = (uv.len() / 2) & !1;
                        assert!(
                            uv[mid].abs_diff(98) <= 4 && uv[mid + 1].abs_diff(147) <= 4,
                            "Decoded chroma {} {}",
                            uv[mid],
                            uv[mid + 1]
                        );
                    } else {
                        samples.extend(
                            bytes
                                .chunks_exact(4)
                                .map(|s| i16::from_le_bytes([s[0], s[1]])),
                        );
                    }
                    count += 1;
                }
                if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
                    break;
                }
            }
            let expected = f64::from(20 * factor) / 30.;
            assert!(
                (end as f64 / 1e7 - expected).abs() < 0.06,
                "Stream duration {} expected {expected}",
                end as f64 / 1e7
            );
            if video {
                assert_eq!(count, 20 * factor);
                for (phase, error) in errors.iter().take(factor as usize).enumerate() {
                    let mae = error / 12.;
                    eprintln!("1/{factor} speed phase {phase} center error {mae:.2} px");
                    assert!(mae < 2.5, "Incorrect motion at phase {phase}: {mae} px");
                }
            } else {
                let middle = &samples[6000..samples.len() - 6000];
                let hz = middle.windows(2).filter(|a| a[0] <= 0 && a[1] > 0).count() as f64
                    * 48000.
                    / middle.len() as f64;
                assert!(
                    (hz - 440. / f64::from(factor)).abs() < 2.,
                    "Unexpected tone frequency {hz}"
                );
            }
        }
    }
    Ok(())
}

#[cfg(test)]
pub(super) fn verify(path: &Path) -> Result<()> {
    let _com = crate::platform::Com::init()?;
    let _mf = crate::capture::Foundation::start()?;
    unsafe {
        let reader = MFCreateSourceReaderFromURL(&HSTRING::from(path.as_os_str()), None)?;
        for (stream, kind, codec, output) in [
            (
                MF_SOURCE_READER_FIRST_VIDEO_STREAM,
                MFMediaType_Video,
                MFVideoFormat_H264,
                MFVideoFormat_NV12,
            ),
            (
                MF_SOURCE_READER_FIRST_AUDIO_STREAM,
                MFMediaType_Audio,
                MFAudioFormat_AAC,
                MFAudioFormat_PCM,
            ),
        ] {
            let stream = stream.0 as u32;
            assert_eq!(
                reader
                    .GetNativeMediaType(stream, 0)?
                    .GetGUID(&MF_MT_SUBTYPE)?,
                codec
            );
            let media = MFCreateMediaType()?;
            media.SetGUID(&MF_MT_MAJOR_TYPE, &kind)?;
            media.SetGUID(&MF_MT_SUBTYPE, &output)?;
            reader.SetCurrentMediaType(stream, None, &media)?;
            let mut frames = 0;
            let mut first = None;
            let mut last = 0;
            loop {
                let mut s = None;
                let mut flags = 0;
                let mut stamp = 0;
                reader.ReadSample(
                    stream,
                    0,
                    None,
                    Some(&mut flags),
                    Some(&mut stamp),
                    Some(&mut s),
                )?;
                if let Some(s) = s {
                    assert!(s.GetTotalLength()? > 0);
                    first.get_or_insert(stamp);
                    assert!(stamp >= last || frames == 0);
                    last = stamp;
                    frames += 1;
                }
                if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
                    break;
                }
            }
            assert!(frames >= 70 && last - first.unwrap() > 45_000_000);
        }
        Ok(())
    }
}
