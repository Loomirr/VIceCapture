use crate::config::{Cadence, Engine, FrameTarget, Quality, RtxMode, Scale, Settings};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum Scope {
    #[default]
    Effects,
    Full,
    Auto,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct Effects {
    #[serde(default = "crate::looks::default_subtitle_region")]
    subtitle_region: [f32; 4],
    #[serde(default)]
    smart_strength: u32,
    #[serde(default)]
    deband_strength: u32,
    #[serde(default)]
    hdr: crate::config::Hdr,
    #[serde(default)]
    hdr_controls: crate::config::HdrControls,
    #[serde(default)]
    sharpen: crate::config::Sharpen,
    #[serde(default = "default_sharpen_strength")]
    sharpen_strength: u32,
    #[serde(default = "default_sharpen_radius")]
    sharpen_radius: u32,
    #[serde(default = "default_sharpen_threshold")]
    sharpen_threshold: u32,
    #[serde(default)]
    color_look: crate::looks::Look,
    #[serde(default = "crate::config::default_color_strength")]
    color_strength: u32,
    #[serde(default)]
    cube_path: String,
    #[serde(default)]
    protect_subtitles: bool,
    #[serde(default)]
    protect_map: bool,
    #[serde(default)]
    map_sample: Option<crate::looks::MapSample>,
    #[serde(default)]
    night_strength: u32,
    #[serde(default)]
    replay_hdr: bool,
    framegen: bool,
    engine: Engine,
    quality: Quality,
    #[serde(default = "default_rate_priority")]
    vfg_rate_priority: bool,
    #[serde(default)]
    target_fps: FrameTarget,
    fg_multiplier: u32,
    cadence: Cadence,
    duplicate_threshold: f32,
    fg_budget_percent: u32,
    fg_scene_detection: bool,
    #[serde(default = "crate::config::default_deghost_strength")]
    fg_deghost_strength: u32,
    #[serde(default)]
    fg_timing: crate::config::FgTiming,
    #[serde(default)]
    frame_warp: bool,
    #[serde(default = "default_warp_ms")]
    warp_ms: u32,
    #[serde(default = "default_warp_strength")]
    warp_strength: u32,
    #[serde(default)]
    warp_generated_only: bool,
    #[serde(default)]
    neural: bool,
    #[serde(default = "crate::config::default_neural_strength")]
    neural_strength: u32,
    #[serde(default = "crate::config::default_neural_height")]
    neural_height: u32,
    rtx: bool,
    #[serde(default)]
    rtx_color: crate::config::EffectColor,
    #[serde(default)]
    neural_color: crate::config::EffectColor,
    rtx_mode: RtxMode,
    rtx_strength: u32,
    #[serde(default)]
    replay_memory_saver: bool,
    rtx_height: u32,
    scale: Scale,
    #[serde(default = "crate::config::default_fsr_sharpness")]
    fsr_sharpness: u32,
    #[serde(default = "default_sharp_filter")]
    sharp_strength: u32,
    #[serde(default = "crate::config::default_nis_sharpness")]
    nis_sharpness: u32,
    #[serde(default = "crate::config::default_fsr_sharpness")]
    fsr31_sharpness: u32,
    vsync: bool,
}
fn default_sharp_filter() -> u32 {
    42
}

fn default_rate_priority() -> bool {
    true
}

fn default_sharpen_strength() -> u32 {
    50
}
fn default_sharpen_radius() -> u32 {
    1
}
fn default_sharpen_threshold() -> u32 {
    4
}
impl Effects {
    pub fn capture(settings: &Settings) -> Self {
        Self {
            subtitle_region: settings.subtitle_region,
            smart_strength: settings.smart_strength,
            deband_strength: settings.deband_strength,
            hdr: settings.hdr,
            hdr_controls: settings.hdr_controls,
            sharpen: settings.sharpen,
            sharpen_strength: settings.sharpen_strength,
            sharpen_radius: settings.sharpen_radius,
            sharpen_threshold: settings.sharpen_threshold,
            color_look: settings.color_look,
            color_strength: settings.color_strength,
            cube_path: settings.cube_path.clone(),
            protect_subtitles: settings.protect_subtitles,
            protect_map: settings.protect_map,
            map_sample: settings.map_sample.clone(),
            night_strength: settings.night_strength,
            framegen: settings.framegen,
            replay_hdr: settings.replay_hdr,
            engine: settings.engine,
            quality: settings.quality,
            vfg_rate_priority: settings.vfg_rate_priority,
            target_fps: settings.target_fps,
            fg_multiplier: settings.fg_multiplier,
            cadence: settings.cadence,
            duplicate_threshold: settings.duplicate_threshold,
            fg_budget_percent: settings.fg_budget_percent,
            fg_scene_detection: settings.fg_scene_detection,
            fg_deghost_strength: settings.fg_deghost_strength,
            fg_timing: settings.fg_timing,
            frame_warp: settings.frame_warp,
            warp_ms: settings.warp_ms,
            warp_strength: settings.warp_strength,
            warp_generated_only: settings.warp_generated_only,
            neural: settings.neural,
            neural_strength: settings.neural_strength,
            neural_height: settings.neural_height,
            rtx: settings.rtx,
            rtx_color: settings.rtx_color,
            neural_color: settings.neural_color,
            rtx_mode: settings.rtx_mode,
            rtx_strength: settings.rtx_strength,
            replay_memory_saver: settings.replay_memory_saver,
            rtx_height: settings.rtx_height,
            scale: settings.scale,
            fsr_sharpness: settings.fsr_sharpness,
            sharp_strength: settings.sharp_strength,
            nis_sharpness: settings.nis_sharpness,
            fsr31_sharpness: settings.fsr31_sharpness,
            vsync: settings.vsync,
        }
    }
    pub fn apply(&self, settings: &mut Settings) {
        settings.subtitle_region = self.subtitle_region;
        settings.smart_strength = self.smart_strength;
        settings.deband_strength = self.deband_strength;
        settings.hdr = self.hdr;
        settings.hdr_controls = self.hdr_controls;
        settings.sharpen = self.sharpen;
        settings.sharpen_strength = self.sharpen_strength;
        settings.sharpen_radius = self.sharpen_radius;
        settings.sharpen_threshold = self.sharpen_threshold;
        settings.color_look = self.color_look;
        settings.color_strength = self.color_strength;
        settings.cube_path = self.cube_path.clone();
        settings.protect_subtitles = self.protect_subtitles;
        settings.protect_map = self.protect_map;
        settings.map_sample = self.map_sample.clone();
        settings.night_strength = self.night_strength;
        settings.framegen = self.framegen;
        settings.replay_hdr = self.replay_hdr;
        settings.engine = self.engine;
        settings.quality = self.quality;
        settings.vfg_rate_priority = self.vfg_rate_priority;
        settings.target_fps = self.target_fps;
        settings.fg_multiplier = self.fg_multiplier;
        settings.cadence = self.cadence;
        settings.duplicate_threshold = self.duplicate_threshold;
        settings.fg_budget_percent = self.fg_budget_percent;
        settings.fg_scene_detection = self.fg_scene_detection;
        settings.fg_deghost_strength = self.fg_deghost_strength;
        settings.fg_timing = self.fg_timing;
        settings.frame_warp = self.frame_warp;
        settings.warp_ms = self.warp_ms;
        settings.warp_strength = self.warp_strength;
        settings.warp_generated_only = self.warp_generated_only;
        settings.neural = self.neural;
        settings.neural_strength = self.neural_strength;
        settings.neural_height = self.neural_height;
        settings.rtx = self.rtx;
        settings.rtx_color = self.rtx_color;
        settings.neural_color = self.neural_color;
        settings.rtx_mode = self.rtx_mode;
        settings.rtx_strength = self.rtx_strength;
        settings.replay_memory_saver = self.replay_memory_saver;
        settings.rtx_height = self.rtx_height;
        settings.scale = self.scale;
        settings.fsr_sharpness = self.fsr_sharpness;
        settings.sharp_strength = self.sharp_strength;
        settings.nis_sharpness = self.nis_sharpness;
        settings.fsr31_sharpness = self.fsr31_sharpness;
        settings.vsync = self.vsync;
    }
    fn valid(&self) -> bool {
        self.smart_strength <= 100
            && self.hdr_controls.valid()
            && self.deband_strength <= 100
            && self.sharpen_strength <= 100
            && (1..=4).contains(&self.sharpen_radius)
            && self.sharpen_threshold <= 100
            && self.night_strength <= 100
            && self.color_strength <= 100
            && (2..=8).contains(&self.fg_multiplier)
            && (25..=100).contains(&self.fg_budget_percent)
            && self.fg_deghost_strength <= 100
            && self.warp_ms <= 33
            && self.warp_strength <= 100
            && (0.0..=8.0).contains(&self.duplicate_threshold)
            && self.fsr_sharpness <= 100
            && self.sharp_strength <= 100
            && self.nis_sharpness <= 100
            && self.fsr31_sharpness <= 100
            && self.neural_strength <= 100
            && matches!(self.neural_height, 720 | 1080)
            && self.rtx_strength <= 100
            && (self.rtx_height == 0
                || (360..=4320).contains(&self.rtx_height) && self.rtx_height.is_multiple_of(2))
    }
}
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Profile {
    pub name: String,
    pub effects: Effects,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    inputs: Option<Inputs>,
    #[serde(default)]
    auto_on_input: bool,
}
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
struct Inputs {
    device: String,
    auto_capture_mode: bool,
    width: u32,
    height: u32,
    fps: f64,
    pixel_format: Option<String>,
    audio_input: String,
    #[serde(default = "mic_off")]
    mic_input: String,
    #[serde(default = "mic_level")]
    mic_volume: u32,
    #[serde(default = "game_enabled")]
    record_game_audio: bool,
    #[serde(default = "mic_level")]
    game_record_level: u32,
    audio_output: Option<String>,
    audio_delay_ms: u32,
    volume: u32,
}
fn default_warp_ms() -> u32 {
    8
}
fn default_warp_strength() -> u32 {
    70
}
fn game_enabled() -> bool {
    true
}
fn mic_off() -> String {
    "off".into()
}
fn mic_level() -> u32 {
    100
}
impl Inputs {
    fn capture(s: &Settings) -> Self {
        Self {
            device: s.device.clone(),
            auto_capture_mode: s.auto_capture_mode,
            width: s.width,
            height: s.height,
            fps: s.fps,
            pixel_format: s.pixel_format.clone(),
            audio_input: s.audio_input.clone(),
            mic_input: s.mic_input.clone(),
            mic_volume: s.mic_volume,
            record_game_audio: s.record_game_audio,
            game_record_level: s.game_record_level,
            audio_output: s.audio_output.clone(),
            audio_delay_ms: s.audio_delay_ms,
            volume: s.volume,
        }
    }
    fn apply(&self, s: &mut Settings) {
        s.device.clone_from(&self.device);
        s.auto_capture_mode = self.auto_capture_mode;
        s.width = self.width;
        s.height = self.height;
        s.fps = self.fps;
        s.pixel_format.clone_from(&self.pixel_format);
        self.apply_audio(s);
    }
    fn apply_audio(&self, s: &mut Settings) {
        s.mic_input.clone_from(&self.mic_input);
        s.mic_volume = self.mic_volume;
        s.record_game_audio = self.record_game_audio;
        s.game_record_level = self.game_record_level;
        s.audio_input.clone_from(&self.audio_input);
        s.audio_output.clone_from(&self.audio_output);
        s.audio_delay_ms = self.audio_delay_ms;
        s.volume = self.volume;
    }
    fn valid(&self) -> bool {
        (16..=8192).contains(&self.width)
            && self.width.is_multiple_of(2)
            && (16..=4320).contains(&self.height)
            && self.height.is_multiple_of(2)
            && (1.0..=240.0).contains(&self.fps)
            && self.mic_volume <= 100
            && self.game_record_level <= 100
            && self.audio_delay_ms <= 500
            && self.volume <= 100
    }
}
impl Profile {
    pub fn scope(&self) -> Scope {
        if self.auto_on_input {
            Scope::Auto
        } else if self.inputs.is_some() {
            Scope::Full
        } else {
            Scope::Effects
        }
    }
    pub fn matches_inputs(&self, s: &Settings) -> bool {
        self.inputs
            .as_ref()
            .is_some_and(|i| *i == Inputs::capture(s))
            && self.effects == Effects::capture(s)
    }
    pub fn capture(name: String, settings: &Settings) -> Self {
        Self {
            name,
            effects: Effects::capture(settings),
            inputs: (settings.profile_scope != Scope::Effects).then(|| Inputs::capture(settings)),
            auto_on_input: settings.profile_scope == Scope::Auto,
        }
    }
}
pub fn defaults() -> Vec<Profile> {
    let direct = Effects {
        subtitle_region: crate::looks::default_subtitle_region(),
        smart_strength: 0,
        deband_strength: 0,
        hdr: Default::default(),
        hdr_controls: Default::default(),
        sharpen: crate::config::Sharpen::Off,
        sharpen_strength: 50,
        sharpen_radius: 1,
        sharpen_threshold: 4,
        color_look: Default::default(),
        color_strength: crate::config::default_color_strength(),
        cube_path: String::new(),
        protect_subtitles: false,
        protect_map: false,
        map_sample: None,
        night_strength: 0,
        replay_hdr: false,
        framegen: false,
        engine: Engine::Auto,
        quality: Quality::Low,
        vfg_rate_priority: true,
        target_fps: FrameTarget::Fixed,
        fg_multiplier: 2,
        cadence: Cadence::Deduplicate,
        duplicate_threshold: 0.16,
        fg_budget_percent: 100,
        fg_scene_detection: true,
        fg_deghost_strength: crate::config::default_deghost_strength(),
        fg_timing: Default::default(),
        frame_warp: false,
        warp_ms: 8,
        warp_strength: 70,
        warp_generated_only: false,
        neural: false,
        neural_strength: crate::config::default_neural_strength(),
        neural_height: crate::config::default_neural_height(),
        rtx: false,
        rtx_color: Default::default(),
        neural_color: Default::default(),
        rtx_mode: RtxMode::StreamingMedium,
        rtx_strength: 100,
        replay_memory_saver: false,
        rtx_height: 1440,
        scale: Scale::Linear,
        fsr_sharpness: crate::config::default_fsr_sharpness(),
        sharp_strength: default_sharp_filter(),
        nis_sharpness: crate::config::default_nis_sharpness(),
        fsr31_sharpness: crate::config::default_fsr_sharpness(),
        vsync: true,
    };
    vec![
        Profile {
            name: "Direct preview".into(),
            effects: direct.clone(),
            inputs: None,
            auto_on_input: false,
        },
        Profile {
            name: "30 → 60 smooth".into(),
            inputs: None,
            auto_on_input: false,
            effects: Effects {
                framegen: true,
                ..direct.clone()
            },
        },
        Profile {
            name: "1440p RTX".into(),
            inputs: None,
            auto_on_input: false,
            effects: Effects {
                rtx: true,
                ..direct
            },
        },
    ]
}
pub fn valid_name(name: &str) -> bool {
    !name.trim().is_empty() && name.chars().count() <= 32
}
pub fn validate(profiles: &[Profile]) -> Result<()> {
    for p in profiles {
        ensure!(
            valid_name(&p.name) && p.effects.valid() && p.inputs.as_ref().is_none_or(Inputs::valid),
            "Invalid quick profile {:?}",
            p.name
        );
    }
    Ok(())
}
pub fn update_loaded(s: &mut Settings) {
    if let Some(i) = s.preferred_profile.filter(|&i| i < s.profiles.len()) {
        let effects = Effects::capture(s);
        let inputs = s.profiles[i].inputs.is_some().then(|| Inputs::capture(s));
        s.profiles[i].effects = effects;
        s.profiles[i].inputs = inputs;
    }
}

pub fn recall(settings: &mut Settings, index: usize) -> bool {
    let Some(profile) = settings.profiles.get(index) else {
        return false;
    };
    let profile = profile.clone();
    profile.effects.apply(settings);
    if let Some(inputs) = profile.inputs {
        inputs.apply(settings);
    }
    settings.preferred_profile = Some(index);
    true
}
pub fn move_profile(settings: &mut Settings, from: usize, to: usize) {
    settings.profiles.swap(from, to);
    settings.preferred_profile = settings.preferred_profile.map(|i| {
        if i == from {
            to
        } else if i == to {
            from
        } else {
            i
        }
    });
}
/// Select once when the card opens a mode. Applying picture and audio settings
/// without touching the negotiated input avoids switching the card in a loop.
pub fn recall_input(
    s: &mut Settings,
    device_id: &str,
    name: &str,
    mode: crate::capture::Mode,
) -> Option<usize> {
    let matches_input = |p: &Profile| {
        p.auto_on_input
            && p.inputs.as_ref().is_some_and(|i| {
                [&s.device, device_id, name]
                    .iter()
                    .any(|d| i.device.eq_ignore_ascii_case(d))
                    && (i.width, i.height) == (mode.width, mode.height)
                    && (i.fps - mode.fps()).abs() < 0.12
                    && i.pixel_format
                        .as_ref()
                        .is_none_or(|f| f.eq_ignore_ascii_case(mode.format.label()))
            })
    };
    // Reopening the same signal can match multiple game presets. Keep the one
    // the player most recently chose, then fall back to the configured order.
    let index = s
        .preferred_profile
        .filter(|&i| s.profiles.get(i).is_some_and(matches_input))
        .or_else(|| s.profiles.iter().position(matches_input))?;
    let profile = s.profiles[index].clone();
    profile.effects.apply(s);
    profile.inputs?.apply_audio(s);
    s.preferred_profile = Some(index);
    Some(index)
}
pub fn remove_profile(settings: &mut Settings, slot: usize) {
    settings.profiles.remove(slot);
    settings.preferred_profile = settings
        .preferred_profile
        .filter(|&i| i != slot)
        .map(|i| if i > slot { i - 1 } else { i });
}
pub fn active(settings: &Settings) -> Option<usize> {
    let current = Effects::capture(settings);
    let inputs = std::cell::LazyCell::new(|| Inputs::capture(settings));
    let matches = |p: &Profile| {
        p.effects == current && p.inputs.as_ref().is_none_or(|saved| saved == &*inputs)
    };
    settings
        .preferred_profile
        .filter(|&i| settings.profiles.get(i).is_some_and(matches))
        .or_else(|| settings.profiles.iter().position(matches))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn automatic_profiles_match_actual_device_and_mode_and_preserve_the_input_request() {
        let mut s = Settings {
            profile_scope: Scope::Auto,
            device: "Test card".into(),
            width: 2560,
            height: 1440,
            fps: 60.0,
            volume: 42,
            target_fps: FrameTarget::Fps90,
            ..Settings::default()
        };
        let mode = crate::capture::Mode::pattern(&s);
        s.profiles = vec![Profile::capture("1440p auto".into(), &s)];
        s.device = "device-id".into();
        s.width = 1920;
        s.volume = 20;
        s.target_fps = FrameTarget::Fixed;
        assert_eq!(recall_input(&mut s, "device-id", "Other card", mode), None);
        let other = crate::capture::Mode::pattern(&s);
        assert_eq!(recall_input(&mut s, "device-id", "Test card", other), None);
        assert_eq!(
            recall_input(&mut s, "device-id", "Test card", mode),
            Some(0)
        );
        assert_eq!((s.volume, s.target_fps), (42, FrameTarget::Fps90));
        assert_eq!((s.width, s.device.as_str()), (1920, "device-id"));
    }

    #[test]
    fn reconnect_keeps_the_selected_auto_profile_for_the_same_signal() {
        let mut s = Settings {
            profile_scope: Scope::Auto,
            device: "test-device".into(),
            ..Settings::default()
        };
        let mode = crate::capture::Mode::pattern(&s);
        let first = Profile::capture("Direct".into(), &s);
        s.neural = true;
        s.fg_multiplier = 3;
        s.framegen = true;
        let second = Profile::capture("Smooth".into(), &s);
        s.profiles = vec![first, second];
        assert!(recall(&mut s, 1));
        assert_eq!(recall_input(&mut s, "test-device", "Card", mode), Some(1));
        assert!(s.neural && s.framegen && s.fg_multiplier == 3);
        s.profiles[1].auto_on_input = false;
        assert_eq!(recall_input(&mut s, "test-device", "Card", mode), Some(0));
        assert!(!s.neural && !s.framegen);
    }

    #[test]
    fn full_profile_restores_capture_audio_and_effects_on_the_current_gpu() -> Result<()> {
        let mut settings = Settings {
            profile_scope: Scope::Full,
            width: 2560,
            height: 1440,
            fps: 59.94,
            audio_delay_ms: 42,
            audio_output: Some("Test speaker".into()),
            replay_memory_saver: true,
            volume: 25,
            ..Settings::default()
        };
        let profile = Profile::capture("1440p HDMI".into(), &settings);
        settings.profiles = vec![serde_json::from_str(&serde_json::to_string(&profile)?)?];
        settings.width = 3840;
        settings.volume = 80;
        settings.audio_output = None;
        settings.replay_memory_saver = false;
        settings.render_adapter = Some("Selected GPU".into());
        assert_eq!(active(&settings), None);
        assert!(recall(&mut settings, 0));
        assert!(settings.replay_memory_saver);
        assert_eq!(
            (settings.width, settings.height, settings.fps),
            (2560, 1440, 59.94)
        );
        assert_eq!(settings.volume, 25);
        assert_eq!(settings.audio_output.as_deref(), Some("Test speaker"));
        assert_eq!(settings.render_adapter.as_deref(), Some("Selected GPU"));
        assert_eq!(active(&settings), Some(0));
        settings.profiles = defaults();
        assert!(recall(&mut settings, 1));
        assert_eq!(settings.volume, 25);
        assert_eq!(settings.width, 2560);
        Ok(())
    }
}
