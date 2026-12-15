#![windows_subsystem = "windows"]

mod audio;
mod capture;
mod chrome;
mod config;
mod effects_pause;
mod experimental;
mod looks;
mod neural_setup;
mod nvidia;
mod nvidia_discovery;
mod pacing;
mod platform;
mod profiles;
mod replay;
mod setup;
mod shortcut;
mod sound;
mod telemetry;
mod timing;
mod trial;
mod ui;
mod video;

use std::{
    path::{Path, PathBuf},
    sync::{atomic::Ordering, mpsc},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail};
use capture::{Frame, Inbox, Mode, Update};
use clap::Parser;
use config::{Args, Cadence, Engine, Overlay, Quality, Scale, Settings};
use platform::{Com, Timer};
use timing::Input;
use ui::{Command, Ui};
use video::{Image, Signature, Video};
use windows::Win32::{
    Foundation::{WAIT_FAILED, WAIT_OBJECT_0},
    System::Threading::WaitForSingleObject,
    UI::WindowsAndMessaging::{MWMO_INPUTAVAILABLE, MsgWaitForMultipleObjectsEx, QS_ALLINPUT},
};

fn main() {
    platform::attach_cli_console();
    if let Err(error) = execute() {
        eprintln!("VIce Capture: {error:#}");
        if std::env::args_os().len() == 1 {
            platform::show_error(&format!("{error:#}"));
        }
        std::process::exit(1);
    }
}

fn execute() -> Result<()> {
    let args = Args::parse();
    let (config_path, settings) = args.settings()?;
    if args.save {
        config::save(&config_path, &settings)?;
    }
    let _com = Com::init()?;
    if args.list_devices || args.list_modes || args.probe {
        return diagnostics(&args, settings);
    }
    preview(args, settings, &config_path)
}

fn diagnostics(args: &Args, settings: Settings) -> Result<()> {
    let _foundation = capture::Foundation::start()?;
    if args.list_devices {
        for device in capture::devices()? {
            println!("Video input: {}", device.name);
        }
        audio::list()?;
    }
    if args.list_modes || args.probe {
        if let Some(pattern) = args.pattern() {
            println!("Test pattern: {}", pattern.mode(&settings));
        } else {
            let source = capture::Source::open(&settings)?;
            if args.list_modes {
                for mode in source.modes() {
                    println!("{}: {mode}", source.name);
                }
            }
            if args.probe {
                let (native, output) = source.probe(&settings)?;
                println!("{} negotiated {native} → {output}", source.name);
            }
        }
    }
    if args.probe
        && let Some(seconds) = args.seconds
    {
        let inbox = Inbox::start(settings, args.pattern())?;
        let deadline = Instant::now() + Duration::from_secs(seconds);
        let mut frames = 0;
        let mut last = 0;
        while Instant::now() < deadline {
            if unsafe { WaitForSingleObject(inbox.event.handle(), 50) } == WAIT_FAILED {
                return Err(windows::core::Error::from_thread().into());
            }
            if let Some(Update::Fault(error)) = inbox.take_update() {
                bail!("{error}");
            }
            if let Some(frame) = inbox.take() {
                frame.with_plane(|_| Ok(()))?;
                last = frame.sequence;
                frames += 1;
            }
        }
        inbox.stop.store(true, Ordering::Relaxed);
        println!("Read and checked {frames} frames, device delivered {last} in {seconds}s");
        if frames == 0 {
            bail!("No capture frames arrived");
        }
    }
    Ok(())
}

enum Generation {
    Off,
    Nvidia(Box<nvidia::Vfg>),
    Vendor(experimental::Vendor),
    Fruc(Box<nvidia::fruc::Fruc>),
    OpticalFlow,
    Prediction,
}

impl Generation {
    fn working_frames(&self) -> Option<&video::VfgWork> {
        match self {
            Self::Nvidia(v) => v.working_frames(),
            _ => None,
        }
    }

    fn label(&self) -> &'static str {
        match self {
            Self::Off => "Frame generation off",
            Self::Vendor(v) => v.label(),
            Self::Fruc(_) => "NVIDIA NvOFFRUC 2×",
            Self::Nvidia(_) => "NVIDIA VFG",
            Self::OpticalFlow => "GPU optical flow",
            Self::Prediction => "GPU optical flow (real frame first)",
        }
    }

    fn start(
        video: &mut Video,
        mode: Mode,
        settings: &Settings,
        display_height: u32,
    ) -> Result<Self> {
        if !settings.framegen {
            return Ok(Self::Off);
        }
        if settings.fg_timing.predicts(settings) {
            video.prepare_flow()?;
            return Ok(Self::Prediction);
        }
        if settings.engine == Engine::Nvoffruc {
            let path = nvidia::find_sdk(
                settings.sdk_dir.as_deref(),
                settings
                    .nvidia_runtimes
                    .as_ref()
                    .and_then(|r| r.vfg.as_deref()),
            )?;
            return Ok(Self::Fruc(nvidia::fruc::Fruc::new(video, mode, &path)?));
        }
        if settings.engine.experimental() {
            return Ok(Self::Vendor(experimental::Vendor::new(
                video, mode, settings,
            )?));
        }
        if settings.engine != Engine::OpticalFlow {
            let candidate = (|| -> Result<_> {
                if video.vendor != 0x10de {
                    bail!("Direct3D selected a non-NVIDIA GPU");
                }
                let path = nvidia::find_sdk(
                    settings.sdk_dir.as_deref(),
                    settings
                        .nvidia_runtimes
                        .as_ref()
                        .and_then(|r| r.vfg.as_deref()),
                )?;
                let working = rtx_vfg_size(mode, settings, display_height);
                let input = video.hdr_generation_mode().unwrap_or(mode);
                let (width, height) = working.unwrap_or((input.width, input.height));
                nvidia::Vfg::new(
                    &path,
                    Mode {
                        width,
                        height,
                        ..mode
                    },
                    settings.quality,
                    if settings.target_fps.fps().is_some() {
                        0
                    } else {
                        settings.fg_multiplier
                    },
                    settings.fg_scene_detection,
                    video,
                    working.is_some(),
                )
            })();
            match candidate {
                Ok(vfg) => return Ok(Self::Nvidia(vfg)),
                Err(error) if settings.engine == Engine::Nvidia => return Err(error),
                Err(error) => {
                    eprintln!("NVIDIA VFG unavailable, using GPU optical flow. {error:#}");
                    video.configure_hdr_generation(true, None)?;
                }
            }
        }
        video.prepare_flow()?;
        Ok(Self::OpticalFlow)
    }

    fn generate(&mut self, video: &Video, pair: &Scheduled, settings: &Settings) -> Result<()> {
        match self {
            Self::Vendor(v) => v.generate(video, pair, settings.quality),
            Self::Fruc(f) => f.generate(
                (pair.previous.index, pair.previous.input.sequence),
                (pair.anchor.index, pair.anchor.input.sequence),
            ),
            Self::Nvidia(vfg) => vfg.generate(
                video,
                (pair.previous.index, pair.previous.input.sequence),
                (pair.anchor.index, pair.anchor.input.sequence),
                pair.index,
                pair.slots,
                settings.target_fps.fps().is_some(),
            ),
            Self::OpticalFlow | Self::Prediction => video.optical_flow(
                pair.previous.index,
                pair.anchor.index,
                settings.quality,
                pair.index
                    + if matches!(self, Self::Prediction) {
                        pair.slots
                    } else {
                        0
                    },
                pair.slots,
                !pair.flow_ready,
            ),
            Self::Off => Ok(()),
        }?;
        if matches!(self, Self::Prediction) {
            return Ok(());
        }
        video.suppress_ghosts(
            self.working_frames(),
            pair.previous.index,
            pair.anchor.index,
            pair.index as f32 / pair.slots as f32,
            settings.fg_deghost_strength,
        );
        Ok(())
    }
}

#[derive(Clone, Copy)]
struct Anchor {
    index: usize,
    input: Input,
    picture_sequence: Option<u64>,
    picture_pts: i64,
    picture_received: Instant,
}

struct Scheduled {
    anchor: Anchor,
    previous: Anchor,
    when: Instant,
    step: Duration,
    slots: u32,
    index: u32,
    missed: bool,
    flow_ready: bool,
    generated_ready: Option<Duration>,
    real_frame_due: Option<Instant>,
    last_submission: Option<Instant>,
    peak_cost: Duration,
    capture_work: Duration,
}

impl Scheduled {
    fn finish_for_new_input(&mut self, now: Instant, synced_refresh: u32) -> u32 {
        let skipped = self.slots - self.index;
        self.index = self.slots;
        self.missed = true;
        self.generated_ready = None;
        self.when = self.last_submission.map_or(now, |last| {
            let window = pacing::RecoveryWindow::new(
                self.anchor.picture_received,
                self.step,
                self.slots,
                synced_refresh,
            );
            now.max(window.next(self.slots, last, last))
        });
        skipped
    }

    fn wake(&self) -> Instant {
        // Once the preceding image was submitted, the existing surface can prepare
        // the next timestep. Present still waits for its own target time.
        if self.index > 1 && self.index < self.slots && self.generated_ready.is_none() {
            self.when - self.peak_cost.min(self.step)
        } else {
            self.when
        }
    }
}

#[cfg(test)]
mod capture_recovery_tests {
    use super::*;

    #[test]
    fn catch_up_skips_stale_midpoints_once_and_preserves_the_original() {
        let at = Instant::now();
        let anchor = Anchor {
            index: 1,
            input: Input {
                arrival: at,
                sequence: 10,
                source_pts: 0,
            },
            picture_sequence: Some(9),
            picture_pts: 0,
            picture_received: at,
        };
        let mut pair = Scheduled {
            previous: anchor,
            anchor,
            when: at + Duration::from_millis(25),
            step: Duration::from_millis(11),
            slots: 3,
            index: 2,
            missed: false,
            flow_ready: true,
            generated_ready: Some(Duration::from_millis(1)),
            real_frame_due: None,
            last_submission: Some(at),
            peak_cost: Duration::ZERO,
            capture_work: Duration::ZERO,
        };
        let now = at + Duration::from_millis(1);
        assert_eq!(pair.finish_for_new_input(now, 120), 1);
        assert_eq!(pair.index, pair.slots);
        assert!(pair.generated_ready.is_none() && pair.missed);
        assert_eq!(pair.wake(), at + Duration::from_secs_f64(1. / 120.));
        assert_eq!(pair.finish_for_new_input(now, 120), 0);
        pair.last_submission = None;
        assert_eq!(pair.finish_for_new_input(now, 0), 0);
        assert_eq!(pair.wake(), now);
    }
}

#[derive(Clone, PartialEq, Eq)]
struct RtxConfig {
    path: PathBuf,
    hdr: bool,
    color: config::EffectColor,
    mode: config::RtxMode,
    strength: u32,
    input: (u32, u32),
    output: (u32, u32),
}

impl RtxConfig {
    fn packed_hdr(&self) -> bool {
        self.hdr && self.color == config::EffectColor::MatchInput
    }
}

struct RtxLoad {
    config: RtxConfig,
    result: mpsc::Receiver<Result<Box<nvidia::VideoEffect>>>,
}

fn rtx_output_size(mode: Mode, settings: &Settings, display_height: u32) -> (u32, u32) {
    let height = if (8..=15).contains(&settings.rtx_mode.sdk_value()) {
        mode.height
    } else if settings.rtx_height == 0 {
        display_height
    } else {
        settings.rtx_height
    };
    if height == mode.height {
        return (mode.width, mode.height);
    }
    let width = ((u64::from(mode.width) * u64::from(height)).div_ceil(u64::from(mode.height))
        as u32)
        .next_multiple_of(2);
    (width, height)
}

// An HDR picture effect needs the converted capture before inference.
fn convert_before_effects(s: &Settings) -> bool {
    s.hdr == config::Hdr::Rtx
        && ((s.rtx && s.rtx_strength > 0 && s.rtx_color == config::EffectColor::MatchInput)
            || (s.neural
                && s.neural_strength > 0
                && s.neural_color == config::EffectColor::MatchInput))
}

fn rtx_vfg_size(mode: Mode, settings: &Settings, display_height: u32) -> Option<(u32, u32)> {
    if settings.rtx
        && settings.vfg_rate_priority
        && !convert_before_effects(settings)
        && !(mode.hdr10 && settings.hdr != config::Hdr::Off)
    {
        let output = rtx_output_size(mode, settings, display_height);
        if (360..=mode.height).contains(&output.1) {
            return Some(output);
        }
    }
    None
}

struct Playback {
    video: Video,
    mode: Option<Mode>,
    native_mode: Option<Mode>,
    generation: Generation,
    effects_paused: bool,
    fg_error: Option<String>,
    previous: Option<Anchor>,
    scheduled: Option<Scheduled>,
    pacing: pacing::TargetPacing,
    budget: pacing::InferenceBudget,
    pending_vfg: Option<(Quality, Option<u32>)>,
    quality_recovery: pacing::QualityRecovery,
    signature: Option<Signature>,
    last_image: Option<Image>,
    last_enhanced: bool,
    output_work: Duration,
    prepared_rtx: Option<Duration>,
    last_sequence: u64,
    last_signal: Instant,
    refresh: u32,
    display_height: u32,
    rtx: Option<Box<nvidia::VideoEffect>>,
    rtx_status: String,
    neural: Option<video::neural::NeuralPicture>,
    neural_status: String,
    picture_error: Option<String>,
    compare: bool,
    redraw_xess_compare: bool,
    neural_input: Option<(Signature, Instant)>,
    trial: trial::Trial,
    rtx_request: Option<RtxConfig>,
    rtx_loading: Option<RtxLoad>,
}

