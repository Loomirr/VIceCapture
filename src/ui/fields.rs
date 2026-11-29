use crate::config::*;
use anyhow::{Context, Result, ensure};

pub const FG_OUTPUT: usize = 2;
pub const FG_MULTIPLIER: usize = 3;
pub const FG_CADENCE: usize = 5;
pub const HUD_PAGE: usize = 4;
pub const HUD_POSITION: usize = 1;
pub const HUD_SIZE: usize = 6;
pub const CAPTURE: usize = 5;
pub const CAP_MODE: usize = 1;
pub const CAP_NEAREST: usize = 4;
pub const CAP_WIDTH: usize = 5;
pub const CAP_HEIGHT: usize = 6;
pub const CAP_RATE: usize = 7;
pub const CAP_FORMAT: usize = 8;
pub const FORMATS: [&str; 6] = ["", "NV12", "YUY2", "UYVY", "RGB32", "MJPG"];
pub const PROFILES: usize = 6;
pub const COMPARE: usize = 7;
pub const TABS: [&str; 8] = [
    "Frame gen",
    "Picture",
    "Display",
    "Controls",
    "HUD",
    "Capture",
    "Profiles",
    "Compare",
];
pub enum Input {
    Choices(&'static [&'static str]),
    Selector(&'static [&'static str]),
    Number,
    Device(super::devices::Kind),
    NativeMode,
    Profile(usize),
    Benchmark,
    Reading(usize),
}
pub struct Field {
    pub label: &'static str,
    pub hint: &'static str,
    pub input: Input,
    pub read: fn(&Settings) -> String,
    pub write: fn(&mut Settings, &str) -> Result<()>,
}
macro_rules! choices {
    ($name:literal, $hint:literal, $field:ident, [$($label:literal => $value:expr),+]) => {
        Field {
            label: $name,
            hint: $hint,
            input: Input::Choices(&[$($label),+]),
            read: |settings| {
                [$($value),+].iter().position(|v| *v == settings.$field)
                    .expect("current value is selectable").to_string()
            },
            write: |settings, selection| {
                let index = selection.parse::<usize>()?;
                settings.$field = *[$($value),+].get(index).context("Choose a value")?;
                Ok(())
            }
        }
    };
}
const fn dropdown(mut field: Field) -> Field {
    if let Input::Choices(labels) = field.input {
        field.input = Input::Selector(labels);
    }
    field
}
macro_rules! toggle {
    ($name:literal, $hint:literal, $field:ident) => {
        choices!($name, $hint, $field, ["Off" => false, "On" => true])
    };
}
macro_rules! number {
    ($name:literal,$hint:literal,$field:ident,$valid:expr,$message:literal) => {
        Field {
            label: $name,
            hint: $hint,
            input: Input::Number,
            read: |s| s.$field.to_string(),
            write: |s, v| {
                let value = v.trim().parse().context($message)?;
                ensure!(($valid)(value), $message);
                s.$field = value;
                Ok(())
            },
        }
    };
}
pub const RTX: usize = 1;
pub const FAMILY: usize = 1;
pub const TIER: usize = 2;
const MODELS: [[Option<RtxMode>; 4]; 5] = {
    use RtxMode::*;
    [
        [Some(Low), Some(Medium), Some(High), Some(Ultra)],
        [
            Some(GameLow),
            Some(GameMedium),
            Some(GameHigh),
            Some(GameUltra),
        ],
        [None, Some(StreamingMedium), None, Some(StreamingUltra)],
        [
            Some(DenoiseLow),
            Some(DenoiseMedium),
            Some(DenoiseHigh),
            Some(DenoiseUltra),
        ],
        [
            Some(DeblurLow),
            Some(DeblurMedium),
            Some(DeblurHigh),
            Some(DeblurUltra),
        ],
    ]
};
fn model_indices(mode: RtxMode) -> (usize, usize) {
    MODELS
        .iter()
        .enumerate()
        .find_map(|(f, row)| row.iter().position(|m| *m == Some(mode)).map(|q| (f, q)))
        .expect("all RTX modes have a family and tier")
}
fn model(f: usize, q: usize) -> Result<RtxMode> {
    MODELS
        .get(f)
        .and_then(|row| row.get(q))
        .copied()
        .flatten()
        .context("Choose an available RTX model")
}
pub fn available_tier(f: usize, q: usize) -> usize {
    (q..4).find(|&tier| MODELS[f][tier].is_some()).unwrap_or(q)
}

