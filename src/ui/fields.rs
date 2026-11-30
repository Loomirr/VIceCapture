use crate::config::*;
use crate::looks::Look;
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
pub const FORMATS: [&str; 7] = ["", "NV12", "YUY2", "UYVY", "RGB32", "MJPG", "P010"];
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
    Text,
    Device(super::devices::Kind),
    NativeMode,
    ProfileList,
    ProfileName,
    ProfileActions,
    NewProfile,
    Slider(u32, u32),
    Benchmark,
    ScanNvidia,
    SetupNeural,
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
macro_rules! slider {
    ($name:literal, $hint:literal, $field:ident, $min:literal, $max:literal) => {
        Field {
            label: $name,
            hint: $hint,
            input: Input::Slider($min, $max),
            read: |s| s.$field.to_string(),
            write: |s, text| {
                let range = $min..=$max;
                let message = concat!(
                    "Enter a value from ",
                    stringify!($min),
                    " to ",
                    stringify!($max),
                    "%"
                );
                let value: u32 = text.trim().parse().context(message)?;
                ensure!(range.contains(&value), message);
                s.$field = value;
                Ok(())
            },
        }
    };
}
pub const PROFILE_LIST: usize = 0;
pub const PROFILE_NAME: usize = 1;
pub const PROFILE_ACTIONS: usize = 2;
pub const NEW_PROFILE: usize = 3;
pub const PAGES: [&[Field]; 8] = [
    &[
        toggle!(
            "Frame generation",
            "Interpolate between captured frames.",
            framegen
        ),
        dropdown(choices!(
            "Engine", "Experimental engines support up to 2×.", engine,
            ["Auto" => Engine::Auto, "NVIDIA VFG" => Engine::Nvidia, "GPU optical flow" => Engine::OpticalFlow, "NVIDIA NvOFFRUC (2×)" => Engine::Nvoffruc,
             "NVIDIA DLSS FG (experimental)" => Engine::Dlss, "AMD FSR 3.1 FG (experimental)" => Engine::Fsr31,
             "Intel XeSS-FG (experimental)" => Engine::Xess]
        )),
        choices!(
            "Output mode", "Target FPS follows distinct incoming frames.", target_fps,
            ["Fixed" => FrameTarget::Fixed, "60 FPS" => FrameTarget::Fps60, "90 FPS" => FrameTarget::Fps90, "120 FPS" => FrameTarget::Fps120]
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
        slider!(
            "Inference budget",
            "Percent of each generated frame slot.",
            fg_budget_percent,
            25,
            100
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
        slider!(
            "Strength",
            "Effect intensity · 0–100%",
            rtx_strength,
            0,
            100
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
        slider!(
            "DLSS 5 blend",
            "Amount of the enhanced picture · 0–100%",
            neural_strength,
            0,
            100
        ),
        action(
            "NVIDIA runtimes",
            "Look for installed NVIDIA effects.",
            Input::ScanNvidia,
        ),
        action(
            "DLSS 5 setup",
            "NVIDIA RTX Remix download · 531 MiB",
            Input::SetupNeural,
        ),
        choices!("HDR preview","Native uses original PQ capture frames. RTX converts SDR on an HDR display.",hdr,["Off"=>crate::config::Hdr::Off,"Native HDR"=>crate::config::Hdr::Native,"RTX Video HDR"=>crate::config::Hdr::Rtx]),
        slider!(
            "Smart upscale strength",
            "Adapts to soft edges. Zero disables it.",
            smart_strength,
            0,
            100
        ),
        slider!(
            "Sky and fog debanding",
            "Smooth shallow color steps. Zero disables the effect.",
            deband_strength,
            0,
            100
        ),
        choices!("Final sharpening","After preview scaling, before protected HUD regions.",sharpen,["Off"=>Sharpen::Off,"AMD CAS"=>Sharpen::Cas,"Luma unsharp"=>Sharpen::Luma]),
        slider!(
            "Sharpening strength",
            "Blend with the original picture.",
            sharpen_strength,
            0,
            100
        ),
        slider!(
            "Luma radius",
            "Unsharp sampling radius in output pixels.",
            sharpen_radius,
            1,
            4
        ),
        slider!(
            "Luma threshold",
            "Ignore small luma differences. Higher preserves more grain.",
            sharpen_threshold,
            0,
            100
        ),
        dropdown(
            choices!("Color look", "SDR color grade saved with the game profile.", color_look, ["Original" => Look::Original, "Warm film" => Look::Warm, "Cool night" => Look::Cool, "Custom .cube" => Look::Cube]),
        ),
        Field {
            label: "Custom LUT file",
            hint: "Paste the full path to a 3D .cube file.",
            input: Input::Text,
            read: |s| s.cube_path.clone(),
            write: |s, v| {
                let path = v.trim().trim_matches('"');
                if path != s.cube_path && !path.is_empty() {
                    crate::looks::Lut::load(path)?;
                }
                s.cube_path = path.to_owned();
                Ok(())
            },
        },
        slider!(
            "Color look strength",
            "Blend original and graded color.",
            color_strength,
            0,
            100
        ),
        toggle!(
            "Subtitle protection",
            "Ctrl + Alt + drag to set the text area. F7 pauses protection.",
            protect_subtitles
        ),
        toggle!(
            "Minimap protection",
            "Alt + drag a tight box around the visible map to teach its border.",
            protect_map
        ),
    ],
    &[
        dropdown(choices!(
            "Preview filter", "Resample the final image for the window.", scale,
            ["Nearest" => Scale::Nearest, "Linear" => Scale::Linear, "Sharp" => Scale::Sharp, "AMD FSR 1" => Scale::Fsr1, "NVIDIA Image Scaling (NIS)" => Scale::Nis, "AMD FSR 3.1.6 (experimental)" => Scale::Fsr31]
        )),
        slider!(
            "FSR 1 sharpness",
            "Sharpen the upscaled image · 0 turns sharpening off.",
            fsr_sharpness,
            0,
            100
        ),
        slider!(
            "NIS sharpness",
            "Edge sharpening for NVIDIA Image Scaling.",
            nis_sharpness,
            0,
            100
        ),
        toggle!(
            "Vertical sync",
            "Sync presentation to the display refresh.",
            vsync
        ),
        slider!(
            "FSR 3.1.6 sharpness",
            "Sharpen the temporal output · 0 turns sharpening off.",
            fsr31_sharpness,
            0,
            100
        ),
        slider!("HDMI volume", "Playback volume · 0–100%", volume, 0, 100),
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
        toggle!(
            "Remember window",
            "Restore the last monitor, size and maximized state on launch.",
            remember_window
        ),
        slider!(
            "Night audio",
            "Lift quiet sounds and tame peaks. Zero disables it.",
            night_strength,
            0,
            100
        ),
        choices!("Instant replay", "F9 opens rewind. F4 saves a clip around the keypress.", replay_seconds,["Off" => 0, "5 seconds" => 5, "10 seconds" => 10]),
        choices!("Replay quality","Resolution limit and saved video frame rate.",replay_hd,["360p15"=>false,"720p30"=>true]),
        Field {
            label: "NVENC replay",
            hint: "Hardware recording. Choose Enhanced to include generated frames.",
            input: Input::Choices(&["Off", "1080p60", "1080p90"]),
            read: |s| {
                if !s.replay_nvenc {
                    "0"
                } else if s.nvenc_fps == 90 {
                    "2"
                } else {
                    "1"
                }
                .into()
            },
            write: |s, v| {
                anyhow::ensure!(matches!(v, "0" | "1" | "2"), "Unknown recording mode");
                s.replay_nvenc = v != "0";
                s.nvenc_fps = if v == "2" { 90 } else { 60 };
                Ok(())
            },
        },
        number!(
            "NVENC rewind",
            "Seconds available in F9 (5–120).",
            nvenc_history,
            |v| (5..=120).contains(&v),
            "Enter 5 to 120 seconds"
        ),
        number!(
            "NVENC before F4",
            "Seconds before the highlight (0–120).",
            nvenc_before,
            |v| v <= 120,
            "Enter 0 to 120 seconds"
        ),
        number!(
            "NVENC after F4",
            "Seconds after the highlight (0–60).",
            nvenc_after,
            |v| v <= 60,
            "Enter 0 to 60 seconds"
        ),
        choices!("Clip picture","Enhanced samples the processed picture, including frame gen.",replay_effects,["Clean capture"=>false,"Enhanced"=>true]),
        number!(
            "Before F4",
            "Seconds before the clip key · 0–15.",
            clip_before,
            |v| v <= 15,
            "Enter 0 to 15 seconds"
        ),
        number!(
            "After F4",
            "Seconds to keep playing after the clip key · 0–10.",
            clip_after,
            |v| v <= 10,
            "Enter 0 to 10 seconds"
        ),
        Field {
            label: "Save folder",
            hint: "Screenshots and clips. Leave blank for Videos / VIce Capture.",
            input: Input::Text,
            read: |s| s.media_folder.clone(),
            write: |s, v| {
                let folder = v.trim().trim_matches('"');
                ensure!(
                    folder.is_empty() || std::path::Path::new(folder).is_absolute(),
                    "Enter a full folder path"
                );
                s.media_folder = folder.to_owned();
                Ok(())
            },
        },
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
        slider!(
            "Volume shortcut step",
            "Volume change per ↑ or ↓ press.",
            volume_step,
            1,
            25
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
            "Capture, estimated game FPS and output rates.",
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
        slider!(
            "HUD size",
            "Drag an edge or corner · 75–150%",
            hud_scale_percent,
            75,
            150
        ),
        choices!("Windowed performance", "Fullscreen uses your floating HUD position.", hud_docked,
            ["Floating HUD" => false, "Right dock" => true]),
        toggle!(
            "Frame pacing graph",
            "App present intervals and skipped FG slots.",
            hud_pacing
        ),
        toggle!(
            "Compact HUD",
            "Output FPS and latency. Hold F6 for full details.",
            hud_compact
        ),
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
            input: Input::Choices(&["Auto", "NV12", "YUY2", "UYVY", "RGB32", "MJPG", "P010"]),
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
        toggle!(
            "Reconnect automatically",
            "Retry the selected video and audio devices after signal loss.",
            auto_reconnect
        ),
        toggle!(
            "Record game audio",
            "Include the game mix in clips independently of speaker volume.",
            record_game_audio
        ),
        slider!(
            "Game recording level",
            "Level of the saved game track.",
            game_record_level,
            0,
            100
        ),
        Field {
            label: "Mic input",
            hint: "Optional PC input recorded as its own AAC track. Mic monitoring is off.",
            input: Input::Device(super::devices::Kind::Input),
            read: |s| s.mic_input.clone(),
            write: |s, v| {
                s.mic_input = v.to_owned();
                Ok(())
            },
        },
        slider!(
            "Mic recording level",
            "Applies to the mic track only.",
            mic_volume,
            0,
            100
        ),
    ],
    &[
        action(
            "Saved profiles",
            "Keys 1–9 recall the first nine profiles.",
            Input::ProfileList,
        ),
        action(
            "Profile name",
            "Rename the selection with Apply & save.",
            Input::ProfileName,
        ),
        action(
            "Selected profile",
            "Update replaces the selected profile using the scope below.",
            Input::ProfileActions,
        ),
        action(
            "New profile",
            "Name a copy of your current settings.",
            Input::NewProfile,
        ),
        choices!("Save profile with", "Match input recalls effects and audio when this mode opens.", profile_scope,
            ["Effects" => crate::profiles::Scope::Effects, "Capture + audio" => crate::profiles::Scope::Full, "Match input" => crate::profiles::Scope::Auto]),
    ],
    &[
        choices!("Original side", "The other side shows the enabled effects below.", compare_side,
          ["Left" => OriginalSide::Left, "Right" => OriginalSide::Right, "Top" => OriginalSide::Top, "Bottom" => OriginalSide::Bottom]),
        slider!(
            "Divider position",
            "Percent from the left or top · 5–95%",
            compare_divider,
            5,
            95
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
            "Include your selected filter and its sharpening.",
            compare_filter
        ),
    ],
];
#[cfg(test)]
mod tests {
    use super::*;
    use clap::ValueEnum;
    #[test]
    fn final_sharpening_survives_profile_recall() {
        let mut s = Settings {
            sharpen: Sharpen::Luma,
            sharpen_strength: 48,
            sharpen_radius: 3,
            sharpen_threshold: 11,
            ..Default::default()
        };
        let p = crate::profiles::Profile::capture("Test".into(), &s);
        s.profiles = vec![p];
        s.sharpen = Sharpen::Off;
        s.sharpen_strength = 0;
        crate::profiles::recall(&mut s, 0);
        assert_eq!(
            (
                s.sharpen,
                s.sharpen_strength,
                s.sharpen_radius,
                s.sharpen_threshold
            ),
            (Sharpen::Luma, 48, 3, 11)
        );
    }
    #[test]
    fn game_look_hud_and_audio_survive_profile_recall() -> Result<()> {
        let mut s = Settings::default();
        for (page, name, value) in [
            (1, "Smart upscale strength", "68"),
            (1, "Sky and fog debanding", "75"),
            (1, "Color look", "1"),
            (1, "Color look strength", "35"),
            (1, "Subtitle protection", "1"),
            (2, "Night audio", "42"),
            (2, "Instant replay", "2"),
        ] {
            let field = PAGES[page].iter().find(|f| f.label == name).unwrap();
            (field.write)(&mut s, value)?;
        }
        s.profiles[0].effects = crate::profiles::Effects::capture(&s);
        let mut restored: Settings = serde_json::from_str(&serde_json::to_string(&s)?)?;
        restored.smart_strength = 0;
        restored.deband_strength = 0;
        restored.color_look = Look::Original;
        restored.protect_subtitles = false;
        restored.night_strength = 0;
        crate::profiles::recall(&mut restored, 0);
        assert_eq!(
            (
                restored.smart_strength,
                restored.deband_strength,
                restored.color_look,
                restored.color_strength,
                restored.protect_subtitles,
                restored.night_strength,
                restored.replay_seconds
            ),
            (68, 75, Look::Warm, 35, true, 42, 10)
        );
        Ok(())
    }
    #[test]
    fn ninety_fps_survives_settings_and_profile_recall() -> Result<()> {
        let field = &PAGES[0][FG_OUTPUT];
        let mut settings = Settings::default();
        (field.write)(&mut settings, "2")?;
        assert_eq!(settings.target_fps, FrameTarget::Fps90);
        settings.profiles[0].effects = crate::profiles::Effects::capture(&settings);
        let mut saved: Settings = serde_json::from_str(&serde_json::to_string(&settings)?)?;
        assert_eq!(saved.target_fps.fps(), Some(90));
        saved.target_fps = FrameTarget::Fixed;
        assert!(crate::profiles::recall(&mut saved, 0));
        assert_eq!((field.read)(&saved), "2");
        Ok(())
    }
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
    fn nis_filter_and_its_strength_round_trip_independently_of_fsr() -> Result<()> {
        let mut settings: Settings =
            serde_json::from_str(r#"{"scale":"fsr1","fsr_sharpness":31}"#)?;
        assert_eq!(settings.nis_sharpness, 50);
        let selector = &PAGES[2][0];
        let strength = PAGES[2]
            .iter()
            .find(|f| f.label == "NIS sharpness")
            .unwrap();
        let selected = Settings {
            scale: Scale::Nis,
            ..Default::default()
        };
        (selector.write)(&mut settings, &(selector.read)(&selected))?;
        (strength.write)(&mut settings, "87")?;
        settings.profiles[0].effects = crate::profiles::Effects::capture(&settings);
        let mut saved: Settings = serde_json::from_str(&serde_json::to_string(&settings)?)?;
        saved.nis_sharpness = 0;
        saved.scale = Scale::Linear;
        assert!(crate::profiles::recall(&mut saved, 0));
        assert_eq!(
            (saved.scale, saved.nis_sharpness, saved.fsr_sharpness),
            (Scale::Nis, 87, 31)
        );
        Ok(())
    }

    #[test]
    fn temporal_filter_and_sharpness_survive_profile_recall() -> Result<()> {
        let mut settings = Settings::default();
        let selector = &PAGES[2][0];
        let strength = PAGES[2]
            .iter()
            .find(|f| f.label == "FSR 3.1.6 sharpness")
            .unwrap();
        let selected = Settings {
            scale: Scale::Fsr31,
            ..Default::default()
        };
        (selector.write)(&mut settings, &(selector.read)(&selected))?;
        (strength.write)(&mut settings, "18")?;
        assert!((strength.write)(&mut settings, "101").is_err());
        settings.profiles[0].effects = crate::profiles::Effects::capture(&settings);
        let mut saved: Settings = serde_json::from_str(&serde_json::to_string(&settings)?)?;
        saved.scale = Scale::Linear;
        saved.fsr31_sharpness = 0;
        assert!(crate::profiles::recall(&mut saved, 0));
        assert_eq!(
            (saved.scale, saved.fsr31_sharpness, saved.fsr_sharpness),
            (Scale::Fsr31, 18, crate::config::default_fsr_sharpness())
        );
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
