use super::*;
use config::{Hdr, Sharpen};
use ui::EffectState;

pub const LABELS: [&str; 6] = [
    "Display",
    "Motion",
    "Picture",
    "Finishing",
    "Game HUD",
    "Replay",
];

#[derive(PartialEq, Eq)]
pub struct Summary {
    pub headline: String,
    pub lines: [String; LABELS.len()],
}
impl Default for Summary {
    fn default() -> Self {
        Self {
            headline: "Waiting for capture…".into(),
            lines: Default::default(),
        }
    }
}

impl Summary {
    pub fn accessible_text(&self) -> String {
        std::iter::once(self.headline.clone())
            .chain(
                LABELS
                    .iter()
                    .zip(&self.lines)
                    .filter(|(_, value)| !value.is_empty())
                    .map(|(name, value)| format!("{name} · {value}")),
            )
            .collect::<Vec<_>>()
            .join("\n")
    }
}

fn effect(name: &str, state: EffectState) -> Option<String> {
    match state {
        EffectState::Off => None,
        EffectState::On => Some(name.to_owned()),
        EffectState::Selected("SDR" | "HDR") => Some(name.to_owned()),
        EffectState::Selected(reason) => Some(format!("{name} ({reason})")),
    }
}

#[derive(Default, PartialEq, Debug)]
pub struct OutputLimits {
    pub display: bool,
    pub gpu: Option<u32>,
}

impl OutputLimits {
    fn for_rates(
        s: &Settings,
        input: f64,
        game: Option<f64>,
        refresh: u32,
        gpu: Option<u32>,
    ) -> Self {
        let target = s.target_fps.fps();
        let source = if target.is_none() && s.cadence == Cadence::Native {
            input
        } else if let Some(game) = game {
            game
        } else {
            return Self::default();
        };
        let max_slots = if s.engine.experimental() { 2 } else { 8 };
        let requested = match target {
            Some(fps) => f64::from(fps).min(source * f64::from(max_slots)),
            None => source * f64::from(s.fg_multiplier.min(max_slots)),
        };
        let display_rate = if s.vsync && refresh > 0 {
            f64::from(refresh)
        } else {
            f64::INFINITY
        };
        let gpu_rate = gpu.map_or(f64::INFINITY, |slots| source * f64::from(slots));
        // Allow for the sampling interval and fractional HDMI rates (e.g. 59.94 Hz).
        Self {
            display: requested > display_rate + 1. && display_rate <= gpu_rate + 1.,
            gpu: gpu.filter(|_| requested > gpu_rate + 1. && gpu_rate <= display_rate + 1.),
        }
    }
}

impl Playback {
    pub fn output_limits(&self, s: &Settings, rates: timing::FrameRates) -> OutputLimits {
        if !self.interpolating(s) {
            return OutputLimits::default();
        }
        let budget = self
            .budget
            .current_limit()
            .filter(|(_, until)| Instant::now() < *until)
            .map(|(limit, _)| limit);
        OutputLimits::for_rates(s, rates.input, rates.game, self.refresh, budget)
    }

