use crate::config::{Cadence, Engine, FrameTarget, Quality, RtxMode, Scale, Settings};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct Effects {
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
    #[serde(default)]
    neural: bool,
    #[serde(default = "crate::config::default_neural_strength")]
    neural_strength: u32,
    #[serde(default = "crate::config::default_neural_height")]
    neural_height: u32,
    rtx: bool,
    rtx_mode: RtxMode,
    rtx_strength: u32,
    rtx_height: u32,
    scale: Scale,
    #[serde(default = "crate::config::default_fsr_sharpness")]
    fsr_sharpness: u32,
    #[serde(default = "crate::config::default_nis_sharpness")]
    nis_sharpness: u32,
    #[serde(default = "crate::config::default_fsr_sharpness")]
    fsr31_sharpness: u32,
    vsync: bool,
}
fn default_rate_priority() -> bool {
    true
}

impl Effects {
    pub fn capture(settings: &Settings) -> Self {
        Self {
            framegen: settings.framegen,
            engine: settings.engine,
            quality: settings.quality,
            vfg_rate_priority: settings.vfg_rate_priority,
            target_fps: settings.target_fps,
            fg_multiplier: settings.fg_multiplier,
            cadence: settings.cadence,
            duplicate_threshold: settings.duplicate_threshold,
            fg_budget_percent: settings.fg_budget_percent,
            fg_scene_detection: settings.fg_scene_detection,
            neural: settings.neural,
            neural_strength: settings.neural_strength,
            neural_height: settings.neural_height,
            rtx: settings.rtx,
            rtx_mode: settings.rtx_mode,
            rtx_strength: settings.rtx_strength,
            rtx_height: settings.rtx_height,
            scale: settings.scale,
            fsr_sharpness: settings.fsr_sharpness,
            nis_sharpness: settings.nis_sharpness,
            fsr31_sharpness: settings.fsr31_sharpness,
            vsync: settings.vsync,
        }
    }
    pub fn apply(&self, settings: &mut Settings) {
        settings.framegen = self.framegen;
        settings.engine = self.engine;
        settings.quality = self.quality;
        settings.vfg_rate_priority = self.vfg_rate_priority;
        settings.target_fps = self.target_fps;
        settings.fg_multiplier = self.fg_multiplier;
        settings.cadence = self.cadence;
        settings.duplicate_threshold = self.duplicate_threshold;
        settings.fg_budget_percent = self.fg_budget_percent;
        settings.fg_scene_detection = self.fg_scene_detection;
        settings.neural = self.neural;
        settings.neural_strength = self.neural_strength;
        settings.neural_height = self.neural_height;
        settings.rtx = self.rtx;
        settings.rtx_mode = self.rtx_mode;
        settings.rtx_strength = self.rtx_strength;
        settings.rtx_height = self.rtx_height;
        settings.scale = self.scale;
        settings.fsr_sharpness = self.fsr_sharpness;
        settings.nis_sharpness = self.nis_sharpness;
        settings.fsr31_sharpness = self.fsr31_sharpness;
        settings.vsync = self.vsync;
    }
    fn valid(&self) -> bool {
        (2..=8).contains(&self.fg_multiplier)
            && (25..=100).contains(&self.fg_budget_percent)
            && (0.0..=8.0).contains(&self.duplicate_threshold)
            && self.fsr_sharpness <= 100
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
}
pub fn defaults() -> Vec<Profile> {
    let direct = Effects {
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
        neural: false,
        neural_strength: crate::config::default_neural_strength(),
        neural_height: crate::config::default_neural_height(),
        rtx: false,
        rtx_mode: RtxMode::StreamingMedium,
        rtx_strength: 100,
        rtx_height: 1440,
        scale: Scale::Linear,
        fsr_sharpness: crate::config::default_fsr_sharpness(),
        nis_sharpness: crate::config::default_nis_sharpness(),
        fsr31_sharpness: crate::config::default_fsr_sharpness(),
        vsync: true,
    };
    vec![
        Profile {
            name: "Direct preview".into(),
            effects: direct.clone(),
        },
        Profile {
            name: "30 → 60 smooth".into(),
            effects: Effects {
                framegen: true,
                ..direct.clone()
            },
        },
        Profile {
            name: "1440p RTX".into(),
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
            valid_name(&p.name) && p.effects.valid(),
            "Invalid quick profile {:?}",
            p.name
        );
    }
    Ok(())
}
pub fn recall(settings: &mut Settings, index: usize) -> bool {
    let Some(profile) = settings.profiles.get(index) else {
        return false;
    };
    profile.effects.clone().apply(settings);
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
pub fn remove_profile(settings: &mut Settings, slot: usize) {
    settings.profiles.remove(slot);
    settings.preferred_profile = settings
        .preferred_profile
        .filter(|&i| i != slot)
        .map(|i| if i > slot { i - 1 } else { i });
}
pub fn active(settings: &Settings) -> Option<usize> {
    let current = Effects::capture(settings);
    settings
        .preferred_profile
        .filter(|&i| {
            settings
                .profiles
                .get(i)
                .is_some_and(|p| p.effects == current)
        })
        .or_else(|| settings.profiles.iter().position(|p| p.effects == current))
}
