use std::path::PathBuf;

use anyhow::{Context, Result, ensure};
use clap::{Parser, ValueEnum};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Deserialize, Serialize, ValueEnum, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum Scale {
    Nearest,
    Linear,
    Sharp,
    Fsr1,
    Nis,
    Fsr31,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
#[repr(u32)]
pub enum OriginalSide {
    Left,
    Right,
    Top,
    Bottom,
}

impl OriginalSide {
    pub fn horizontal_axis(self) -> bool {
        matches!(self, Self::Left | Self::Right)
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::Left => "Original left",
            Self::Right => "Original right",
            Self::Top => "Original top",
            Self::Bottom => "Original bottom",
        }
    }
}

impl Scale {
    pub fn sharpness(self, settings: &Settings) -> Option<u32> {
        match self {
            Self::Sharp => Some(settings.sharp_strength),
            Self::Fsr1 => Some(settings.fsr_sharpness),
            Self::Nis => Some(settings.nis_sharpness),
            Self::Fsr31 => Some(settings.fsr31_sharpness),
            Self::Nearest | Self::Linear => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Nearest => "Nearest",
            Self::Linear => "Linear",
            Self::Sharp => "Sharp",
            Self::Fsr1 => "FSR 1",
            Self::Nis => "NIS",
            Self::Fsr31 => "FSR 3.1.6",
        }
    }

    pub fn next(self) -> Self {
        match self {
            Self::Nearest => Self::Linear,
            Self::Linear => Self::Sharp,
            Self::Sharp => Self::Fsr1,
            Self::Fsr1 => Self::Nis,
            Self::Nis => Self::Fsr31,
            Self::Fsr31 => Self::Nearest,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, ValueEnum, PartialEq, Eq)]
pub enum FrameTarget {
    #[default]
    #[serde(rename = "fixed")]
    Fixed,
    #[value(name = "60")]
    #[serde(rename = "60")]
    Fps60,
    #[value(name = "90")]
    #[serde(rename = "90")]
    Fps90,
    #[value(name = "120")]
    #[serde(rename = "120")]
    Fps120,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum FgTiming {
    #[default]
    Standard,
    LowLatency,
    Fastest,
    RealFrameFirst,
}

impl FgTiming {
    pub fn predicts(self, settings: &Settings) -> bool {
        self.active(settings) == Self::RealFrameFirst
            && matches!(settings.engine, Engine::Auto | Engine::Nvidia)
    }

