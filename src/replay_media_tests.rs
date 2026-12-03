use super::*;
use crate::replay::{CaptureOptions, Replay, Track};
use std::hash::{DefaultHasher, Hasher};
use std::time::Instant;

pub(crate) fn verify_memory_saver(adapter: [u8; 8]) -> Result<()> {
    use crate::nvidia::encoder::H264Encoder;
    use crate::replay::AccessUnit;
    let _com = crate::platform::Com::init()?;
    let _mf = crate::capture::Foundation::start()?;
    let input = std::env::var_os("VICE_CAPTURE_TEST_MEMORY_VIDEO")
        .map(|path| unsafe { MFCreateSourceReaderFromURL(&HSTRING::from(path), None) })
        .transpose()?;
    let stream = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
    let (w, h) = if let Some(reader) = &input {
        unsafe {
            reader.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false)?;
            reader.SetStreamSelection(stream, true)?;
            let t = MFCreateMediaType()?;
            t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            t.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)?;
            reader.SetCurrentMediaType(stream, None, &t)?;
            let size = reader
                .GetCurrentMediaType(stream)?
                .GetUINT64(&MF_MT_FRAME_SIZE)?;
            ((size >> 32) as u32, size as u32)
        }
    } else {
        (640, 360)
    };
    let fps = 90;
    let mut standard = H264Encoder::new(adapter, w, h, fps, 1)?;
    let mut compact = H264Encoder::new(adapter, w, h, fps, fps / 2)?;
    let decoders = [H264Decoder::new(w, h)?, H264Decoder::new(w, h)?];
    let mut bytes = [0usize; 2];
    let mut sse = [0u64; 2];
    let mut n = 0u64;
    let start = Instant::now();
    let mut frames = Vec::new();
    let mut previous = None;
    for i in 0..135u32 {
        let pixels = if let Some(reader) = &input {
            unsafe {
                let buffer = loop {
                    let (mut flags, mut frame) = (0, None);
                    reader.ReadSample(stream, 0, None, Some(&mut flags), None, Some(&mut frame))?;
                    if let Some(frame) = frame {
                        break frame.ConvertToContiguousBuffer()?;
                    }
                    anyhow::ensure!(
                        flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 == 0,
                        "Need 135 recorded pictures"
                    );
                };
                let (mut p, mut len) = (std::ptr::null_mut(), 0);
                buffer.Lock(&mut p, None, Some(&mut len))?;
                let data = std::slice::from_raw_parts(p, len as usize).to_vec();
                buffer.Unlock()?;
                let pitch = reader
                    .GetCurrentMediaType(stream)?
                    .GetUINT32(&MF_MT_DEFAULT_STRIDE)
                    .unwrap_or(w)
                    .max(w) as usize;
                let rows = data.len() / pitch * 2 / 3;
                anyhow::ensure!(rows >= h as usize, "Short NV12 fixture");
                let mut raw = Vec::with_capacity((w * h * 3 / 2) as usize);
                for y in (0..h as usize).chain(rows..rows + h as usize / 2) {
                    raw.extend_from_slice(&data[y * pitch..y * pitch + w as usize]);
                }
                raw
            }
        } else {
            let mut pixels = vec![128; (w * h * 3 / 2) as usize];
            for y in 0..h {
                for x in 0..w {
                    pixels[(y * w + x) as usize] = (25 + ((x / 4 + y / 3 + i * 3) % 195)) as u8;
                }
            }
            pixels
        };
        let mut shot = Shot {
            time: start + Duration::from_secs_f64(f64::from(i) / f64::from(fps)),
            w: 2,
            h: 2,
            pixels: vec![128; 6].into(),
            nv12: true,
            encoded: None,
        };
        // Apply both modes to exactly the same original, then compare decoded
        // luma, so a smaller bitstream isn't counted as free quality.
        for (j, encoder) in [&mut standard, &mut compact].into_iter().enumerate() {
            let h264 = encoder.frame(&pixels)?;
            bytes[j] += h264.len();
            let packet = Arc::new(AccessUnit {
                width: w,
                height: h,
                adapter,
                h264,
                previous: if j == 1 && !i.is_multiple_of(fps / 2) {
                    previous.clone()
                } else {
                    None
                },
                ..Default::default()
            });
            let decoded = decoders[j].read(&shot, &packet)?;
            for pos in (0..(w * h) as usize).step_by(97) {
                let d = i32::from(decoded.pixels[pos]) - i32::from(pixels[pos]);
                sse[j] += (d * d) as u64;
                if j == 1 {
                    n += 1;
                }
            }
            if j == 1 {
                previous = Some(packet.clone());
                shot.encoded = Some(packet);
            }
        }
        frames.push(Arc::new(shot));
    }
    drop(compact);
    drop(standard);
    let psnr = |sum: u64| 10. * (255_f64.powi(2) * n as f64 / sum.max(1) as f64).log10();
    eprintln!(
        "H.264 replay {w}x{h} @ {fps}: Standard {} bytes / {:.2} dB Y-PSNR; Memory saver {} bytes / {:.2} dB; {:.1}% smaller",
        bytes[0],
        psnr(sse[0]),
        bytes[1],
        psnr(sse[1]),
        100. * (1. - bytes[1] as f64 / bytes[0] as f64)
    );
    assert!(bytes[1] < bytes[0]);
    let snapshot = Snapshot {
        frames,
        audio: Default::default(),
        fps,
        start,
        end: start + Duration::from_secs_f64(135. / f64::from(fps)),
    };
    let trim = snapshot.trim(32, 81)?; // P-frame start. Cross the IDR at 45.
    drop(snapshot);
    let path = std::env::temp_dir().join(format!("vice-short-gop-trim-{}.mp4", std::process::id()));
    let result = (|| -> Result<()> {
        save(&trim, &path, None, false)?;
        let reader =
            unsafe { MFCreateSourceReaderFromURL(&HSTRING::from(path.as_os_str()), None)? };
        let mut exported = Vec::new();
        let sample_y =
            |b: &[u8]| -> Vec<u8> { b[..(w * h) as usize].iter().step_by(97).copied().collect() };
        let duration = decode_stream(
            &reader,
            stream,
            MFMediaType_Video,
            MFVideoFormat_NV12,
            |_, b| exported.push(sample_y(b)),
        )?;
        assert_eq!(exported.len(), 50);
        assert!((duration - 50. / f64::from(fps)).abs() < 0.001);
        for (i, shot) in trim.frames.iter().enumerate() {
            let expected = sample_y(
                &decoders[1]
                    .read(shot, shot.encoded.as_ref().unwrap())?
                    .pixels,
            );
            let mae = expected
                .iter()
                .zip(&exported[i])
                .map(|(&a, &b)| u64::from(a.abs_diff(b)))
                .sum::<u64>() as f64
                / expected.len() as f64;
            assert!(
                mae < 4.,
                "Trim frame {i} decoded incorrectly (mean luma error {mae})"
            );
            if i >= 13 {
                assert_eq!(expected, exported[i], "Intact group changed at frame {i}");
            }
        }
        Ok(())
    })();
    let _ = std::fs::remove_file(path);
    result
}