impl Playback {
    fn new(video: Video) -> Self {
        Self {
            video,
            mode: None,
            native_mode: None,
            generation: Generation::Off,
            effects_paused: false,
            fg_error: None,
            previous: None,
            scheduled: None,
            pacing: Default::default(),
            budget: Default::default(),
            pending_vfg: None,
            quality_recovery: Default::default(),
            signature: None,
            last_image: None,
            last_enhanced: false,
            output_work: Duration::ZERO,
            prepared_rtx: None,
            last_sequence: 0,
            last_signal: Instant::now(),
            refresh: 0,
            display_height: 1080,
            rtx: None,
            rtx_status: "RTX off".into(),
            neural: None,
            neural_status: String::new(),
            picture_error: None,
            compare: false,
            redraw_xess_compare: false,
            neural_input: None,
            trial: Default::default(),
            rtx_request: None,
            rtx_loading: None,
        }
    }

    fn interpolating(&self, settings: &Settings) -> bool {
        !matches!(self.generation, Generation::Off) && (!self.compare || settings.compare_fg)
    }

    fn rtx_visible(&self, settings: &Settings) -> bool {
        self.rtx.is_some() && (!self.compare || settings.compare_rtx)
    }

    fn preview_filter(&self, settings: &Settings) -> Scale {
        if self.effects_paused || self.compare && !settings.compare_filter {
            Scale::Linear
        } else {
            settings.scale
        }
    }

    fn toolbar_effects(&self, view: &mut ui::View, settings: &Settings) {
        view.effects_paused = self.effects_paused;
        if self.effects_paused {
            view.rtx = ui::EffectState::Off;
            view.neural = ui::EffectState::Off;
            return;
        }
        let state = |selected: bool,
                     running: bool,
                     loading: bool,
                     bypassed: bool,
                     zero: bool,
                     color: config::EffectColor| {
            if !selected {
                ui::EffectState::Off
            } else if self.mode.is_none() {
                ui::EffectState::Selected("Waiting")
            } else if bypassed {
                ui::EffectState::Selected("Paused")
            } else if zero {
                ui::EffectState::Selected("0%")
            } else if loading {
                ui::EffectState::Selected("Loading")
            } else if running {
                if self.video.hdr_anchors()
                    || color == config::EffectColor::Sdr
                    || settings.hdr == config::Hdr::Rtx
                {
                    ui::EffectState::Selected(color.label(self.video.hdr_anchors()))
                } else {
                    ui::EffectState::On
                }
            } else {
                ui::EffectState::Selected("Unavailable")
            }
        };
        view.rtx = state(
            settings.rtx,
            self.rtx.is_some(),
            self.rtx_loading.is_some(),
            self.trial.bypass() || self.compare && !settings.compare_rtx,
            settings.rtx_strength == 0,
            settings.rtx_color,
        );
        view.neural = state(
            settings.neural,
            self.neural.is_some(),
            false,
            self.compare && !settings.compare_neural,
            settings.neural_strength == 0,
            settings.neural_color,
        );
    }
    fn generation_status(&self, settings: &Settings) -> String {
        if self.effects_paused {
            return "Effects paused".into();
        }
        if self.compare && !settings.compare_fg {
            return "Frame generation off in split view".into();
        }
        let mut status = match &self.generation {
            Generation::Nvidia(vfg) if vfg.quality != settings.quality => {
                format!(
                    "VFG using {:?} to keep FPS · {:?} selected",
                    vfg.quality, settings.quality
                )
            }
            Generation::Nvidia(vfg) => format!("NVIDIA VFG {:?}", vfg.quality),
            _ => self.generation.label().to_owned(),
        };
        if self.prepared_rtx.is_some()
            && let Some(rtx) = &self.rtx_request
        {
            status.push_str(&format!(" · RTX first at {}p", rtx.output.1));
        }
        if let (Some(capture), Some(working)) = (self.mode, self.video.hdr_generation_mode())
            && working.height < capture.height
        {
            status.push_str(&format!(" · {}p midpoints", working.height));
        }
        status
    }

    fn set_effects_paused(&mut self, paused: bool, settings: &Settings) -> Result<()> {
        if self.effects_paused == paused {
            return Ok(());
        }
        self.effects_paused = paused;
        if self.trial.active() {
            self.trial.stop("Test canceled · effects pause changed");
        }
        if self.compare {
            self.set_compare(false, settings)?;
        }
        if let Some(mode) = self.mode {
            // Rebuild the video pipeline without reopening capture or resetting clip history.
            self.set_mode(mode, settings)?;
        }
        Ok(())
    }

    fn set_mode(&mut self, mode: Mode, settings: &Settings) -> Result<()> {
        let bypassed;
        let settings = if self.effects_paused {
            bypassed = effects_pause::picture_without_effects(settings);
            &bypassed
        } else {
            settings
        };
        self.generation = Generation::Off;
        self.rtx = None;
        self.neural = None;
        self.previous = None;
        self.scheduled = None;
        self.last_image = None;
        self.video.set_mode(mode)?;
        self.video
            .configure_hdr(settings, convert_before_effects(settings))?;
        self.configure_picture(settings);
        if self.compare {
            self.video.begin_comparison()?;
        }
        self.mode = Some(mode);
        self.configure_generation(settings);
        self.configure_neural(settings);
        self.configure_rtx(settings);
        Ok(())
    }

    fn configure_picture(&mut self, s: &Settings) {
        self.picture_error = None;
        if let Err(e) = self.video.configure_treatment(s) {
            let message = if s.color_look == looks::Look::Cube {
                let mut other = s.clone();
                other.color_look = looks::Look::Original;
                match self.video.configure_treatment(&other) {
                    Ok(()) => format!("Custom LUT unavailable · {e:#}"),
                    Err(other) => format!("Picture effects unavailable · {other:#}"),
                }
            } else {
                format!("Picture effects unavailable · {e:#}")
            };
            eprintln!("{message}");
            self.picture_error = Some(message);
        }
    }
    fn configure_neural(&mut self, settings: &Settings) {
        if self.effects_paused && settings.neural {
            return;
        }
        self.neural = None;
        self.neural_input = None;
        self.neural_status.clear();
        self.previous = None;
        self.scheduled = None;
        self.reset_pacing();
        if let Err(e) = self.video.configure_hdr_neural(
            settings.neural && settings.neural_strength > 0,
            settings.neural_color,
        ) {
            self.neural_status = format!("DLSS 5 unavailable · {e:#}");
            return;
        }
        if !settings.neural {
            return;
        }
        if settings.neural_strength == 0 {
            self.neural_status = "DLSS 5 bypassed · 0% blend".into();
            return;
        }
        let Some(mode) = self.mode else {
            return;
        };
        match video::neural::NeuralPicture::new(&self.video, mode, settings) {
            Ok(picture) => {
                self.neural_status = format!(
                    "DLSS 5 · {}p · {}% blend · {}",
                    picture.height(),
                    settings.neural_strength,
                    settings.neural_color.label(self.video.hdr_anchors())
                );
                self.neural = Some(picture);
            }
            Err(error) => self.neural_status = format!("DLSS 5 unavailable · {error:#}"),
        }
        eprintln!("{}", self.neural_status);
    }

    fn effects_changed(&mut self, before: &Settings, next: &Settings) -> Result<()> {
        if self.effects_paused {
            return Ok(());
        }
        let mut regrade_hdr = None;
        let was_xess = self.owns_presentation();
        if let Some(mode) = self.mode
            && !mode.hdr10
            && convert_before_effects(before) != convert_before_effects(next)
        {
            return self.set_mode(mode, next);
        }
        if let Some(mode) = self.mode
            && !mode.hdr10
            && next.hdr == config::Hdr::Rtx
            && before.hdr_controls != next.hdr_controls
        {
            if convert_before_effects(next) && !self.video.converted_anchors() {
                return self.set_mode(mode, next);
            }
            if let Err(err) = self.video.update_hdr_controls(next.hdr_controls) {
                // Re-enter normal capability negotiation and keep the preview available.
                eprintln!("Reopening RTX HDR after parameter change: {err:#}");
                return self.set_mode(mode, next);
            }
        }
        if (
            before.sharpen,
            before.sharpen_strength,
            before.sharpen_radius,
            before.sharpen_threshold,
        ) != (
            next.sharpen,
            next.sharpen_strength,
            next.sharpen_radius,
            next.sharpen_threshold,
        ) || (
            before.smart_strength,
            before.deband_strength,
            before.color_look,
            before.color_strength,
            &before.cube_path,
            before.protect_map,
            before.protect_subtitles,
            &before.map_sample,
            before.subtitle_region,
        ) != (
            next.smart_strength,
            next.deband_strength,
            next.color_look,
            next.color_strength,
            &next.cube_path,
            next.protect_map,
            next.protect_subtitles,
            &next.map_sample,
            next.subtitle_region,
        ) {
            if self.video.hdr_anchors()
                && let Some(anchor) = self.previous
            {
                regrade_hdr = Some((
                    anchor,
                    self.neural_input
                        .or_else(|| self.signature.map(|sig| (sig, anchor.picture_received))),
                ));
            }
            self.configure_picture(next);
            if let Some(neural) = &mut self.neural {
                neural.reset_history();
            }
            self.prepared_rtx = None;
            if let Generation::Nvidia(v) = &mut self.generation {
                v.reset_inputs();
            }
            self.previous = None;
            self.scheduled = None;
            self.reset_pacing();
        }
        let running = |s: &Settings| s.neural && s.neural_strength > 0;
        if before.neural != next.neural
            || running(before) != running(next)
            || (running(next)
                && (before.neural_color != next.neural_color
                    || before.neural_height != next.neural_height
                    || before.neural_runtime_dir != next.neural_runtime_dir))
        {
            self.configure_neural(next);
        } else if before.neural_strength != next.neural_strength
            && let Some(picture) = &self.neural
        {
            self.neural_status = format!(
                "DLSS 5 · {}p · {}% blend · {}",
                picture.height(),
                next.neural_strength,
                next.neural_color.label(self.video.hdr_anchors())
            );
            self.previous = None;
            self.scheduled = None;
            self.reset_pacing();
        }
        if (
            before.framegen,
            before.engine,
            before.quality,
            before.fg_scene_detection,
        ) != (
            next.framegen,
            next.engine,
            next.quality,
            next.fg_scene_detection,
        ) || before.fg_timing.predicts(before) != next.fg_timing.predicts(next)
            || (matches!(&self.generation, Generation::Nvidia(v) if v.quality != next.quality
            || self.video.hdr_generation_mode().zip(self.mode).is_some_and(|(work, input)| work.height < input.height))
                && (before.fg_multiplier != next.fg_multiplier
                    || before.fg_budget_percent != next.fg_budget_percent
                    || before.target_fps != next.target_fps
                    || before.vfg_rate_priority != next.vfg_rate_priority))
        {
            self.configure_generation(next);
        } else if (
            before.cadence,
            before.target_fps,
            before.fg_multiplier,
            before.duplicate_threshold,
            before.fg_budget_percent,
            before.vfg_rate_priority,
            before.fg_timing,
        ) != (
            next.cadence,
            next.target_fps,
            next.fg_multiplier,
            next.duplicate_threshold,
            next.fg_budget_percent,
            next.vfg_rate_priority,
            next.fg_timing,
        ) {
            self.reset_pacing();
        }
        if before.frame_warp != next.frame_warp
            || before.warp_ms != next.warp_ms
            || before.warp_strength != next.warp_strength
            || before.warp_generated_only != next.warp_generated_only
            || before.framegen != next.framegen
            || before.engine != next.engine
        {
            self.video.reset_warp();
        }
        self.sync_vfg_size(next);
        if before.fg_deghost_strength != next.fg_deghost_strength {
            self.configure_deghost(next);
        }
        if was_xess != self.owns_presentation()
            || (
                before.rtx,
                before.rtx_color,
                before.rtx_mode,
                before.rtx_strength,
                before.rtx_height,
            ) != (
                next.rtx,
                next.rtx_color,
                next.rtx_mode,
                next.rtx_strength,
                next.rtx_height,
            )
        {
            self.configure_rtx(next);
        }
        if let Some((anchor, signal)) = regrade_hdr {
            self.neural_input = signal;
            self.previous = Some(anchor);
            self.last_image = Some(Image::Anchor(anchor.index));
            self.last_enhanced = false;
            self.rebuild_capture_effects(anchor, next);
        }
        Ok(())
    }
    fn cancel_trial(&mut self, settings: &Settings, message: &str) {
        if self.trial.active() {
            self.trial.stop(message);
            if !settings.rtx {
                self.sync_vfg_size(settings);
                self.configure_rtx(settings);
            }
        }
    }
    fn configure_deghost(&mut self, settings: &Settings) {
        let enabled = settings.fg_deghost_strength > 0
            && !matches!(self.generation, Generation::Off | Generation::Prediction)
            && !self.owns_presentation();
        if let Err(e) = self
            .video
            .prepare_deghost(enabled, self.generation.working_frames())
        {
            eprintln!("Ghost reduction unavailable · {e:#}");
        }
    }
    fn configure_generation(&mut self, settings: &Settings) {
        if self.effects_paused && settings.framegen {
            return;
        }
        self.quality_recovery = Default::default();
        self.configure_generation_at(settings, None);
    }

