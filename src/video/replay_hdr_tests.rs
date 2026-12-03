#[test]
#[ignore = "requires NVENC Main10, TrueHDR, and an HDR-enabled monitor"]
fn exports_hdr_and_sdr_copies_from_native_and_rtx_preview() -> Result<()> {
    use crate::{
        capture::Pattern,
        config::Hdr,
        replay::{CaptureOptions, Replay, Track},
    };
    hidden_video(|mut v| {
        let opt = CaptureOptions {
            seconds: 5,
            nvenc: true,
            effects: true,
            hdr: true,
            record_90: true,
            memory_saver: true,
            ..Default::default()
        };
        let temporary =
            std::env::temp_dir().join(format!("vice-hdr-record-{}", std::process::id()));
        let preserve = std::env::var_os("VICE_CAPTURE_HDR_FIXTURE_DIR");
        let dir = preserve
            .as_ref()
            .map_or(temporary.as_path(), |p| std::path::Path::new(p));
        for (label, native, before_effects) in [
            ("native", true, false),
            ("rtx-capture", false, true),
            ("rtx-display", false, false),
        ] {
            let s = Settings {
                width: 320,
                height: 180,
                fps: 60.,
                hdr: if native { Hdr::Native } else { Hdr::Rtx },
                ..Default::default()
            };
            let mode = if native {
                Pattern::Hdr(1).mode(&s)
            } else {
                Mode::pattern(&s)
            };
            v.set_mode(mode)?;
            v.configure_hdr(&s, before_effects)?;
            v.reset_replay(opt);
            let mut ring = Replay::default();
            ring.configure(opt);
            let start = Instant::now();
            for i in 0..6u64 {
                let (w, h) = (mode.width as usize, mode.height as usize);
                let values = [220u16, 602, 810];
                let bytes = if native {
                    let mut pq = Vec::with_capacity(w * h * 3);
                    for _ in 0..h {
                        for x in 0..w {
                            let code = values[(x * 3 / w + i as usize) % 3] << 6;
                            pq.extend_from_slice(&code.to_le_bytes());
                        }
                    }
                    for _ in 0..(w * h / 2) {
                        pq.extend_from_slice(&(512u16 << 6).to_le_bytes());
                    }
                    pq
                } else {
                    let mut sdr = Vec::with_capacity(w * h * 4);
                    for _ in 0..h {
                        for x in 0..w {
                            let brightness = [30, 140, 245][(x * 3 / w + i as usize) % 3];
                            sdr.extend_from_slice(&[brightness, brightness, brightness, 255]);
                        }
                    }
                    sdr
                };
                let anchor = (i as usize) % 2;
                v.upload(&Frame::from_pattern(mode, bytes, i), anchor)?;
                let image = if i == 3 {
                    v.prepare_flow()?;
                    v.sync_hdr_engine(1 - anchor);
                    v.sync_hdr_engine(anchor);
                    v.optical_flow(1 - anchor, anchor, crate::config::Quality::Low, 1, 2, true)?;
                    Image::Generated
                } else {
                    Image::Anchor(anchor)
                };
                v.render(Some(image), Picture::Capture, Scale::Linear, 0, None)?;
                assert_ne!(v.output_hdr(), Hdr::Off, "{:?}", v.hdr_status());
                unsafe { v.context.Flush() };
                let deadline = Instant::now() + Duration::from_secs(6);
                let mut shot = loop {
                    if let Some(s) = v.replay_frame() {
                        break s;
                    }
                    anyhow::ensure!(
                        Instant::now() < deadline,
                        "No HDR frame: {:?}",
                        v.replay_error
                    );
                    std::thread::sleep(Duration::from_millis(1));
                };
                assert!(shot.encoded.as_ref().unwrap().hdr_hevc.is_some());
                shot.time = start + opt.period() * i as u32;
                ring.push(shot);
                std::thread::sleep(Duration::from_millis(12));
            }
            for (track, volume) in [(Track::Game, 500i16), (Track::Mic, 1500i16)] {
                ring.sound
                    .add_track(track, start, 48_000, vec![volume; 48000 * 2]);
            }
            let folder = dir.join(label);
            let hdr = ring.snapshot()?.trim(1, 4)?.export(&folder, 0, true)?;
            let sdr = folder.join(
                hdr.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .replace("-HDR.mp4", "-SDR.mp4"),
            );
            for (path, config) in [(&hdr, b"hvcC"), (&sdr, b"avcC")] {
                let index = std::fs::read(path)?;
                let loc = index
                    .windows(4)
                    .position(|x| x == config)
                    .context("Missing MP4 codec header")?;
                assert!(
                    index.windows(4).any(|b| b == b"Game")
                        && index.windows(10).any(|b| b == b"Microphone")
                );
                if config == b"hvcC" {
                    let hvcc = &index[loc + 4..];
                    assert_eq!(hvcc[1] & 31, 2, "HEVC Main10 required");
                    assert_eq!(hvcc[17] & 7, 2, "10-bit luma required");
                    assert_eq!(hvcc[18] & 7, 2, "10-bit chroma required");
                }
            }
            if preserve.is_none() {
                std::fs::remove_file(hdr)?;
                std::fs::remove_file(sdr)?;
                std::fs::remove_dir(folder)?;
            }
        }
        if preserve.is_none() {
            std::fs::remove_dir(dir)?;
        }
        Ok(())
    })
}
