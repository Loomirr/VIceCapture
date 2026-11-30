use super::{Shot, Snapshot};
use anyhow::{Context, Result};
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
    for y in (0..h).step_by(2) {
        for x in (0..w).step_by(2) {
            let mut u = 0;
            let mut v = 0;
            for dy in 0..2 {
                let row = (f.h as usize - 1 - (y + dy).min(f.h as usize - 1)) * f.w as usize;
                for dx in 0..2 {
                    let i = (row + (x + dx).min(f.w as usize - 1)) * 4;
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
pub(super) fn save(s: &Snapshot, path: &Path) -> Result<()> {
    let _com = crate::platform::Com::init()?;
    let _mf = crate::capture::Foundation::start()?;
    let first = &s.frames[0];
    let (w, h) = ((first.w + 1) & !1, (first.h + 1) & !1);
    let count = (s.end.duration_since(s.start).as_secs_f64() * s.fps as f64)
        .round()
        .max(1.) as u32;
    let per = 48000 / s.fps;
    let audio = s.audio(s.start, (count * per) as usize);
    unsafe {
        let mut attr = None;
        MFCreateAttributes(&mut attr, 2)?;
        let attr = attr.unwrap();
        attr.SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, 0)?;
        attr.SetUINT32(&MF_SINK_WRITER_DISABLE_THROTTLING, 1)?;
        let writer = MFCreateSinkWriterFromURL(&HSTRING::from(path.as_os_str()), None, &attr)?;
        let video = writer.AddStream(&video_type(MFVideoFormat_H264, w, h, s.fps)?)?;
        writer
            .SetInputMediaType(video, &video_type(MFVideoFormat_NV12, w, h, s.fps)?, None)
            .context("Opening Windows H.264 encoder")?;
        let sound = if audio.is_some() {
            let stream = writer.AddStream(&audio_type(MFAudioFormat_AAC)?)?;
            writer
                .SetInputMediaType(stream, &audio_type(MFAudioFormat_PCM)?, None)
                .context("Opening Windows AAC encoder")?;
            Some(stream)
        } else {
            None
        };
        writer.BeginWriting()?;
        let mut input = vec![0; (w * h * 3 / 2) as usize];
        let mut index = 0;
        let stamp = |i: u32| i64::from(i) * 10_000_000 / i64::from(s.fps);
        for i in 0..count {
            let at = s.start + Duration::from_secs_f64(i as f64 / s.fps as f64);
            while index + 1 < s.frames.len() && s.frames[index + 1].time <= at {
                index += 1;
            }
            let f = &s.frames[index];
            let bytes = if f.nv12 {
                &*f.pixels
            } else {
                nv12(f, w as usize, h as usize, &mut input);
                &input
            };
            let t = stamp(i);
            let d = stamp(i + 1) - t;
            writer.WriteSample(video, &sample(bytes, t, d)?)?;
            if let (Some(stream), Some(a)) = (sound, &audio) {
                let p = (i * per * 2) as usize;
                let bytes: Vec<_> = a[p..p + (per * 2) as usize]
                    .iter()
                    .flat_map(|v| v.to_le_bytes())
                    .collect();
                writer.WriteSample(stream, &sample(&bytes, t, d)?)?;
            }
        }
        writer.Finalize().context("Finishing MP4 clip")?;
        Ok(())
    }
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