    fn configure_generation_at(&mut self, settings: &Settings, hdr_height: Option<u32>) {
        self.prepared_rtx = None;
        self.last_enhanced = false;
        self.last_image = self.previous.map(|anchor| Image::Anchor(anchor.index));
        self.fg_error = None;
        self.generation = Generation::Off;
        self.video.predicting = false;
        if self.video.hdr_anchors() {
            self.previous = None;
            self.scheduled = None;
            self.last_image = None;
            self.reset_pacing();
            let supported = matches!(
                settings.engine,
                Engine::Auto | Engine::Nvidia | Engine::OpticalFlow | Engine::Nvoffruc
            );
            if let Err(e) = self
                .video
                .configure_hdr_generation(settings.framegen && supported, hdr_height)
            {
                self.fg_error = Some(format!("HDR frame generation unavailable · {e:#}"));
                return;
            }
            if settings.framegen && !supported {
                self.fg_error =
                    Some("For HDR choose NVIDIA VFG, GPU optical flow or NvOFFRUC".into());
                return;
            }
        }
        if settings.hdr != crate::config::Hdr::Off
            && settings.framegen
            && settings.engine == Engine::Xess
        {
            self.fg_error = Some(
                "XeSS-FG owns its SDR swap chain · turn off HDR or choose another engine".into(),
            );
            return;
        }
        if let Some(mode) = self.mode {
            match Generation::start(&mut self.video, mode, settings, self.display_height) {
                Ok(generation) => self.generation = generation,
                Err(error) => {
                    let reason = format!("Frame generation unavailable · {error:#}");
                    eprintln!("{reason}");
                    self.fg_error = Some(reason);
                }
            }
        }
        if !matches!(self.generation, Generation::Vendor(_)) {
            self.video.clear_guidance();
        }
        self.video.predicting = matches!(self.generation, Generation::Prediction);
        self.video.reset_warp();
        self.configure_deghost(settings);
        self.reset_pacing();
        eprintln!("{}", self.generation.label());
    }

    fn reset_pacing(&mut self) {
        self.video.reset_temporal_history();
        if let Generation::Nvidia(vfg) = &mut self.generation {
            vfg.cancel_probe();
        }
        self.quality_recovery.interrupt();
        self.output_work = Duration::ZERO;
        self.budget = Default::default();
        self.pending_vfg = None;
        if let Generation::Vendor(v) = &mut self.generation {
            v.reset();
        }
        self.signature = None;
        self.pacing = Default::default();
        if let Some(scheduled) = &mut self.scheduled {
            scheduled.when = Instant::now();
            scheduled.index = scheduled.slots;
        }
    }

    fn clear_prepared_pair(&mut self) {
        if self.prepared_rtx.take().is_some() {
            self.scheduled = None;
            self.last_image = self.previous.map(|anchor| Image::Anchor(anchor.index));
            self.last_enhanced = false;
            if let Generation::Nvidia(v) = &mut self.generation {
                v.reset_inputs();
            }
        }
    }

    fn configure_rtx(&mut self, settings: &Settings) {
        if self.effects_paused && settings.rtx {
            return;
        }
        self.clear_prepared_pair();
        self.rtx = None;
        self.rtx_request = None;
        self.last_enhanced = false;
        self.rtx_status = "RTX off".into();
        if self.video.hdr_anchors() {
            self.video.clear_enhancement();
            self.previous = None;
            self.scheduled = None;
            self.reset_pacing();
        }
        if !settings.rtx || settings.rtx_strength == 0 {
            self.video.clear_enhancement();
            if settings.rtx {
                self.rtx_status = "RTX bypassed · 0% strength".into();
            }
            return;
        }
        let Some(mode) = self.mode else { return };
        let (width, height) = rtx_output_size(mode, settings, self.display_height);
        let requested = (|| -> Result<RtxConfig> {
            if self.video.vendor != 0x10de {
                bail!("Direct3D selected a non-NVIDIA GPU");
            }
            if self.owns_presentation() && (width, height) != (mode.width, mode.height) {
                bail!(
                    "XeSS-FG uses capture-size color and motion. Set RTX output height to {}p, or select another frame generator for {}p RTX output",
                    mode.height,
                    height
                );
            }
            if height < 360 || width > 8192 {
                bail!("Unsupported RTX output size {width}×{height}");
            }
            let path = nvidia::find_sdk(
                settings
                    .rtx_sdk_dir
                    .as_deref()
                    .or(settings.sdk_dir.as_deref()),
                settings
                    .nvidia_runtimes
                    .as_ref()
                    .and_then(|r| r.vsr.as_deref()),
            )?;
            Ok(RtxConfig {
                path,
                hdr: self.video.hdr_anchors(),
                color: settings.rtx_color,
                mode: settings.rtx_mode,
                strength: settings.rtx_strength,
                input: if height < mode.height {
                    (width, height)
                } else {
                    (mode.width, mode.height)
                },
                output: (width, height),
            })
        })();
        match requested {
            Ok(config) => {
                self.rtx_request = Some(config);
                self.start_rtx_load();
            }
            Err(error) => {
                self.video.clear_enhancement();
                self.rtx_status = format!("RTX unavailable: {error:#}");
            }
        }
        eprintln!("{}", self.rtx_status);
    }

    fn sync_vfg_size(&mut self, settings: &Settings) {
        if let (Some(mode), Generation::Nvidia(v)) = (self.mode, &self.generation)
            && v.working_frames().map(|_| v.height)
                != rtx_vfg_size(mode, settings, self.display_height).map(|s| s.1)
        {
            self.configure_generation(settings);
        }
    }

    fn start_rtx_load(&mut self) {
        let Some(config) = self.rtx_request.clone() else {
            return;
        };
        self.rtx_status = "Loading RTX…".into();
        if self.rtx_loading.is_some() {
            return;
        }
        let job = config.clone();
        let luid = self.video.luid;
        let (sender, result) = mpsc::channel();
        match std::thread::Builder::new()
            .name("rtx-model-load".into())
            .spawn(move || {
                let outcome = nvidia::VideoEffect::super_resolution(
                    &job.path,
                    job.mode,
                    job.strength,
                    job.input,
                    job.output,
                    job.packed_hdr(),
                    luid,
                );
                let _ = sender.send(outcome);
            }) {
            Ok(_) => self.rtx_loading = Some(RtxLoad { config, result }),
            Err(error) => self.rtx_status = format!("RTX unavailable: {error}"),
        }
    }