const fn action(label: &'static str, hint: &'static str, input: Input) -> Field {
    Field {
        label,
        hint,
        input,
        read: |_| String::new(),
        write: |_, _| Ok(()),
    }
}
macro_rules! profile {
    ($n:literal,$title:literal) => {
        Field {
            label: $title,
            hint: "Rename, recall or store these effects.",
            input: Input::Profile($n),
            read: |s| s.profiles[$n].name.clone(),
            write: |s, v| {
                let name = v.trim();
                ensure!(
                    !name.is_empty() && name.chars().count() <= 32,
                    "Enter a name of 1–32 characters"
                );
                s.profiles[$n].name = name.to_owned();
                Ok(())
            },
        }
    };
}
pub const PAGES: [&[Field]; 8] = [
    &[
        toggle!(
            "Frame generation",
            "Interpolate between captured frames.",
            framegen
        ),
        dropdown(choices!(
            "Engine", "Experimental engines support up to 2×.", engine,
            ["Auto" => Engine::Auto, "NVIDIA VFG" => Engine::Nvidia, "GPU optical flow" => Engine::OpticalFlow,
             "NVIDIA DLSS FG (experimental)" => Engine::Dlss, "AMD FSR 3.1 FG (experimental)" => Engine::Fsr31,
             "Intel XeSS-FG (experimental)" => Engine::Xess]
        )),
        choices!(
            "Output mode", "Target FPS follows distinct incoming frames.", target_fps,
            ["Fixed" => FrameTarget::Fixed, "60 FPS" => FrameTarget::Fps60, "120 FPS" => FrameTarget::Fps120]
        ),
        choices!(
            "Fixed multiplier", "Frames per source image in Fixed mode.", fg_multiplier,
            ["2×" => 2, "3×" => 3, "4×" => 4, "5×" => 5, "6×" => 6, "7×" => 7, "8×" => 8]
        ),
        choices!(
            "Generation quality", "Higher settings use more GPU time.", quality,
            ["Low" => Quality::Low, "Medium" => Quality::Medium, "High" => Quality::High]
        ),
        choices!(
            "Source cadence", "Fixed mode only. Targets always detect repeats.", cadence,
            ["Native" => Cadence::Native, "Detect repeats" => Cadence::Deduplicate]
        ),
        number!(
            "Duplicate threshold",
            "Luma difference · 0–8",
            duplicate_threshold,
            |v| (0.0..=8.0).contains(&v),
            "Enter a threshold from 0 to 8"
        ),
        number!(
            "Inference budget",
            "Percent of each generated frame slot.",
            fg_budget_percent,
            |v| (25..=100).contains(&v),
            "Enter a budget from 25 to 100%"
        ),
        toggle!(
            "Scene-cut detection",
            "Reset interpolation across abrupt cuts.",
            fg_scene_detection
        ),
        choices!(
            "VFG rate priority", "Frame rate can enhance before VFG and lower VFG quality.", vfg_rate_priority,
            ["Frame rate" => true, "Keep quality" => false]
        ),
    ],
    &[
        toggle!(
            "RTX Video Super Resolution",
            "Enhance video with the selected RTX model.",
            rtx
        ),
        Field {
            label: "Model family",
            hint: "Game uses the high-bitrate model.",
            input: Input::Choices(&["Upscale", "Game", "Stream", "Denoise", "Deblur"]),
            read: |s| model_indices(s.rtx_mode).0.to_string(),
            write: |s, v| {
                let family = v.parse::<usize>()?;
                let tier = model_indices(s.rtx_mode).1;
                s.rtx_mode = model(family, available_tier(family, tier))?;
                Ok(())
            },
        },
        Field {
            label: "Model quality",
            hint: "Available levels depend on the family.",
            input: Input::Choices(&["Low", "Medium", "High", "Ultra"]),
            read: |s| model_indices(s.rtx_mode).1.to_string(),
            write: |s, v| {
                s.rtx_mode = model(model_indices(s.rtx_mode).0, v.parse()?)?;
                Ok(())
            },
        },
        number!(
            "Strength",
            "Effect intensity · 0–100%",
            rtx_strength,
            |v| v <= 100,
            "Enter a strength from 0 to 100%"
        ),
        number!(
            "Output height",
            "0 follows the monitor. Denoise and Deblur use capture size.",
            rtx_height,
            |v: u32| v == 0 || (360..=4320).contains(&v) && v.is_multiple_of(2),
            "Enter 0 or an even height from 360 to 4320"
        ),
        action(
            "RTX latency test",
            "Uses applied settings · 5 seconds per pass",
            Input::Benchmark,
        ),
        action("RTX off", "Original receipt to Present", Input::Reading(1)),
        action("RTX on", "Original receipt to Present", Input::Reading(2)),
        toggle!(
            "DLSS 5 neural rendering",
            "Experimental SDR effect before frame gen.",
            neural
        ),
        choices!("DLSS 5 working size", "Higher resolutions use more GPU time.", neural_height,
            ["Up to 720p" => 720, "Up to 1080p" => 1080]),
        number!(
            "DLSS 5 blend",
            "Amount of the enhanced picture · 0–100%",
            neural_strength,
            |v| v <= 100,
            "Enter a blend from 0 to 100%"
        ),
    ],
    &[
        choices!(
            "Preview filter", "Resample the final image for the window.", scale,
            ["Nearest" => Scale::Nearest, "Linear" => Scale::Linear, "Sharp" => Scale::Sharp, "FSR 1" => Scale::Fsr1]
        ),
        number!(
            "FSR 1 sharpness",
            "Sharpen the upscaled image · 0 turns sharpening off.",
            fsr_sharpness,
            |v| v <= 100,
            "Enter FSR sharpness from 0 to 100%"
        ),
        toggle!(
            "Vertical sync",
            "Sync presentation to the display refresh.",
            vsync
        ),
        number!(
            "HDMI volume",
            "Playback volume · 0–100%",
            volume,
            |v| v <= 100,
            "Enter a volume from 0 to 100%"
        ),
        number!(
            "Audio delay",
            "Delay playback · 0–500 ms",
            audio_delay_ms,
            |v| v <= 500,
            "Enter a delay from 0 to 500 ms"
        ),
        toggle!(
            "Launch in fullscreen",
            "Used the next time the viewer starts.",
            fullscreen
        ),
        number!(
            "Launch window width",
            "Initial window width in pixels.",
            window_width,
            |v| (640..=8192).contains(&v),
            "Enter a width from 640 to 8192"
        ),
        number!(
            "Launch window height",
            "Initial window height in pixels.",
            window_height,
            |v| (360..=4320).contains(&v),
            "Enter a height from 360 to 4320"
        ),
        choices!("Windowed framing", "Fill crops the edges. Fit keeps the whole game HUD.", window_fill,
            ["Fit whole frame" => false, "Fill window" => true]),
    ],
    &[
        choices!(
            "Fullscreen toolbar", "Windowed controls stay below the preview.", overlay,
            ["On hover" => Overlay::Auto, "Always" => Overlay::Always, "Hidden" => Overlay::Hidden]
        ),
        choices!(
            "Toolbar edge", "Reveal the controls near this edge.", overlay_position,
            ["Bottom" => BarPosition::Bottom, "Top" => BarPosition::Top]
        ),
        number!(
            "Hide delay",
            "Time after the pointer leaves · milliseconds",
            overlay_timeout_ms,
            |v| (250..=10000).contains(&v),
            "Enter a delay from 250 to 10000 ms"
        ),
        toggle!(
            "Keyboard shortcuts",
            "Show shortcuts beside the windowed controls.",
            show_keybinds
        ),
    ],
    &[
        toggle!(
            "Performance overlay",
            "Press O during playback to toggle the HUD.",
            stats
        ),
        dropdown(choices!(
            "HUD position", "Drag the overlay to place it anywhere.", stats_corner,
            ["Top left" => Corner::TopLeft, "Top right" => Corner::TopRight, "Bottom left" => Corner::BottomLeft, "Bottom right" => Corner::BottomRight, "Custom" => Corner::Custom]
        )),
        toggle!(
            "Frame timing",
            "Capture, estimated unique and output rates.",
            hud_timing
        ),
        toggle!("CPU usage", "Total processor utilization.", hud_cpu),
        toggle!(
            "Memory usage",
            "Physical RAM in use and app working set.",
            hud_memory
        ),
        toggle!(
            "GPU usage and VRAM",
            "Busiest GPU engine and dedicated memory.",
            hud_gpu
        ),
        number!(
            "HUD size",
            "Drag an edge or corner · 75–150%",
            hud_scale_percent,
            |v| (75..=150).contains(&v),
            "Enter a HUD size from 75 to 150%"
        ),
        choices!("Windowed performance", "Fullscreen uses your floating HUD position.", hud_docked,
            ["Floating HUD" => false, "Right dock" => true]),
    ],
    &[
        Field {
            label: "Video input",
            hint: "Windows Media Foundation capture device.",
            input: Input::Device(super::devices::Kind::Video),
            read: |s| s.device.clone(),
            write: |s, v| {
                s.device = v.to_owned();
                Ok(())
            },
        },
        action(
            "USB capture mode",
            "Resolution, rate and format from the card.",
            Input::NativeMode,
        ),
        Field {
            label: "Audio input",
            hint: "Choose the card’s audio endpoint or turn it off.",
            input: Input::Device(super::devices::Kind::Input),
            read: |s| s.audio_input.clone(),
            write: |s, v| {
                s.audio_input = v.to_owned();
                Ok(())
            },
        },
        Field {
            label: "Playback device",
            hint: "Where HDMI audio should play.",
            input: Input::Device(super::devices::Kind::Output),
            read: |s| s.audio_output.clone().unwrap_or_default(),
            write: |s, v| {
                s.audio_output = (!v.is_empty()).then(|| v.to_owned());
                Ok(())
            },
        },
        toggle!(
            "Allow nearest mode",
            "Use the closest advertised size and rate.",
            auto_capture_mode
        ),
        number!(
            "Capture width",
            "Even pixels · 16–8192",
            width,
            |v: u32| (16..=8192).contains(&v) && v.is_multiple_of(2),
            "Enter an even width from 16 to 8192"
        ),
        number!(
            "Capture height",
            "Even pixels · 16–4320",
            height,
            |v: u32| (16..=4320).contains(&v) && v.is_multiple_of(2),
            "Enter an even height from 16 to 4320"
        ),
        number!(
            "Capture rate",
            "Frames per second · fractional rates supported",
            fps,
            |v| (1.0..=240.0).contains(&v),
            "Enter a rate from 1 to 240"
        ),
        Field {
            label: "Pixel format",
            hint: "Auto picks a supported input format.",
            input: Input::Choices(&["Auto", "NV12", "YUY2", "UYVY", "RGB32", "MJPG"]),
            read: |s| {
                FORMATS
                    .iter()
                    .position(|v| v.eq_ignore_ascii_case(s.pixel_format.as_deref().unwrap_or("")))
                    .unwrap_or(0)
                    .to_string()
            },
            write: |s, v| {
                let format = FORMATS
                    .get(v.parse::<usize>()?)
                    .context("Choose a pixel format")?;
                s.pixel_format = (!format.is_empty()).then(|| (*format).to_owned());
                Ok(())
            },
        },
    ],
    &[
        profile!(0, "Profile 1"),
        profile!(1, "Profile 2"),
        profile!(2, "Profile 3"),
    ],
    &[
        choices!("Original side", "The other side shows the enabled effects below.", compare_side,
          ["Left" => OriginalSide::Left, "Right" => OriginalSide::Right, "Top" => OriginalSide::Top, "Bottom" => OriginalSide::Bottom]),
        number!(
            "Divider position",
            "Percent from the left or top · 5–95%",
            compare_divider,
            |v| (5..=95).contains(&v),
            "Enter a position from 5 to 95%"
        ),
        toggle!(
            "Frame generation",
            "Show interpolated motion when frame gen is active.",
            compare_fg
        ),
        toggle!(
            "DLSS 5",
            "Include the active neural rendering blend.",
            compare_neural
        ),
        toggle!(
            "RTX Video Super Resolution",
            "Include the active RTX video enhancement.",
            compare_rtx
        ),
        toggle!(
            "Preview filter",
            "Include your selected filter and FSR 1 sharpening.",
            compare_filter
        ),
    ],
];
#[cfg(test)]
mod tests {
    use super::*;
    use clap::ValueEnum;
    #[test]
    fn comparison_defaults_and_saved_choices() -> Result<()> {
        let mut settings: Settings = serde_json::from_str("{}")?;
        assert_eq!(settings.compare_side, OriginalSide::Left);
        assert_eq!(settings.compare_divider, 50);
        let fields = PAGES[COMPARE];
        assert!(fields[2..].iter().all(|f| (f.read)(&settings) == "1"));
        for (f, value) in fields.iter().zip(["3", "35", "0", "1", "0", "0"]) {
            (f.write)(&mut settings, value)?;
        }
        let restored: Settings = serde_json::from_str(&serde_json::to_string(&settings)?)?;
        assert_eq!(restored.compare_side, OriginalSide::Bottom);
        assert_eq!(restored.compare_divider, 35);
        assert!(
            !restored.compare_fg
                && restored.compare_neural
                && !restored.compare_rtx
                && !restored.compare_filter
        );
        assert!((fields[1].write)(&mut settings, "100").is_err());
        Ok(())
    }

    #[test]
    fn engine_selector_round_trips_all_saved_engines() -> Result<()> {
        let field = &PAGES[0][1];
        for &engine in Engine::value_variants() {
            let settings = Settings {
                engine,
                ..Default::default()
            };
            let mut restored = Settings::default();
            (field.write)(&mut restored, &(field.read)(&settings))?;
            assert_eq!(restored.engine, engine);
        }
        Ok(())
    }

    #[test]
    fn all_sdk_models_can_be_selected_from_any_current_model() -> Result<()> {
        for &old in RtxMode::value_variants() {
            for &new in RtxMode::value_variants() {
                let mut settings = Settings {
                    rtx_mode: old,
                    ..Default::default()
                };
                let (family, tier) = model_indices(new);
                (PAGES[RTX][FAMILY].write)(&mut settings, &family.to_string())?;
                (PAGES[RTX][TIER].write)(&mut settings, &tier.to_string())?;
                assert_eq!(settings.rtx_mode, new);
            }
        }
        Ok(())
    }
}
