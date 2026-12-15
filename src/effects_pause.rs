use std::time::{Duration, Instant};

use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};

use crate::{
    capture::Inbox,
    config::{Hdr, Scale, Settings, Sharpen},
    looks::Look,
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Pause {
    Running,
    Manual,
    Idle,
}

pub struct IdlePause {
    state: Pause,
    last_activity: Instant,
    last_input: Option<u32>,
    last_picture: Option<u64>,
}

impl IdlePause {
    pub fn new(now: Instant) -> Self {
        Self {
            state: Pause::Running,
            last_activity: now,
            last_input: None,
            last_picture: None,
        }
    }

    pub fn paused(&self) -> bool {
        self.state != Pause::Running
    }

    pub fn toggle(&mut self, now: Instant) {
        self.last_activity = now;
        self.state = if self.paused() {
            Pause::Running
        } else {
            Pause::Manual
        };
    }

    pub fn poll(&mut self, now: Instant, settings: &Settings, inbox: &Inbox) {
        let mut input = LASTINPUTINFO {
            cbSize: size_of::<LASTINPUTINFO>() as u32,
            ..Default::default()
        };
        let windows_input = unsafe { GetLastInputInfo(&mut input) }
            .as_bool()
            .then_some(input.dwTime);
        let picture = (settings.idle_pause_watch_picture && settings.idle_pause_minutes > 0)
            .then(|| inbox.counts().changed);
        self.observe(now, settings.idle_pause_minutes, windows_input, picture);
    }

    fn observe(&mut self, now: Instant, minutes: u32, input: Option<u32>, picture: Option<u64>) {
        let activity = input.is_some() && input != self.last_input
            || picture.is_some() && picture != self.last_picture;
        self.last_input = input;
        self.last_picture = picture;
        if activity || minutes == 0 {
            self.last_activity = now;
            if self.state == Pause::Idle {
                self.state = Pause::Running;
            }
        } else if self.state == Pause::Running
            && now.duration_since(self.last_activity)
                >= Duration::from_secs(u64::from(minutes) * 60)
        {
            self.state = Pause::Idle;
        }
    }
}

pub fn picture_without_effects(settings: &Settings) -> Settings {
    let mut bypassed = settings.clone();
    bypassed.framegen = false;
    bypassed.frame_warp = false;
    bypassed.rtx = false;
    bypassed.neural = false;
    if bypassed.hdr == Hdr::Rtx {
        bypassed.hdr = Hdr::Off;
    }
    bypassed.scale = Scale::Linear;
    bypassed.sharpen = Sharpen::Off;
    bypassed.smart_strength = 0;
    bypassed.deband_strength = 0;
    bypassed.color_look = Look::Original;
    bypassed.protect_subtitles = false;
    bypassed.protect_map = false;
    bypassed
}

#[test]
fn idle_pause_resumes_on_input_or_picture_changes() {
    let start = Instant::now();
    let at = |secs| start + Duration::from_secs(secs);
    let mut pause = IdlePause::new(start);
    pause.observe(at(0), 5, Some(7), Some(12));
    pause.observe(at(299), 5, Some(7), Some(12));
    assert!(!pause.paused());
    pause.observe(at(300), 5, Some(7), Some(12));
    assert!(pause.paused());
    pause.observe(at(301), 5, Some(7), Some(13));
    assert!(!pause.paused());
    pause.observe(at(601), 5, Some(7), Some(13));
    assert!(pause.paused());
    pause.observe(at(602), 5, Some(8), Some(13));
    assert!(!pause.paused());
}

#[test]
fn manual_pause_survives_activity_and_resuming_restarts_the_countdown() {
    let start = Instant::now();
    let at = |secs| start + Duration::from_secs(secs);
    let mut pause = IdlePause::new(start);
    pause.toggle(at(0));
    pause.observe(at(320), 5, Some(7), Some(13));
    assert!(pause.paused());
    pause.toggle(at(321));
    pause.observe(at(620), 5, Some(7), Some(13));
    assert!(!pause.paused());
    pause.observe(at(621), 5, Some(7), Some(13));
    assert!(pause.paused());
    pause.observe(at(622), 0, Some(7), None);
    assert!(!pause.paused());
}