    fn finish_rtx_load(&mut self) -> bool {
        let Some(pending) = self.rtx_loading.as_ref() else {
            return false;
        };
        let result = match pending.result.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => return false,
            Err(mpsc::TryRecvError::Disconnected) => Err(anyhow::anyhow!("NVIDIA loader stopped")),
        };
        let pending = self.rtx_loading.take().unwrap();
        let config = pending.config;
        if self.rtx_request.as_ref() != Some(&config) {
            drop(result);
            self.start_rtx_load();
            return true;
        }
        let bound = result.and_then(|mut rtx| {
            self.video
                .enhancement_texture(config.input, config.output, config.packed_hdr())?;
            rtx.bind(
                self.video
                    .rtx_textures()
                    .context("Preparing RTX video textures")?,
            )?;
            Ok(rtx)
        });
        match bound {
            Ok(rtx) => {
                self.rtx_status = format!(
                    "RTX {}p · {} · {}",
                    config.output.1,
                    config.mode.label(),
                    config.color.label(config.hdr)
                );
                self.rtx = Some(rtx);
                if config.hdr {
                    self.signature = None;
                }
            }
            Err(error) => {
                self.video.clear_enhancement();
                self.rtx_status = format!("RTX unavailable: {error:#}");
            }
        }
        eprintln!("{}", self.rtx_status);
        true
    }

    fn comparison(&self, settings: &Settings) -> Option<video::Comparison> {
        self.compare.then_some(video::Comparison {
            side: settings.compare_side,
            percent: settings.compare_divider,
        })
    }

    fn set_compare(&mut self, held: bool, settings: &Settings) -> Result<()> {
        if held == self.compare {
            return Ok(());
        }
        if held {
            if self.mode.is_none() {
                return Ok(());
            }
            if let Generation::Vendor(v) = &self.generation
                && v.engine == Engine::Xess
                && !v.can_compare()
            {
                bail!("Update the optional effects pack for XeSS split view");
            }
            self.video.begin_comparison()?;
        }
        self.compare = held;
        self.redraw_xess_compare = self.owns_presentation();
        // Start the wipe on a known original. Keep the model and its pacing budget warm
        // when both sides use the existing processing history.
        self.scheduled = None;
        let change_anchors = !settings.compare_neural && self.neural.is_some();
        if change_anchors || !settings.compare_fg || !settings.compare_rtx {
            self.prepared_rtx = None;
            self.reset_pacing();
            if let Generation::Nvidia(v) = &mut self.generation {
                v.reset_inputs();
            }
        }
        let latest = self.previous.map(|anchor| Image::Anchor(anchor.index));
        self.last_enhanced &= self.last_image == latest && !change_anchors && settings.compare_rtx;
        self.last_image = latest;
        // Rebuild the most recent still immediately when changing the pre-FG branch.
        if (change_anchors || self.video.hdr_anchors())
            && let Some(anchor) = self.previous
        {
            if self.video.converted_anchors()
                && !settings.compare_rtx
                && let Some(model) = &mut self.neural
            {
                model.reset_history();
            }
            self.rebuild_capture_effects(anchor, settings);
        }
        if self.owns_presentation()
            && self.prepared_rtx.is_none()
            && self.rtx_visible(settings)
            && !self.trial.bypass()
            && let Some(anchor) = self.previous
        {
            self.prepared_rtx = self.run_rtx(Image::Anchor(anchor.index), Some(anchor));
        }
        if !held {
            self.video.end_comparison();
        }
        Ok(())
    }

    fn rebuild_capture_effects(&mut self, anchor: Anchor, settings: &Settings) {
        self.video.restore_capture();
        let rtx_first = self.rtx_before_neural(settings);
        if rtx_first {
            self.prepared_rtx = self.run_rtx(Image::Anchor(anchor.index), Some(anchor));
        }
        if (!self.compare || settings.compare_neural)
            && let Some((sig, time)) = self.neural_input
            && let Some(picture) = &mut self.neural
            && let Err(error) = picture.apply(
                &self.video,
                anchor.index,
                settings.neural_strength,
                sig,
                time,
            )
        {
            self.neural = None;
            self.neural_status = format!("DLSS 5 interrupted · {error:#}");
        }
        if self.video.hdr_anchors() {
            if !rtx_first && self.rtx_visible(settings) && !self.trial.bypass() {
                self.prepared_rtx = self.run_rtx(Image::Anchor(anchor.index), Some(anchor));
            }
            self.video.sync_hdr_engine(anchor.index);
        }
    }

    fn rtx_before_neural(&self, s: &Settings) -> bool {
        self.video.converted_anchors()
            && s.rtx_color == config::EffectColor::Sdr
            && (!s.neural
                || s.neural_color == config::EffectColor::MatchInput
                || s.neural_strength == 0)
            && self.rtx_visible(s)
            && !self.trial.bypass()
    }

    fn run_rtx(&mut self, image: Image, capture: Option<Anchor>) -> Option<Duration> {
        let hdr = self.rtx_request.as_ref().is_some_and(|r| r.hdr);
        let effect = self.rtx.as_mut()?;
        let started = Instant::now();
        match self
            .video
            .stage_rtx(image, self.generation.working_frames())
            .and_then(|()| {
                let anchor = match (&mut self.generation, capture) {
                    (Generation::Nvidia(vfg), Some(a)) if !hdr => {
                        Some((vfg.as_mut(), a.index, a.input.sequence))
                    }
                    _ => None,
                };
                effect.process(anchor)?;
                if hdr && let Image::Anchor(i) = image {
                    self.video.store_hdr_rtx(i)?;
                }
                Ok(())
            }) {
            Ok(()) => Some(started.elapsed()),
            Err(error) => {
                self.rtx = None;
                self.video.clear_enhancement();
                self.rtx_status = format!("RTX interrupted: {error:#}");
                eprintln!("{}", self.rtx_status);
                None
            }
        }
    }

    fn present(
        &mut self,
        image: Option<Image>,
        input: Option<Input>,
        settings: &Settings,
        metrics: &mut timing::Stats,
    ) -> Result<bool> {
        self.present_timed(image, input, settings, metrics, None)
            .map(|(submitted, _)| submitted.is_some())
    }

    // Measure output processing before Present, which can block waiting for V-Sync.
    fn present_timed(
        &mut self,
        image: Option<Image>,
        input: Option<Input>,
        settings: &Settings,
        metrics: &mut timing::Stats,
        deadline: Option<Instant>,
    ) -> Result<(Option<Instant>, Duration)> {
        let started = Instant::now();
        let mut rtx_time = None;
        let mut enhanced = false;
        let mut interpolated_rtx = false;
        if (!self.compare || settings.compare_rtx)
            && !self.trial.bypass()
            && self.rtx.is_some()
            && let Some(image) = image
        {
            if let Some(duration) = self.prepared_rtx {
                interpolated_rtx = image == Image::Generated;
                enhanced = true;
                if !interpolated_rtx && input.is_some() {
                    rtx_time = Some(duration);
                }
            } else if self.video.hdr_anchors() {
                // Native HDR is enhanced once per distinct capture, before interpolation.
                enhanced = false;
            } else if input.is_none() && self.last_enhanced && self.last_image == Some(image) {
                enhanced = true;
            } else {
                rtx_time = self.run_rtx(image, None);
                enhanced = rtx_time.is_some();
            }
        }
        let picture = if enhanced && !interpolated_rtx {
            video::Picture::Enhanced
        } else if image == Some(Image::Generated)
            && let Some(work) = self.generation.working_frames()
        {
            video::Picture::Working(work)
        } else {
            video::Picture::Capture
        };
        self.video.bypass_sharpen = self.compare && !settings.compare_filter;
        self.video.fresh_presentation = input.is_some();
        let drawn = self.video.render(
            image,
            picture,
            self.preview_filter(settings),
            settings.scale.sharpness(settings).unwrap_or(0),
            self.comparison(settings),
        )?;
        let output_work = started.elapsed();
        let submitted = if drawn {
            // Composition also ran if submit declines this frame at the final deadline.
            self.output_work = output_work;
            self.video.submit(settings.vsync, deadline)?
        } else {
            None
        };
        if submitted.is_some() {
            self.last_image = image;
            self.last_enhanced = enhanced && !interpolated_rtx;
            if let Some(input) = input {
                self.trial.record(
                    input,
                    matches!(image, Some(Image::Generated)),
                    enhanced,
                    Instant::now(),
                );
                metrics.submit(input, matches!(image, Some(Image::Generated)), rtx_time);
            }
        }
        Ok((submitted, output_work))
    }

    fn fg_timing(&self, settings: &Settings) -> config::FgTiming {
        if matches!(self.generation, Generation::Nvidia(_)) {
            settings.fg_timing.active(settings)
        } else {
            config::FgTiming::Standard
        }
    }

    fn emit_prediction(
        &mut self,
        mut pair: Scheduled,
        settings: &Settings,
        metrics: &mut timing::Stats,
    ) -> Result<bool> {
        let deadline = pair.when + pair.step;
        if pair.index >= pair.slots || Instant::now() >= deadline {
            metrics.skip(pair.slots - pair.index);
            return Ok(false);
        }
        self.generation.generate(&self.video, &pair, settings)?;
        let (presented, _) = self.present_timed(
            Some(Image::Generated),
            Some(pair.anchor.input),
            settings,
            metrics,
            Some(deadline),
        )?;
        pair.index += 1;
        if presented.is_none() {
            metrics.skip(1);
        }
        if pair.index < pair.slots {
            pair.when += pair.step;
            pair.flow_ready = true;
            self.scheduled = Some(pair);
        }
        Ok(presented.is_some())
    }

    fn emit(
        &mut self,
        mut pair: Scheduled,
        settings: &Settings,
        metrics: &mut timing::Stats,
    ) -> Result<bool> {
        if matches!(self.generation, Generation::Prediction) {
            return self.emit_prediction(pair, settings, metrics);
        }
        let multiplier = pair.slots;
        if pair.index < multiplier && !matches!(self.generation, Generation::Off) {
            let budget = pair.step * settings.fg_budget_percent / 100;
            let start = Instant::now();
            let recovery = (pair.capture_work >= pair.step / 4).then(|| {
                pacing::RecoveryWindow::new(
                    pair.anchor.picture_received,
                    pair.step,
                    multiplier,
                    if settings.vsync { self.refresh } else { 0 },
                )
            });
            let cutoff = recovery.as_ref().map_or(pair.when + budget, |w| {
                w.deadline(pair.index, pair.when, start, budget)
            });
            let output_reserve = recovery
                .as_ref()
                .map_or(Duration::ZERO, |_| self.output_work);
            let mut cost = Duration::ZERO;
            if pair.generated_ready.is_none()
                && pacing::can_submit(start, pair.when, output_reserve, cutoff)
            {
                let result = self.generation.generate(&self.video, &pair, settings);
                cost = start.elapsed();
                pair.peak_cost = pair.peak_cost.max(cost + output_reserve);
                match result {
                    Ok(()) => {
                        if pair.flow_ready {
                            self.budget.measure_warm(cost);
                        }
                        pair.flow_ready = true;
                        let finish_by = pacing::inference_deadline(
                            start,
                            cutoff,
                            pair.step,
                            settings.fg_budget_percent,
                        );
                        pair.generated_ready = (Instant::now() < finish_by).then_some(cost);
                    }
                    Err(error) => {
                        pair.flow_ready = false;
                        eprintln!("{} failed. {error:#}", self.generation.label());
                        self.fg_error = Some(format!("Frame generation interrupted · {error:#}"));
                        self.generation = Generation::Off;
                        self.video.clear_guidance();
                        if settings.engine == Engine::Auto {
                            if self
                                .video
                                .hdr_generation_mode()
                                .zip(self.mode)
                                .is_some_and(|(work, input)| work.height != input.height)
                            {
                                self.video.configure_hdr_generation(true, None)?;
                                self.video.sync_hdr_engine(pair.previous.index);
                                self.video.sync_hdr_engine(pair.anchor.index);
                            }
                            self.video.prepare_flow()?;
                            self.generation = Generation::OpticalFlow;
                            self.configure_deghost(settings);
                            self.fg_error = None;
                        }
                    }
                }
            }
            if let Some(inference) = pair.generated_ready
                && pacing::can_submit(Instant::now(), pair.when, output_reserve, cutoff)
            {
                if Instant::now() < pair.when {
                    self.scheduled = Some(pair);
                    return Ok(false);
                }
                let (submitted, output_work) = self.present_timed(
                    Some(Image::Generated),
                    Some(pair.anchor.input),
                    settings,
                    metrics,
                    recovery.as_ref().map(|_| cutoff),
                )?;
                pair.peak_cost = pair.peak_cost.max(inference + output_work);
                if let Some(submitted) = submitted {
                    self.budget.generated();
                    pair.last_submission = Some(submitted);
                    pair.index += 1;
                    pair.when += pair.step;
                    if let Some(window) = &recovery {
                        pair.when = window.next(pair.index, pair.when, submitted);
                    }
                    match self.fg_timing(settings) {
                        config::FgTiming::LowLatency => {
                            pair.when = if multiplier == 3 && !pair.capture_work.is_zero() {
                                // Keep the spacing within the current source period.
                                let end = pair.anchor.picture_received + pair.step * multiplier;
                                let remaining = end.saturating_duration_since(submitted);
                                let gap = (pair.step * 3 / 4)
                                    .min(remaining / (multiplier - pair.index + 1))
                                    .max(pair.step / 3);
                                submitted + gap
                            } else {
                                pair.when.max(submitted + pair.step * 2 / 3)
                            };
                        }
                        config::FgTiming::Fastest if multiplier == 3 && pair.index == 2 => {
                            // Move the second generated frame toward the middle of
                            // the available interval. Keep the original's deadline.
                            let due = pair.when + pair.step;
                            pair.real_frame_due = Some(due);
                            pair.when = pair
                                .when
                                .max(submitted + due.saturating_duration_since(submitted) / 2);
                        }
                        config::FgTiming::Fastest if pair.index == multiplier => {
                            if let Some(due) = pair.real_frame_due.take() {
                                pair.when = due.max(submitted + pair.step / 3);
                            }
                        }
                        _ => {}
                    }
                    pair.generated_ready = None;
                    self.scheduled = Some(pair);
                    return Ok(true);
                }
            }
            pair.generated_ready = None;
            // Source-side RTX and neural rendering also consume the budget for this pair.
            // Count measured work, excluding time waiting for capture or presentation.
            let output_cost = pair.peak_cost.max(output_reserve);
            let cost_per_slot = output_cost + pair.capture_work / multiplier;
            let cheaper_vfg = match &self.generation {
                Generation::Nvidia(vfg) if settings.vfg_rate_priority => match vfg.quality {
                    Quality::High | Quality::Medium => {
                        let reduced_height = self
                            .video
                            .hdr_generation_mode()
                            .zip(self.mode)
                            .filter(|(work, native)| work.height < native.height)
                            .map(|(work, _)| work.height);
                        let lower = if vfg.quality == Quality::High {
                            Quality::Medium
                        } else {
                            Quality::Low
                        };
                        Some((lower, reduced_height))
                    }
                    Quality::Low if self.video.hdr_anchors() => [1080, 720]
                        .into_iter()
                        .find(|&height| height < vfg.height)
                        .map(|height| (Quality::Low, Some(height))),
                    Quality::Low => None,
                },
                _ => None,
            };
            if !pair.missed
                && !cost_per_slot.is_zero()
                && self.budget.overloaded(
                    cost_per_slot,
                    budget,
                    cheaper_vfg.is_some() && settings.target_fps.fps().is_some(),
                )
            {
                self.pending_vfg = cheaper_vfg;
                if self.pending_vfg.is_none()
                    && (pair.capture_work.is_zero() || cost_per_slot > budget)
                {
                    self.budget
                        .back_off(multiplier, budget, cost_per_slot, Instant::now());
                }
            }
            pair.missed = true;
            // One slow wake or an expensive first dispatch need not cancel the whole batch.
            // The first dispatch uploads anchors or estimates flow. Give the next
            // timestep one full slot with those resources warm before skipping the rest.
            let now = Instant::now();
            let retry_warm = pair.index == 1 && pair.flow_ready;
            let next_cost = if pair.flow_ready {
                self.budget.warm_cost(cost)
            } else {
                cost
            };
            while pair.index < multiplier {
                metrics.skip(1);
                pair.index += 1;
                pair.when += pair.step;
                if pair.index == multiplier
                    && let Some(due) = pair.real_frame_due.take()
                {
                    pair.when = due;
                }
                let next_cutoff = recovery.as_ref().map_or(pair.when + budget, |w| {
                    w.deadline(pair.index, pair.when, now, budget)
                });
                if pair.index < multiplier
                    && self.pending_vfg.is_none()
                    && !matches!(self.generation, Generation::Off)
                    && pacing::can_submit(now, pair.when, output_reserve, next_cutoff)
                    && (now.max(pair.wake()) + next_cost + output_reserve < next_cutoff
                        || (retry_warm && now <= pair.when))
                {
                    self.scheduled = Some(pair);
                    return Ok(false);
                }
            }
            if pair.last_submission.is_none()
                && self.pending_vfg.is_none()
                && settings.vfg_rate_priority
                && matches!(self.generation, Generation::Nvidia(_))
            {
                self.budget.missed_all(
                    multiplier,
                    pair.capture_work + output_cost,
                    budget,
                    Instant::now(),
                );
            }
            if let (Some(window), Some(last)) = (recovery, pair.last_submission) {
                let earliest_anchor = window.next(multiplier, last, last);
                if Instant::now() < earliest_anchor {
                    pair.when = earliest_anchor;
                    self.scheduled = Some(pair);
                    return Ok(false);
                }
            }
        } else if !pair.missed {
            self.budget.completed();
        }
        self.recover_vfg_quality(&pair, settings);
        self.present(
            Some(Image::Anchor(pair.anchor.index)),
            Some(pair.anchor.input),
            settings,
            metrics,
        )
    }

    fn recover_vfg_quality(&mut self, pair: &Scheduled, settings: &Settings) {
        let Generation::Nvidia(vfg) = &mut self.generation else {
            return;
        };
        let next = match (vfg.quality, settings.quality) {
            (Quality::Low, Quality::Medium | Quality::High) => Quality::Medium,
            (Quality::Medium, Quality::High) => Quality::High,
            _ => return,
        };
        let at = Instant::now();
        let budget = pair.step * settings.fg_budget_percent / 100;
        let cost = pair.peak_cost + pair.capture_work / pair.slots;
        let comfortable = settings.vfg_rate_priority
            && !self.compare
            && !self.trial.active()
            && !pair.missed
            && pair.last_submission.is_some()
            && self.pending_vfg.is_none()
            && self.budget.current_limit().is_none()
            && !cost.is_zero()
            && cost <= budget.mul_f32(0.58);
        let ready = self.quality_recovery.observe(at, comfortable);
        if vfg.probing() {
            if !ready {
                vfg.cancel_probe();
                self.quality_recovery.failed(at);
                return;
            }
            match vfg.adopt_probe() {
                Ok(true) => {
                    self.quality_recovery.promoted(at);
                    eprintln!(
                        "VFG rate priority: restored {:?} after sustained GPU headroom",
                        vfg.quality
                    );
                }
                Ok(false) => {}
                Err(e) => {
                    self.quality_recovery.failed(at);
                    eprintln!("VFG quality probe retained {:?} · {e:#}", vfg.quality);
                }
            }
        } else if ready && let Err(e) = vfg.probe(next) {
            self.quality_recovery.failed(at);
            eprintln!("VFG quality probe unavailable · {e:#}");
        }
    }

    fn owns_presentation(&self) -> bool {
        matches!(&self.generation, Generation::Vendor(v) if v.engine == Engine::Xess)
    }

    fn present_xess(
        &mut self,
        previous: Option<Anchor>,
        anchor: Anchor,
        settings: &Settings,
        metrics: &mut timing::Stats,
        options: experimental::Dispatch,
        redraw: bool,
    ) -> Result<bool> {
        self.redraw_xess_compare = false;
        self.video.bypass_sharpen = self.compare && !settings.compare_filter;
        let mask = self
            .video
            .presentation_mask(self.comparison(settings), anchor.index)?;
        let Generation::Vendor(v) = &mut self.generation else {
            unreachable!()
        };
        match v.present(
            &self.video,
            previous,
            anchor,
            settings.quality,
            options,
            experimental::Composition {
                reference: mask.as_ref(),
                enhanced: self.prepared_rtx.is_some(),
            },
        ) {
            Ok(count) => {
                if count > 0 {
                    self.video
                        .replay_vendor_anchor(anchor.index, self.prepared_rtx.is_some())?;
                    if !redraw {
                        self.trial.record_sdk(
                            anchor.input,
                            self.prepared_rtx.is_some(),
                            Instant::now(),
                            count,
                        );
                        metrics.submit(anchor.input, false, self.prepared_rtx);
                        metrics.sdk_outputs(count - 1);
                    }
                    self.last_image = Some(Image::Anchor(anchor.index));
                }
                Ok(count > 0)
            }
            Err(e) => {
                let reason = format!("XeSS-FG interrupted · {e:#}");
                eprintln!("{reason}");
                self.fg_error = Some(reason);
                self.generation = Generation::Off;
                self.video.clear_guidance();
                self.present(
                    Some(Image::Anchor(anchor.index)),
                    (!redraw).then_some(anchor.input),
                    settings,
                    metrics,
                )
            }
        }
    }

    fn accept(
        &mut self,
        frame: &Frame,
        settings: &Settings,
        metrics: &mut timing::Stats,
    ) -> Result<bool> {
        if let Some((quality, height)) = self.pending_vfg.take() {
            let mut effective = settings.clone();
            effective.quality = quality;
            let size = height.map_or(String::new(), |h| format!(" with {h}p midpoints"));
            eprintln!("VFG rate priority: using {quality:?}{size} after repeated missed deadlines");
            self.quality_recovery.demoted(Instant::now());
            self.configure_generation_at(&effective, height);
            self.previous = None;
            self.scheduled = None;
            // The newest capture after model loading starts the new interpolation history.
            return Ok(false);
        }
        let sequence = frame.sequence;
        let gap = sequence.saturating_sub(self.last_sequence);
        metrics.captured += gap;
        metrics.missed += gap.saturating_sub(1);
        self.last_sequence = sequence;
        self.last_signal = frame.received;
        let dedup = settings.cadence == Cadence::Deduplicate || settings.target_fps.fps().is_some();
        let mut cut = false;
        let mut sampled = frame.signature;
        let interpolate = self.interpolating(settings);
        let temporal = self.preview_filter(settings) == Scale::Fsr31 && !self.owns_presentation();
        let known_gap = frame
            .change
            .zip(self.previous.and_then(|p| p.picture_sequence))
            .map(|(new, last)| new.lost_picture_since(last));
        if temporal || (interpolate && (dedup || settings.fg_scene_detection)) {
            let signature = match sampled {
                Some(s) => s,
                None => Video::signature(frame)?,
            };
            sampled = Some(signature);
            if interpolate
                && dedup
                && self.signature.is_some_and(|previous| {
                    frame.repeats_picture(
                        self.previous.and_then(|a| a.picture_sequence),
                        signature,
                        previous,
                        settings.duplicate_threshold,
                    )
                })
            {
                metrics.duplicates += 1;
                return Ok(false);
            }
            let scene_change = self
                .signature
                .as_ref()
                .is_some_and(|prev| signature.scene_cut(prev));
            if temporal && (scene_change || known_gap.unwrap_or(gap > 1)) {
                self.video.reset_temporal_history();
            }
            cut = settings.fg_scene_detection && scene_change;
            self.signature = Some(signature);
        }
        let mut previous = self.previous;
        let change = frame.change.filter(|_| dedup);
        let anchor = Anchor {
            index: previous.map_or(0, |previous| 1 - previous.index),
            picture_sequence: change.map(|c| c.sequence),
            picture_pts: change.map_or(frame.timestamp, |c| c.timestamp),
            picture_received: change.map_or(frame.received, |c| c.received),
            input: Input {
                arrival: frame.received,
                sequence,
                source_pts: frame.timestamp,
            },
        };
        let processing_start = Instant::now();
        let predicting = matches!(self.generation, Generation::Prediction);
        let warp_reset = previous.is_none() || cut || known_gap == Some(true) || gap > 4;
        if !predicting {
            let warp_enabled = interpolate
                && !self.owns_presentation()
                && settings.frame_warp
                && settings.warp_strength > 0
                && settings.warp_ms > 0;
            self.video
                .track_warp(frame, settings, warp_enabled, warp_reset)?;
        }
        self.video.upload(frame, anchor.index)?;
        let finish_hdr_anchor = self.video.hdr_effect_surfaces();
        let was_prepared = self.prepared_rtx.take().is_some();
        let rtx_first = self.rtx_before_neural(settings);
        if rtx_first {
            self.prepared_rtx = self.run_rtx(Image::Anchor(anchor.index), Some(anchor));
        }
        if let Some(picture) = &mut self.neural {
            let result = sampled
                .map_or_else(|| Video::signature(frame), Ok)
                .and_then(|sig| {
                    self.neural_input = Some((sig, frame.received));
                    if self.compare && !settings.compare_neural {
                        return Ok(());
                    }
                    picture.apply(
                        &self.video,
                        anchor.index,
                        settings.neural_strength,
                        sig,
                        frame.received,
                    )
                });
            if let Err(error) = result {
                self.neural = None;
                self.neural_status = format!("DLSS 5 interrupted · {error:#}");
                eprintln!("{}", self.neural_status);
                previous = None;
                self.reset_pacing();
            }
        }
        if !rtx_first
            && self.rtx_visible(settings)
            && !self.trial.bypass()
            && (self.video.hdr_anchors()
                || self.generation.working_frames().is_some()
                || self.owns_presentation())
        {
            self.prepared_rtx = self.run_rtx(Image::Anchor(anchor.index), Some(anchor));
        }
        if finish_hdr_anchor && !predicting {
            self.video.sync_hdr_engine(anchor.index);
        }
        if dedup && known_gap == Some(true) {
            // The source saw a distinct intervening picture. Interpolation history must
            // restart even if driver PTS is duplicated or happens to resemble a normal pair.
            previous = None;
            self.pacing = Default::default();
        }
        if was_prepared != self.prepared_rtx.is_some() {
            // Only interpolate matching treatments, including at a trial or compare transition.
            previous = None;
        }
        self.previous = Some(anchor);
        if let Some(previous) = previous
            && interpolate
        {
            let source_delta = anchor.picture_pts.saturating_sub(previous.picture_pts);
            let nominal = frame.mode.period();
            let period = if source_delta > 0 {
                Duration::from_secs_f64(source_delta as f64 / 10_000_000.0)
            } else {
                anchor
                    .picture_received
                    .saturating_duration_since(previous.picture_received)
            };
            let rate = settings.target_fps.fps().map_or(
                pacing::OutputRate::Fixed(settings.fg_multiplier),
                pacing::OutputRate::Target,
            );
            let observed = if dedup {
                frame
                    .change
                    .and_then(|change| change.period)
                    .unwrap_or(period)
            } else if gap > 1 {
                nominal
            } else {
                period
            };
            let plan = if cut {
                self.pacing = Default::default();
                None
            } else {
                self.pacing.plan(
                    rate,
                    if settings.vsync { self.refresh } else { 0 },
                    observed,
                    period,
                    nominal,
                )
            };
            if plan.as_ref().is_some_and(|p| p.slots == 0) {
                return Ok(false);
            }
            let interval_ok = plan.is_some();
            let (slots, display_period) = plan.map_or((1, period), |p| (p.slots, p.display_period));
            let slots = if settings.engine.experimental() {
                slots.min(2)
            } else {
                slots
            };
            let scheduled_slots = self.budget.limit(slots, Instant::now());
            metrics.skip(slots - scheduled_slots);
            let slots = scheduled_slots;
            let step = display_period / slots;
            let available = slots > 1 && interval_ok;
            if self.owns_presentation() {
                return self.present_xess(
                    Some(previous),
                    anchor,
                    settings,
                    metrics,
                    experimental::Dispatch {
                        reset: cut || !interval_ok,
                        delta: period,
                        interpolate: available && !cut,
                        vsync: settings.vsync,
                    },
                    false,
                );
            }
            if available && !cut {
                let processed_at_capture = self.prepared_rtx.is_some()
                    || self.video.converted_anchors()
                    || (self.neural.is_some() && (!self.compare || settings.compare_neural));
                let mut pair = Scheduled {
                    anchor,
                    previous,
                    when: if processed_at_capture {
                        // Allow capture-side processing to use half a slot without adding a full frame of latency.
                        Instant::now().clamp(
                            anchor.picture_received,
                            anchor.picture_received
                                + if self.fg_timing(settings) != config::FgTiming::Standard {
                                    step / 8
                                } else {
                                    step / 2
                                },
                        )
                    } else {
                        anchor.picture_received
                    },
                    step,
                    slots,
                    index: 1,
                    missed: false,
                    flow_ready: false,
                    generated_ready: None,
                    real_frame_due: None,
                    last_submission: None,
                    peak_cost: Duration::ZERO,
                    capture_work: if processed_at_capture {
                        processing_start.elapsed()
                    } else {
                        Duration::ZERO
                    },
                };
                if matches!(self.generation, Generation::Prediction) {
                    let (presented, _) = self.present_timed(
                        Some(Image::Anchor(anchor.index)),
                        Some(anchor.input),
                        settings,
                        metrics,
                        None,
                    )?;
                    if let Some(submitted) = presented {
                        // These steps feed the predictions. Keep them off the real-frame path.
                        if finish_hdr_anchor {
                            self.video.sync_hdr_engine(anchor.index);
                        }
                        self.video.track_warp(frame, settings, true, warp_reset)?;
                        // Leave room for the next capture even when HDR preparation
                        // delays the real frame. Never hold a real frame to pad cadence.
                        let source_end = anchor.picture_received + display_period;
                        let available = source_end.saturating_duration_since(submitted);
                        pair.step = (available.saturating_sub(step / 3) / (slots - 1))
                            .clamp(step * 2 / 3, step);
                        pair.when = submitted + pair.step;
                        self.scheduled = Some(pair);
                    }
                    return Ok(presented.is_some());
                }
                return self.emit(pair, settings, metrics);
            }
            metrics.skip(slots - 1);
        }
        if self.owns_presentation() {
            return self.present_xess(
                None,
                anchor,
                settings,
                metrics,
                experimental::Dispatch {
                    reset: true,
                    delta: frame.mode.period(),
                    interpolate: false,
                    vsync: settings.vsync,
                },
                false,
            );
        }
        let presented = self.present(
            Some(Image::Anchor(anchor.index)),
            Some(anchor.input),
            settings,
            metrics,
        )?;
        if predicting {
            if finish_hdr_anchor {
                self.video.sync_hdr_engine(anchor.index);
            }
            self.video
                .track_warp(frame, settings, interpolate, warp_reset)?;
        }
        Ok(presented)
    }
}

