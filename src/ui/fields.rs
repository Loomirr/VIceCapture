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
    "Playback",
    "Controls",
    "Stats",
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
    ResyncCapture,
    ScanNvidia,
    SetupNeural,
    Reading(usize),
}
pub struct Field {
    pub label: &'static str,
    pub hint: &'static str,
    pub applies: fn(&Settings) -> bool,
    pub detail: bool,
    section: &'static str,
    pub quick: Option<super::Quick>,
    pub input: Input,
    pub read: fn(&Settings) -> String,
    pub write: fn(&mut Settings, &str) -> Result<()>,
}
pub fn sections(page: usize) -> &'static [&'static str] {
    match page {
        RTX => &["Scaling & HDR", "RTX", "DLSS 5", "Finishing"],
        2 => &["Window", "Sound", "Clips", "Idle pause"],
        CAPTURE => &["Video", "Audio"],
        _ => &[],
    }
}
impl Field {
    pub fn in_section(&self, page: usize, section: usize) -> bool {
        let names = sections(page);
        names.is_empty()
            || names.get(section) == Some(&self.section)
            || (section == 0 && self.section.is_empty())
    }
    const fn section(mut self, name: &'static str) -> Self {
        self.section = name;
        self
    }
    const fn quick(mut self, kind: super::Quick) -> Self {
        self.quick = Some(kind);
        self
    }
    const fn when(mut self, condition: fn(&Settings) -> bool) -> Self {
        self.applies = condition;
        self
    }
    const fn advanced(mut self) -> Self {
        self.detail = true;
        self
    }
}
macro_rules! choices {
    ($name:literal, $hint:literal, $field:ident, [$($label:literal => $value:expr),+]) => {
        Field {
            label: $name,
            applies: |_| true,
            detail: false, section: "", quick: None,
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
            applies: |_| true,
            detail: false,
            section: "",
            quick: None,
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
pub const FAMILY: usize = 7;
pub const TIER: usize = 8;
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
        applies: |_| true,
        detail: false,
        section: "",
        quick: None,
        hint,
        input,
        read: |_| String::new(),
        write: |_, _| Ok(()),
    }
}
macro_rules! slider {
    ($name:literal, $hint:literal, $($field:ident).+, $min:literal, $max:literal) => {
        Field {
            label: $name,
            applies: |_| true,
            detail: false,
            section: "",
            quick: None,
            hint: $hint,
            input: Input::Slider($min, $max),
            read: |s| s.$($field).+.to_string(),
            write: |s, text| {
                let range = $min..=$max;
                let message = concat!(
                    "Enter a value from ",
                    stringify!($min),
                    " to ",
                    stringify!($max)
                );
                let value: u32 = text.trim().parse().context(message)?;
                ensure!(range.contains(&value), message);
                s.$($field).+ = value;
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
            "Add in-between frames for smoother motion.",
            framegen
        ).quick(super::Quick::FrameGen),
        dropdown(choices!(
            "Frame generation model", "NvOFFRUC, DLSS, FSR and XeSS generate up to 2×.", engine,
            ["Auto" => Engine::Auto, "NVIDIA VFG" => Engine::Nvidia, "GPU optical flow" => Engine::OpticalFlow, "NVIDIA NvOFFRUC (2×)" => Engine::Nvoffruc,
             "NVIDIA DLSS FG (experimental)" => Engine::Dlss, "AMD FSR 3.1 FG (experimental)" => Engine::Fsr31,
             "Intel XeSS-FG (experimental)" => Engine::Xess]
        )).when(|s| s.framegen).quick(super::Quick::FrameGen),
        choices!(
            "Output mode", "Target FPS adapts to the game rate, up to the model’s maximum.", target_fps,
            ["Fixed" => FrameTarget::Fixed, "60 FPS" => FrameTarget::Fps60, "90 FPS" => FrameTarget::Fps90, "120 FPS" => FrameTarget::Fps120]
        ).when(|s| s.framegen).quick(super::Quick::FrameGen),
        choices!(
            "Frames per game frame", "3× turns 30 game FPS into about 90 output FPS.", fg_multiplier,
            ["2×" => 2, "3×" => 3, "4×" => 4, "5×" => 5, "6×" => 6, "7×" => 7, "8×" => 8]
        ).when(|s| s.framegen && s.target_fps == FrameTarget::Fixed && !s.engine.experimental()).quick(super::Quick::FrameGen),
        choices!(
            "Generation quality", "Higher settings use more GPU time.", quality,
            ["Low" => Quality::Low, "Medium" => Quality::Medium, "High" => Quality::High]
        ).when(|s| s.framegen && s.engine != Engine::Nvoffruc).quick(super::Quick::FrameGen),
        choices!(
            "Source cadence", "Detect repeats for 30 FPS games on a 60 Hz feed.", cadence,
            ["Native" => Cadence::Native, "Detect repeats" => Cadence::Deduplicate]
        ).when(|s| s.framegen && s.target_fps == FrameTarget::Fixed).advanced(),
        number!(
            "Duplicate threshold",
            "Luma difference · 0–8",
            duplicate_threshold,
            |v| (0.0..=8.0).contains(&v),
            "Enter a threshold from 0 to 8"
        ).when(|s| s.framegen && (s.target_fps != FrameTarget::Fixed || s.cadence == Cadence::Deduplicate)).advanced(),
        slider!(
            "Inference budget",
            "GPU time allowed for each in-between frame.",
            fg_budget_percent,
            25,
            100
        ).when(|s| s.framegen).advanced(),
        toggle!(
            "Scene-cut detection",
            "Reset interpolation across abrupt cuts.",
            fg_scene_detection
        ).when(|s| s.framegen).advanced(),
        slider!(
            "Ghost reduction", "Reduce doubled edges on generated frames. Zero disables it.",
            fg_deghost_strength, 0, 100
        ).when(|s| s.framegen && s.engine != Engine::Xess && !s.fg_timing.predicts(s)).quick(super::Quick::FrameGen),
        choices!(
            "Presentation timing", "Real frame first predicts future motion with GPU optical flow. All options require Target 90 and VSync off.", fg_timing,
            ["Standard" => crate::config::FgTiming::Standard, "Low latency" => crate::config::FgTiming::LowLatency, "Fastest" => crate::config::FgTiming::Fastest, "Real frame first" => crate::config::FgTiming::RealFrameFirst]
        ).when(|s| s.framegen && matches!(s.engine, Engine::Auto | Engine::Nvidia) && s.target_fps.fps() == Some(90)).advanced(),
        toggle!("Frame Warp (experimental)", "Predict steady camera turns from video motion.", frame_warp).when(|s| s.framegen && s.engine != Engine::Xess && !s.fg_timing.predicts(s)).quick(super::Quick::FrameGen),
        slider!("Prediction (ms)", "Look ahead up to one source frame.", warp_ms, 0, 33).when(|s| s.framegen && s.engine != Engine::Xess && !s.fg_timing.predicts(s) && s.frame_warp).quick(super::Quick::FrameGen),
        slider!("Warp strength", "Reduce if turns overshoot when you stop.", warp_strength, 0, 100).when(|s| s.framegen && s.engine != Engine::Xess && !s.fg_timing.predicts(s) && s.frame_warp).quick(super::Quick::FrameGen),
        toggle!("Generated frames only", "Leave original frames in place.", warp_generated_only).when(|s| s.framegen && s.engine != Engine::Xess && !s.fg_timing.predicts(s) && s.frame_warp).advanced(),
        choices!(
            "Prioritize", "Frame rate adapts VFG quality and can reduce HDR midpoint size.", vfg_rate_priority,
            ["Frame rate" => true, "Keep quality" => false]
        ).when(|s| s.framegen && matches!(s.engine, Engine::Auto | Engine::Nvidia)).advanced(),
    ],
    &[
        choices!("HDR preview","Native keeps the console’s HDR. RTX converts SDR.",hdr,["Off"=>crate::config::Hdr::Off,"Native HDR"=>crate::config::Hdr::Native,"RTX Video HDR"=>crate::config::Hdr::Rtx]),
        dropdown(choices!(
            "Upscaling filter", "F11 scales the input to your monitor’s resolution.", scale,
            ["Nearest" => Scale::Nearest, "Linear" => Scale::Linear, "Sharp" => Scale::Sharp, "AMD FSR 1" => Scale::Fsr1, "NVIDIA Image Scaling (NIS)" => Scale::Nis, "AMD FSR 3.1.6 (experimental)" => Scale::Fsr31]
        )).quick(super::Quick::Filter),
        slider!(
            "Filter sharpness",
            "Sharpen at any output size · 0 turns sharpening off.",
            fsr_sharpness,
            0,
            100
        ).when(|s| s.scale == Scale::Fsr1).quick(super::Quick::Filter),
        slider!(
            "Filter sharpness",
            "Edge sharpening for NVIDIA Image Scaling.",
            nis_sharpness,
            0,
            100
        ).when(|s| s.scale == Scale::Nis).quick(super::Quick::Filter),
        slider!(
            "Filter sharpness",
            "Sharpen the temporal output · 0 turns sharpening off.",
            fsr31_sharpness,
            0,
            100
        ).when(|s| s.scale == Scale::Fsr31).quick(super::Quick::Filter),
        toggle!(
            "RTX Video Super Resolution",
            "Enhance video with the selected RTX model.",
            rtx
        ).section("RTX").quick(super::Quick::Rtx),
        choices!("RTX color mode", "Use HDR when available, or process the picture in SDR.", rtx_color,
            ["HDR if available" => crate::config::EffectColor::MatchInput, "SDR" => crate::config::EffectColor::Sdr])
            .section("RTX").quick(super::Quick::Rtx),
        Field {
            label: "RTX model",
            applies: |_| true,
            detail: false, section: "", quick: None,
            hint: "Choose the kind of footage to enhance.",
            input: Input::Choices(&["Upscale", "Game", "Stream", "Denoise", "Deblur"]),
            read: |s| model_indices(s.rtx_mode).0.to_string(),
            write: |s, v| {
                let family = v.parse::<usize>()?;
                let tier = model_indices(s.rtx_mode).1;
                s.rtx_mode = model(family, available_tier(family, tier))?;
                Ok(())
            },
        }.when(|s| s.rtx).section("RTX"),
        Field {
            label: "RTX quality",
            applies: |_| true,
            detail: false, section: "", quick: None,
            hint: "Available levels depend on the family.",
            input: Input::Choices(&["Low", "Medium", "High", "Ultra"]),
            read: |s| model_indices(s.rtx_mode).1.to_string(),
            write: |s, v| {
                s.rtx_mode = model(model_indices(s.rtx_mode).0, v.parse()?)?;
                Ok(())
            },
        }.when(|s| s.rtx).advanced().section("RTX"),
        slider!(
            "RTX strength",
            "How much RTX enhancement to apply.",
            rtx_strength,
            0,
            100
        ).when(|s| s.rtx).section("RTX").quick(super::Quick::Rtx),
        number!(
            "Output height",
            "0 follows the monitor. Denoise and Deblur use capture size.",
            rtx_height,
            |v: u32| v == 0 || (360..=4320).contains(&v) && v.is_multiple_of(2),
            "Enter 0 or an even height from 360 to 4320"
        ).when(|s| s.rtx && model_indices(s.rtx_mode).0 < 3).advanced().section("RTX"),
        action(
            "RTX latency test",
            "Uses applied settings · 5 seconds per pass",
            Input::Benchmark,
        ).advanced().section("RTX"),
        action("RTX off", "Capture to presentation · 95th percentile", Input::Reading(1)).advanced().section("RTX"),
        action("RTX on", "Capture to presentation · 95th percentile", Input::Reading(2)).advanced().section("RTX"),
        toggle!(
            "DLSS 5 neural rendering",
            "Enhance captured frames before frame generation.",
            neural
        ).section("DLSS 5").quick(super::Quick::Neural),
        choices!("DLSS 5 color mode", "Use HDR when available, or process the picture in SDR.", neural_color,
            ["HDR if available" => crate::config::EffectColor::MatchInput, "SDR" => crate::config::EffectColor::Sdr])
            .section("DLSS 5").quick(super::Quick::Neural),
        choices!("DLSS 5 working size", "Higher resolutions use more GPU time.", neural_height,
            ["Up to 720p" => 720, "Up to 1080p" => 1080]).when(|s| s.neural).advanced().section("DLSS 5"),
        slider!(
            "DLSS 5 blend",
            "Amount of the enhanced picture · 0–100%",
            neural_strength,
            0,
            100
        ).when(|s| s.neural).section("DLSS 5").quick(super::Quick::Neural),
        action(
            "NVIDIA runtimes",
            "Look for installed NVIDIA effects.",
            Input::ScanNvidia,
        ).advanced().section("DLSS 5"),
        action(
            "DLSS 5 setup",
            "NVIDIA RTX Remix download · 531 MiB",
            Input::SetupNeural,
        ).section("DLSS 5"),
        slider!(
            "Smart upscale strength",
            "Adapts to soft edges. Zero disables it.",
            smart_strength,
            0,
            100
        ).section("Finishing"),
        slider!(
            "Sky and fog debanding",
            "Smooth shallow color steps. Zero disables the effect.",
            deband_strength,
            0,
            100
        ).section("Finishing"),
        choices!("Final sharpening","After preview scaling, before protected HUD regions.",sharpen,["Off"=>Sharpen::Off,"AMD CAS"=>Sharpen::Cas,"Luma unsharp"=>Sharpen::Luma]).section("Finishing").quick(super::Quick::Filter),
        slider!(
            "Sharpening strength",
            "Blend with the original picture.",
            sharpen_strength,
            0,
            100
        ).when(|s| s.sharpen != Sharpen::Off).section("Finishing").quick(super::Quick::Filter),
        slider!(
            "Luma radius",
            "Unsharp sampling radius in output pixels.",
            sharpen_radius,
            1,
            4
        ).when(|s| s.sharpen == Sharpen::Luma).advanced().section("Finishing"),
        slider!(
            "Luma threshold",
            "Ignore small luma differences. Higher preserves more grain.",
            sharpen_threshold,
            0,
            100
        ).when(|s| s.sharpen == Sharpen::Luma).advanced().section("Finishing"),
        dropdown(
            choices!("Color look", "SDR color grade saved with the game profile.", color_look, ["Original" => Look::Original, "Warm film" => Look::Warm, "Cool night" => Look::Cool, "Custom .cube" => Look::Cube]),
        ).section("Finishing"),
        Field {
            label: "Custom LUT file",
            applies: |_| true,
            detail: false, section: "", quick: None,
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
        }.when(|s| s.color_look == Look::Cube).section("Finishing"),
        slider!(
            "Color look strength",
            "Blend original and graded color.",
            color_strength,
            0,
            100
        ).when(|s| s.color_look != Look::Original).section("Finishing"),
        toggle!(
            "Subtitle protection",
            "Ctrl + Alt + drag to set the text area. F7 pauses protection.",
            protect_subtitles
        ).section("Finishing"),
        toggle!(
            "Minimap protection",
            "Alt + drag a tight box around the visible map to teach its border.",
            protect_map
        ).section("Finishing"),
        slider!("Peak brightness (nits)", "Set the brightest HDR highlights to suit your display.", hdr_controls.peak_nits, 400, 2000).when(|s| s.hdr == crate::config::Hdr::Rtx),
        slider!("Midtone brightness", "Adjust everyday brightness, including faces and scenery.", hdr_controls.middle_gray, 10, 100).when(|s| s.hdr == crate::config::Hdr::Rtx),
        slider!("HDR contrast", "Adjust the difference between light and dark. Default 100.", hdr_controls.contrast, 0, 200).when(|s| s.hdr == crate::config::Hdr::Rtx),
        slider!("HDR saturation", "Adjust color intensity. Default 100.", hdr_controls.saturation, 0, 200).when(|s| s.hdr == crate::config::Hdr::Rtx),
        slider!("Filter sharpness", "Sharpen soft edges in the Sharp filter.", sharp_strength, 0, 100).when(|s| s.scale == Scale::Sharp).quick(super::Quick::Filter),
    ],
    &[
        toggle!(
            "Vertical sync",
            "Match the monitor’s refresh to reduce tearing.",
            vsync
        ),
        number!(
            "Pause effects after (minutes)",
            "0 turns idle pause off. Activity automatically resumes effects.",
            idle_pause_minutes, |v| v <= 120, "Enter 0 to 120 minutes"
        ).section("Idle pause"),
        toggle!(
            "Count capture motion as activity",
            "Use picture changes as well as Windows keyboard and mouse input. Useful for console controllers.",
            idle_pause_watch_picture
        ).when(|s| s.idle_pause_minutes > 0).section("Idle pause"),
        slider!("HDMI volume", "Playback volume · 0–100%", volume, 0, 100).section("Sound").quick(super::Quick::Volume),
        number!(
            "Audio delay",
            "Delay playback · 0–500 ms",
            audio_delay_ms,
            |v| v <= 500,
            "Enter a delay from 0 to 500 ms"
        ).advanced().section("Sound"),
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
        ).advanced(),
        number!(
            "Launch window height",
            "Initial window height in pixels.",
            window_height,
            |v| (360..=4320).contains(&v),
            "Enter a height from 360 to 4320"
        ).advanced(),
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
        ).section("Sound").quick(super::Quick::Volume),
        Field {
            label: "Instant replay",
            hint: "F4 saves a clip. F9 opens the rewind editor.",
            applies: |_| true,
            detail: false, section: "", quick: None,
            input: Input::Selector(&["Off", "360p · 15 FPS", "720p · 30 FPS", "1080p · 60 FPS (NVENC)", "1080p · 90 FPS (NVENC)"]),
            read: |s| (if s.replay_seconds == 0 { 0 } else if s.replay_nvenc {
                if s.nvenc_fps == 90 { 4 } else { 3 }
            } else if s.replay_hd { 2 } else { 1 }).to_string(),
            write: |s, v| {
                let quality: usize = v.parse()?;
                ensure!(quality <= 4, "Choose a recording format");
                if quality == 0 { s.replay_seconds = 0; } else {
                    s.replay_seconds = s.replay_seconds.max(5);
                    s.replay_nvenc = quality >= 3;
                    if s.replay_nvenc { s.nvenc_fps = if quality == 4 { 90 } else { 60 }; }
                    else { s.replay_hd = quality == 2; }
                }
                Ok(())
            },
        }.section("Clips"),
        Field {
            label: "Rewind history",
            hint: "How far back you can go with F9.",
            applies: |s| s.replay_seconds > 0 && !s.replay_nvenc,
            detail: false, section: "", quick: None,
            input: Input::Choices(&["5 seconds", "10 seconds"]),
            read: |s| usize::from(s.replay_seconds == 10).to_string(),
            write: |s,v| { if s.replay_seconds == 0 || s.replay_nvenc { return Ok(()); } s.replay_seconds = match v { "0" => 5, "1" => 10, _ => anyhow::bail!("Choose a rewind duration") }; Ok(()) },
        }.section("Clips"),
        number!(
            "Rewind history",
            "Seconds available in F9 (5–120).",
            nvenc_history,
            |v| (5..=120).contains(&v),
            "Enter 5 to 120 seconds"
        ).when(|s| s.replay_seconds > 0 && s.replay_nvenc).section("Clips"),
        toggle!(
            "Memory saver",
            "Use a smaller H.264 replay buffer. Precise trims can take longer to save.",
            replay_memory_saver
        ).when(|s| s.replay_seconds > 0 && s.replay_nvenc).section("Clips"),
        number!(
            "Before F4",
            "Seconds before the highlight (0–120).",
            nvenc_before,
            |v| v <= 120,
            "Enter 0 to 120 seconds"
        ).when(|s| s.replay_seconds > 0 && s.replay_nvenc).section("Clips"),
        number!(
            "After F4",
            "Seconds after the highlight (0–60).",
            nvenc_after,
            |v| v <= 60,
            "Enter 0 to 60 seconds"
        ).when(|s| s.replay_seconds > 0 && s.replay_nvenc).section("Clips"),
        choices!("Clip picture","Enhanced samples the processed picture, including frame gen.",replay_effects,["Clean capture"=>false,"Enhanced"=>true]).when(|s| s.replay_seconds > 0).section("Clips"),
        choices!("Clip color", "HDR preview saves a 10-bit HEVC clip plus an SDR share copy. Slow motion saves SDR.",replay_hdr, ["SDR" => false, "HDR + SDR" => true]).when(|s| s.replay_seconds > 0 && s.replay_nvenc && s.replay_effects).section("Clips"),
        number!(
            "Before F4",
            "Seconds before the clip key · 0–15.",
            clip_before,
            |v| v <= 15,
            "Enter 0 to 15 seconds"
        ).when(|s| s.replay_seconds > 0 && !s.replay_nvenc).section("Clips"),
        number!(
            "After F4",
            "Seconds to keep playing after the clip key · 0–10.",
            clip_after,
            |v| v <= 10,
            "Enter 0 to 10 seconds"
        ).when(|s| s.replay_seconds > 0 && !s.replay_nvenc).section("Clips"),
        Field {
            label: "Save folder",
            applies: |_| true,
            detail: false, section: "", quick: None,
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
        }.advanced().section("Clips"),
    ],
    &[
        choices!(
            "Fullscreen toolbar", "Windowed controls stay below the preview.", overlay,
            ["On hover" => Overlay::Auto, "Always" => Overlay::Always, "Hidden" => Overlay::Hidden]
        ),
        choices!(
            "Toolbar edge", "Reveal the controls near this edge.", overlay_position,
            ["Bottom" => BarPosition::Bottom, "Top" => BarPosition::Top]
        ).when(|s| s.overlay != Overlay::Hidden),
        number!(
            "Hide delay",
            "How long controls stay visible, in milliseconds.",
            overlay_timeout_ms,
            |v| (250..=10000).contains(&v),
            "Enter a delay from 250 to 10000 ms"
        ).when(|s| s.overlay == Overlay::Auto).advanced(),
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
        ).advanced(),
    ],
    &[
        toggle!(
            "Performance overlay",
            "Press O to show or hide performance stats.",
            stats
        ),
        dropdown(choices!(
            "HUD position", "Drag the overlay to place it anywhere.", stats_corner,
            ["Top left" => Corner::TopLeft, "Top right" => Corner::TopRight, "Bottom left" => Corner::BottomLeft, "Bottom right" => Corner::BottomRight, "Custom" => Corner::Custom]
        )).when(|s| s.stats),
        toggle!(
            "Frame timing",
            "Capture, estimated game FPS and output rates.",
            hud_timing
        ).when(|s| s.stats),
        toggle!("CPU usage", "Total processor utilization.", hud_cpu).when(|s| s.stats),
        toggle!(
            "Memory usage",
            "Physical RAM in use and app working set.",
            hud_memory
        ).when(|s| s.stats),
        toggle!(
            "GPU usage and VRAM",
            "Busiest GPU engine and dedicated memory.",
            hud_gpu
        ).when(|s| s.stats),
        slider!(
            "HUD size",
            "Drag an edge or corner · 75–150%",
            hud_scale_percent,
            75,
            150
        ).when(|s| s.stats),
        choices!("Windowed performance", "Fullscreen uses your floating HUD position.", hud_docked,
            ["Floating HUD" => false, "Right dock" => true]).when(|s| s.stats),
        toggle!(
            "Frame pacing graph",
            "Show uneven frame times and skipped frames.",
            hud_pacing
        ).when(|s| s.stats).advanced(),
        toggle!(
            "Compact HUD",
            "Output FPS and latency. Hold F6 for full details.",
            hud_compact
        ).when(|s| s.stats),
    ],
    &[
        Field {
            label: "Video input",
            applies: |_| true,
            detail: false, section: "", quick: None,
            hint: "Choose your capture card.",
            input: Input::Device(super::devices::Kind::Video),
            read: |s| s.device.clone(),
            write: |s, v| {
                s.device = v.to_owned();
                Ok(())
            },
        },
        action(
            "USB capture mode",
            "Choose a size and frame rate offered by your card.",
            Input::NativeMode,
        ),
        Field {
            label: "Audio input",
            applies: |_| true,
            detail: false, section: "", quick: None,
            hint: "Choose where the game sound comes from.",
            input: Input::Device(super::devices::Kind::Input),
            read: |s| s.audio_input.clone(),
            write: |s, v| {
                s.audio_input = v.to_owned();
                Ok(())
            },
        }.section("Audio"),
        Field {
            label: "Playback device",
            applies: |_| true,
            detail: false, section: "", quick: None,
            hint: "Where HDMI audio should play.",
            input: Input::Device(super::devices::Kind::Output),
            read: |s| s.audio_output.clone().unwrap_or_default(),
            write: |s, v| {
                s.audio_output = (!v.is_empty()).then(|| v.to_owned());
                Ok(())
            },
        }.section("Audio"),
        toggle!(
            "Allow nearest mode",
            "Use the closest advertised size and rate.",
            auto_capture_mode
        ).advanced(),
        number!(
            "Capture width",
            "Even pixels · 16–8192",
            width,
            |v: u32| (16..=8192).contains(&v) && v.is_multiple_of(2),
            "Enter an even width from 16 to 8192"
        ).advanced(),
        number!(
            "Capture height",
            "Even pixels · 16–4320",
            height,
            |v: u32| (16..=4320).contains(&v) && v.is_multiple_of(2),
            "Enter an even height from 16 to 4320"
        ).advanced(),
        number!(
            "Capture rate",
            "Frames per second · fractional rates supported",
            fps,
            |v| (1.0..=240.0).contains(&v),
            "Enter a rate from 1 to 240"
        ).advanced(),
        Field {
            label: "Pixel format",
            applies: |_| true,
            detail: false, section: "", quick: None,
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
        }.advanced(),
        action(
            "Capture connection",
            "Reconnect video and check HDR again.",
            Input::ResyncCapture,
        ),
        toggle!(
            "Reconnect automatically",
            "Retry the selected video and audio devices after signal loss.",
            auto_reconnect
        ),
        toggle!(
            "Record game audio",
            "Include the game mix in clips independently of speaker volume.",
            record_game_audio
        ).section("Audio"),
        slider!(
            "Game recording level",
            "Level of the saved game track.",
            game_record_level,
            0,
            100
        ).when(|s| s.record_game_audio && s.audio_input != "off").section("Audio"),
        Field {
            label: "Mic input",
            applies: |_| true,
            detail: false, section: "", quick: None,
            hint: "Optional PC input recorded as its own AAC track. Mic monitoring is off.",
            input: Input::Device(super::devices::Kind::Input),
            read: |s| s.mic_input.clone(),
            write: |s, v| {
                s.mic_input = v.to_owned();
                Ok(())
            },
        }.section("Audio"),
        slider!(
            "Mic recording level",
            "Applies to the mic track only.",
            mic_volume,
            0,
            100
        ).when(|s| s.mic_input != "off").section("Audio"),
    ],
    &[
        action(
            "Saved profiles",
            "Choose a profile, then click Load. Keys 1–9 load directly.",
            Input::ProfileList,
        ),
        action(
            "Profile name",
            "Edit the name, then click Save.",
            Input::ProfileName,
        ).advanced(),
        action(
            "Profile actions",
            "Load to play. Save here replaces this profile.",
            Input::ProfileActions,
        ),
        action(
            "New profile",
            "Give your current setup a name, then click Create.",
            Input::NewProfile,
        ),
        choices!("Save profile with", "Choose what a new profile remembers.", profile_scope,
            ["Picture only" => crate::profiles::Scope::Effects, "Include devices" => crate::profiles::Scope::Full, "Auto by input" => crate::profiles::Scope::Auto]).advanced(),
    ],
    &[
        choices!("Original side", "Hold C to show the original on this side.", compare_side,
          ["Left" => OriginalSide::Left, "Right" => OriginalSide::Right, "Top" => OriginalSide::Top, "Bottom" => OriginalSide::Bottom]),
        slider!(
            "Divider position",
            "Move the split between original and enhanced video.",
            compare_divider,
            5,
            95
        ),
        toggle!(
            "Frame generation",
            "Show interpolated motion when frame gen is active.",
            compare_fg
        ).advanced(),
        toggle!(
            "DLSS 5",
            "Include the active neural rendering blend.",
            compare_neural
        ).advanced(),
        toggle!(
            "RTX Video Super Resolution",
            "Include the active RTX video enhancement.",
            compare_rtx
        ).advanced(),
        toggle!(
            "Upscaling filter",
            "Include your selected filter and its sharpening.",
            compare_filter
        ).advanced(),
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
            (2, "Rewind history", "1"),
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
    fn truehdr_slider_values_follow_the_saved_profile() -> Result<()> {
        use crate::config::{Hdr, HdrControls};
        let mut settings = Settings {
            hdr: Hdr::Rtx,
            ..Settings::default()
        };
        for (label, value, min, max) in [
            ("Peak brightness (nits)", 1050, 400, 2000),
            ("Midtone brightness", 64, 10, 100),
            ("HDR contrast", 117, 0, 200),
            ("HDR saturation", 82, 0, 200),
        ] {
            let field = PAGES[RTX].iter().find(|f| f.label == label).unwrap();
            assert!(field.in_section(RTX, 0) && (field.applies)(&settings));
            assert!(matches!(field.input, Input::Slider(a, b) if a == min && b == max));
            assert!((field.write)(&mut settings, &(max + 1).to_string()).is_err());
            (field.write)(&mut settings, &value.to_string())?;
            assert_eq!((field.read)(&settings), value.to_string());
            assert!(!(field.applies)(&Settings {
                hdr: Hdr::Native,
                ..Default::default()
            }));
        }
        let tuned = settings.hdr_controls;
        settings.profiles[0].effects = crate::profiles::Effects::capture(&settings);
        let mut json = serde_json::to_value(&settings)?;
        json["profiles"][1]["effects"]
            .as_object_mut()
            .unwrap()
            .remove("hdr_controls");
        let mut restored: Settings = serde_json::from_value(json)?;
        assert!(crate::profiles::recall(&mut restored, 1));
        assert_eq!(restored.hdr_controls, HdrControls::default());
        assert!(crate::profiles::recall(&mut restored, 0));
        assert_eq!(restored.hdr_controls, tuned);
        Ok(())
    }

    #[test]
    fn all_frame_generators_can_select_and_leave_a_target_without_changing_the_saved_multiplier()
    -> Result<()> {
        let output = &PAGES[0][FG_OUTPUT];
        let multiplier = &PAGES[0][FG_MULTIPLIER];
        let mut s = Settings {
            framegen: true,
            fg_multiplier: 3,
            ..Default::default()
        };
        for engine in [
            Engine::Auto,
            Engine::Nvidia,
            Engine::OpticalFlow,
            Engine::Nvoffruc,
            Engine::Fsr31,
            Engine::Dlss,
            Engine::Xess,
        ] {
            s.engine = engine;
            assert!((output.applies)(&s));
            for selection in ["1", "2", "3"] {
                (output.write)(&mut s, selection)?;
                assert_eq!((output.read)(&s), selection);
                assert!(!(multiplier.applies)(&s));
            }
            (output.write)(&mut s, "0")?;
            assert_eq!((multiplier.applies)(&s), !engine.experimental());
            assert_eq!(s.fg_multiplier, 3);
        }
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
        let selector = &PAGES[RTX][1];
        let strength = PAGES[RTX]
            .iter()
            .find(|f| {
                f.label == "Filter sharpness"
                    && (f.applies)(&Settings {
                        scale: Scale::Nis,
                        ..Settings::default()
                    })
            })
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
        let selector = &PAGES[RTX][1];
        let strength = PAGES[RTX]
            .iter()
            .find(|f| {
                f.label == "Filter sharpness"
                    && (f.applies)(&Settings {
                        scale: Scale::Fsr31,
                        ..Settings::default()
                    })
            })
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