    pub fn setup_summary(
        &self,
        s: &Settings,
        view: &ui::View,
        waiting: bool,
        rates: timing::FrameRates,
    ) -> Summary {
        let Some(input) = self.native_mode.filter(|_| !waiting) else {
            return Summary {
                headline: if view.warning {
                    view.signal.clone()
                } else {
                    "Waiting for capture…".into()
                },
                ..Default::default()
            };
        };
        let inferred_hdr = self.mode.is_some_and(|m| m.hdr10);
        let feed = format!(
            "{}p{} {}",
            input.height,
            input.fps_label(),
            if input.hdr10 || inferred_hdr {
                "HDR10"
            } else {
                "SDR"
            }
        );
        let hdr = self.video.output_hdr();
        let color = match hdr {
            Hdr::Rtx => "RTX Video HDR",
            Hdr::Native => "HDR10",
            Hdr::Off => "SDR",
        };
        let mut summary = vec![if hdr == Hdr::Off && !input.hdr10 && s.hdr == Hdr::Off {
            feed.clone()
        } else {
            format!("{feed} → {color}")
        }];
        if self.effects_paused {
            let (w, h) = self.video.presentation_size();
            return Summary {
                headline: format!("{feed} · Effects paused"),
                lines: [
                    format!("{w}×{h} preview · {color}"),
                    format!("Effects paused · {:.1} FPS out", rates.output),
                    "Linear scaling".into(),
                    "Off".into(),
                    "Off".into(),
                    "Recording settings still apply".into(),
                ],
            };
        }
        if let Some(rtx) = effect("RTX VSR", view.rtx) {
            summary.push(rtx);
        }
        if let Some(neural) = effect("DLSS 5", view.neural) {
            summary.push(neural);
        }
        let fg = if self.interpolating(s) {
            s.target_fps.fps().map_or_else(
                || {
                    format!(
                        "{}× FG",
                        if s.engine.experimental() {
                            2
                        } else {
                            s.fg_multiplier
                        }
                    )
                },
                |fps| {
                    if s.engine.experimental() {
                        format!("Target {fps} FPS (up to 2×)")
                    } else {
                        format!("Target {fps} FPS")
                    }
                },
            )
        } else if !s.framegen {
            "FG off".into()
        } else if self.compare && !s.compare_fg {
            "FG paused".into()
        } else {
            "FG unavailable".into()
        };
        summary.push(fg.clone());
        if self.interpolating(s)
            && !self.owns_presentation()
            && !self.video.predicting
            && s.frame_warp
            && s.warp_ms > 0
            && s.warp_strength > 0
        {
            summary.push(if self.video.warp_failed() {
                "Warp unavailable".into()
            } else {
                format!("Warp {} ms · {}%", s.warp_ms, s.warp_strength)
            });
        }
        let scale = if self.owns_presentation() {
            "XeSS presentation"
        } else {
            view.scale.label()
        };
        summary.push(scale.into());

        let (w, h) = self.video.presentation_size();
        let mut display = format!(
            "{}×{} at {} Hz → {w}×{h} preview · {color}",
            input.width,
            input.height,
            input.fps_label()
        );
        if let Some(profile) = s.preferred_profile.and_then(|i| s.profiles.get(i)) {
            display.push_str(&format!(" · Profile {}", profile.name));
        }
        if hdr == Hdr::Off && s.hdr != Hdr::Off {
            display.push_str(" · HDR requested, showing SDR");
        }
        let mut motion = if let Some(error) = &self.fg_error {
            error.clone()
        } else if self.interpolating(s) {
            format!("{fg} · {}", self.generation_status(s))
        } else {
            fg
        };
        if rates.game.is_some() {
            motion.push_str(&format!(" · {}", rates.game_label()));
        }
        motion.push_str(&format!(" · {:.1} FPS out", rates.output));
        let limits = self.output_limits(s, rates);
        if let Some(limit) = limits.gpu {
            motion.push_str(&format!(" · GPU budget {limit}×"));
        }
        if limits.display {
            motion.push_str(&format!(" · display {} Hz", self.refresh));
        }

        let mut filter = scale.to_owned();
        if !self.owns_presentation()
            && view.scale.sharpness(s).is_some()
            && let Some(strength) = s.scale.sharpness(s)
        {
            filter.push_str(&format!(" {strength}%"));
        }
        if s.scale.label() != scale {
            filter.push_str(&format!(" ({} selected)", s.scale.label()));
        }
        let mut picture = vec![filter];
        if let Some(name) = effect("RTX VSR", view.rtx) {
            picture.push(format!(
                "{name} {}% {}",
                s.rtx_strength,
                s.rtx_color.label(self.video.hdr_anchors())
            ));
        }
        if let Some(name) = effect("DLSS 5", view.neural) {
            picture.push(format!(
                "{name} {}% {}",
                s.neural_strength,
                s.neural_color.label(self.video.hdr_anchors())
            ));
        }

        let mut finishing = Vec::new();
        if s.sharpen != Sharpen::Off && s.sharpen_strength > 0 {
            finishing.push(format!(
                "{} {}%{}",
                if s.sharpen == Sharpen::Cas {
                    "CAS"
                } else {
                    "Luma unsharp"
                },
                s.sharpen_strength,
                if self.compare && !s.compare_filter {
                    " (paused)"
                } else {
                    ""
                }
            ));
        }
        if s.smart_strength > 0 {
            finishing.push(format!("Smart {}%", s.smart_strength));
        }
        if s.deband_strength > 0 {
            finishing.push(format!("Deband {}%", s.deband_strength));
        }
        if s.color_look != looks::Look::Original
            && s.color_strength > 0
            && !(s.color_look == looks::Look::Cube && self.picture_error.is_some())
        {
            finishing.push(format!("{:?} {}%", s.color_look, s.color_strength));
        }
        if let Some(err) = &self.picture_error {
            finishing.push(err.clone());
        }
        let mut hud = Vec::new();
        let (map, text) = self.video.detected_hud();
        if s.protect_map {
            hud.push(if s.map_sample.is_none() {
                "Minimap (learn a border)"
            } else if self.video.protection_paused {
                "Minimap paused"
            } else if map {
                "Minimap visible"
            } else {
                "Watching for minimap"
            });
        }
        if s.protect_subtitles {
            hud.push(if self.video.protection_paused {
                "Subtitles paused"
            } else if text {
                "Subtitles visible"
            } else {
                "Watching for subtitles"
            });
        }
        let record = crate::replay::CaptureOptions::from_settings(s);
        let replay = if record.seconds == 0 {
            "Off".into()
        } else if let Some(err) = &self.video.replay_error {
            format!("Unavailable · {err}")
        } else {
            format!(
                "{}p{} · {}{} · {} s buffer",
                if record.nvenc {
                    1080
                } else if record.hd {
                    720
                } else {
                    360
                },
                record.fps(),
                if record.effects && self.owns_presentation() {
                    "Enhanced originals only (XeSS-FG)"
                } else if record.effects {
                    "Enhanced"
                } else {
                    "Clean capture"
                },
                if record.hdr && self.video.output_hdr() != crate::config::Hdr::Off {
                    " · HDR + SDR"
                } else if record.hdr {
                    " · SDR (HDR preview inactive)"
                } else {
                    ""
                },
                record.seconds
            )
        };
        Summary {
            headline: summary.join("  ·  "),
            lines: [
                display,
                motion,
                picture.join(" · "),
                if finishing.is_empty() {
                    "Off".into()
                } else {
                    finishing.join(" · ")
                },
                if hud.is_empty() {
                    "Off".into()
                } else {
                    hud.join(" · ")
                },
                replay,
            ],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use config::FrameTarget;

    #[test]
    fn output_limit_follows_the_scheduled_cadence_and_available_slots() {
        let mut settings = Settings {
            cadence: Cadence::Native,
            target_fps: FrameTarget::Fixed,
            fg_multiplier: 3,
            vsync: true,
            ..Settings::default()
        };
        let limits =
            |s: &Settings, refresh, gpu| OutputLimits::for_rates(s, 60., Some(30.), refresh, gpu);
        assert!(limits(&settings, 120, None).display);
        settings.cadence = Cadence::Deduplicate;
        assert!(!limits(&settings, 120, None).display);
        assert!(limits(&settings, 60, None).display);
        assert_eq!(
            OutputLimits::for_rates(&settings, 60., None, 60, None),
            OutputLimits::default()
        );
        settings.target_fps = FrameTarget::Fps120;
        settings.cadence = Cadence::Native;
        assert!(limits(&settings, 90, None).display);
        assert_eq!(
            limits(&settings, 90, Some(2)),
            OutputLimits {
                display: false,
                gpu: Some(2)
            }
        );
        assert_eq!(
            limits(&settings, 60, Some(2)),
            OutputLimits {
                display: true,
                gpu: Some(2)
            }
        );
        settings.engine = Engine::Xess;
        assert_eq!(limits(&settings, 90, Some(2)), OutputLimits::default());
        settings.vsync = false;
        assert!(!limits(&settings, 30, None).display);
    }
}