fn update_panel_status(
    ui: &Ui,
    playback: &Playback,
    monitor: Option<&audio::Monitor>,
    fault: Option<&str>,
    settings: &Settings,
) {
    if let Some(panel) = &ui.panel {
        let audio = monitor.map_or_else(|| "Audio off".into(), audio::Monitor::status);
        let display = if playback.owns_presentation() && settings.scale == Scale::Fsr31 {
            format!("XeSS-FG uses linear scaling · {audio}")
        } else if playback.preview_filter(settings) == Scale::Fsr31
            && playback.video.temporal_active()
        {
            format!("FSR 3.1.6 temporal · {audio}")
        } else {
            audio
        };
        panel.show_trial(&playback.trial);
        panel.show_runtimes(settings, playback.video.vendor == 0x10de);
        let current = settings
            .preferred_profile
            .and_then(|i| settings.profiles.get(i))
            .map_or_else(
                || "Custom settings".to_string(),
                |p| format!("Opens with {}", p.name),
            );
        let capture = fault.map(str::to_owned).unwrap_or_else(|| {
            playback.native_mode.map_or_else(
                || "Opening capture…".into(),
                |mode| format!("Active capture · {mode}"),
            )
        });
        panel.status(
            fault
                .or(playback.fg_error.as_deref())
                .unwrap_or(&playback.generation_status(settings)),
            &if settings.rtx
                && (playback.rtx_status.starts_with("RTX unavailable")
                    || playback.rtx_status.starts_with("RTX interrupted"))
            {
                playback.rtx_status.clone()
            } else if settings.neural
                && (playback.neural_status.starts_with("DLSS 5 unavailable")
                    || playback.neural_status.starts_with("DLSS 5 interrupted"))
            {
                playback.neural_status.clone()
            } else if let Some(hdr) = playback.video.hdr_status() {
                hdr.to_owned()
            } else if let Some(e) = &playback.picture_error {
                e.clone()
            } else if settings.neural {
                format!("{}   |   {}", playback.neural_status, playback.rtx_status)
            } else {
                playback.rtx_status.clone()
            },
            playback.video.temporal_error().unwrap_or(&display),
            &capture,
            &current,
            &playback.video.adapter,
        );
    }
}

fn scan_nvidia(settings: &mut Settings, config_path: &Path, persist: bool) -> Result<String> {
    let found = nvidia_discovery::scan(&std::env::current_exe()?, settings);
    let summary = found.summary();
    settings.nvidia_runtimes = Some(found.clone());
    if persist {
        config::save_runtime_scan(config_path, &found)?;
    }
    Ok(summary)
}

fn open_audio(
    args: &Args,
    settings: &Settings,
    muted: bool,
    sound: &std::sync::Arc<replay::Sound>,
) -> Result<Option<audio::Monitor>> {
    if args.test_pattern
        || args.no_audio
        || (settings.audio_input == "off"
            && (settings.mic_input == "off" || settings.replay_seconds == 0))
    {
        return Ok(None);
    }
    Ok(Some(audio::Monitor::start(
        settings.clone(),
        muted,
        sound.clone(),
    )?))
}