    pub fn active(self, settings: &Settings) -> Self {
        if !settings.vsync && settings.target_fps == FrameTarget::Fps90 {
            self
        } else {
            Self::Standard
        }
    }
}

impl FrameTarget {
    pub fn fps(self) -> Option<u32> {
        match self {
            Self::Fixed => None,
            Self::Fps60 => Some(60),
            Self::Fps90 => Some(90),
            Self::Fps120 => Some(120),
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, ValueEnum, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum Cadence {
    Native,
    Deduplicate,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, ValueEnum, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum Quality {
    Low,
    Medium,
    High,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, ValueEnum, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum Overlay {
    #[default]
    Auto,
    Always,
    Hidden,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, ValueEnum, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum Corner {
    #[default]
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
    Custom,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, ValueEnum, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum Engine {
    #[default]
    Auto,
    Nvidia,
    OpticalFlow,
    Nvoffruc,
    Dlss,
    Fsr31,
    Xess,
}

impl Engine {
    pub fn experimental(self) -> bool {
        matches!(self, Self::Dlss | Self::Fsr31 | Self::Xess | Self::Nvoffruc)
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, ValueEnum, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum Sharpen {
    #[default]
    Off,
    Cas,
    Luma,
}
#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, ValueEnum, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum RtxMode {
    Low,
    Medium,
    High,
    Ultra,
    GameLow,
    GameMedium,
    GameHigh,
    GameUltra,
    #[default]
    StreamingMedium,
    StreamingUltra,
    DenoiseLow,
    DenoiseMedium,
    DenoiseHigh,
    DenoiseUltra,
    DeblurLow,
    DeblurMedium,
    DeblurHigh,
    DeblurUltra,
}

impl RtxMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::Low => "Upscale · Low",
            Self::Medium => "Upscale · Medium",
            Self::High => "Upscale · High",
            Self::Ultra => "Upscale · Ultra",
            Self::DenoiseLow => "Denoise · Low",
            Self::DenoiseMedium => "Denoise · Medium",
            Self::DenoiseHigh => "Denoise · High",
            Self::DenoiseUltra => "Denoise · Ultra",
            Self::DeblurLow => "Deblur · Low",
            Self::DeblurMedium => "Deblur · Medium",
            Self::DeblurHigh => "Deblur · High",
            Self::DeblurUltra => "Deblur · Ultra",
            Self::GameLow => "High bitrate · Low",
            Self::GameMedium => "High bitrate · Medium",
            Self::GameHigh => "High bitrate · High",
            Self::GameUltra => "High bitrate · Ultra",
            Self::StreamingMedium => "Streaming · Medium",
            Self::StreamingUltra => "Streaming · Ultra",
        }
    }

    pub fn sdk_value(self) -> u32 {
        match self {
            Self::Low => 1,
            Self::Medium => 2,
            Self::High => 3,
            Self::Ultra => 4,
            Self::DenoiseLow => 8,
            Self::DenoiseMedium => 9,
            Self::DenoiseHigh => 10,
            Self::DenoiseUltra => 11,
            Self::DeblurLow => 12,
            Self::DeblurMedium => 13,
            Self::DeblurHigh => 14,
            Self::DeblurUltra => 15,
            Self::GameLow => 16,
            Self::GameMedium => 17,
            Self::GameHigh => 18,
            Self::GameUltra => 19,
            Self::StreamingMedium => 21,
            Self::StreamingUltra => 23,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, ValueEnum, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum BarPosition {
    Top,
    #[default]
    Bottom,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum Hdr {
    #[default]
    Off,
    Native,
    Rtx,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct HdrControls {
    pub peak_nits: u32,
    pub middle_gray: u32,
    pub contrast: u32,
    pub saturation: u32,
}

impl Default for HdrControls {
    fn default() -> Self {
        Self {
            peak_nits: 650,
            middle_gray: 50,
            contrast: 100,
            saturation: 100,
        }
    }
}

impl HdrControls {
    pub fn valid(self) -> bool {
        (400..=2000).contains(&self.peak_nits)
            && (10..=100).contains(&self.middle_gray)
            && self.contrast <= 200
            && self.saturation <= 200
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum EffectColor {
    #[default]
    MatchInput,
    Sdr,
}

impl EffectColor {
    pub fn label(self, hdr_input: bool) -> &'static str {
        if hdr_input && self == Self::MatchInput {
            "HDR"
        } else {
            "SDR"
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    pub smart_strength: u32,
    pub deband_strength: u32,
    pub hdr: Hdr,
    pub hdr_controls: HdrControls,
    pub sharpen: Sharpen,
    pub sharpen_strength: u32,
    pub sharpen_radius: u32,
    pub sharpen_threshold: u32,
    pub color_look: crate::looks::Look,
    pub color_strength: u32,
    pub cube_path: String,
    pub protect_subtitles: bool,
    pub protect_map: bool,
    pub subtitle_region: [f32; 4],
    pub map_sample: Option<crate::looks::MapSample>,
    pub night_strength: u32,
    pub replay_seconds: u32,
    pub replay_hd: bool,
    pub replay_nvenc: bool,
    pub nvenc_fps: u32,
    pub replay_memory_saver: bool,
    pub nvenc_history: u32,
    pub nvenc_before: u32,
    pub nvenc_after: u32,
    pub replay_effects: bool,
    pub replay_hdr: bool,
    pub clip_before: u32,
    pub clip_after: u32,
    pub media_folder: String,
    #[serde(default = "crate::profiles::defaults")]
    pub profiles: Vec<crate::profiles::Profile>,
    pub preferred_profile: Option<usize>,
    pub profile_scope: crate::profiles::Scope,
    pub render_adapter: Option<String>,
    pub auto_capture_mode: bool,
    pub auto_reconnect: bool,
    pub idle_pause_minutes: u32,
    pub idle_pause_watch_picture: bool,
    pub device: String,
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    pub pixel_format: Option<String>,
    pub audio_input: String,
    pub mic_input: String,
    pub mic_volume: u32,
    pub record_game_audio: bool,
    pub game_record_level: u32,
    pub audio_output: Option<String>,
    pub audio_delay_ms: u32,
    pub volume: u32,
    pub volume_step: u32,
    pub fullscreen: bool,
    pub window_fill: bool,
    pub remember_window: bool,
    pub window_placement: Option<WindowPlacement>,
    pub settings_position: Option<[f64; 2]>,
    pub compare_side: OriginalSide,
    pub compare_divider: u32,
    pub compare_fg: bool,
    pub compare_neural: bool,
    pub compare_rtx: bool,
    pub compare_filter: bool,
    pub neural: bool,
    pub neural_strength: u32,
    pub neural_height: u32,
    pub neural_runtime_dir: Option<PathBuf>,
    pub dlss_fg_runtime_dir: Option<PathBuf>,
    pub nvidia_runtimes: Option<crate::nvidia_discovery::Runtimes>,
    pub vsync: bool,
    pub scale: Scale,
    pub fsr_sharpness: u32,
    pub sharp_strength: u32,
    pub nis_sharpness: u32,
    pub fsr31_sharpness: u32,
    pub framegen: bool,
    pub cadence: Cadence,
    pub quality: Quality,
    pub vfg_rate_priority: bool,
    pub sdk_dir: Option<PathBuf>,
    pub engine: Engine,
    pub overlay: Overlay,
    pub stats: bool,
    pub stats_corner: Corner,
    pub hud_position: [f64; 2],
    pub hud_docked: bool,
    pub show_keybinds: bool,
    pub hud_timing: bool,
    pub hud_pacing: bool,
    pub hud_compact: bool,
    pub hud_cpu: bool,
    pub hud_memory: bool,
    pub hud_gpu: bool,
    pub hud_scale_percent: u32,
    pub rtx: bool,
    pub rtx_color: EffectColor,
    pub neural_color: EffectColor,
    pub rtx_mode: RtxMode,
    pub rtx_strength: u32,
    pub rtx_height: u32,
    pub rtx_sdk_dir: Option<PathBuf>,
    pub target_fps: FrameTarget,
    pub fg_multiplier: u32,
    pub duplicate_threshold: f32,
    pub fg_budget_percent: u32,
    pub fg_scene_detection: bool,
    pub fg_deghost_strength: u32,
    pub fg_timing: FgTiming,
    pub frame_warp: bool,
    pub warp_ms: u32,
    pub warp_strength: u32,
    pub warp_generated_only: bool,
    pub window_width: u32,
    pub window_height: u32,
    pub overlay_position: BarPosition,
    pub overlay_timeout_ms: u64,
}

pub const fn default_deghost_strength() -> u32 {
    55
}
pub const fn default_neural_strength() -> u32 {
    50
}
pub const fn default_neural_height() -> u32 {
    720
}

pub const fn default_color_strength() -> u32 {
    75
}
pub const fn default_nis_sharpness() -> u32 {
    50
}

pub const fn default_fsr_sharpness() -> u32 {
    75
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            profiles: crate::profiles::defaults(),
            smart_strength: 0,
            deband_strength: 0,
            hdr: Hdr::Off,
            hdr_controls: Default::default(),
            sharpen: Sharpen::Off,
            sharpen_strength: 50,
            sharpen_radius: 1,
            sharpen_threshold: 4,
            color_look: Default::default(),
            color_strength: default_color_strength(),
            cube_path: String::new(),
            subtitle_region: crate::looks::default_subtitle_region(),
            protect_subtitles: false,
            protect_map: false,
            map_sample: None,
            night_strength: 0,
            replay_seconds: 0,
            replay_hd: false,
            replay_nvenc: false,
            nvenc_fps: 60,
            replay_memory_saver: false,
            nvenc_history: 30,
            nvenc_before: 20,
            nvenc_after: 5,
            replay_effects: false,
            replay_hdr: false,
            clip_before: 8,
            clip_after: 2,
            media_folder: String::new(),
            preferred_profile: None,
            profile_scope: crate::profiles::Scope::Effects,
            render_adapter: None,
            auto_capture_mode: false,
            auto_reconnect: true,
            idle_pause_minutes: 5,
            idle_pause_watch_picture: true,
            device: "Elgato HD60 X".into(),
            width: 1920,
            height: 1080,
            fps: 60.0,
            pixel_format: None,
            mic_input: "off".into(),
            mic_volume: 100,
            record_game_audio: true,
            game_record_level: 100,
            audio_input: "Elgato HD60 X".into(),
            audio_output: None,
            audio_delay_ms: 0,
            volume: 70,
            volume_step: 5,
            fullscreen: false,
            window_fill: false,
            remember_window: false,
            window_placement: None,
            settings_position: None,
            compare_side: OriginalSide::Left,
            compare_divider: 50,
            compare_fg: true,
            compare_neural: true,
            compare_rtx: true,
            compare_filter: true,
            neural: false,
            neural_strength: default_neural_strength(),
            neural_height: default_neural_height(),
            neural_runtime_dir: None,
            dlss_fg_runtime_dir: None,
            nvidia_runtimes: None,
            vsync: true,
            scale: Scale::Linear,
            fsr_sharpness: default_fsr_sharpness(),
            sharp_strength: 42,
            nis_sharpness: default_nis_sharpness(),
            fsr31_sharpness: default_fsr_sharpness(),
            framegen: false,
            cadence: Cadence::Deduplicate,
            quality: Quality::Low,
            vfg_rate_priority: true,
            sdk_dir: None,
            engine: Engine::Auto,
            overlay: Overlay::Auto,
            stats: false,
            stats_corner: Corner::TopLeft,
            hud_position: [0.5, 0.5],
            hud_docked: false,
            show_keybinds: true,
            hud_timing: true,
            hud_pacing: false,
            hud_compact: false,
            hud_cpu: true,
            hud_memory: true,
            hud_gpu: true,
            hud_scale_percent: 100,
            rtx: false,
            rtx_color: Default::default(),
            neural_color: Default::default(),
            rtx_mode: RtxMode::StreamingMedium,
            rtx_strength: 100,
            rtx_height: 1440,
            rtx_sdk_dir: None,
            target_fps: FrameTarget::Fixed,
            fg_multiplier: 2,
            duplicate_threshold: 0.16,
            fg_budget_percent: 100,
            fg_scene_detection: true,
            fg_deghost_strength: default_deghost_strength(),
            fg_timing: FgTiming::Standard,
            frame_warp: false,
            warp_ms: 8,
            warp_strength: 70,
            warp_generated_only: false,
            window_width: 860,
            window_height: 560,
            overlay_position: BarPosition::Bottom,
            overlay_timeout_ms: 1450,
        }
    }
}

#[derive(Debug, Parser)]
#[command(about = "Low-latency HDMI capture viewer")]
pub struct Args {
    /// Use a specific JSON settings file.
    #[arg(long, value_name = "PATH")]
    pub config: Option<PathBuf>,
    /// Enumerate video and audio devices without starting a capture stream.
    #[arg(long)]
    pub list_devices: bool,
    /// List the selected capture device's Windows video modes.
    #[arg(long)]
    pub list_modes: bool,
    /// Capture a test pattern instead of opening the capture card.
    #[arg(long, conflicts_with_all = ["list_devices", "list_modes"])]
    pub test_pattern: bool,
    /// Run a timed capture or synthetic benchmark with the preview window hidden.
    #[arg(long, requires = "seconds", conflicts_with = "fullscreen")]
    pub background_test: bool,
    /// Exact hidden presentation surface in pixels, independent of desktop size and controls.
    #[arg(long, requires = "background_test", value_name = "WIDTHxHEIGHT", value_parser = parse_test_output)]
    pub test_output_size: Option<(u32, u32)>,
    /// Pan a textured scene back and forth for camera prediction checks.
    #[arg(long, requires = "test_pattern", conflicts_with_all=["test_pattern_hdr","test_pattern_hud","test_pattern_dropout","test_pattern_cadence"])]
    pub test_pattern_pan: bool,
    /// Repeat each test image this many times on the simulated capture feed.
    #[arg(long, requires = "test_pattern", value_parser = clap::value_parser!(u32).range(1..=8))]
    pub test_pattern_repeat: Option<u32>,
    /// Cycle the moving scene through 30, 24, 20, 60 FPS and a still picture on a 60 Hz feed.
    #[arg(
        long,
        requires = "test_pattern",
        conflicts_with = "test_pattern_repeat"
    )]
    pub test_pattern_cadence: bool,
    /// Interrupt the virtual card after two seconds to test automatic reconnection.
    #[arg(long, requires = "test_pattern", conflicts_with_all = ["test_pattern_repeat", "test_pattern_cadence"])]
    pub test_pattern_dropout: bool,
    /// Moving gameplay, a framed minimap, outlined text and periodic menu cuts.
    #[arg(long, requires = "test_pattern", conflicts_with_all=["test_pattern_cadence","test_pattern_dropout"])]
    pub test_pattern_hud: bool,
    /// Add a banded sky to the moving HUD scene for debanding comparisons.
    #[arg(long, requires = "test_pattern_hud")]
    pub test_pattern_fog: bool,
    /// Generate a moving 10-bit PQ signal without opening a capture card.
    #[arg(long, requires = "test_pattern", conflicts_with_all = ["test_pattern_hud","test_pattern_dropout","test_pattern_cadence"])]
    pub test_pattern_hdr: bool,
    /// Generate separate game and mic test tones without opening audio endpoints.
    #[arg(long, requires = "test_pattern")]
    pub test_pattern_audio: bool,
    /// Check the selected mode. Add --seconds to validate live samples without creating a window.
    #[arg(long)]
    pub probe: bool,
    /// End preview after this many seconds and print timing statistics.
    #[arg(long, value_parser = clap::value_parser!(u64).range(1..=3600))]
    pub seconds: Option<u64>,
    /// Print software frame timing and also write per-frame CSV.
    #[arg(long, value_name = "PATH")]
    pub timing_csv: Option<PathBuf>,
    #[arg(long)]
    pub device: Option<String>,
    /// Require this exact DXGI graphics adapter name for rendering and effects.
    #[arg(long, value_name = "NAME")]
    pub render_adapter: Option<String>,
    #[arg(long, value_name = "WIDTHxHEIGHT")]
    pub size: Option<String>,
    #[arg(long)]
    pub fps: Option<f64>,
    #[arg(long, value_name = "NV12|YUY2|UYVY|RGB32|MJPG|P010")]
    pub pixel_format: Option<String>,
    #[arg(long)]
    pub audio_input: Option<String>,
    #[arg(long)]
    pub audio_output: Option<String>,
    #[arg(long)]
    pub audio_delay_ms: Option<u32>,
    #[arg(long, value_parser = clap::value_parser!(u32).range(0..=100))]
    pub volume: Option<u32>,
    #[arg(long)]
    pub no_audio: bool,
    #[arg(long, conflicts_with = "windowed")]
    pub fullscreen: bool,
    #[arg(long)]
    pub windowed: bool,
    #[arg(long)]
    pub no_vsync: bool,
    #[arg(long, value_enum)]
    pub scale: Option<Scale>,
    /// Sharpen the FSR 1 upscaled image, from 0 (off) to 100.
    #[arg(long, value_parser = clap::value_parser!(u32).range(0..=100))]
    pub fsr_sharpness: Option<u32>,
    /// NVIDIA Image Scaling sharpness, from 0 to 100.
    #[arg(long, value_parser = clap::value_parser!(u32).range(0..=100))]
    pub nis_sharpness: Option<u32>,
    /// Sharpen the FSR 3.1.6 temporal output from 0 (off) to 100.
    #[arg(long, value_parser = clap::value_parser!(u32).range(0..=100))]
    pub fsr31_sharpness: Option<u32>,
    #[arg(long, conflicts_with = "no_framegen")]
    pub framegen: bool,
    #[arg(long)]
    pub no_framegen: bool,
    #[arg(long, value_enum)]
    pub cadence: Option<Cadence>,
    #[arg(long, value_enum)]
    pub quality: Option<Quality>,
    #[arg(long, value_enum)]
    pub engine: Option<Engine>,
    #[arg(long, value_enum)]
    pub overlay: Option<Overlay>,
    #[arg(long, conflicts_with = "no_stats")]
    pub stats: bool,
    #[arg(long)]
    pub no_stats: bool,
    #[arg(long, value_enum)]
    pub stats_corner: Option<Corner>,
    /// Enable NVIDIA RTX Video Super Resolution.
    #[arg(long, conflicts_with = "no_rtx")]
    pub rtx: bool,
    #[arg(long)]
    pub no_rtx: bool,
    #[arg(long, value_enum)]
    pub rtx_mode: Option<RtxMode>,
    /// RTX enhancement strength, as a percentage.
    #[arg(long, value_parser = clap::value_parser!(u32).range(0..=100))]
    pub rtx_strength: Option<u32>,
    /// RTX output height. Use 0 to follow the monitor when a capture session is opened.
    #[arg(long)]
    pub rtx_height: Option<u32>,
    #[arg(long, value_name = "PATH")]
    pub rtx_sdk_dir: Option<PathBuf>,
    #[arg(long, value_parser = clap::value_parser!(u32).range(2..=8))]
    pub fg_multiplier: Option<u32>,
    /// Select fixed interpolation or a cadence-aware output FPS target.
    #[arg(long, value_enum, conflicts_with = "fg_multiplier")]
    pub target_fps: Option<FrameTarget>,
    #[arg(long)]
    pub duplicate_threshold: Option<f32>,
    /// Percentage of each interpolation slot available for inference.
    #[arg(long, value_parser = clap::value_parser!(u32).range(25..=100))]
    pub fg_budget_percent: Option<u32>,
    /// Allow frame generation across abrupt changes of scene.
    #[arg(long)]
    pub no_fg_scene_detection: bool,
    #[arg(long)]
    pub window_size: Option<String>,
    #[arg(long, value_enum)]
    pub overlay_position: Option<BarPosition>,
    #[arg(long)]
    pub overlay_timeout_ms: Option<u64>,
    /// Directory of the NVIDIA Maxine VFX SDK runtime, or its bin folder.
    #[arg(long, value_name = "PATH")]
    pub sdk_dir: Option<PathBuf>,
    /// Save the current options to the settings file.
    #[arg(long)]
    pub save: bool,
}

fn default_config_path(exe: &std::path::Path) -> Result<PathBuf> {
    let dir = exe.parent().context("Missing executable directory")?;
    let portable = dir.join("settings.local.json");
    if portable.is_file() {
        return Ok(portable);
    }
    // A source build can use the same configuration as the portable executable.
    if let Some(target) = dir.parent()
        && target.file_name().is_some_and(|name| name == "target")
        && let Some(repo) = target.parent()
        && repo.join("Cargo.toml").is_file()
        && repo.join("settings.local.json").is_file()
    {
        return Ok(repo.join("settings.local.json"));
    }
    Ok(
        PathBuf::from(std::env::var_os("LOCALAPPDATA").context("LOCALAPPDATA is missing")?)
            .join("ViceCapture")
            .join("settings.json"),
    )
}

fn parse_test_output(text: &str) -> Result<(u32, u32)> {
    let (width, height) = text.split_once('x').context("Use WIDTHxHEIGHT")?;
    let size = (width.parse()?, height.parse()?);
    ensure!(
        (16..=8192).contains(&size.0) && (16..=4320).contains(&size.1),
        "Use 16–8192 pixels wide and 16–4320 pixels high"
    );
    Ok(size)
}

impl Args {
    pub fn pattern(&self) -> Option<crate::capture::Pattern> {
        self.test_pattern.then(|| {
            if self.test_pattern_pan {
                crate::capture::Pattern::Pan(self.test_pattern_repeat.unwrap_or(2))
            } else if self.test_pattern_hdr {
                crate::capture::Pattern::Hdr(self.test_pattern_repeat.unwrap_or(1))
            } else if self.test_pattern_hud {
                crate::capture::Pattern::Hud {
                    repeat: self.test_pattern_repeat.unwrap_or(2),
                    banded_sky: self.test_pattern_fog,
                }
            } else if self.test_pattern_dropout {
                crate::capture::Pattern::Dropout
            } else if self.test_pattern_cadence {
                crate::capture::Pattern::VariableCadence
            } else {
                crate::capture::Pattern::Motion(self.test_pattern_repeat.unwrap_or(1))
            }
        })
    }

    pub fn settings(&self) -> Result<(PathBuf, Settings)> {
        let path = match &self.config {
            Some(path) => path.clone(),
            None => default_config_path(&std::env::current_exe()?)?,
        };
        let mut settings = read(&path)?;
        if let Some(slot) = settings.preferred_profile
            && !crate::profiles::recall(&mut settings, slot)
        {
            settings.preferred_profile = None;
        }
        self.apply_options(&mut settings)?;
        Ok((path, settings))
    }

    pub fn apply_options(&self, settings: &mut Settings) -> Result<()> {
        if let Some(size) = &self.size {
            let (width, height) = size
                .split_once('x')
                .context("Use WIDTHxHEIGHT for --size")?;
            settings.width = width.parse().context("Invalid width")?;
            settings.height = height.parse().context("Invalid height")?;
        }
        if let Some(adapter) = &self.render_adapter {
            settings.render_adapter = Some(adapter.clone());
        }
        if let Some(device) = &self.device {
            settings.device = device.clone();
        }
        if let Some(fps) = self.fps {
            settings.fps = fps;
        }
        if let Some(fmt) = &self.pixel_format {
            settings.pixel_format = Some(fmt.to_ascii_uppercase());
        }
        if let Some(input) = &self.audio_input {
            settings.audio_input = input.clone();
        }
        if let Some(output) = &self.audio_output {
            settings.audio_output = Some(output.clone());
        }
        if let Some(delay) = self.audio_delay_ms {
            settings.audio_delay_ms = delay;
        }
        if let Some(volume) = self.volume {
            settings.volume = volume;
        }
        if let Some(sharpness) = self.fsr_sharpness {
            settings.fsr_sharpness = sharpness;
        }
        ensure!(
            settings.fsr_sharpness <= 100,
            "FSR sharpness must be 0–100%"
        );
        if let Some(sharpness) = self.nis_sharpness {
            settings.nis_sharpness = sharpness;
        }
        ensure!(
            settings.nis_sharpness <= 100,
            "NIS sharpness must be 0–100%"
        );
        if let Some(sharpness) = self.fsr31_sharpness {
            settings.fsr31_sharpness = sharpness;
        }
        ensure!(
            settings.fsr31_sharpness <= 100,
            "FSR 3.1.6 sharpness must be 0–100%"
        );
        if let Some(scale) = self.scale {
            settings.scale = scale;
        }
        if let Some(cadence) = self.cadence {
            settings.cadence = cadence;
        }
        if let Some(quality) = self.quality {
            settings.quality = quality;
        }
        if let Some(engine) = self.engine {
            settings.engine = engine;
        }
        if let Some(overlay) = self.overlay {
            settings.overlay = overlay;
        }
        if let Some(corner) = self.stats_corner {
            settings.stats_corner = corner;
        }
        settings.stats = (settings.stats || self.stats) && !self.no_stats;
        if let Some(path) = &self.sdk_dir {
            settings.sdk_dir = Some(path.clone());
        }
        settings.rtx = (settings.rtx || self.rtx) && !self.no_rtx;
        if let Some(mode) = self.rtx_mode {
            settings.rtx_mode = mode;
        }
        if let Some(strength) = self.rtx_strength {
            settings.rtx_strength = strength;
        }
        if let Some(height) = self.rtx_height {
            settings.rtx_height = height;
        }
        if let Some(dir) = &self.rtx_sdk_dir {
            settings.rtx_sdk_dir = Some(dir.clone());
        }
        if let Some(multiplier) = self.fg_multiplier {
            settings.target_fps = FrameTarget::Fixed;
            settings.fg_multiplier = multiplier;
        }
        if let Some(target) = self.target_fps {
            settings.target_fps = target;
            settings.framegen |= target.fps().is_some();
        }
        if let Some(threshold) = self.duplicate_threshold {
            settings.duplicate_threshold = threshold;
        }
        if let Some(percent) = self.fg_budget_percent {
            settings.fg_budget_percent = percent;
        }
        settings.fg_scene_detection &= !self.no_fg_scene_detection;
        if let Some(size) = &self.window_size {
            let (width, height) = size
                .split_once('x')
                .context("Use WIDTHxHEIGHT for --window-size")?;
            settings.window_width = width.parse().context("Invalid window width")?;
            settings.window_height = height.parse().context("Invalid window height")?;
        }
        if let Some(position) = self.overlay_position {
            settings.overlay_position = position;
        }
        if let Some(timeout) = self.overlay_timeout_ms {
            settings.overlay_timeout_ms = timeout;
        }
        settings.fullscreen = (settings.fullscreen || self.fullscreen) && !self.windowed;
        settings.vsync &= !self.no_vsync;
        settings.framegen = (settings.framegen || self.framegen) && !self.no_framegen;
        ensure!(
            (16..=8192).contains(&settings.width)
                && (16..=4320).contains(&settings.height)
                && settings.width.is_multiple_of(2)
                && settings.height.is_multiple_of(2),
            "Capture dimensions must be even and within 8192×4320"
        );
        ensure!((1.0..=240.0).contains(&settings.fps), "Invalid frame rate");
        ensure!(
            settings.neural_strength <= 100 && matches!(settings.neural_height, 720 | 1080),
            "Choose a DLSS 5 strength of 0–100 and a working height of 720 or 1080"
        );
        ensure!(
            (5..=95).contains(&settings.compare_divider),
            "Comparison divider must be between 5% and 95%"
        );
        ensure!(settings.volume <= 100, "Volume must be between 0 and 100");
        ensure!(
            (1..=25).contains(&settings.volume_step),
            "Volume shortcut step must be 1–25%"
        );
        ensure!(
            settings.idle_pause_minutes <= 120,
            "Idle pause must be between 0 and 120 minutes"
        );
        ensure!(
            settings.audio_delay_ms <= 500,
            "Audio delay must be between 0 and 500 ms"
        );
        ensure!(
            settings.hdr_controls.valid(),
            "RTX HDR tuning values are out of range"
        );
        ensure!(
            settings.rtx_strength <= 100,
            "RTX strength must be between 0% and 100%"
        );
        ensure!(
            settings.rtx_height == 0
                || (360..=4320).contains(&settings.rtx_height)
                    && settings.rtx_height.is_multiple_of(2),
            "RTX height must be auto (0) or an even 360–4320"
        );
        ensure!(
            (2..=8).contains(&settings.fg_multiplier)
                && (25..=100).contains(&settings.fg_budget_percent)
                && settings.fg_deghost_strength <= 100
                && settings.warp_ms <= 33
                && settings.warp_strength <= 100,
            "Invalid frame generation multiplier or budget"
        );
        ensure!(
            (0.0..=8.0).contains(&settings.duplicate_threshold),
            "Duplicate threshold must be between 0 and 8"
        );
        ensure!(
            (640..=8192).contains(&settings.window_width)
                && (360..=4320).contains(&settings.window_height),
            "Invalid window size"
        );
        ensure!(
            (250..=10000).contains(&settings.overlay_timeout_ms),
            "Overlay timeout must be 250–10000 ms"
        );
        ensure!(
            (75..=150).contains(&settings.hud_scale_percent),
            "HUD size must be 75–150%"
        );
        ensure!(
            settings
                .hud_position
                .iter()
                .all(|v| (0.0..=1.0).contains(v)),
            "HUD coordinates must be between 0 and 1"
        );
        ensure!(
            settings.smart_strength <= 100
                && settings.deband_strength <= 100
                && settings.sharp_strength <= 100
                && settings.sharpen_strength <= 100
                && (1..=4).contains(&settings.sharpen_radius)
                && settings.sharpen_threshold <= 100
                && settings.color_strength <= 100
                && settings.night_strength <= 100
                && matches!(settings.replay_seconds, 0 | 5 | 10)
                && matches!(settings.nvenc_fps, 60 | 90)
                && settings.mic_volume <= 100
                && settings.game_record_level <= 100
                && (5..=120).contains(&settings.nvenc_history)
                && settings.nvenc_before <= 120
                && settings.nvenc_after <= 60
                && settings.nvenc_before + settings.nvenc_after > 0
                && settings.clip_before <= 15
                && settings.clip_after <= 10
                && settings.clip_before + settings.clip_after > 0,
            "Invalid picture, audio or replay setting"
        );
        crate::profiles::validate(&settings.profiles)?;
        Ok(())
    }
}

fn read(path: &std::path::Path) -> Result<Settings> {
    match std::fs::read(path) {
        Ok(bytes) => {
            serde_json::from_slice(&bytes).with_context(|| format!("Reading {}", path.display()))
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Settings::default()),
        Err(error) => Err(error).with_context(|| format!("Reading {}", path.display())),
    }
}

/// Number-key recalls carry only the saved profile into the next launch.
pub fn save_profile_choice(path: &std::path::Path, slot: usize) -> Result<()> {
    let mut saved = read(path)?;
    ensure!(
        crate::profiles::recall(&mut saved, slot),
        "This profile is no longer saved"
    );
    save(path, &saved)
}

pub fn save_runtime_scan(
    path: &std::path::Path,
    runtimes: &crate::nvidia_discovery::Runtimes,
) -> Result<()> {
    let mut saved = read(path)?;
    saved.nvidia_runtimes = Some(runtimes.clone());
    save(path, &saved)
}

// Update only placement so moving the panel cannot persist unrelated session overrides.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq)]
pub struct WindowPlacement {
    pub bounds: [i32; 4],
    pub maximized: bool,
}

pub fn save_window(path: &std::path::Path, placement: WindowPlacement) -> Result<()> {
    let mut saved = read(path)?;
    if saved.remember_window && saved.window_placement != Some(placement) {
        saved.window_placement = Some(placement);
        save(path, &saved)?;
    }
    Ok(())
}

pub fn save_settings_position(path: &std::path::Path, position: Option<[f64; 2]>) -> Result<()> {
    let mut saved = read(path)?;
    saved.settings_position = position;
    save(path, &saved)
}

pub fn save_hud(path: &std::path::Path, settings: &Settings) -> Result<()> {
    let mut saved = read(path)?;
    saved.stats_corner = settings.stats_corner;
    saved.hud_position = settings.hud_position;
    saved.hud_scale_percent = settings.hud_scale_percent;
    save(path, &saved)
}

pub fn save(path: &std::path::Path, settings: &Settings) -> Result<()> {
    if let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        std::fs::create_dir_all(parent)?;
    }
    // A crash or a failed write must leave the previously saved profiles readable.
    use std::io::Write;
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT_SAVE: AtomicU64 = AtomicU64::new(0);
    let mut data = serde_json::to_vec_pretty(settings)?;
    data.push(b'\n');
    let name = path
        .file_name()
        .context("Settings path needs a file name")?;
    let (stage, mut file) = loop {
        let mut stage_name = name.to_os_string();
        stage_name.push(format!(
            ".{}-{}.tmp",
            std::process::id(),
            NEXT_SAVE.fetch_add(1, Ordering::Relaxed)
        ));
        let stage = path.with_file_name(stage_name);
        match std::fs::File::create_new(&stage) {
            Ok(file) => break (stage, file),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => {
                return Err(e)
                    .with_context(|| format!("Creating settings beside {}", path.display()));
            }
        }
    };
    let result = file.write_all(&data);
    drop(file);
    let result = result.and_then(|_| std::fs::rename(&stage, path));
    if result.is_err() {
        let _ = std::fs::remove_file(&stage);
    }
    result.with_context(|| format!("Saving {}", path.display()))
}

#[cfg(test)]
mod placement_tests {
    use super::*;

    #[test]
    fn saving_profiles_keeps_the_previous_document_on_replace_failure() -> Result<()> {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = std::env::temp_dir().join(format!("vice-atomic-settings-{}", std::process::id()));
        std::fs::create_dir_all(&dir)?;
        let path = dir.join("settings.json");
        let mut settings = Settings::default();
        save(&path, &settings)?;
        let previous = std::fs::read(&path)?;
        // Permit reading/writing the destination, but emulate an editor holding it against rename.
        let locked = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(3)
            .open(&path)?;
        settings.volume = 17;
        assert!(save(&path, &settings).is_err());
        assert_eq!(std::fs::read(&path)?, previous);
        assert_eq!(std::fs::read_dir(&dir)?.count(), 1);
        drop(locked);
        save(&path, &settings)?;
        assert_eq!(read(&path)?.volume, 17);
        std::fs::remove_file(path)?;
        std::fs::remove_dir(dir)?;
        Ok(())
    }

    #[test]
    fn launches_last_selected_profile_then_applies_explicit_cli_options() -> Result<()> {
        let path =
            std::env::temp_dir().join(format!("vice-profile-launch-{}.json", std::process::id()));
        let mut s = Settings {
            rtx: true,
            neural: true,
            ..Settings::default()
        };
        s.profiles
            .push(crate::profiles::Profile::capture("Console".into(), &s));
        let choice = s.profiles.len() - 1;
        s.rtx = false;
        s.neural = false;
        save(&path, &s)?;
        save_profile_choice(&path, choice)?;
        let mut stale = read(&path)?;
        stale.rtx = false;
        save(&path, &stale)?;
        let args =
            Args::try_parse_from(["vice", "--config", path.to_str().unwrap(), "--volume", "9"])?;
        let (_, loaded) = args.settings()?;
        assert!(loaded.rtx && loaded.neural);
        assert_eq!((loaded.preferred_profile, loaded.volume), (Some(choice), 9));
        let mut deleted = loaded;
        crate::profiles::remove_profile(&mut deleted, choice);
        save(&path, &deleted)?;
        assert_eq!(args.settings()?.1.preferred_profile, None);
        std::fs::remove_file(path)?;
        Ok(())
    }

    #[test]
    fn moving_and_centering_preserve_an_existing_config() -> Result<()> {
        let file =
            std::env::temp_dir().join(format!("vice-panel-placement-{}.json", std::process::id()));
        std::fs::write(&file, br#"{"volume":37,"window_fill":true}"#)?;
        let prior = read(&file)?;
        assert_eq!(prior.settings_position, None);
        for position in [Some([0.75, 0.25]), None] {
            save_settings_position(&file, position)?;
            let loaded = read(&file)?;
            assert_eq!(loaded.settings_position, position);
            let mut expected = prior.clone();
            expected.settings_position = position;
            assert_eq!(
                serde_json::to_value(loaded)?,
                serde_json::to_value(expected)?
            );
        }
        std::fs::remove_file(file)?;
        Ok(())
    }
}
