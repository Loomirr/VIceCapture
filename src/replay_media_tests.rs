use super::*;
use crate::replay::{CaptureOptions, Replay, Track};
use std::hash::{DefaultHasher, Hasher};
use std::time::Instant;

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