fn preview(args: Args, mut settings: Settings, config_path: &Path) -> Result<()> {
    let _foundation = (!args.test_pattern)
        .then(capture::Foundation::start)
        .transpose()?;
    let mut ui = if args.background_test {
        Ui::background_test(&settings, args.test_output_size)?
    } else {
        Ui::new(&settings, !args.test_pattern || args.seconds.is_none())?
    };
    if let Some(profile) = settings
        .preferred_profile
        .and_then(|i| settings.profiles.get(i))
    {
        eprintln!("Startup profile · {}", profile.name);
    }
    let mut playback = Playback::new(Video::new(
        ui.video_window,
        settings.render_adapter.as_deref(),
    )?);
    if std::env::args_os().len() == 1 {
        shortcut::on_first_launch();
    }
    if playback.video.vendor == 0x10de
        && nvidia_discovery::needs_scan(
            &std::env::current_exe()?,
            settings.nvidia_runtimes.as_ref(),
        )
    {
        match scan_nvidia(
            &mut settings,
            config_path,
            !args.background_test || args.save,
        ) {
            Ok(summary) => eprintln!("NVIDIA runtime scan · {summary}"),
            Err(error) => eprintln!("Saving NVIDIA runtime scan · {error:#}"),
        }
    }
    playback.display_height = ui.monitor_height();
    println!("Direct3D: {}", playback.video.adapter);
    let mut pattern = args.pattern();
    let mut inbox = Inbox::start(settings.clone(), pattern)?;
    let mut replay = replay::Replay::default();
    let tone_origin = Instant::now();
    let mut tone_cursor = 0u64;
    replay.configure(replay::CaptureOptions::from_settings(&settings));
    playback
        .video
        .reset_replay(replay::CaptureOptions::from_settings(&settings));
    let mut review = ui::rewind::Review::default();
    let mut map_request = None;
    let mut want_shot = false;
    let mut monitor = open_audio(&args, &settings, false, &replay.sound)?;
    let mut first_open = true;
    let mut match_input = settings.preferred_profile.is_none();
    let mut opened_or_failed = None;
    let mut resync_pending = false;
    let mut next_device_check = Instant::now();
    let timer = Timer::new()?;
    let timed = args.seconds.map(Duration::from_secs);
    let mut end = None;
    let startup_deadline =
        Instant::now() + Duration::from_secs(if settings.rtx { 120 } else { 20 });
    let mut metrics = timing::Stats::for_run(args.timing_csv.is_some(), timed);
    let mut hardware: Option<telemetry::Monitor> = None;
    let mut redraw = true;
    let mut permit = false;
    let mut muted = false;
    let mut reported_fault = None;
    let mut signal = String::from("Opening capture…");
    let mut next_overlay = Instant::now();
    let mut fullscreen = settings.fullscreen;
    let mut last_waiting = true;
    let mut hitch_notice = None;
    let mut neural_setup: Option<mpsc::Receiver<Result<()>>> = None;
    let mut effects_pause = effects_pause::IdlePause::new(Instant::now());
    let mut next_idle_check = Instant::now();
    loop {
        if !ui.pump() || end.is_some_and(|end| Instant::now() >= end) {
            break;
        }
        if timed.is_some() && end.is_none() && Instant::now() >= startup_deadline {
            bail!("Timed preview never became ready. {}", playback.rtx_status);
        }
        while let Some(shot) = playback.video.replay_frame() {
            replay.push(shot);
        }
        if let Some(err) = playback.video.replay_error.take() {
            replay.configure(Default::default());
            ui.notice(&err);
        }
        if let Some(clip) = replay.take_clip(Instant::now(), false) {
            match clip {
                Ok(snap) => review.export_clip(snap, &settings.media_folder),
                Err(e) => ui.notice(&e.to_string()),
            }
        }
        if let Some(notice) = review.advance(&settings, &replay.sound, playback.video.luid) {
            if let Some(path) = notice.file {
                ui.saved_media(&path, &notice.message);
            } else {
                ui.notice(&notice.message);
            }
            hitch_notice = Some((Instant::now(), notice.message));
        }

        let mut commands = ui.commands();
        let now = Instant::now();
        if timed.is_none()
            && now >= next_idle_check
            && !commands.iter().any(|c| matches!(c, Command::PauseEffects))
        {
            next_idle_check = now + Duration::from_millis(250);
            effects_pause.poll(now, &settings, &inbox);
        }
        if commands.is_empty()
            && settings.auto_reconnect
            && ((!args.test_pattern && timed.is_none()) || args.test_pattern_dropout)
            && now >= next_device_check
        {
            next_device_check = now + Duration::from_secs(5);
            if capture::reconnect_due(now, opened_or_failed, inbox.last_delivery()) {
                commands.push(Command::ReopenCapture);
            } else if monitor.as_ref().is_some_and(audio::Monitor::stopped) {
                drop(monitor.take());
                monitor = open_audio(&args, &settings, muted, &replay.sound)?;
            }
        }
        if let Some(job) = &neural_setup {
            let result = match job.try_recv() {
                Ok(result) => Some(result),
                Err(mpsc::TryRecvError::Empty) => None,
                Err(mpsc::TryRecvError::Disconnected) => {
                    Some(Err(anyhow::anyhow!("Setup worker stopped")))
                }
            };
            if let Some(result) = result {
                neural_setup = None;
                match result {
                    Ok(()) => commands.push(Command::ScanNvidia),
                    Err(error) => {
                        let message = format!("DLSS 5 setup failed · {error:#}");
                        eprintln!("{message}");
                        if let Some(panel) = &ui.panel {
                            panel.note(&message);
                        }
                    }
                }
            }
        }
        for command in commands {
            let command = match command {
                Command::Settings if ui.panel.is_some() => Command::Panel(ui::PanelEvent::CLOSE),
                other => other,
            };
            next_overlay = Instant::now();
            let was_tracking = settings.stats && settings.hud_timing;
            let mut apply_settings = None;
            if matches!(
                command,
                Command::FrameGen
                    | Command::Rtx
                    | Command::Neural
                    | Command::Fullscreen
                    | Command::Scale
            ) || matches!(command, Command::UseProfile(i) if ui.panel.is_none() && i < settings.profiles.len())
            {
                playback.cancel_trial(&settings, "Test canceled · playback settings changed");
            }
            if playback.compare && matches!(command, Command::Settings | Command::Profiles) {
                playback.set_compare(false, &settings)?;
                redraw = true;
            }
            match command {
                Command::Compare(held) => {
                    let compare = held
                        && !playback.effects_paused
                        && ui.panel.is_none()
                        && !playback.trial.active();
                    if compare != playback.compare {
                        if let Err(error) = playback.set_compare(compare, &settings) {
                            eprintln!("Comparison unavailable · {error:#}");
                            ui.view(|v| v.signal = format!("{error}"));
                        } else {
                            ui.view(|v| v.signal = signal.clone());
                        }
                        redraw = true;
                        ui.reveal();
                    }
                }
                Command::Profiles => {
                    if ui.panel.is_none() {
                        ui.toggle_settings(&settings)?;
                    }
                    if let Some(panel) = &mut ui.panel {
                        panel.select_profiles()?;
                    }
                }
                Command::UseProfile(index) => {
                    let mut next = settings.clone();
                    if ui.panel.is_none() && profiles::recall(&mut next, index) {
                        if !args.background_test
                            && let Err(err) = config::save_profile_choice(config_path, index)
                        {
                            ui.notice(&format!("Profile loaded for this session · {err}"));
                        }
                        match_input = false;
                        apply_settings = Some(next);
                        ui.reveal();
                    }
                }
                Command::SetupNeural => {
                    let message = if playback.video.vendor != 0x10de {
                        "Select an NVIDIA preview GPU for DLSS 5".into()
                    } else if neural_setup.is_some() {
                        "DLSS 5 setup is already running".into()
                    } else {
                        match neural_setup::start() {
                            Ok(job) => {
                                neural_setup = Some(job);
                                "Getting the verified DLSS 5 runtime from NVIDIA…".into()
                            }
                            Err(error) => format!("DLSS 5 setup failed · {error:#}"),
                        }
                    };
                    if let Some(panel) = &ui.panel {
                        panel.note(&message);
                    }
                }
                Command::ScanNvidia => {
                    let message = if playback.video.vendor == 0x10de {
                        let old = settings.nvidia_runtimes.clone();
                        let result = scan_nvidia(&mut settings, config_path, true);
                        if old != settings.nvidia_runtimes {
                            // Release the shared NGX session before opening it with new paths.
                            playback.neural = None;
                            if settings.framegen {
                                playback.configure_generation(&settings);
                            }
                            if settings.neural {
                                playback.configure_neural(&settings);
                            }
                            if settings.rtx {
                                playback.configure_rtx(&settings);
                            }
                        }
                        result.unwrap_or_else(|e| format!("Scan could not be saved · {e:#}"))
                    } else {
                        "Select an NVIDIA preview GPU to scan".into()
                    };
                    if let Some(panel) = &ui.panel {
                        panel.note(&message);
                        panel.show_runtimes(&settings, playback.video.vendor == 0x10de);
                    }
                }
                Command::Benchmark => {
                    if playback.effects_paused {
                        playback.trial.stop("Resume effects to compare RTX latency");
                    } else if playback.trial.active() {
                        playback.cancel_trial(&settings, "Test canceled");
                    } else if reported_fault.is_some() || playback.previous.is_none() {
                        playback
                            .trial
                            .stop("Test unavailable · waiting for capture");
                    } else {
                        playback.set_compare(false, &settings)?;
                        playback.clear_prepared_pair();
                        playback.trial.start();
                        if playback.rtx.is_none()
                            && (playback.rtx_loading.is_none() || playback.rtx_request.is_none())
                        {
                            let mut test = settings.clone();
                            test.rtx = true;
                            playback.sync_vfg_size(&test);
                            playback.configure_rtx(&test);
                        }
                    }
                    if let Some(panel) = &ui.panel {
                        panel.show_trial(&playback.trial);
                    }
                    redraw = true;
                }
                Command::Fullscreen => {
                    fullscreen = !fullscreen;
                    ui.fullscreen(fullscreen)?;
                    redraw = true;
                }
                Command::Escape => {
                    if ui.panel.is_some() {
                        ui.toggle_settings(&settings)?;
                    } else if fullscreen {
                        fullscreen = false;
                        ui.fullscreen(false)?;
                        redraw = true;
                    }
                }
                Command::PauseEffects => {
                    effects_pause.toggle(Instant::now());
                    ui.reveal();
                }
                Command::FrameGen => {
                    settings.framegen = !settings.framegen;
                    playback.configure_generation(&settings);
                    ui.reveal();
                }
                Command::Adjust(kind) => {
                    if playback.compare {
                        playback.set_compare(false, &settings)?;
                    }
                    ui.adjust(kind, &settings)?;
                }
                Command::Neural => {
                    let before = settings.clone();
                    settings.neural = !settings.neural;
                    playback.effects_changed(&before, &settings)?;
                    redraw = true;
                    ui.reveal();
                }
                Command::Rtx => {
                    let before = settings.clone();
                    settings.rtx = !settings.rtx;
                    playback.effects_changed(&before, &settings)?;
                    redraw = true;
                    ui.reveal();
                }
                Command::EditConfig => {
                    let open = (|| -> Result<()> {
                        if !config_path.is_file() {
                            config::save(config_path, &settings)?;
                        }
                        std::process::Command::new("notepad.exe")
                            .arg(config_path)
                            .spawn()?;
                        Ok(())
                    })();
                    if let Err(error) = open {
                        eprintln!("Opening advanced settings: {error:#}");
                    }
                }
                Command::Mute => {
                    muted = !muted;
                    ui.reveal();
                }
                Command::Volume(volume) => settings.volume = volume,
                Command::ChangeVolume(step) => {
                    settings.volume = (settings.volume as i32 + step * settings.volume_step as i32)
                        .clamp(0, 100) as u32;
                    ui.reveal();
                }
                Command::Scale => {
                    if playback.owns_presentation() {
                        ui.toggle_settings(&settings)?;
                    } else {
                        settings.scale = settings.scale.next();
                    }
                    redraw = true;
                }
                Command::Controls => {
                    settings.overlay = match settings.overlay {
                        Overlay::Hidden => Overlay::Auto,
                        _ => Overlay::Hidden,
                    };
                    ui.reveal();
                }
                Command::Stats => settings.stats = !settings.stats,
                Command::Setup => ui.toggle_setup(),
                Command::ResyncCapture => {
                    if opened_or_failed.is_none() {
                        ui.capture_notice("Capture connection is already opening…");
                        continue;
                    }
                    playback.cancel_trial(&settings, "Test canceled · resyncing capture");
                    apply_settings = Some(settings.clone());
                }
                Command::ReopenCapture => {
                    playback.cancel_trial(&settings, "Test canceled · capture disconnected");
                    apply_settings = Some(settings.clone());
                }
                Command::HudPeek(held) => ui.view(|v| v.hud_peek = held),
                Command::BookmarkHitch => {
                    let now = Instant::now();
                    let message = metrics
                        .bookmark(config_path, inbox.peak_gap(now), now)
                        .unwrap_or_else(|e| format!("Hitch save failed · {e}"));
                    if let Some(panel) = &ui.panel {
                        panel.note(&message);
                    }
                    ui.view(|v| v.signal = message.clone());
                    ui.reveal();
                    hitch_notice = Some((now, message));
                }
                Command::PlaceHud(position, scale) => {
                    settings.stats_corner = config::Corner::Custom;
                    settings.hud_position = position;
                    settings.hud_scale_percent = scale;
                    if let Some(panel) = &mut ui.panel {
                        panel.hud_placed(&settings)?;
                    }
                    if let Err(error) = config::save_hud(config_path, &settings) {
                        eprintln!("Saving HUD placement: {error:#}");
                        if let Some(panel) = &ui.panel {
                            panel.note(&format!("HUD save failed · {error}"));
                        }
                    }
                    continue;
                }
                Command::Settings => {
                    ui.toggle_settings(&settings)?;
                }
                Command::PlaceSettings(position) => {
                    settings.settings_position = position;
                    if let Err(error) = config::save_settings_position(config_path, position) {
                        eprintln!("Saving settings position: {error:#}");
                        if let Some(panel) = &ui.panel {
                            panel.note(&format!("Position save failed · {error}"));
                        }
                    }
                    continue;
                }
                Command::Panel(event) => {
                    let closing = event.closes_panel();
                    if closing && !ui.panel.as_mut().is_some_and(|p| p.has_pending_edits()) {
                        if ui.panel.is_some() {
                            ui.toggle_settings(&settings)?;
                        }
                        continue;
                    }
                    if let Some(next) = ui.panel_event(event, &settings)? {
                        match config::save(config_path, &next) {
                            Ok(()) => {
                                playback
                                    .cancel_trial(&settings, "Test canceled · settings applied");
                                apply_settings = Some(next);
                                if closing {
                                    ui.toggle_settings(&settings)?;
                                }
                            }
                            Err(error) => {
                                if let Some(panel) = &ui.panel {
                                    panel.note(&format!("Save failed · {error}"));
                                }
                            }
                        }
                    }
                }
                Command::Screenshot => {
                    if review.saving() {
                        ui.notice("Finishing previous save");
                    } else {
                        want_shot = true;
                    }
                }
                Command::QuickClip => {
                    if review.saving() {
                        ui.notice("Finishing the current export");
                    } else {
                        match replay.mark(Instant::now()) {
                            Ok(()) => ui.notice(&format!(
                                "Clip marked · {} s after press",
                                replay::CaptureOptions::from_settings(&settings).after
                            )),
                            Err(e) => ui.notice(&e.to_string()),
                        }
                    }
                }
                Command::Rewind => {
                    if let Err(e) = review.toggle(ui.window, replay.snapshot()) {
                        ui.notice(&e.to_string());
                    }
                }
                Command::Protection => {
                    playback.video.protection_paused = !playback.video.protection_paused;
                    ui.notice(if playback.video.protection_paused {
                        "HUD protection paused"
                    } else {
                        "HUD protection resumed"
                    });
                    redraw = true;
                }
                Command::LearnMap(rect, size, subtitles) => {
                    map_request = Some((rect, size, subtitles));
                }
                Command::Redraw => redraw = true,
            }
            if let Some(next) = apply_settings {
                let source_changed = next.device != settings.device
                    || next.width != settings.width
                    || next.height != settings.height
                    || next.fps != settings.fps
                    || next.hdr != settings.hdr
                    || next.pixel_format != settings.pixel_format
                    || next.auto_capture_mode != settings.auto_capture_mode;
                let resync = matches!(command, Command::ResyncCapture);
                let reconnect_audio = matches!(command, Command::ReopenCapture);
                let recovering = resync || reconnect_audio;
                if source_changed || recovering {
                    if args.test_pattern_dropout && recovering {
                        pattern = Some(capture::Pattern::Motion(2));
                    }
                    if let Err(error) = inbox.reopen(next.clone(), pattern) {
                        if resync {
                            ui.capture_notice(&format!(
                                "Could not start capture resync · {error:#}"
                            ));
                            continue;
                        }
                        return Err(error);
                    }
                    resync_pending = resync;
                }
                if reconnect_audio
                    || source_changed
                    || replay::CaptureOptions::from_settings(&next)
                        != replay::CaptureOptions::from_settings(&settings)
                    || next.mic_input != settings.mic_input
                    || next.audio_input != settings.audio_input
                {
                    let options = replay::CaptureOptions::from_settings(&next);
                    if replay.configure(options) {
                        ui.notice("Clip canceled because capture settings changed");
                    }
                    playback.video.reset_replay(options);
                }
                if source_changed || recovering {
                    if resync {
                        ui.capture_notice("Resyncing capture…");
                    } else if reconnect_audio {
                        eprintln!("Reopening selected capture and audio devices");
                    }
                    opened_or_failed = None;
                    match_input = reconnect_audio
                        || (!resync
                            && !matches!(command, Command::UseProfile(_))
                            && !next.preferred_profile.is_some_and(|i| {
                                next.profiles
                                    .get(i)
                                    .is_some_and(|p| p.matches_inputs(&next))
                            }));
                    playback.generation = Generation::Off;
                    playback.mode = None;
                    playback.configure_neural(&next);
                    ui.source_size = None;
                    playback.native_mode = None;
                    playback.previous = None;
                    playback.signature = None;
                    playback.scheduled = None;
                    playback.last_image = None;
                    playback.last_sequence = 0;
                    playback.last_enhanced = false;
                    playback.configure_rtx(&next);
                    reported_fault = None;
                    signal = if recovering {
                        "Reconnecting capture…"
                    } else {
                        "Opening capture…"
                    }
                    .into();
                    ui.view(|v| {
                        v.signal = signal.clone();
                        v.warning = false;
                    });
                    metrics.reset_rates(Default::default());
                } else {
                    playback.effects_changed(&settings, &next)?;
                }
                if reconnect_audio
                    || next.mic_input != settings.mic_input
                    || next.audio_input != settings.audio_input
                    || next.audio_output != settings.audio_output
                    || next.record_game_audio != settings.record_game_audio
                    || next.game_record_level != settings.game_record_level
                    || next.mic_volume != settings.mic_volume
                    || ((next.replay_seconds == 0) != (settings.replay_seconds == 0)
                        && next.mic_input != "off")
                {
                    drop(monitor.take());
                    monitor = open_audio(&args, &next, muted, &replay.sound)?;
                }
                settings = next;
                if !recovering && let Some(panel) = &mut ui.panel {
                    panel.saved(&settings)?;
                }
                redraw = true;
            }
            inbox.track(&settings, ui.observing());
            if was_tracking != (settings.stats && settings.hud_timing) {
                metrics.reset_rates(inbox.counts());
            }
            if matches!(
                command,
                Command::Profiles | Command::Settings | Command::Panel(ui::PanelEvent::Click(_))
            ) {
                update_panel_status(
                    &ui,
                    &playback,
                    monitor.as_ref(),
                    reported_fault.as_deref(),
                    &settings,
                );
            }
            if let Some(audio) = &monitor {
                audio.set(
                    settings.volume,
                    muted,
                    settings.audio_delay_ms,
                    if playback.effects_paused {
                        0
                    } else {
                        settings.night_strength
                    },
                );
            }
            ui.view(|view| {
                view.framegen = playback.interpolating(&settings);
                view.xess_presentation = playback.owns_presentation();
                view.scale = if playback.video.temporal_error().is_some() {
                    Scale::Linear
                } else {
                    playback
                        .video
                        .output_filter(playback.preview_filter(&settings))
                };
                view.volume = settings.volume;
                view.muted = muted;
                view.compact_hud = settings.hud_compact;
                view.set_profile(&settings);
                view.comparing = playback.compare;
                view.compare_side = settings.compare_side;
                playback.toolbar_effects(view, &settings);
                view.target = settings.target_fps;
                view.fg_multiplier = if settings.engine.experimental() {
                    2
                } else {
                    settings.fg_multiplier
                };
            });
        }
        if playback.effects_paused != effects_pause.paused() {
            playback.set_effects_paused(effects_pause.paused(), &settings)?;
            if let Some(audio) = &monitor {
                audio.set(
                    settings.volume,
                    muted,
                    settings.audio_delay_ms,
                    if playback.effects_paused {
                        0
                    } else {
                        settings.night_strength
                    },
                );
            }
            metrics.reset_rates(inbox.counts());
            ui.view(|view| {
                view.framegen = playback.interpolating(&settings);
                view.xess_presentation = playback.owns_presentation();
                view.comparing = playback.compare;
                view.scale = playback
                    .video
                    .output_filter(playback.preview_filter(&settings));
                playback.toolbar_effects(view, &settings);
            });
            redraw = true;
        }
        if let Some(update) = inbox.take_update() {
            match update {
                Update::Ready(name, native, mode) => {
                    opened_or_failed = Some(Instant::now());
                    reported_fault = None;
                    println!("{name}: {native} → {mode}");
                    let mut next = settings.clone();
                    if match_input
                        && let Some(i) = profiles::recall_input(
                            &mut next,
                            inbox.catalog.get().map_or("", |c| c.device_id.as_str()),
                            &name,
                            native,
                        )
                    {
                        if first_open {
                            args.apply_options(&mut next)?;
                        }
                        if (
                            &settings.audio_input,
                            &settings.audio_output,
                            &settings.mic_input,
                            settings.mic_volume,
                            settings.record_game_audio,
                            settings.game_record_level,
                            settings.replay_seconds > 0,
                        ) != (
                            &next.audio_input,
                            &next.audio_output,
                            &next.mic_input,
                            next.mic_volume,
                            next.record_game_audio,
                            next.game_record_level,
                            next.replay_seconds > 0,
                        ) {
                            drop(monitor.take());
                            monitor = open_audio(&args, &next, muted, &replay.sound)?;
                        }
                        if let Some(audio) = &monitor {
                            audio.set(
                                next.volume,
                                muted,
                                next.audio_delay_ms,
                                if playback.effects_paused {
                                    0
                                } else {
                                    next.night_strength
                                },
                            );
                        }
                        settings = next;
                        inbox.track(&settings, ui.observing());
                        println!("Input profile · {}", settings.profiles[i].name);
                        if let Some(panel) = &mut ui.panel {
                            panel.saved(&settings)?;
                        }
                    }
                    first_open = false;
                    match_input = true;
                    // A manual reconnect keeps completed replay frames, clip marks and audio.
                    // The new GPU tap starts a fresh encoder; Replay handles format changes.
                    if !resync_pending {
                        replay.configure(replay::CaptureOptions::from_settings(&settings));
                    }
                    playback
                        .video
                        .reset_replay(replay::CaptureOptions::from_settings(&settings));
                    playback.set_mode(mode, &settings)?;
                    ui.source_size = Some((mode.width, mode.height));
                    next_overlay = Instant::now();
                    playback.native_mode = Some(native);
                    signal = format!(
                        "{}p · {:.2} {}",
                        mode.height,
                        mode.fps(),
                        native.format.label()
                    );
                    ui.view(|view| {
                        view.source = name;
                        view.volume = settings.volume;
                        view.target = settings.target_fps;
                        view.fg_multiplier = if settings.engine.experimental() {
                            2
                        } else {
                            settings.fg_multiplier
                        };
                        view.scale = playback
                            .video
                            .output_filter(playback.preview_filter(&settings));
                        view.set_profile(&settings);
                        view.signal = signal.clone();
                        view.warning = false;
                        view.framegen = playback.interpolating(&settings);
                        view.xess_presentation = playback.owns_presentation();
                        playback.toolbar_effects(view, &settings);
                    });
                }
                Update::Fault(error) => {
                    opened_or_failed = Some(Instant::now());
                    if std::mem::take(&mut resync_pending) {
                        ui.capture_notice(&format!("Capture resync failed · {error}"));
                    }
                    eprintln!("{error}");
                    reported_fault = Some(error);
                    ui.view(|view| {
                        view.signal = "Capture unavailable".into();
                        view.warning = true;
                    });
                }
            }
        }
        if playback.finish_rtx_load() {
            redraw = true;
            ui.view(|view| {
                playback.toolbar_effects(view, &settings);
            });
        }
        if timed.is_some()
            && let Some(error) = &playback.fg_error
        {
            bail!("{error}");
        }
        if let Some(duration) = timed
            && end.is_none()
        {
            if let Some(error) = &reported_fault {
                bail!("{error}");
            }
            if settings.rtx
                && (playback.rtx_status.starts_with("RTX unavailable")
                    || playback.rtx_status.starts_with("RTX interrupted"))
            {
                bail!("{}", playback.rtx_status);
            }
            if playback.previous.is_some()
                && (!settings.rtx || settings.rtx_strength == 0 || playback.rtx.is_some())
            {
                metrics = timing::Stats::for_run(args.timing_csv.is_some(), timed);
                metrics.reset_rates(inbox.counts());
                end = Some(Instant::now() + duration);
            }
        }
        if ui.display_changed() {
            playback.video.display_changed();
            playback.refresh = ui.refresh_hz();
            let height = ui.monitor_height();
            if height != playback.display_height {
                playback.display_height = height;
                if settings.rtx && settings.rtx_height == 0 {
                    playback.sync_vfg_size(&settings);
                    playback.configure_rtx(&settings);
                }
            }
        }
        let showable = playback.video.drawable() && ui.drawable();
        if playback.owns_presentation() {
            permit = true;
        }
        if showable && !permit {
            let status = unsafe { WaitForSingleObject(playback.video.ready_handle(), 0) };
            if status == WAIT_FAILED {
                return Err(windows::core::Error::from_thread().into());
            }
            permit = status == WAIT_OBJECT_0;
        }
        let mut used = false;
        if showable && permit {
            if matches!(playback.generation, Generation::Prediction)
                && playback
                    .scheduled
                    .as_ref()
                    .and_then(|pair| pair.anchor.picture_sequence)
                    .is_some_and(|id| inbox.has_new_picture(id))
                && let Some(pair) = playback.scheduled.take()
            {
                metrics.skip(pair.slots - pair.index);
            }
            if let Some(pair) = &mut playback.scheduled
                && pair
                    .anchor
                    .picture_sequence
                    .is_some_and(|id| inbox.lost_picture_since(id))
            {
                // The next distinct input has already been replaced. Finish with the real
                // anchor and release its textures for the freshest capture on the next slot.
                let refresh = if settings.vsync { playback.refresh } else { 0 };
                metrics.skip(pair.finish_for_new_input(Instant::now(), refresh));
            }
            if playback
                .scheduled
                .as_ref()
                .is_some_and(|frame| frame.wake() <= Instant::now())
            {
                let frame = playback.scheduled.take().unwrap();
                used = playback.emit(frame, &settings, &mut metrics)?;
            } else if playback.scheduled.is_none()
                && playback.mode.is_some()
                && let Some(frame) = inbox.take()
            {
                if args.test_pattern_audio && replay.sound.enabled() {
                    let end = (frame
                        .received
                        .saturating_duration_since(tone_origin)
                        .as_secs_f64()
                        * 48000.) as u64;
                    let start = tone_cursor.max(end.saturating_sub(48000));
                    tone_cursor = end;
                    for (track, hz) in [(replay::Track::Game, 440.), (replay::Track::Mic, 880.)] {
                        let samples = (start..end)
                            .flat_map(|i| {
                                let val = ((i as f64 * std::f64::consts::TAU * hz / 48000.).sin()
                                    * 12000.) as i16;
                                [val, val]
                            })
                            .collect();
                        replay.sound.add_track(
                            track,
                            tone_origin + Duration::from_secs_f64(start as f64 / 48000.),
                            48000,
                            samples,
                        );
                    }
                }
                if let Err(e) = replay.record(&frame) {
                    eprintln!("Replay sample skipped · {e:#}");
                }
                if let Some(([l, t, r, b], [w, h], subtitles)) = map_request.take() {
                    let scale = (w as f32 / frame.mode.width as f32)
                        .min(h as f32 / frame.mode.height as f32);
                    let (pw, ph) = (
                        frame.mode.width as f32 * scale,
                        frame.mode.height as f32 * scale,
                    );
                    let x = |p: i32| ((p as f32 - (w as f32 - pw) * 0.5) / pw).clamp(0., 1.);
                    let y = |p: i32| ((p as f32 - (h as f32 - ph) * 0.5) / ph).clamp(0., 1.);
                    let rect = [x(l), y(t), x(r), y(b)];
                    if subtitles {
                        if looks::valid_region(rect) {
                            let before = settings.clone();
                            settings.subtitle_region = rect;
                            settings.protect_subtitles = true;
                            playback.effects_changed(&before, &settings)?;
                            profiles::update_loaded(&mut settings);
                            if let Err(e) = config::save(config_path, &settings) {
                                ui.notice(&e.to_string());
                            } else {
                                ui.notice("Subtitle search area saved");
                            }
                        }
                    } else {
                        let result =
                            frame.with_plane(|p| looks::MapSample::learn(rect, frame.mode, &p));
                        match result {
                            Ok(sample) => {
                                let before = settings.clone();
                                settings.map_sample = Some(sample);
                                settings.protect_map = true;
                                playback.effects_changed(&before, &settings)?;
                                profiles::update_loaded(&mut settings);
                                if let Err(e) = config::save(config_path, &settings) {
                                    ui.notice(&format!("Map selected · save failed · {e}"));
                                } else {
                                    ui.notice("Minimap border saved");
                                }
                            }
                            Err(e) => ui.notice(&e.to_string()),
                        }
                    }
                }
                match playback.accept(&frame, &settings, &mut metrics) {
                    Ok(presented) => {
                        used = presented;
                        if resync_pending && playback.previous.is_some() {
                            resync_pending = false;
                            ui.capture_notice("Capture resynced · live video is back");
                        }
                    }
                    Err(error) => {
                        let error = format!("Processing captured frame: {error:#}");
                        if reported_fault.is_none() {
                            eprintln!("{error}");
                        }
                        reported_fault = Some(error);
                        ui.view(|view| {
                            view.signal = "Capture format error".into();
                            view.warning = true;
                        });
                    }
                }
                playback
                    .video
                    .queue_replay(frame.received, video::ReplaySource::Capture);
                if settings.replay_effects && settings.replay_seconds > 0 {
                    replay.hold(frame.received);
                }
                if std::mem::take(&mut want_shot) {
                    review.screenshot(frame, &settings.media_folder);
                }
            }
            if !used
                && redraw
                && playback.redraw_xess_compare
                && playback.owns_presentation()
                && let (Some(anchor), Some(mode)) = (playback.previous, playback.mode)
            {
                used = playback.present_xess(
                    None,
                    anchor,
                    &settings,
                    &mut metrics,
                    experimental::Dispatch {
                        reset: true,
                        delta: mode.period(),
                        interpolate: false,
                        vsync: settings.vsync,
                    },
                    true,
                )?;
            }
            if !used && redraw && playback.scheduled.is_none() && !playback.owns_presentation() {
                used = playback.present(playback.last_image, None, &settings, &mut metrics)?;
            }
            if used {
                permit = playback.owns_presentation();
                redraw = false;
            }
        }
        let silent = playback.last_signal.elapsed() > Duration::from_secs(2);
        let waiting = silent || playback.previous.is_none() || reported_fault.is_some();
        if waiting != last_waiting && reported_fault.is_none() {
            ui.view(|view| {
                view.signal = if waiting {
                    "Waiting for HDMI".into()
                } else {
                    signal.clone()
                };
                view.warning = waiting;
            });
            last_waiting = waiting;
        }
        if playback.trial.active() {
            let ended = playback.trial.tick(
                playback.rtx.is_some(),
                playback.rtx_loading.is_some(),
                &playback.rtx_status,
                !waiting,
                &metrics,
                Instant::now(),
            );
            if ended {
                eprintln!(
                    "{} | off {} | on {}",
                    playback.trial.lines[0], playback.trial.lines[1], playback.trial.lines[2]
                );
                if !settings.rtx {
                    playback.sync_vfg_size(&settings);
                    playback.configure_rtx(&settings);
                }
                ui.view(|v| {
                    playback.toolbar_effects(v, &settings);
                });
                redraw = true;
            }
        }
        if let Some((rates, lag, plot)) =
            metrics.update(|| inbox.counts(), settings.stats && settings.hud_pacing)
        {
            if args.background_test {
                println!(
                    "Capture {:.1} FPS · {} · Output {:.1} FPS · Generated {:.1} FPS",
                    rates.input,
                    rates.game_label(),
                    rates.output,
                    rates.generated
                );
            }
            ui.view(|v| {
                playback.toolbar_effects(v, &settings);
                v.framegen = playback.interpolating(&settings);
                v.xess_presentation = playback.owns_presentation();
                v.scale = if playback.video.temporal_error().is_some() {
                    Scale::Linear
                } else {
                    playback
                        .video
                        .output_filter(playback.preview_filter(&settings))
                };
            });
            let setup = playback.setup_summary(&settings, &ui.current_view(), waiting, rates);
            let observing = ui.observing();
            inbox.track(&settings, observing);
            if observing {
                ui.publish_reading(
                    rates,
                    if waiting {
                        "Waiting for capture"
                    } else {
                        &setup.headline
                    },
                    &playback.generation_status(&settings),
                    playback.output_limits(&settings, rates),
                    playback.refresh,
                );
            } else {
                ui.clear_reading();
            }
            if args.background_test && setup.headline != ui.current_view().setup.headline {
                println!("Live setup · {}", setup.headline);
            }
            ui.set_setup(setup);
            update_panel_status(
                &ui,
                &playback,
                monitor.as_ref(),
                reported_fault.as_deref(),
                &settings,
            );
            let needs_sample =
                settings.stats && (settings.hud_cpu || settings.hud_memory || settings.hud_gpu);
            if !needs_sample {
                hardware = None;
            } else if hardware
                .as_ref()
                .is_none_or(|m| m.gpu_enabled != settings.hud_gpu)
            {
                hardware = telemetry::Monitor::start(playback.video.luid, settings.hud_gpu)
                    .map_err(|e| eprintln!("Starting performance sampler: {e}"))
                    .ok();
            }
            if settings.stats {
                let mut rows = vec![];
                let mut dock_stats = Vec::new();
                if let Some((_, message)) = hitch_notice
                    .as_ref()
                    .filter(|(when, _)| when.elapsed() < Duration::from_secs(8))
                {
                    rows.push(message.clone());
                }
                if settings.hud_timing {
                    if settings.hud_docked {
                        dock_stats.push(format!("Latency p95  {lag}"));
                    }
                    let mut generation = format!("Generated {:.1} FPS", rates.generated);
                    if rates.skipped >= 0.5 {
                        generation.push_str(&format!("  ·  Skipped {:.0}/s", rates.skipped));
                    }
                    rows.extend([
                        generation,
                        format!("Receive → Present p95 {lag}"),
                        playback.generation_status(&settings),
                    ]);
                    let limits = playback.output_limits(&settings, rates);
                    if limits.display {
                        rows.push(format!("V-Sync display limit · {} Hz", playback.refresh));
                    }
                    if let Some(limit) = limits.gpu {
                        rows.push(format!("GPU budget · up to {limit}×"));
                    }
                    if playback.preview_filter(&settings) == Scale::Fsr31
                        && !playback.owns_presentation()
                    {
                        if let Some(error) = playback.video.temporal_error() {
                            rows.push(error.to_owned());
                        } else if playback.video.temporal_active() {
                            rows.push("FSR 3.1.6 temporal".into());
                        }
                    }
                    if playback.compare {
                        rows.push(format!("Split · {}", settings.compare_side.label()));
                    }
                    if settings.neural && (!playback.compare || settings.compare_neural) {
                        rows.push(playback.neural_status.clone());
                    }
                    if settings.rtx && (!playback.compare || settings.compare_rtx) {
                        rows.push(playback.rtx_status.clone());
                    }
                }
                if needs_sample {
                    let sample = hardware.as_ref().map(|m| m.sample()).unwrap_or_default();
                    rows.extend(sample.rows(&settings, playback.video.dedicated_memory, false));
                    if settings.hud_docked {
                        dock_stats.extend(sample.rows(
                            &settings,
                            playback.video.dedicated_memory,
                            true,
                        ));
                    }
                }
                if rows.is_empty() && plot.is_none() {
                    rows.push("No HUD metrics selected".into());
                }
                ui.set_stats(
                    rows,
                    settings.hud_timing.then_some(rates),
                    dock_stats,
                    plot,
                    format!("Output {:.1} FPS  ·  p95 {lag}", rates.output),
                );
            }
        }
        if ui.layout_changed() || Instant::now() >= next_overlay {
            if let Some(panel) = &mut ui.panel {
                panel.set_catalog(inbox.catalog.get());
            }
            ui.update_popups(&settings, waiting)?;
            next_overlay = Instant::now() + Duration::from_millis(40);
        }
        let need_swap_slot = showable && !permit && !playback.owns_presentation();
        let next_event = if need_swap_slot {
            Some(playback.video.ready_handle())
        } else if showable
            && permit
            && let Some(frame) = &playback.scheduled
        {
            timer.arm(frame.wake().saturating_duration_since(Instant::now()))?;
            Some(timer.handle())
        } else {
            None
        };
        let handles = [inbox.event.handle(), next_event.unwrap_or_default()];
        let handles = &handles[..1 + usize::from(next_event.is_some())];
        let event = unsafe {
            MsgWaitForMultipleObjectsEx(Some(handles), 40, QS_ALLINPUT, MWMO_INPUTAVAILABLE)
        };
        if event == WAIT_FAILED {
            return Err(windows::core::Error::from_thread().into());
        }
        if need_swap_slot && event.0 == WAIT_OBJECT_0.0 + 1 {
            permit = true;
        }
    }
    inbox.stop.store(true, Ordering::Relaxed);
    if settings.remember_window
        && !args.background_test
        && timed.is_none()
        && let Some(placement) = ui.closed_window_placement()
        && let Err(error) = config::save_window(config_path, placement)
    {
        eprintln!("Saving window position: {error:#}");
    }
    if let Some(expected) = args.test_output_size {
        let actual = playback.video.presentation_size();
        anyhow::ensure!(
            actual == expected,
            "Hidden surface is {actual:?}, requested {expected:?}"
        );
        println!(
            "Hidden output: {}×{} · {}",
            actual.0,
            actual.1,
            playback.video.output_filter(settings.scale).label()
        );
    }
    if let Some(Ok(clip)) = replay.take_clip(Instant::now(), true) {
        review.export_clip(clip, &settings.media_folder);
    }
    if args.background_test {
        println!(
            "GPU replay samples · {} original · {} generated",
            playback.video.replay_counts[0], playback.video.replay_counts[1]
        );
    }
    if args.background_test && settings.frame_warp {
        println!("Frame Warp draws · {}", playback.video.warp_draws());
    }
    metrics.finish(args.timing_csv.as_deref())?;
    if args.seconds.is_some() {
        if settings.scale == Scale::Fsr31
            && !playback.video.native_hdr_active()
            && !playback.video.temporal_active()
        {
            bail!(
                "{}",
                playback
                    .video
                    .temporal_error()
                    .unwrap_or("FSR 3.1.6 did not process a frame on this presentation path")
            );
        }
        if let Some(error) = playback.fg_error {
            bail!("{error}");
        }
        if let Some(error) = reported_fault {
            bail!("{error}");
        }
        if metrics.originals == 0 {
            bail!("No video frames were presented");
        }
        if args.framegen && settings.target_fps.fps().is_none() && metrics.generated == 0 {
            bail!("No generated frames were presented");
        }
        if args.rtx && metrics.enhanced == 0 {
            bail!(
                "No RTX-enhanced frames were presented. {}",
                playback.rtx_status
            );
        }
    }
    Ok(())
}