fn decode_stream(
    reader: &IMFSourceReader,
    index: u32,
    major: GUID,
    format: GUID,
    mut visit: impl FnMut(i64, &[u8]),
) -> Result<f64> {
    unsafe {
        // Read each stream on its own reader to avoid buffering unused decoded tracks.
        reader.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false)?;
        reader.SetStreamSelection(index, true)?;
        let t = MFCreateMediaType()?;
        t.SetGUID(&MF_MT_MAJOR_TYPE, &major)?;
        t.SetGUID(&MF_MT_SUBTYPE, &format)?;
        reader.SetCurrentMediaType(index, None, &t)?;
        let mut end = 0;
        loop {
            let (mut flags, mut ts, mut s) = (0, 0, None);
            reader.ReadSample(
                index,
                0,
                None,
                Some(&mut flags),
                Some(&mut ts),
                Some(&mut s),
            )?;
            if let Some(s) = s {
                end = ts + s.GetSampleDuration()?;
                let b = s.ConvertToContiguousBuffer()?;
                let mut ptr = std::ptr::null_mut();
                let mut len = 0;
                b.Lock(&mut ptr, None, Some(&mut len))?;
                visit(ts, std::slice::from_raw_parts(ptr, len as usize));
                b.Unlock()?;
            }
            if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
                break;
            }
        }
        Ok(end as f64 / 1e7)
    }
}
#[test]
fn game_and_mic_are_separate_synchronized_aac_tracks_at_90() -> Result<()> {
    let _com = crate::platform::Com::init()?;
    let _mf = crate::capture::Foundation::start()?;
    let mut ring = Replay::default();
    ring.configure(CaptureOptions {
        seconds: 5,
        nvenc: true,
        record_90: true,
        ..Default::default()
    });
    let start = Instant::now();
    for i in 0..180 {
        ring.push(Shot {
            time: start + Duration::from_secs_f64(i as f64 / 90.),
            w: 160,
            h: 90,
            pixels: vec![100 + (i % 10) as u8; 160 * 90 * 3 / 2].into(),
            nv12: true,
            encoded: None,
        });
    }
    for (track, hz) in [(Track::Game, 440.), (Track::Mic, 880.)] {
        let tone: Vec<i16> = (0..96000)
            .flat_map(|i| {
                let a = ((i as f64 * std::f64::consts::TAU * hz / 48000.).sin() * 15000.) as i16;
                [a, a]
            })
            .collect();
        for (i, chunk) in tone.chunks_exact(960).enumerate() {
            // Model USB/QPC jitter independently of the monotonically advancing device clock.
            let jitter = [0, 800, 150, 1200][i % 4];
            ring.sound.add_packet(
                track,
                start + Duration::from_micros(i as u64 * 10_000 + jitter),
                48000,
                chunk.to_vec(),
                Some(i as u64 * 480),
                false,
            );
        }
        let pcm = ring.snapshot()?.audio(track, start, 96000).unwrap();
        assert_eq!(
            pcm.iter().zip(&tone).filter(|(a, b)| a != b).count(),
            0,
            "Packet jitter changed the continuous tone before AAC encoding"
        );
    }
    let dir = std::env::temp_dir().join(format!("vice-tracks-{}", std::process::id()));
    let path = ring.snapshot()?.trim(9, 98)?.export(&dir, 0, true)?;
    let mut frequencies = Vec::new();
    for index in 0..3 {
        let r = unsafe { MFCreateSourceReaderFromURL(&HSTRING::from(path.as_os_str()), None)? };
        let subtype = unsafe { r.GetNativeMediaType(index, 0)?.GetGUID(&MF_MT_SUBTYPE)? };
        if subtype != MFAudioFormat_AAC {
            assert_eq!(subtype, MFVideoFormat_H264);
            continue;
        }
        let mut samples = Vec::new();
        let end = decode_stream(&r, index, MFMediaType_Audio, MFAudioFormat_PCM, |_, b| {
            samples.extend(b.chunks_exact(4).map(|p| i16::from_le_bytes([p[0], p[1]])))
        })?;
        assert!((end - 1.).abs() < 0.055, "AAC duration {end}");
        let mid = &samples[4800..samples.len() - 4800];
        let freq = mid.windows(2).filter(|a| a[0] <= 0 && a[1] > 0).count() as f64 * 48000.
            / mid.len() as f64;
        eprintln!("Track {index}: {freq:.1} Hz, duration {end:.3} s");
        // A gap or abrupt edit in this sine wave creates a much larger second difference.
        let impulses = mid
            .windows(3)
            .filter(|w| (i32::from(w[0]) - 2 * i32::from(w[1]) + i32::from(w[2])).abs() > 1500)
            .count();
        assert_eq!(impulses, 0, "Clicks in the decoded track");
        frequencies.push(freq);
    }
    frequencies.sort_by(f64::total_cmp);
    assert_eq!(frequencies.len(), 2);
    assert!((frequencies[0] - 440.).abs() < 3. && (frequencies[1] - 880.).abs() < 3.);
    std::fs::remove_file(path)?;
    std::fs::remove_dir(dir)?;
    Ok(())
}
#[test]
#[ignore = "requires a completed synthetic 1080p90 benchmark clip"]
fn decoded_90fps_recording_has_distinct_pictures() -> Result<()> {
    let _com = crate::platform::Com::init()?;
    let _mf = crate::capture::Foundation::start()?;
    let p = std::env::var("VICE_CAPTURE_TEST_RECORDING")?;
    let r = unsafe { MFCreateSourceReaderFromURL(&HSTRING::from(p), None)? };
    let stream = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
    let info = unsafe { r.GetNativeMediaType(stream, 0)? };
    assert_eq!(
        unsafe { info.GetUINT64(&MF_MT_FRAME_SIZE)? },
        (1920u64 << 32) | 1080
    );
    let rate = unsafe { info.GetUINT64(&MF_MT_FRAME_RATE)? };
    assert!(((rate >> 32) as f64 / (rate as u32) as f64 - 90.).abs() < 0.01);
    let (mut frames, mut distinct, mut prev) = (0, 0, None);
    let end = decode_stream(&r, stream, MFMediaType_Video, MFVideoFormat_NV12, |_, b| {
        let mut hash = DefaultHasher::new();
        hash.write(&b[..1920 * 1080]);
        let value = hash.finish();
        distinct += u32::from(prev != Some(value));
        prev = Some(value);
        frames += 1;
    })?;
    eprintln!(
        "Decoded {frames} frames, {distinct} consecutive distinct luma pictures over {end:.3} seconds ({:.2}/s)",
        f64::from(distinct) / end
    );
    assert!(f64::from(distinct) / end > 80. && (f64::from(frames) / end - 90.).abs() < 0.1);
    Ok(())
}
