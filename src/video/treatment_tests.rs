use super::*;
use crate::{
    capture::Pattern,
    config::{Hdr, Settings},
    looks::Look,
};

fn with_video(settings: &Settings, run: impl FnOnce(&mut Video) -> Result<()>) -> Result<()> {
    let adapter = std::env::var("VICE_CAPTURE_TEST_ADAPTER")?;
    let ui = crate::ui::Ui::background_test(settings, Some((settings.width, settings.height)))?;
    let mut video = Video::new(ui.video_window, Some(&adapter))?;
    run(&mut video)
}

fn pq_codes(image: &[u8], width: usize, x: usize, y: usize) -> [u32; 3] {
    let i = (y * width + x) * 4;
    let pixel = u32::from_le_bytes(image[i..i + 4].try_into().unwrap());
    [0, 10, 20].map(|shift| (pixel >> shift) & 1023)
}

fn pictures(video: &Video, index: usize) -> Result<(Vec<u8>, Vec<u8>, Vec<u8>)> {
    let f = video.frames.as_ref().unwrap();
    let n = f.native.as_ref().context("Missing native HDR anchor")?;
    Ok((
        readback(video, &n.originals[index].raw)?,
        readback(video, &n.picture(index, f.mode).0.raw)?,
        readback(video, &f.fg_anchor(index).raw)?,
    ))
}

fn assert_fg_uses_picture(working: &[u8], pq: &[u8], w: usize, h: usize) {
    for y in (0..h).step_by(17) {
        for x in (0..w).step_by(19) {
            let i = (y * w + x) * 4;
            let codes = pq_codes(pq, w, x, y);
            for c in 0..3 {
                let expected = (codes[c] * 255 + 511) / 1023;
                assert!(
                    expected.abs_diff(u32::from(working[i + c])) <= 1,
                    "FG anchor does not match the graded picture at {x},{y} channel {c}"
                );
            }
        }
    }
}

fn grey_scene(mode: Mode) -> Frame {
    let (w, h) = (mode.width as usize, mode.height as usize);
    let mut p010 = Vec::with_capacity(w * h * 3);
    for y in 0..h {
        for x in 0..w {
            let code: u16 = match y * 4 / h {
                // Adjacent flat patches separated by one 10-bit code above 1,000 nits.
                0 => 780 + (x / 32 % 4) as u16,
                // Small sky luminance steps and a broader soft edge exercise the two spatial effects.
                1 => 380 + ((x / 4 + y / 6) % 10) as u16 * 4,
                2 => [335, 338, 353, 399, 447, 461, 465, 461, 432, 385][x % 10],
                _ => 485,
            };
            p010.extend_from_slice(&(code << 6).to_le_bytes());
        }
    }
    for _ in 0..w * h / 2 {
        p010.extend_from_slice(&(512u16 << 6).to_le_bytes());
    }
    Frame::from_pattern(mode, p010, 1)
}

#[test]
#[ignore = "requires an explicitly selected D3D11 adapter"]
fn native_hdr_grading_preserves_originals_highlights_and_fg_route() -> Result<()> {
    let settings = Settings {
        width: 640,
        height: 360,
        hdr: Hdr::Native,
        smart_strength: 0,
        deband_strength: 0,
        color_look: Look::Original,
        color_strength: 100,
        protect_map: false,
        protect_subtitles: false,
        ..Default::default()
    };
    with_video(&settings, |v| {
        let mode = Pattern::Hdr(1).mode(&settings);
        let (w, h) = (mode.width as usize, mode.height as usize);
        let scene = grey_scene(mode);
        v.set_mode(mode)?;
        v.configure_hdr(&settings, false)?;
        v.configure_hdr_generation(true, None)?;
        v.configure_treatment(&settings)?;
        v.upload(&scene, 0)?;
        let (clean, plain, original_working) = pictures(v, 0)?;
        assert!(clean == plain, "Unfiltered native HDR changed");
        assert_fg_uses_picture(&original_working, &clean, w, h);
        let mut s = settings.clone();
        for (name, smart, deband, look) in [
            ("smart", 100, 0, Look::Original),
            ("deband", 0, 100, Look::Original),
            ("warm", 0, 0, Look::Warm),
            ("cool", 0, 0, Look::Cool),
            ("LUT", 0, 0, Look::Cube),
        ] {
            s.smart_strength = smart;
            s.deband_strength = deband;
            s.color_look = look;
            let lut =
                std::env::temp_dir().join(format!("vice-hdr-grade-{}.cube", std::process::id()));
            if look == Look::Cube {
                std::fs::write(
                    &lut,
                    "LUT_3D_SIZE 2\n0 0 0\n1 0 0\n0 1 0\n1 1 0\n0 0 0.35\n1 0 0.35\n0 1 0.35\n1 1 0.35\n",
                )?;
                s.cube_path = lut.to_string_lossy().into_owned();
            }
            let configured = v.configure_treatment(&s);
            if look == Look::Cube {
                std::fs::remove_file(lut)?;
            }
            configured?;
            v.upload(&scene, 0)?;
            let (original, graded, working) = pictures(v, 0)?;
            assert!(original == clean, "{name} modified original PQ samples");
            let changes = original
                .chunks_exact(4)
                .zip(graded.chunks_exact(4))
                .filter(|(before, after)| before != after)
                .count();
            assert!(changes > 32, "{name} changed only {changes} pixels");
            assert_fg_uses_picture(&working, &graded, w, h);
            if look == Look::Original {
                let mut last = 0;
                for x in [16, 48, 80, 112] {
                    let before = pq_codes(&original, w, x, 16);
                    let after = pq_codes(&graded, w, x, 16);
                    assert!(before[0] > 780 && after[0] > last);
                    assert!(
                        (0..3).all(|c| before[c].abs_diff(after[c]) <= 1),
                        "{name} lost highlight precision: {before:?} became {after:?}"
                    );
                    last = after[0];
                }
            } else {
                let [r, _, b] = pq_codes(&graded, w, w / 2, h - 16);
                assert!(
                    if look == Look::Cool { b > r } else { r > b },
                    "{name} lost its tint"
                );
                assert!(
                    working != original_working,
                    "{name} did not reach interpolation"
                );
            }
        }
        // Toggling off must also update a held frame, before any new HDMI input arrives.
        v.configure_treatment(&settings)?;
        let (original, selected, working) = pictures(v, 0)?;
        assert!(
            original == clean && selected == clean && working == original_working,
            "Disabling the LUT on a held frame left a stale native or FG picture"
        );
        let mut hud = settings.clone();
        hud.protect_subtitles = true;
        v.configure_treatment(&hud)?;
        let n = v.frames.as_ref().unwrap().native.as_ref().unwrap();
        assert!(
            v.treatment.is_some() && n.graded.is_none(),
            "HUD-only treatment allocated two full-sized HDR grading anchors"
        );
        assert_eq!(n.picture(0, mode).0.raw, n.originals[0].raw);
        Ok(())
    })
}

#[test]
#[ignore = "requires an explicitly selected NVIDIA adapter with RTX Video HDR"]
fn converted_rtx_hdr_keeps_pristine_pq_separate_from_graded_fg_input() -> Result<()> {
    let s = Settings {
        width: 1280,
        height: 720,
        hdr: Hdr::Rtx,
        color_look: Look::Warm,
        color_strength: 100,
        smart_strength: 0,
        deband_strength: 0,
        protect_map: false,
        protect_subtitles: false,
        ..Default::default()
    };
    with_video(&s, |v| {
        let mode = Mode::pattern(&s);
        let (w, h) = (s.width as usize, s.height as usize);
        v.set_mode(mode)?;
        v.configure_hdr(&s, true)?;
        assert!(
            v.converted_anchors(),
            "NVIDIA did not enable capture-side TrueHDR"
        );
        v.configure_hdr_generation(true, None)?;
        v.configure_treatment(&s)?;
        let mut pixels = Vec::with_capacity(w * h * 4);
        for _ in 0..h {
            for x in 0..w {
                let code = [40, 100, 155, 218, 250][(x * 5 / w).min(4)];
                pixels.extend_from_slice(&[code, code, code, 255]);
            }
        }
        v.upload(&Frame::from_pattern(mode, pixels, 0), 1)?;
        let (original, graded, working) = pictures(v, 1)?;
        let before = pq_codes(&original, w, w / 2, h / 2);
        let after = pq_codes(&graded, w, w / 2, h / 2);
        assert!(
            i64::from(after[0]) - i64::from(after[2]) > i64::from(before[0]) - i64::from(before[2]),
            "Warm look did not reach converted HDR: {before:?} -> {after:?}"
        );
        assert_fg_uses_picture(&working, &graded, w, h);
        v.configure_treatment(&Settings {
            color_look: Look::Original,
            ..s.clone()
        })?;
        let (still_original, restored, working) = pictures(v, 1)?;
        assert!(
            still_original == original && restored == original,
            "Disabling the look changed the held TrueHDR capture"
        );
        assert_fg_uses_picture(&working, &original, w, h);
        Ok(())
    })
}
