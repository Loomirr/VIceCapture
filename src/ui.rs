mod devices;
mod fields;
mod footer;
mod hud;
mod media_notice;
mod panel;
pub mod rewind;
use crate::chrome;
pub use panel::Event as PanelEvent;
use std::{
    cell::{Cell, RefCell},
    ffi::c_void,
    ptr,
    time::{Duration, Instant},
};

use anyhow::{Context, Result};
use windows::{
    Win32::{
        Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
        Graphics::{
            Dwm::{DWMWA_CAPTION_COLOR, DWMWA_TEXT_COLOR, DwmSetWindowAttribute},
            Gdi::*,
        },
        System::LibraryLoader::GetModuleHandleW,
        UI::{
            HiDpi::{
                DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForWindow,
                SetProcessDpiAwarenessContext,
            },
            Input::KeyboardAndMouse::{ReleaseCapture, SetCapture, SetFocus},
            WindowsAndMessaging::*,
        },
    },
    core::{PCWSTR, w},
};

use crate::config::{BarPosition, Corner, Overlay, Scale, Settings};

const MAIN: PCWSTR = w!("ViceCapture.Main");
const CONTROLS: PCWSTR = w!("ViceCapture.Controls");
const HUD: PCWSTR = w!("ViceCapture.Hud");
const FOOTER: PCWSTR = w!("ViceCapture.Footer");
const VIDEO: PCWSTR = w!("ViceCapture.Video");
const VOLUME_EDIT: i32 = 71;
const NOTICE: i32 = 79;
// Local gameplay monitor. The observer renews its subscription while attached.
const WATCH_READING: u32 = WM_APP + 0x170;
const READING_ID: i32 = 81;
// Win32 static control styles SS_CENTER, SS_CENTERIMAGE and SS_NOPREFIX.
const NOTICE_STYLE: WINDOW_STYLE = WINDOW_STYLE(1 | 0x200 | 0x80);
const BLACK: COLORREF = rgb(17, 15, 24);
const PANEL: COLORREF = rgb(29, 26, 39);
const BUTTON: COLORREF = rgb(38, 34, 49);
const STROKE: COLORREF = rgb(59, 49, 70);
const PINK: COLORREF = rgb(255, 67, 161);
const BLUE: COLORREF = rgb(156, 214, 255);
const WHITE: COLORREF = rgb(247, 244, 252);
const MUTED: COLORREF = rgb(181, 171, 197);

#[derive(Clone, Copy)]
pub enum Command {
    Compare(bool),
    Benchmark,
    ScanNvidia,
    SetupNeural,
    Profiles,
    UseProfile(usize),
    ReopenCapture,
    ResyncCapture,
    Fullscreen,
    Escape,
    FrameGen,
    PauseEffects,
    Rtx,
    Neural,
    Adjust(Quick),
    EditConfig,
    Mute,
    Volume(u32),
    ChangeVolume(i32),
    Scale,
    Controls,
    Setup,
    Stats,
    BookmarkHitch,
    HudPeek(bool),
    PlaceHud([f64; 2], u32),
    PlaceSettings(Option<[f64; 2]>),
    Settings,
    Panel(PanelEvent),
    Redraw,
    Rewind,
    QuickClip,
    Screenshot,
    Protection,
    LearnMap([i32; 4], [i32; 2], bool),
}

const BAR_WIDTH: i32 = 806;
const BAR_HEIGHT: i32 = 80;
const REFRESH_LEFT: i32 = 12;
const REFRESH_RIGHT: i32 = 114;
const PAUSE_LEFT: i32 = 120;
const PAUSE_RIGHT: i32 = 249;
const SETUP_ROW: i32 = 19;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Quick {
    Volume,
    Rtx,
    Neural,
    Filter,
    FrameGen,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum EffectState {
    Off,
    On,
    Selected(&'static str),
}

impl EffectState {
    fn initial(selected: bool) -> Self {
        if selected {
            Self::Selected("Waiting")
        } else {
            Self::Off
        }
    }
}

const HUD_WIDTH: i32 = 320;
const HUD_HEADER: i32 = 70;

pub struct View {
    pub setup: crate::setup::Summary,
    setup_open: bool,
    pub source: String,
    pub signal: String,
    pub warning: bool,
    pub stats: Vec<String>,
    pub dock_stats: Vec<String>,
    pub rates: Option<crate::timing::FrameRates>,
    pub pacing_plot: Option<crate::timing::PacePlot>,
    pub compact_hud: bool,
    pub hud_peek: bool,
    pub compact_reading: String,
    pub fullscreen: bool,
    pub framegen: bool,
    pub effects_paused: bool,
    pub target: crate::config::FrameTarget,
    pub fg_multiplier: u32,
    pub rtx: EffectState,
    pub neural: EffectState,
    pub comparing: bool,
    pub compare_side: crate::config::OriginalSide,
    profile: String,
    pub muted: bool,
    pub volume: u32,
    pub scale: Scale,
    pub xess_presentation: bool,
}

impl View {
    fn profile_name(s: &Settings) -> &str {
        s.preferred_profile
            .or_else(|| crate::profiles::active(s))
            .and_then(|i| s.profiles.get(i))
            .map_or("Profiles", |p| p.name.as_str())
    }
    pub fn set_profile(&mut self, s: &Settings) {
        self.profile = Self::profile_name(s).to_string();
    }
    fn bar_height(&self) -> i32 {
        BAR_HEIGHT
            + if self.setup_open {
                SETUP_ROW * self.setup.lines.len() as i32
            } else {
                0
            }
    }
    fn hud_height(&self) -> i32 {
        if self.compact_hud && !self.hud_peek {
            return 34;
        }
        16 + 21 * self.stats.len() as i32
            + if self.rates.is_some() { HUD_HEADER } else { 0 }
            + if self.pacing_plot.is_some() {
                PLOT_HEIGHT
            } else {
                0
            }
    }
    pub fn new(settings: &Settings) -> Self {
        Self {
            setup: Default::default(),
            setup_open: false,
            source: settings.device.clone(),
            signal: "Opening capture…".into(),
            warning: false,
            rates: None,
            pacing_plot: None,
            compact_hud: settings.hud_compact,
            hud_peek: false,
            compact_reading: "Waiting for frames".into(),
            stats: vec!["Waiting for frames".into()],
            dock_stats: Vec::new(),
            fullscreen: false,
            framegen: false,
            effects_paused: false,
            target: settings.target_fps,
            fg_multiplier: if settings.engine.experimental() {
                2
            } else {
                settings.fg_multiplier
            },
            rtx: EffectState::initial(settings.rtx),
            neural: EffectState::initial(settings.neural),
            comparing: false,
            compare_side: settings.compare_side,
            profile: Self::profile_name(settings).to_owned(),
            muted: false,
            volume: settings.volume,
            scale: settings.scale,
            xess_presentation: false,
        }
    }
}

struct Shared {
    media_notice: media_notice::MediaNotice,
    watch_until: Cell<Option<Instant>>,
    display_dirty: Cell<bool>,
    monitor: Cell<HMONITOR>,
    view: RefCell<View>,
    commands: RefCell<Vec<Command>>,
    dragging: Cell<bool>,
    map_start: Cell<Option<([i32; 2], bool)>>,
    guides: Cell<[HWND; 4]>,
    volume_edit: Cell<Option<HWND>>,
    hud_layout: Cell<Option<(hud::Layout, u32)>>,
    hud_drag: Cell<Option<hud::Drag>>,
    layout_changed: Cell<bool>,
    panel_position: Cell<Option<[f64; 2]>>,
    panel_drag: Cell<Option<panel::Drag>>,
    footer: Cell<footer::Layout>,
    closing_placement: Cell<Option<WINDOWPLACEMENT>>,
}

impl Shared {
    fn new(settings: &Settings) -> Self {
        Self {
            media_notice: Default::default(),
            watch_until: Cell::new(None),
            display_dirty: Cell::new(true),
            monitor: Cell::default(),
            view: RefCell::new(View::new(settings)),
            commands: RefCell::default(),
            dragging: Cell::default(),
            guides: Cell::default(),
            map_start: Cell::default(),
            volume_edit: Cell::default(),
            hud_layout: Cell::default(),
            hud_drag: Cell::default(),
            layout_changed: Cell::default(),
            panel_position: Cell::new(settings.settings_position),
            panel_drag: Cell::default(),
            footer: Cell::default(),
            closing_placement: Cell::default(),
        }
    }
}

pub struct Ui {
    pub window: HWND,
    pub video_window: HWND,
    pub source_size: Option<(u32, u32)>,
    video_clip: HWND,
    picture_rect: RECT,
    test_output_size: Option<(u32, u32)>,
    pub panel: Option<panel::Panel>,
    _graphics: chrome::Graphics,
    toolbar: HWND,
    dock: HWND,
    footer: HWND,
    footer_rect: RECT,
    footer_visible: bool,
    hud: HWND,
    reading: HWND,
    sample_id: Cell<u64>,
    shared: Box<Shared>,
    placement: Option<WINDOWPLACEMENT>,
    last_pointer: POINT,
    show_until: Instant,
    bar_rect: RECT,
    hud_rect: RECT,
    bar_visible: bool,
    hud_visible: bool,
    dock_visible: bool,
    dock_rect: RECT,
    video_rect: RECT,
    hide_delay: Duration,
}

impl Ui {
    pub fn new(settings: &Settings, activate: bool) -> Result<Self> {
        Self::create(
            settings,
            Some(if activate { SW_SHOW } else { SW_SHOWNOACTIVATE }),
        )
    }

    pub fn background_test(settings: &Settings, output: Option<(u32, u32)>) -> Result<Self> {
        let mut ui = Self::create(settings, None)?;
        ui.test_output_size = output;
        ui.update_popups(settings, true)?;
        Ok(ui)
    }

    fn create(settings: &Settings, show: Option<SHOW_WINDOW_CMD>) -> Result<Self> {
        let graphics = chrome::Graphics::start()?;
        let shared = Box::new(Shared::new(settings));
        let data = ptr::from_ref(shared.as_ref()).cast::<c_void>();
        unsafe {
            let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            let instance = HINSTANCE(GetModuleHandleW(None)?.0);
            register(instance, MAIN, main_proc)?;
            register(instance, CONTROLS, toolbar_proc)?;
            register(instance, HUD, hud::proc)?;
            register(instance, FOOTER, footer::proc)?;
            register(instance, VIDEO, video_proc)?;
            let window = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                MAIN,
                w!("VIce Capture"),
                WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                settings.window_width as i32,
                settings.window_height as i32,
                None,
                None,
                Some(instance),
                Some(data),
            )?;
            for (attribute, color) in [(DWMWA_CAPTION_COLOR, BLACK), (DWMWA_TEXT_COLOR, BLUE)] {
                let _ = DwmSetWindowAttribute(
                    window,
                    attribute,
                    ptr::from_ref(&color).cast(),
                    size_of::<COLORREF>() as u32,
                );
            }
            let child = |parent, class, visible| {
                CreateWindowExW(
                    WINDOW_EX_STYLE(0),
                    class,
                    w!(""),
                    if visible {
                        WS_CHILD | WS_VISIBLE | WS_CLIPSIBLINGS | WS_CLIPCHILDREN
                    } else {
                        WS_CHILD | WS_CLIPSIBLINGS | WS_CLIPCHILDREN
                    },
                    0,
                    0,
                    1,
                    1,
                    Some(parent),
                    None,
                    Some(instance),
                    Some(data),
                )
            };
            let popup = |class| {
                CreateWindowExW(
                    WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                    class,
                    w!(""),
                    WS_POPUP | WS_CLIPCHILDREN,
                    0,
                    0,
                    1,
                    1,
                    Some(window),
                    None,
                    Some(instance),
                    Some(data),
                )
            };
            let windows = (|| -> Result<_> {
                let clip = child(window, VIDEO, true)?;
                let reading = CreateWindowExW(
                    WINDOW_EX_STYLE(0),
                    w!("STATIC"),
                    w!(""),
                    WS_CHILD,
                    0,
                    0,
                    0,
                    0,
                    Some(window),
                    Some(HMENU(READING_ID as _)),
                    Some(instance),
                    None,
                )?;
                Ok((
                    popup(CONTROLS)?,
                    popup(HUD)?,
                    clip,
                    child(clip, VIDEO, true)?,
                    child(window, CONTROLS, false)?,
                    child(window, FOOTER, false)?,
                    reading,
                ))
            })();
            let (toolbar, hud, video_clip, video_window, dock, footer, reading) = match windows {
                Ok(windows) => windows,
                Err(error) => {
                    let _ = DestroyWindow(window);
                    return Err(error);
                }
            };
            if let Some(mut command) = show {
                if settings.remember_window
                    && let Some(saved) = settings.window_placement
                {
                    let [left, top, right, bottom] = saved.bounds;
                    let mut placement = WINDOWPLACEMENT {
                        length: size_of::<WINDOWPLACEMENT>() as u32,
                        ..Default::default()
                    };
                    if (100..=32768).contains(&right.saturating_sub(left))
                        && (100..=32768).contains(&bottom.saturating_sub(top))
                        && GetWindowPlacement(window, &mut placement).is_ok()
                    {
                        placement.rcNormalPosition = RECT {
                            left,
                            top,
                            right,
                            bottom,
                        };
                        placement.showCmd = SW_HIDE.0 as u32;
                        if SetWindowPlacement(window, &placement).is_ok() && saved.maximized {
                            command = SW_SHOWMAXIMIZED;
                        }
                    }
                }
                let _ = ShowWindow(window, command);
            }
            let hide_delay = Duration::from_millis(settings.overlay_timeout_ms);
            let mut ui = Self {
                window,
                video_window,
                video_clip,
                source_size: None,
                picture_rect: RECT::default(),
                test_output_size: None,
                panel: None,
                _graphics: graphics,
                toolbar,
                footer,
                footer_rect: RECT::default(),
                footer_visible: false,
                dock,
                hud,
                reading,
                sample_id: Cell::new(0),
                shared,
                placement: None,
                last_pointer: POINT::default(),
                show_until: Instant::now() + hide_delay,
                bar_rect: RECT::default(),
                hud_rect: RECT::default(),
                bar_visible: false,
                hud_visible: false,
                dock_visible: false,
                dock_rect: RECT::default(),
                video_rect: RECT::default(),
                hide_delay,
            };
            if settings.fullscreen && show.is_some() {
                ui.fullscreen(true)?;
            }
            ui.update_popups(settings, true)?;
            Ok(ui)
        }
    }

    pub fn current_view(&self) -> std::cell::Ref<'_, View> {
        self.shared.view.borrow()
    }
    pub fn observing(&self) -> bool {
        self.shared
            .watch_until
            .get()
            .is_some_and(|until| Instant::now() < until)
    }
    pub fn clear_reading(&self) {
        if self.sample_id.replace(0) != 0 {
            unsafe {
                let _ = SetWindowTextW(self.reading, w!(""));
            }
        }
    }
    pub fn publish_reading(
        &self,
        rates: crate::timing::FrameRates,
        effects: &str,
        motion: &str,
        limits: crate::setup::OutputLimits,
        refresh: u32,
    ) {
        let id = self.sample_id.get().wrapping_add(1);
        self.sample_id.set(id);
        let sample = serde_json::json!({
            "sample": id, "input": rates.input, "game": rates.game, "output": rates.output,
            "generated": rates.generated, "skipped": rates.skipped, "p95_ms": rates.p95_ms,
            "replaced_unique": rates.replaced_unique, "effects": effects, "motion": motion,
            "working_set_bytes": crate::telemetry::working_set_bytes(),
            "display_limit_hz": limits.display.then_some(refresh), "gpu_limit_x": limits.gpu
        });
        unsafe {
            let _ = SetWindowTextW(self.reading, PCWSTR(wide(&sample.to_string()).as_ptr()));
        }
    }
    pub fn view(&self, update: impl FnOnce(&mut View)) {
        update(&mut self.shared.view.borrow_mut());
        unsafe {
            if self.bar_visible {
                let _ = InvalidateRect(Some(self.toolbar), None, false);
            }
            if self.hud_visible {
                let _ = InvalidateRect(Some(self.hud), None, false);
            }
            if self.dock_visible {
                let _ = InvalidateRect(Some(self.dock), None, false);
            }
        }
    }

    pub fn set_setup(&self, setup: crate::setup::Summary) {
        if self.shared.view.borrow().setup == setup {
            return;
        }
        let caption = wide(&setup.accessible_text());
        unsafe {
            for bar in [self.dock, self.toolbar] {
                let _ = SetWindowTextW(bar, PCWSTR(caption.as_ptr()));
            }
        }
        self.view(|view| view.setup = setup);
    }
    pub fn toggle_setup(&mut self) {
        self.view(|v| v.setup_open = !v.setup_open);
        self.shared.layout_changed.set(true);
        self.reveal();
    }
    pub fn set_stats(
        &self,
        rows: Vec<String>,
        rates: Option<crate::timing::FrameRates>,
        dock_stats: Vec<String>,
        plot: Option<crate::timing::PacePlot>,
        compact_reading: String,
    ) {
        let mut caption = rates.map_or_else(String::new, |r| {
            format!(
                "Input {:.1} FPS · {} · Output {:.1} FPS · ",
                r.input,
                r.game_label(),
                r.output
            )
        });
        caption.push_str(&rows.join(" · "));
        unsafe {
            let _ = SetWindowTextW(self.hud, PCWSTR(wide(&caption).as_ptr()));
        }
        self.view(|view| {
            view.stats = rows;
            view.rates = rates;
            view.dock_stats = dock_stats;
            view.pacing_plot = plot;
            view.compact_reading = compact_reading;
        });
        if self.footer_visible && self.shared.footer.get().stats_width > 0 {
            unsafe {
                let _ = InvalidateRect(Some(self.footer), None, false);
            }
        }
    }

    pub fn saved_media(&self, path: &std::path::Path, message: &str) {
        self.notice(message);
        if self.shared.media_notice.show(self.window, path).is_ok() {
            unsafe {
                if let Ok(status) = GetDlgItem(Some(self.window), NOTICE) {
                    let _ = ShowWindow(status, SW_HIDE);
                }
            }
        }
    }

    pub fn capture_notice(&self, message: &str) {
        eprintln!("{message}");
        if let Some(panel) = &self.panel {
            panel.note(message);
        } else {
            self.notice(message);
        }
    }

    pub fn notice(&self, message: &str) {
        self.shared.media_notice.dismiss(self.window);
        let caption: Vec<u16> = format!("VIce Capture · {message}")
            .encode_utf16()
            .chain([0])
            .collect();
        unsafe {
            let _ = SetWindowTextW(self.window, PCWSTR(caption.as_ptr()));
            let toast = GetDlgItem(Some(self.window), NOTICE).or_else(|_| {
                CreateWindowExW(
                    WS_EX_NOACTIVATE,
                    w!("STATIC"),
                    w!(""),
                    WS_CHILD | NOTICE_STYLE,
                    0,
                    0,
                    1,
                    1,
                    Some(self.window),
                    Some(HMENU(NOTICE as usize as *mut c_void)),
                    None,
                    None,
                )
            });
            if let Ok(h) = toast {
                let d = GetDpiForWindow(self.window).max(96) as i32;
                let mut r = RECT::default();
                let _ = GetClientRect(self.window, &mut r);
                let width = (r.right - 20).min(650 * d / 96).max(1);
                let _ = SetWindowTextW(h, PCWSTR(caption.as_ptr()));
                let _ = SetWindowPos(
                    h,
                    Some(HWND_TOP),
                    (r.right - width) / 2,
                    12 * d / 96,
                    width,
                    28 * d / 96,
                    SWP_NOACTIVATE | SWP_SHOWWINDOW,
                );
                SetTimer(Some(self.window), NOTICE as usize, 4500, None);
            }
        }
    }
    pub fn commands(&self) -> Vec<Command> {
        std::mem::take(&mut *self.shared.commands.borrow_mut())
    }

    pub fn pump(&self) -> bool {
        let mut message = MSG::default();
        unsafe {
            while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                if message.message == WM_QUIT {
                    return false;
                }
                if matches!(
                    message.message,
                    WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_NCLBUTTONDOWN
                ) && let Some(edit) = self.shared.volume_edit.get()
                    && message.hwnd != edit
                {
                    finish_volume(&self.shared, true);
                }
                if message.message == WM_KEYDOWN && matches!(message.wParam.0, 0x09 | 0x1b | 0x78) {
                    let root = GetAncestor(message.hwnd, GA_ROOT);
                    let mut name = [0u16; 64];
                    let len = GetClassNameW(root, &mut name);
                    if name[..len as usize]
                        .iter()
                        .copied()
                        .eq("VIceCapture.Rewind".encode_utf16())
                    {
                        if message.wParam.0 == 0x09 {
                            if IsDialogMessageW(root, &message).as_bool() {
                                continue;
                            }
                        } else if SendMessageW(message.hwnd, CB_GETDROPPEDSTATE, None, None).0 <= 0
                        {
                            let _ = PostMessageW(Some(root), WM_CLOSE, WPARAM(0), LPARAM(0));
                            continue;
                        }
                    }
                }
                if Some(message.hwnd) == self.shared.volume_edit.get()
                    && message.message == WM_KEYDOWN
                    && matches!(message.wParam.0, 0x0d | 0x1b | 0x09)
                {
                    finish_volume(&self.shared, message.wParam.0 != 0x1b);
                    let _ = SetFocus(Some(self.window));
                    continue;
                }
                if message.message == WM_KEYDOWN
                    && message.wParam.0 == 0x1b
                    && self.shared.panel_drag.get().is_some()
                    && let Some(panel) = &self.panel
                {
                    SendMessageW(panel.hwnd, WM_CANCELMODE, None, None);
                    continue;
                }
                if message.message == WM_KEYDOWN
                    && message.wParam.0 == 0x1b
                    && self.shared.hud_drag.get().is_some()
                {
                    SendMessageW(self.hud, WM_CANCELMODE, None, None);
                    continue;
                }
                if let Some(panel) = &self.panel
                    && (message.hwnd == panel.hwnd || IsChild(panel.hwnd, message.hwnd).as_bool())
                {
                    let list_key = message.message == WM_KEYDOWN
                        && matches!(message.wParam.0, 0x0d | 0x1b)
                        && SendMessageW(message.hwnd, CB_GETDROPPEDSTATE, None, None).0 > 0;
                    if !list_key
                        && matches!(message.message, WM_KEYDOWN | WM_SYSKEYDOWN)
                        && matches!(message.wParam.0, 0x1b | 0x79 | 0x7a)
                    {
                        self.shared
                            .commands
                            .borrow_mut()
                            .push(if message.wParam.0 == 0x7a {
                                Command::Fullscreen
                            } else if message.wParam.0 == 0x1b {
                                Command::Escape
                            } else {
                                Command::Settings
                            });
                        continue;
                    }
                    if !list_key && message.message == WM_KEYDOWN && message.wParam.0 == 0x0d {
                        panel.press_enter(message.hwnd, &self.shared);
                        continue;
                    }
                    if message.message == WM_MOUSEWHEEL {
                        self.shared
                            .commands
                            .borrow_mut()
                            .push(Command::Panel(PanelEvent::Scroll(
                                -((message.wParam.0 >> 16) as i16 as i32) * 51 / 120,
                            )));
                        continue;
                    }
                    if message.message == WM_KEYDOWN
                        && message.wParam.0 == 0x09
                        && IsDialogMessageW(panel.hwnd, &message).as_bool()
                    {
                        continue;
                    }
                }
                let _ = TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
        true
    }

    pub fn fullscreen(&mut self, enabled: bool) -> Result<()> {
        unsafe {
            if enabled && self.placement.is_none() {
                let mut placement = WINDOWPLACEMENT {
                    length: size_of::<WINDOWPLACEMENT>() as u32,
                    ..Default::default()
                };
                GetWindowPlacement(self.window, &mut placement)?;
                let monitor = MonitorFromWindow(self.window, MONITOR_DEFAULTTONEAREST);
                let mut information = MONITORINFO {
                    cbSize: size_of::<MONITORINFO>() as u32,
                    ..Default::default()
                };
                GetMonitorInfoW(monitor, &mut information).ok()?;
                let bounds = information.rcMonitor;
                SetWindowLongPtrW(
                    self.window,
                    GWL_STYLE,
                    (WS_POPUP | WS_VISIBLE | WS_CLIPCHILDREN).0 as isize,
                );
                SetWindowPos(
                    self.window,
                    Some(HWND_TOP),
                    bounds.left,
                    bounds.top,
                    bounds.right - bounds.left,
                    bounds.bottom - bounds.top,
                    SWP_FRAMECHANGED,
                )?;
                self.placement = Some(placement);
            } else if !enabled && let Some(placement) = self.placement.take() {
                SetWindowLongPtrW(
                    self.window,
                    GWL_STYLE,
                    (WS_OVERLAPPEDWINDOW | WS_VISIBLE | WS_CLIPCHILDREN).0 as isize,
                );
                SetWindowPlacement(self.window, &placement)?;
                SetWindowPos(
                    self.window,
                    None,
                    0,
                    0,
                    0,
                    0,
                    SWP_FRAMECHANGED | SWP_NOSIZE | SWP_NOMOVE | SWP_NOZORDER,
                )?;
            }
        }
        self.view(|view| view.fullscreen = enabled);
        self.reveal();
        Ok(())
    }

    pub fn reveal(&mut self) {
        self.show_until = Instant::now() + self.hide_delay;
    }

    pub fn closed_window_placement(&self) -> Option<crate::config::WindowPlacement> {
        let p = self
            .placement
            .or_else(|| self.shared.closing_placement.get())?;
        let r = p.rcNormalPosition;
        Some(crate::config::WindowPlacement {
            bounds: [r.left, r.top, r.right, r.bottom],
            maximized: p.showCmd == SW_SHOWMAXIMIZED.0 as u32
                || p.flags.contains(WPF_RESTORETOMAXIMIZED),
        })
    }

    pub fn drawable(&self) -> bool {
        !unsafe { IsIconic(self.window) }.as_bool()
    }

    pub fn display_changed(&self) -> bool {
        self.shared.display_dirty.replace(false)
    }

    pub fn monitor_height(&self) -> u32 {
        unsafe {
            let monitor = MonitorFromWindow(self.window, MONITOR_DEFAULTTONEAREST);
            let mut info = MONITORINFO {
                cbSize: size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if GetMonitorInfoW(monitor, &mut info).as_bool() {
                (info.rcMonitor.bottom - info.rcMonitor.top).max(1) as u32
            } else {
                1080
            }
        }
    }

    pub fn refresh_hz(&self) -> u32 {
        unsafe {
            let monitor = MonitorFromWindow(self.window, MONITOR_DEFAULTTONEAREST);
            let mut info = MONITORINFOEXW::default();
            info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
            if !GetMonitorInfoW(monitor, &mut info.monitorInfo).as_bool() {
                return 0;
            }
            let mut mode = DEVMODEW {
                dmSize: size_of::<DEVMODEW>() as u16,
                ..Default::default()
            };
            if !EnumDisplaySettingsW(
                PCWSTR(info.szDevice.as_ptr()),
                ENUM_CURRENT_SETTINGS,
                &mut mode,
            )
            .as_bool()
            {
                return 0;
            }
            mode.dmDisplayFrequency
        }
    }

    pub fn layout_changed(&self) -> bool {
        self.shared.layout_changed.replace(false)
    }

    pub fn update_popups(&mut self, settings: &Settings, waiting: bool) -> Result<()> {
        unsafe {
            self.hide_delay = Duration::from_millis(settings.overlay_timeout_ms);
            let mut screen = POINT::default();
            let _ = GetCursorPos(&mut screen);
            let mut bounds = RECT::default();
            GetClientRect(self.window, &mut bounds)?;
            let mut origin = POINT::default();
            let _ = ClientToScreen(self.window, &mut origin);
            let dpi = GetDpiForWindow(self.window).max(96) as i32;
            let margin = 18 * dpi / 96;
            let width = (BAR_WIDTH * dpi / 96).min(bounds.right - margin * 2);
            let bar_height = self.shared.view.borrow().bar_height();
            let height = bar_height * dpi / 96;
            let fullscreen = self.placement.is_some();
            let docked = settings.hud_docked && settings.stats && !fullscreen;
            let footer = footer::Layout::new(
                bounds.right,
                dpi,
                settings,
                docked,
                self.shared.view.borrow().hud_peek,
                bar_height,
            );
            if self.shared.footer.replace(footer) != footer {
                let _ = InvalidateRect(Some(self.footer), None, false);
            }
            let dock_height = footer.pixels(footer.height);
            let footer_top = bounds.bottom - margin - dock_height;
            let video_bounds = if fullscreen {
                bounds
            } else {
                let inset = if settings.window_fill { 0 } else { margin };
                RECT {
                    left: inset,
                    top: inset,
                    right: (bounds.right - inset).max(inset + 1),
                    bottom: (footer_top - inset).max(inset + 1),
                }
            };
            if self.video_rect != video_bounds {
                SetWindowPos(
                    self.video_clip,
                    None,
                    video_bounds.left,
                    video_bounds.top,
                    video_bounds.right - video_bounds.left,
                    video_bounds.bottom - video_bounds.top,
                    SWP_NOACTIVATE | SWP_NOZORDER,
                )?;
                self.video_rect = video_bounds;
                self.shared.commands.borrow_mut().push(Command::Redraw);
                let _ = InvalidateRect(Some(self.window), None, false);
            }
            let picture = match self.test_output_size {
                Some((w, h)) => RECT {
                    left: 0,
                    top: 0,
                    right: w as i32,
                    bottom: h as i32,
                },
                None => picture_rect(
                    video_bounds,
                    self.source_size,
                    !fullscreen && settings.window_fill,
                ),
            };
            if self.picture_rect != picture {
                SetWindowPos(
                    self.video_window,
                    None,
                    picture.left,
                    picture.top,
                    picture.right - picture.left,
                    picture.bottom - picture.top,
                    SWP_NOACTIVATE | SWP_NOZORDER,
                )?;
                self.picture_rect = picture;
                self.shared.commands.borrow_mut().push(Command::Redraw);
            }
            if let Some(panel) = &mut self.panel {
                panel.poll_devices();
                let (panel_width, panel_height) = panel.ideal_size();
                let w =
                    (panel_width * dpi / 96).min((video_bounds.right - video_bounds.left).max(1));
                // A short preview can share the footer's space while Settings is open.
                let panel_bottom = if video_bounds.bottom - video_bounds.top < 360 * dpi / 96 {
                    bounds.bottom - margin
                } else {
                    video_bounds.bottom
                };
                let h = (panel_height * dpi / 96).min((panel_bottom - video_bounds.top).max(1));
                let (left, top) = match self.shared.panel_position.get() {
                    Some([x, y]) => (
                        (f64::from((bounds.right - w).max(0)) * x.clamp(0.0, 1.0)).round() as i32,
                        (f64::from((bounds.bottom - h).max(0)) * y.clamp(0.0, 1.0)).round() as i32,
                    ),
                    None => (
                        (bounds.right - w) / 2,
                        (video_bounds.top + panel_bottom - h) / 2,
                    ),
                };
                panel.position(
                    RECT {
                        left,
                        top,
                        right: left + w,
                        bottom: top + h,
                    },
                    dpi,
                )?;
            }
            let dock_left = (bounds.right - width) / 2;
            let dock_top = footer_top + footer.pixels(footer.control_y);
            position(
                self.footer,
                HWND_BOTTOM,
                RECT {
                    left: 0,
                    top: footer_top,
                    right: bounds.right,
                    bottom: bounds.bottom - margin,
                },
                &mut self.footer_rect,
                &mut self.footer_visible,
                !fullscreen
                    && (settings.show_keybinds || docked)
                    && !IsIconic(self.window).as_bool(),
            )?;
            let dock_bounds = RECT {
                left: dock_left,
                top: dock_top,
                right: dock_left + width,
                bottom: dock_top + height,
            };
            position(
                self.dock,
                self.panel.as_ref().map_or(HWND_TOP, |p| p.hwnd),
                dock_bounds,
                &mut self.dock_rect,
                &mut self.dock_visible,
                !fullscreen && width >= 250 && !IsIconic(self.window).as_bool(),
            )?;
            let foreground = GetForegroundWindow();
            let owner_active =
                foreground == self.window || foreground == self.toolbar || foreground == self.hud;
            let available = width >= 250
                && bounds.bottom > height + margin * 2
                && !IsIconic(self.window).as_bool();
            let left = origin.x + (bounds.right - width) / 2;
            let top = origin.y
                + match settings.overlay_position {
                    BarPosition::Bottom => bounds.bottom - margin - height,
                    BarPosition::Top => margin,
                };
            let bar = RECT {
                left,
                top,
                right: left + width,
                bottom: top + height,
            };
            let near = screen.x >= left - margin
                && screen.x <= bar.right + margin
                && screen.y >= top - margin
                && screen.y <= bar.bottom + margin;
            if near && self.last_pointer != screen {
                self.reveal();
            }
            self.last_pointer = screen;
            let over_controls = self.bar_visible && PtInRect(&bar, screen).as_bool();
            let show = fullscreen
                && available
                && owner_active
                && self.panel.as_ref().is_none_or(|panel| !panel.overlaps(bar))
                && (self.shared.view.borrow().setup_open
                    || match settings.overlay {
                        Overlay::Always => true,
                        Overlay::Auto => {
                            waiting
                                || self.shared.view.borrow().comparing
                                || over_controls
                                || self.shared.dragging.get()
                                || self.shared.volume_edit.get().is_some()
                                || Instant::now() < self.show_until
                        }
                        Overlay::Hidden => false,
                    });
            position(
                self.toolbar,
                HWND_TOP,
                bar,
                &mut self.bar_rect,
                &mut self.bar_visible,
                show,
            )?;
            let layout = hud::Layout {
                area: RECT {
                    left: origin.x + video_bounds.left + margin,
                    top: origin.y + video_bounds.top + margin,
                    right: origin.x + video_bounds.right - margin,
                    bottom: origin.y + video_bounds.bottom - margin,
                },
                dpi,
                height: self.shared.view.borrow().hud_height(),
            };
            if self.shared.hud_drag.get().is_some()
                && (!owner_active
                    || !available
                    || !settings.stats
                    || self
                        .shared
                        .hud_layout
                        .get()
                        .is_some_and(|(last, _)| last.area != layout.area || last.dpi != dpi))
            {
                SendMessageW(self.hud, WM_CANCELMODE, None, None);
            }
            self.shared
                .hud_layout
                .set(Some((layout, settings.hud_scale_percent)));
            let drag = self.shared.hud_drag.get();
            let preview = drag.and_then(|d| d.preview);
            let (corner, custom, scale) = preview.map_or(
                (
                    settings.stats_corner,
                    settings.hud_position,
                    settings.hud_scale_percent,
                ),
                |(pos, scale)| (Corner::Custom, pos, scale),
            );
            let mut placement = drag.map_or(layout, |d| d.layout);
            if show && corner != Corner::Custom {
                let offset = height + 8 * dpi / 96;
                let top = matches!(corner, Corner::TopLeft | Corner::TopRight);
                if top && settings.overlay_position == BarPosition::Top {
                    placement.area.top += offset;
                }
                if !top && settings.overlay_position == BarPosition::Bottom {
                    placement.area.bottom -= offset;
                }
            }
            let hud = placement.rect(corner, custom, scale);
            position(
                self.hud,
                if show { self.toolbar } else { HWND_TOP },
                hud,
                &mut self.hud_rect,
                &mut self.hud_visible,
                available
                    && owner_active
                    && settings.stats
                    && !docked
                    && (self.shared.hud_drag.get().is_some()
                        || self.panel.as_ref().is_none_or(|panel| !panel.overlaps(hud))),
            )?;
        }
        Ok(())
    }

    pub fn adjust(&mut self, kind: Quick, settings: &Settings) -> Result<()> {
        if self.panel.is_none() {
            self.panel = Some(panel::Panel::new(self.window, &self.shared, settings)?);
        }
        self.panel.as_mut().unwrap().select_quick(kind, settings)?;
        self.update_popups(settings, false)?;
        self.reveal();
        Ok(())
    }
    pub fn toggle_settings(&mut self, settings: &Settings) -> Result<()> {
        if self.panel.take().is_none() {
            self.panel = Some(panel::Panel::new(self.window, &self.shared, settings)?);
            self.update_popups(settings, false)?;
            if let Some(panel) = &self.panel {
                unsafe {
                    let _ = SetFocus(Some(panel.first_tab()));
                }
            }
        } else {
            unsafe {
                let _ = SetFocus(Some(self.window));
            }
        }
        self.reveal();
        Ok(())
    }
    pub fn panel_event(
        &mut self,
        event: PanelEvent,
        settings: &Settings,
    ) -> Result<Option<Settings>> {
        match &mut self.panel {
            Some(panel) => panel.event(event, settings, &self.shared),
            None => Ok(None),
        }
    }
}

impl Drop for Ui {
    fn drop(&mut self) {
        self.panel.take();
        unsafe {
            let _ = DestroyWindow(self.window);
        }
    }
}

unsafe fn position(
    window: HWND,
    after: HWND,
    rect: RECT,
    previous: &mut RECT,
    visible: &mut bool,
    show: bool,
) -> Result<()> {
    unsafe {
        if show && (!*visible || rect != *previous) {
            let width = rect.right - rect.left;
            let height = rect.bottom - rect.top;
            SetWindowPos(
                window,
                Some(after),
                rect.left,
                rect.top,
                width,
                height,
                SWP_NOACTIVATE | SWP_NOOWNERZORDER | SWP_SHOWWINDOW,
            )?;
            *previous = rect;
        }
        if !show && *visible {
            let _ = ShowWindow(window, SW_HIDE);
        }
        *visible = show;
        Ok(())
    }
}

type Proc = unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT;

unsafe fn register(instance: HINSTANCE, name: PCWSTR, procedure: Proc) -> Result<()> {
    let class = WNDCLASSW {
        hInstance: instance,
        lpszClassName: name,
        lpfnWndProc: Some(procedure),
        // Win32 encodes integer resource IDs in the low word of the name pointer.
        hIcon: unsafe { LoadIconW(Some(instance), PCWSTR(ptr::without_provenance(1)))? },
        hCursor: unsafe { LoadCursorW(None, IDC_ARROW)? },
        ..Default::default()
    };
    if unsafe { RegisterClassW(&class) } == 0
        && windows::core::Error::from_thread().code().0 != 0x80070582_u32 as i32
    {
        return Err(windows::core::Error::from_thread()).context("Registering the capture window");
    }
    Ok(())
}

unsafe fn window_data(window: HWND, message: u32, lparam: LPARAM) -> Option<&'static Shared> {
    unsafe {
        if message == WM_NCCREATE {
            let create = &*(lparam.0 as *const CREATESTRUCTW);
            SetWindowLongPtrW(window, GWLP_USERDATA, create.lpCreateParams as isize);
        }
        (GetWindowLongPtrW(window, GWLP_USERDATA) as *const Shared).as_ref()
    }
}

unsafe extern "system" fn main_proc(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    unsafe {
        let shared = window_data(window, message, lparam);
        if let Some(result) =
            shared.and_then(|s| s.media_notice.message(window, message, wparam, lparam))
        {
            return result;
        }
        match message {
            WM_DISPLAYCHANGE | WM_SETTINGCHANGE => {
                if let Some(shared) = shared {
                    shared.display_dirty.set(true);
                }
            }
            WM_WINDOWPOSCHANGED => {
                if let Some(shared) = shared {
                    let monitor = MonitorFromWindow(window, MONITOR_DEFAULTTONEAREST);
                    if shared.monitor.replace(monitor) != monitor {
                        shared.display_dirty.set(true);
                    }
                }
                // DefWindowProc still delivers WM_SIZE and WM_MOVE to the viewer.
            }
            WATCH_READING => {
                if let Some(shared) = shared {
                    shared
                        .watch_until
                        .set(Some(Instant::now() + Duration::from_secs(4)));
                }
                return LRESULT(0);
            }
            WM_TIMER if wparam.0 == NOTICE as usize => {
                let _ = KillTimer(Some(window), NOTICE as usize);
                if let Ok(h) = GetDlgItem(Some(window), NOTICE) {
                    let _ = ShowWindow(h, SW_HIDE);
                }
                let _ = SetWindowTextW(window, w!("VIce Capture"));
                return LRESULT(0);
            }
            WM_CTLCOLORSTATIC if GetDlgCtrlID(HWND(lparam.0 as *mut c_void)) == NOTICE => {
                let dc = HDC(wparam.0 as *mut c_void);
                SetTextColor(dc, BLUE);
                SetBkColor(dc, BLACK);
                SetDCBrushColor(dc, BLACK);
                return LRESULT(GetStockObject(DC_BRUSH).0 as isize);
            }
            WM_CLOSE => {
                if let Some(shared) = shared {
                    let mut p = WINDOWPLACEMENT {
                        length: size_of::<WINDOWPLACEMENT>() as u32,
                        ..Default::default()
                    };
                    if GetWindowPlacement(window, &mut p).is_ok() {
                        shared.closing_placement.set(Some(p));
                    }
                }
            }
            WM_DESTROY => {
                PostQuitMessage(0);
                return LRESULT(0);
            }
            WM_ERASEBKGND => return LRESULT(1),
            WM_PAINT => {
                let mut paint = PAINTSTRUCT::default();
                let surface = BeginPaint(window, &mut paint);
                let brush = CreateSolidBrush(BLACK);
                FillRect(surface, &paint.rcPaint, brush);
                let _ = DeleteObject(brush.into());
                let _ = EndPaint(window, &paint);
                if let Some(shared) = shared {
                    shared.commands.borrow_mut().push(Command::Redraw);
                }
                return LRESULT(0);
            }
            WM_KEYUP if matches!(wparam.0, 0x43 | 0x75) => {
                if let Some(shared) = shared {
                    shared.commands.borrow_mut().push(if wparam.0 == 0x43 {
                        Command::Compare(false)
                    } else {
                        Command::HudPeek(false)
                    });
                }
                return LRESULT(0);
            }
            WM_KILLFOCUS | WM_ACTIVATEAPP if message == WM_KILLFOCUS || wparam.0 == 0 => {
                if let Some(shared) = shared {
                    shared.commands.borrow_mut().push(Command::Compare(false));
                    shared.commands.borrow_mut().push(Command::HudPeek(false));
                }
            }
            WM_GETMINMAXINFO => {
                let limits = &mut *(lparam.0 as *mut MINMAXINFO);
                let dpi = GetDpiForWindow(window).max(96) as i32;
                limits.ptMinTrackSize.x = 660 * dpi / 96;
                limits.ptMinTrackSize.y = 380 * dpi / 96;
                return LRESULT(0);
            }
            WM_KEYDOWN | WM_SYSKEYDOWN => {
                if let Some(shared) = shared {
                    let repeated = lparam.0 & (1 << 30) != 0;
                    let command = match (wparam.0, repeated) {
                        (0x7A | 0x0D, false) => Some(Command::Fullscreen),
                        (0x1B, false) => Some(Command::Escape),
                        (0x47, false) => Some(Command::FrameGen),
                        (0x49, false) => Some(Command::Setup),
                        (0x52, false) => Some(Command::Rtx),
                        (0x43, false) => Some(Command::Compare(true)),
                        (0x50, false) => Some(Command::Profiles),
                        (k @ 0x31..=0x39, false) => Some(Command::UseProfile(k - 0x31)),
                        (0x79, false) => Some(Command::Settings),
                        (0x4D, false) => Some(Command::Mute),
                        (0x4F, false) => Some(Command::Stats),
                        (0x73, false) if message == WM_KEYDOWN => Some(Command::QuickClip),
                        (0x78, false) => Some(Command::Rewind),
                        (0x74, false) => Some(Command::Screenshot),
                        (0x76, false) => Some(Command::Protection),
                        (0x77, false) => Some(Command::BookmarkHitch),
                        (0x75, false) => Some(Command::HudPeek(true)),
                        (0x48, false) => Some(Command::Controls),
                        (0x53, false) => Some(Command::Scale),
                        (0x26, _) => Some(Command::ChangeVolume(1)),
                        (0x28, _) => Some(Command::ChangeVolume(-1)),
                        _ => None,
                    };
                    if let Some(command) = command {
                        shared.commands.borrow_mut().push(command);
                        return LRESULT(0);
                    }
                }
            }
            WM_RBUTTONUP => {
                if let Some(shared) = shared {
                    shared.commands.borrow_mut().push(Command::Settings);
                }
                return LRESULT(0);
            }
            WM_DPICHANGED => {
                if let Some(shared) = shared {
                    shared.display_dirty.set(true);
                }
                let rect = &*(lparam.0 as *const RECT);
                let _ = SetWindowPos(
                    window,
                    None,
                    rect.left,
                    rect.top,
                    rect.right - rect.left,
                    rect.bottom - rect.top,
                    SWP_NOACTIVATE | SWP_NOZORDER,
                );
                return LRESULT(0);
            }
            _ => {}
        }
        DefWindowProcW(window, message, wparam, lparam)
    }
}

// The clip window also crops the SDK-owned XeSS presentation child.
fn picture_rect(area: RECT, source: Option<(u32, u32)>, fill: bool) -> RECT {
    let w = (area.right - area.left).max(1);
    let h = (area.bottom - area.top).max(1);
    let (mut width, mut height) = (w, h);
    if let Some((sw, sh)) = source.filter(|&(sw, sh)| fill && sw > 0 && sh > 0) {
        let ceil = |n: i64, d: u32| (n + i64::from(d) - 1) / i64::from(d);
        let scaled_w = ceil(i64::from(h) * i64::from(sw), sh).max(i64::from(w));
        let scaled_h = ceil(i64::from(w) * i64::from(sh), sw).max(i64::from(h));
        // Keep the presentation surface within the D3D11 texture dimension limit.
        if scaled_w <= 16384 && scaled_h <= 16384 {
            (width, height) = (scaled_w as i32, scaled_h as i32);
        }
    }
    let (left, top) = ((w - width) / 2, (h - height) / 2);
    RECT {
        left,
        top,
        right: left + width,
        bottom: top + height,
    }
}

unsafe extern "system" fn video_proc(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    unsafe {
        let shared = window_data(window, message, lparam);
        let point = [lparam.0 as i16 as i32, (lparam.0 >> 16) as i16 as i32];
        match message {
            WM_LBUTTONDOWN
                if windows::Win32::UI::Input::KeyboardAndMouse::GetKeyState(0x12) < 0 =>
            {
                if let Some(s) = shared {
                    s.map_start.set(Some((
                        point,
                        windows::Win32::UI::Input::KeyboardAndMouse::GetKeyState(0x11) < 0,
                    )));
                    SetCapture(window);
                }
                return LRESULT(0);
            }
            WM_MOUSEMOVE => {
                if let Some(s) = shared
                    && let Some((a, _)) = s.map_start.get()
                {
                    let mut guides = s.guides.get();
                    let l = a[0].min(point[0]);
                    let t = a[1].min(point[1]);
                    let w = a[0].abs_diff(point[0]) as i32;
                    let h = a[1].abs_diff(point[1]) as i32;
                    for (handle, (x, y, width, height)) in guides.iter_mut().zip([
                        (l, t, w, 2),
                        (l, t + h, w, 2),
                        (l, t, 2, h),
                        (l + w, t, 2, h),
                    ]) {
                        if handle.is_invalid() {
                            *handle = CreateWindowExW(
                                WS_EX_TRANSPARENT,
                                w!("STATIC"),
                                w!(""),
                                WS_CHILD | WINDOW_STYLE(6),
                                0,
                                0,
                                1,
                                1,
                                Some(window),
                                None,
                                None,
                                None,
                            )
                            .unwrap_or_default();
                        }
                        if !handle.is_invalid() {
                            let _ = SetWindowPos(
                                *handle,
                                Some(HWND_TOP),
                                x,
                                y,
                                width.max(1),
                                height.max(1),
                                SWP_SHOWWINDOW | SWP_NOACTIVATE,
                            );
                        }
                    }
                    s.guides.set(guides);
                    return LRESULT(0);
                }
            }
            WM_LBUTTONUP => {
                if let Some(s) = shared
                    && let Some((a, subtitles)) = s.map_start.take()
                {
                    let _ = ReleaseCapture();
                    let mut r = RECT::default();
                    let _ = GetClientRect(window, &mut r);
                    s.commands.borrow_mut().push(Command::LearnMap(
                        [
                            a[0].min(point[0]),
                            a[1].min(point[1]),
                            a[0].max(point[0]),
                            a[1].max(point[1]),
                        ],
                        [r.right, r.bottom],
                        subtitles,
                    ));
                }
                return LRESULT(0);
            }
            WM_CAPTURECHANGED | WM_CANCELMODE => {
                if let Some(s) = shared {
                    s.map_start.set(None);
                    for h in s.guides.take() {
                        if !h.is_invalid() {
                            let _ = DestroyWindow(h);
                        }
                    }
                }
            }
            WM_ERASEBKGND => return LRESULT(1),
            WM_PAINT => {
                let mut paint = PAINTSTRUCT::default();
                BeginPaint(window, &mut paint);
                let _ = EndPaint(window, &paint);
                if let Some(shared) = shared {
                    shared.commands.borrow_mut().push(Command::Redraw);
                }
                return LRESULT(0);
            }
            WM_RBUTTONUP => {
                if let Some(shared) = shared {
                    shared.commands.borrow_mut().push(Command::Settings);
                }
                return LRESULT(0);
            }
            _ => {}
        }
        DefWindowProcW(window, message, wparam, lparam)
    }
}

fn edit_volume(bar: HWND, shared: &Shared) -> Result<()> {
    use windows::Win32::UI::Controls::{EM_SETLIMITTEXT, EM_SETSEL};
    unsafe {
        let edit = match GetDlgItem(Some(bar), VOLUME_EDIT) {
            Ok(h) => h,
            Err(_) => CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("EDIT"),
                w!(""),
                WS_CHILD
                    | WS_BORDER
                    | WINDOW_STYLE((ES_CENTER | ES_NUMBER | ES_AUTOHSCROLL) as u32),
                0,
                0,
                0,
                0,
                Some(bar),
                Some(HMENU(VOLUME_EDIT as usize as *mut _)),
                None,
                None,
            )?,
        };
        let mut r = RECT::default();
        GetClientRect(bar, &mut r)?;
        // Widen the editor over the end of the track while typing.
        let x = 262 * r.right / BAR_WIDTH;
        SetWindowPos(
            edit,
            Some(HWND_TOP),
            x,
            15 * r.bottom / shared.view.borrow().bar_height(),
            304 * r.right / BAR_WIDTH - x,
            28 * r.bottom / shared.view.borrow().bar_height(),
            SWP_SHOWWINDOW | SWP_NOACTIVATE,
        )?;
        SendMessageW(
            edit,
            WM_SETFONT,
            Some(WPARAM(GetStockObject(DEFAULT_GUI_FONT).0 as usize)),
            Some(LPARAM(1)),
        );
        SendMessageW(edit, EM_SETLIMITTEXT, Some(WPARAM(3)), None);
        panel::set_text(edit, &shared.view.borrow().volume.to_string());
        shared.volume_edit.set(Some(edit));
        let _ = SetFocus(Some(edit));
        SendMessageW(edit, EM_SETSEL, Some(WPARAM(0)), Some(LPARAM(-1)));
    }
    Ok(())
}

fn finish_volume(shared: &Shared, commit: bool) {
    if let Some(edit) = shared.volume_edit.take() {
        if commit && let Ok(value) = panel::caption(edit).trim().parse::<u32>() {
            shared
                .commands
                .borrow_mut()
                .push(Command::Volume(value.min(100)));
        }
        unsafe {
            let _ = ShowWindow(edit, SW_HIDE);
        }
    }
}

unsafe extern "system" fn toolbar_proc(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    unsafe {
        if let Some(shared) = window_data(window, message, lparam) {
            match message {
                WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
                WM_COMMAND
                    if wparam.0 as u16 == VOLUME_EDIT as u16
                        && (wparam.0 >> 16) as u32 == EN_KILLFOCUS =>
                {
                    finish_volume(shared, true);
                    return LRESULT(0);
                }
                WM_CTLCOLOREDIT => {
                    let dc = HDC(wparam.0 as *mut _);
                    SetTextColor(dc, BLUE);
                    SetBkColor(dc, BUTTON);
                    SetDCBrushColor(dc, BUTTON);
                    return LRESULT(GetStockObject(DC_BRUSH).0 as isize);
                }
                WM_ERASEBKGND => return LRESULT(1),
                WM_PAINT => {
                    paint_window(window, |canvas| draw_toolbar(canvas, &shared.view.borrow()));
                    return LRESULT(0);
                }
                WM_RBUTTONUP => {
                    let mut rect = RECT::default();
                    let _ = GetClientRect(window, &mut rect);
                    let x = (lparam.0 as i16) as i32 * BAR_WIDTH / rect.right.max(1);
                    let y = (lparam.0 >> 16) as i16 as i32 * shared.view.borrow().bar_height()
                        / rect.bottom.max(1);
                    if y >= 54 {
                        return LRESULT(0);
                    }
                    if let Some(kind) = match x {
                        148..=304 => Some(Quick::Volume),
                        308..=363 => Some(Quick::Rtx),
                        368..=439 => Some(Quick::Neural),
                        444..=512 => Some(Quick::FrameGen),
                        516..=591 => Some(Quick::Filter),
                        _ => None,
                    } {
                        shared.commands.borrow_mut().push(Command::Adjust(kind));
                    }
                    return LRESULT(0);
                }
                WM_LBUTTONDOWN | WM_LBUTTONUP | WM_MOUSEMOVE => {
                    let mut rect = RECT::default();
                    let _ = GetClientRect(window, &mut rect);
                    let x = ((lparam.0 & 0xffff) as i16) as i32 * BAR_WIDTH / rect.right.max(1);
                    let drag = shared.dragging.get();
                    if message == WM_LBUTTONDOWN && shared.volume_edit.get().is_some() {
                        finish_volume(shared, true);
                    }
                    let y = (lparam.0 >> 16) as i16 as i32 * shared.view.borrow().bar_height()
                        / rect.bottom.max(1);
                    if y >= 54 && !drag {
                        if message == WM_LBUTTONUP {
                            let action =
                                if y < BAR_HEIGHT && (REFRESH_LEFT..REFRESH_RIGHT).contains(&x) {
                                    Command::ResyncCapture
                                } else if y < BAR_HEIGHT && (PAUSE_LEFT..PAUSE_RIGHT).contains(&x) {
                                    Command::PauseEffects
                                } else {
                                    Command::Setup
                                };
                            shared.commands.borrow_mut().push(action);
                        }
                        return LRESULT(0);
                    }
                    if message == WM_LBUTTONDOWN && (190..=277).contains(&x) {
                        shared.dragging.set(true);
                        SetCapture(window);
                    } else if message == WM_LBUTTONUP && drag {
                        shared.dragging.set(false);
                        let _ = ReleaseCapture();
                    }
                    let command = if shared.dragging.get() || drag {
                        Some(Command::Volume(((x - 195) * 100 / 79).clamp(0, 100) as u32))
                    } else if message == WM_LBUTTONUP {
                        match x {
                            148..=186 => Some(Command::Mute),
                            278..=304 => {
                                let _ = edit_volume(window, shared);
                                None
                            }
                            308..=363 => Some(Command::Rtx),
                            368..=439 => Some(Command::Neural),
                            444..=512 => Some(Command::FrameGen),
                            516..=591 => Some(Command::Adjust(Quick::Filter)),
                            595..=642 => Some(Command::Fullscreen),
                            646..=718 => Some(Command::Settings),
                            722..=794 => Some(Command::Profiles),
                            _ => None,
                        }
                    } else {
                        None
                    };
                    if let Some(command) = command {
                        shared.commands.borrow_mut().push(command);
                    }
                    return LRESULT(0);
                }
                WM_CAPTURECHANGED => {
                    shared.dragging.set(false);
                }
                _ => {}
            }
        }
        DefWindowProcW(window, message, wparam, lparam)
    }
}

struct Canvas {
    surface: HDC,
    width: i32,
    height: i32,
    base_width: i32,
    base_height: i32,
}

unsafe fn paint_window(window: HWND, paint: impl FnOnce(&Canvas)) {
    unsafe {
        let mut state = PAINTSTRUCT::default();
        let target = BeginPaint(window, &mut state);
        let mut rect = RECT::default();
        let _ = GetClientRect(window, &mut rect);
        let buffer = CreateCompatibleDC(Some(target));
        let bitmap = CreateCompatibleBitmap(target, rect.right.max(1), rect.bottom.max(1));
        let previous = SelectObject(buffer, bitmap.into());
        let canvas = Canvas {
            surface: buffer,
            width: rect.right,
            height: rect.bottom,
            base_width: BAR_WIDTH,
            base_height: 58,
        };
        paint(&canvas);
        let _ = BitBlt(
            target,
            0,
            0,
            rect.right,
            rect.bottom,
            Some(buffer),
            0,
            0,
            SRCCOPY,
        );
        SelectObject(buffer, previous);
        let _ = DeleteObject(bitmap.into());
        let _ = DeleteDC(buffer);
        let _ = EndPaint(window, &state);
    }
}

const fn rgb(r: u32, g: u32, b: u32) -> COLORREF {
    COLORREF(r | (g << 8) | (b << 16))
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

impl Canvas {
    fn rect(&self, left: i32, top: i32, right: i32, bottom: i32) -> RECT {
        RECT {
            left: left * self.width / self.base_width,
            top: top * self.height / self.base_height,
            right: right * self.width / self.base_width,
            bottom: bottom * self.height / self.base_height,
        }
    }

    fn round(&self, rect: RECT, radius: i32, fill: COLORREF, border: COLORREF) {
        let scale = self.height as f32 / self.base_height as f32;
        chrome::button(
            self.surface,
            rect,
            radius as f32 * 0.5 * scale,
            border,
            fill,
            scale.round().max(1.) as i32,
        );
    }

    fn text(&self, rect: RECT, text: &str, color: COLORREF, size: i32, weight: i32, center: bool) {
        unsafe {
            let font = CreateFontW(
                -(size * self.height / self.base_height).max(9),
                0,
                0,
                0,
                weight,
                0,
                0,
                0,
                DEFAULT_CHARSET,
                OUT_DEFAULT_PRECIS,
                CLIP_DEFAULT_PRECIS,
                ANTIALIASED_QUALITY,
                0,
                w!("Segoe UI"),
            );
            let old = SelectObject(self.surface, font.into());
            chrome::text(self.surface, rect, text, color, center);
            SelectObject(self.surface, old);
            let _ = DeleteObject(font.into());
        }
    }
}

fn draw_toolbar(surface: &Canvas, view: &View) {
    let canvas = &Canvas {
        base_height: view.bar_height(),
        ..*surface
    };
    chrome::fill(
        canvas.surface,
        canvas.rect(0, 0, BAR_WIDTH, canvas.base_height),
        STROKE,
    );
    chrome::fill(
        canvas.surface,
        chrome::inset(canvas.rect(0, 0, BAR_WIDTH, canvas.base_height), 1),
        BLACK,
    );
    chrome::fill(
        canvas.surface,
        canvas.rect(12, 53, BAR_WIDTH - 12, 54),
        STROKE,
    );
    let refresh = canvas.rect(REFRESH_LEFT, 56, REFRESH_RIGHT, BAR_HEIGHT - 3);
    canvas.round(refresh, 8, BUTTON, STROKE);
    canvas.text(refresh, "Refresh card", BLUE, 12, 650, true);
    let pause = canvas.rect(PAUSE_LEFT, 56, PAUSE_RIGHT, BAR_HEIGHT - 3);
    let (label, fill, text) = if view.effects_paused {
        ("Resume effects", PINK, BLACK)
    } else {
        ("Pause effects", BUTTON, BLUE)
    };
    canvas.round(
        pause,
        8,
        fill,
        if view.effects_paused { PINK } else { STROKE },
    );
    canvas.text(pause, label, text, 12, 650, true);
    canvas.text(
        canvas.rect(PAUSE_RIGHT + 10, 54, BAR_WIDTH - 78, BAR_HEIGHT - 2),
        &view.setup.headline,
        WHITE,
        13,
        600,
        false,
    );
    canvas.text(
        canvas.rect(BAR_WIDTH - 75, 54, BAR_WIDTH - 8, BAR_HEIGHT - 2),
        if view.setup_open {
            "Less  ▴"
        } else {
            "Setup  ▾"
        },
        BLUE,
        12,
        650,
        true,
    );
    if view.setup_open {
        for (i, (name, value)) in crate::setup::LABELS
            .iter()
            .zip(&view.setup.lines)
            .enumerate()
        {
            let y = BAR_HEIGHT - 2 + i as i32 * SETUP_ROW;
            canvas.text(
                canvas.rect(12, y, 85, y + SETUP_ROW),
                name,
                BLUE,
                12,
                650,
                false,
            );
            canvas.text(
                canvas.rect(88, y, BAR_WIDTH - 12, y + SETUP_ROW),
                value,
                MUTED,
                12,
                500,
                false,
            );
        }
    }
    let signal = if view.warning { PINK } else { BLUE };
    canvas.round(canvas.rect(12, 16, 15, 43), 3, signal, signal);
    canvas.text(
        canvas.rect(22, 7, 146, 31),
        &view.source,
        WHITE,
        14,
        650,
        false,
    );
    canvas.text(
        canvas.rect(22, 29, 146, 50),
        if view.comparing {
            view.compare_side.label()
        } else {
            &view.signal
        },
        if view.comparing {
            BLUE
        } else if view.warning {
            PINK
        } else {
            MUTED
        },
        12,
        500,
        false,
    );
    let framegen = view.target.fps().map_or_else(
        || format!("{}× FG", view.fg_multiplier),
        |fps| format!("{fps} FPS"),
    );

    let buttons = [
        (
            148,
            186,
            if view.muted { "Off" } else { "Vol" },
            view.muted,
            true,
        ),
        (308, 363, "RTX", view.rtx != EffectState::Off, true),
        (368, 439, "DLSS 5", view.neural != EffectState::Off, true),
        (444, 512, &framegen, view.framegen, true),
        (
            516,
            591,
            if view.xess_presentation {
                "XeSS"
            } else {
                view.scale.label()
            },
            false,
            true,
        ),
        (
            595,
            642,
            if view.fullscreen { "Exit" } else { "Full" },
            false,
            true,
        ),
        (646, 718, "Settings", false, false),
        (722, 794, view.profile.as_str(), false, false),
    ];
    for (left, right, label, active, accent) in buttons {
        let rect = canvas.rect(left, 12, right, 46);
        canvas.round(
            rect,
            13,
            if active { PINK } else { BUTTON },
            if active { PINK } else { STROKE },
        );
        let state = match left {
            308 => view.rtx,
            368 => view.neural,
            _ => EffectState::Off,
        };
        if let EffectState::Selected(reason) = state {
            canvas.text(
                canvas.rect(left, 12, right, 31),
                label,
                BLACK,
                12,
                650,
                true,
            );
            canvas.text(
                canvas.rect(left, 29, right, 45),
                reason,
                BLACK,
                10,
                500,
                true,
            );
            continue;
        }
        canvas.text(
            rect,
            label,
            if active {
                BLACK
            } else if accent {
                BLUE
            } else {
                WHITE
            },
            12,
            650,
            true,
        );
    }
    canvas.round(canvas.rect(195, 27, 274, 31), 4, STROKE, STROKE);
    let knob = 195 + view.volume as i32 * 79 / 100;
    canvas.round(canvas.rect(195, 27, knob.max(196), 31), 4, BLUE, BLUE);
    canvas.round(canvas.rect(knob - 5, 24, knob + 5, 34), 9, BLUE, BLUE);
    canvas.round(canvas.rect(278, 16, 304, 42), 6, STROKE, BUTTON);
    canvas.text(
        canvas.rect(278, 16, 304, 42),
        &format!("{}", view.volume),
        BLUE,
        12,
        500,
        true,
    );
}

const PLOT_HEIGHT: i32 = 48;

fn draw_pacing(canvas: &Canvas, left: i32, top: i32, width: i32, plot: &crate::timing::PacePlot) {
    let bottom = top + PLOT_HEIGHT - 4;
    canvas.text(
        canvas.rect(left, top, left + width, top + 15),
        "App frame time · 0–50 ms",
        MUTED,
        11,
        500,
        false,
    );
    chrome::fill(
        canvas.surface,
        canvas.rect(left, bottom - 27, left + width, bottom),
        BUTTON,
    );
    let bins = plot.len() as i32;
    for (i, sample) in plot.iter().enumerate() {
        let x = left + i as i32 * width / bins;
        let right = left + (i as i32 + 1) * width / bins;
        let height = (i32::from(sample.interval_ms.min(50)) * 27 + 49) / 50;
        if height > 0 {
            let color = if sample.generated { PINK } else { BLUE };
            chrome::fill(
                canvas.surface,
                canvas.rect(x, bottom - height, right, bottom),
                color,
            );
        }
        if sample.missed {
            chrome::fill(
                canvas.surface,
                canvas.rect(x, bottom - 27, right, bottom - 24),
                WHITE,
            );
        }
    }
}

fn draw_hud(canvas: &Canvas, view: &View) {
    let canvas = Canvas {
        base_width: HUD_WIDTH,
        base_height: view.hud_height(),
        ..*canvas
    };
    let outer = canvas.rect(0, 0, HUD_WIDTH, canvas.base_height);
    chrome::fill(canvas.surface, outer, STROKE);
    chrome::fill(canvas.surface, chrome::inset(outer, 1), BLACK);
    if view.compact_hud && !view.hud_peek {
        canvas.text(
            canvas.rect(12, 2, HUD_WIDTH - 12, 32),
            &view.compact_reading,
            PINK,
            15,
            600,
            false,
        );
        return;
    }
    let mut details_top = 7;
    if let Some(rates) = view.rates {
        let destination = if !view.framegen {
            "Frame gen off".to_owned()
        } else if let Some(fps) = view.target.fps() {
            format!("Target {fps} FPS")
        } else {
            format!("Fixed {}×", view.fg_multiplier)
        };
        for (left, label, rate, detail, color) in [
            (14, "INPUT", rates.input, rates.game_label(), BLUE),
            (170, "OUTPUT", rates.output, destination, PINK),
        ] {
            let right = left + 144;
            canvas.text(
                canvas.rect(left, 6, right, 22),
                label,
                color,
                11,
                700,
                false,
            );
            canvas.text(
                canvas.rect(left, 21, right, 48),
                &format!("{rate:.1} FPS"),
                color,
                21,
                700,
                false,
            );
            canvas.text(
                canvas.rect(left, 48, right, 65),
                &detail,
                MUTED,
                12,
                500,
                false,
            );
        }
        chrome::fill(
            canvas.surface,
            canvas.rect(14, 70, HUD_WIDTH - 14, 71),
            STROKE,
        );
        details_top += HUD_HEADER;
    }
    if let Some(plot) = &view.pacing_plot {
        draw_pacing(&canvas, 14, details_top, HUD_WIDTH - 28, plot);
        details_top += PLOT_HEIGHT;
    }
    for (row, text) in view.stats.iter().enumerate() {
        let top = details_top + row as i32 * 21;
        canvas.text(
            canvas.rect(14, top, HUD_WIDTH - 9, top + 21),
            text,
            MUTED,
            12,
            600,
            false,
        );
    }
    let bottom = canvas.base_height;
    for n in 0..3 {
        for i in 0..=n {
            let x = HUD_WIDTH - 5 - 4 * i;
            let y = bottom - 5 - 4 * (n - i);
            chrome::fill(canvas.surface, canvas.rect(x, y, x + 2, y + 2), MUTED);
        }
    }
}

#[cfg(test)]
mod framing_tests {
    use super::*;

    #[test]
    fn display_queries_only_repeat_after_the_monitor_or_its_settings_change() -> Result<()> {
        let ui = Ui::create(&Settings::default(), None)?;
        // A normally positioned window receives WM_WINDOWPOSCHANGED during creation.
        // Hidden test windows can initially have no cached monitor.
        unsafe {
            let monitor = MonitorFromWindow(ui.window, MONITOR_DEFAULTTONEAREST);
            ui.shared.monitor.set(monitor);
        }
        assert!(ui.display_changed());
        assert!(!ui.display_changed());
        unsafe {
            SetWindowPos(
                ui.window,
                None,
                1,
                1,
                680,
                400,
                SWP_NOACTIVATE | SWP_NOZORDER,
            )?;
        }
        let monitor = unsafe { MonitorFromWindow(ui.window, MONITOR_DEFAULTTONEAREST) };
        assert_eq!(ui.shared.monitor.get(), monitor);
        let _ = ui.display_changed();
        unsafe {
            SetWindowPos(
                ui.window,
                None,
                2,
                2,
                680,
                400,
                SWP_NOACTIVATE | SWP_NOZORDER,
            )?;
        }
        assert!(!ui.display_changed());
        unsafe {
            SendMessageW(ui.window, WM_DISPLAYCHANGE, None, None);
        }
        assert!(ui.display_changed());
        assert!(!ui.display_changed());
        Ok(())
    }

    #[test]
    fn gameplay_monitor_reads_a_fresh_sample_with_the_hud_closed() -> Result<()> {
        let settings = Settings {
            stats: false,
            ..Settings::default()
        };
        let ui = Ui::create(&settings, None)?;
        assert!(!ui.observing());
        unsafe {
            SendMessageW(ui.window, WATCH_READING, None, None);
        }
        assert!(ui.observing());
        let rates = crate::timing::FrameRates {
            input: 60.,
            game: Some(30.),
            output: 90.,
            generated: 60.,
            skipped: 0.,
            replaced_unique: Some(2.),
            p95_ms: Some(12.5),
        };
        ui.publish_reading(rates, "1440p60 SDR", "VFG High", Default::default(), 120);
        let mut buf = [0u16; 2048];
        let len = unsafe { GetWindowTextW(GetDlgItem(Some(ui.window), READING_ID)?, &mut buf) };
        let json: serde_json::Value =
            serde_json::from_str(&String::from_utf16(&buf[..len as usize])?)?;
        assert_eq!(json["game"], 30.);
        assert_eq!(json["output"], 90.);
        assert_eq!(json["p95_ms"], 12.5);
        assert_eq!(json["replaced_unique"], 2.);
        assert_eq!(json["motion"], "VFG High");
        assert_eq!(json["sample"], 1);
        assert!(json["display_limit_hz"].is_null());
        assert!(json["working_set_bytes"].as_u64().is_some_and(|n| n > 0));
        assert!(!ui.hud_visible);
        ui.shared.watch_until.set(Some(Instant::now()));
        assert!(!ui.observing());
        ui.clear_reading();
        assert_eq!(unsafe { GetWindowTextW(ui.reading, &mut buf) }, 0);
        Ok(())
    }

    #[test]
    fn closing_a_hidden_window_retains_its_normal_placement() -> Result<()> {
        let mut ui = Ui::create(&Settings::default(), None)?;
        unsafe {
            SetWindowPos(
                ui.window,
                None,
                80,
                90,
                920,
                550,
                SWP_NOACTIVATE | SWP_NOZORDER,
            )?;
            SendMessageW(ui.window, WM_CLOSE, None, None);
        }
        let saved = ui.closed_window_placement().unwrap();
        assert_eq!(saved.bounds[2] - saved.bounds[0], 920);
        assert_eq!(saved.bounds[3] - saved.bounds[1], 550);
        assert!(!saved.maximized);
        // Fullscreen keeps the native placement recorded on entry.
        ui.placement = Some(WINDOWPLACEMENT {
            showCmd: SW_SHOWMAXIMIZED.0 as u32,
            rcNormalPosition: RECT {
                left: 12,
                top: 35,
                right: 952,
                bottom: 600,
            },
            ..Default::default()
        });
        let saved = ui.closed_window_placement().unwrap();
        assert!(saved.maximized);
        assert_eq!(saved.bounds, [12, 35, 952, 600]);
        Ok(())
    }

    #[test]
    fn live_setup_is_readable_and_opens_from_both_bars() -> Result<()> {
        let settings = Settings::default();
        let mut ui = Ui::create(&settings, None)?;
        let setup = crate::setup::Summary {
            headline: "1440p60 SDR → RTX Video HDR  ·  DLSS 5  ·  3× FG".into(),
            lines: std::array::from_fn(|i| format!("Value {i}")),
        };
        let accessible = setup.accessible_text();
        ui.set_setup(setup);
        for bar in [ui.dock, ui.toolbar] {
            assert_eq!(panel::caption(bar), accessible);
            unsafe {
                SetWindowPos(
                    bar,
                    None,
                    0,
                    0,
                    BAR_WIDTH,
                    BAR_HEIGHT,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                )?;
                SendMessageW(bar, WM_LBUTTONUP, None, Some(LPARAM((65 << 16) | 330)));
            }
            let actions = ui.commands();
            assert!(actions.iter().any(|a| matches!(a, Command::Setup)));
            assert!(!actions.iter().any(|a| matches!(a, Command::Rtx)));
            unsafe {
                SendMessageW(bar, WM_LBUTTONUP, None, Some(LPARAM((65 << 16) | 60)));
            }
            assert!(matches!(ui.commands().as_slice(), [Command::ResyncCapture]));
            ui.toggle_setup();
            assert!(ui.current_view().bar_height() > BAR_HEIGHT);
            ui.toggle_setup();
            assert_eq!(ui.current_view().bar_height(), BAR_HEIGHT);
        }
        Ok(())
    }

    #[test]
    fn toolbar_volume_accepts_typed_levels_and_cancellation() -> Result<()> {
        let settings = Settings::default();
        let mut ui = Ui::create(&settings, None)?;
        ui.update_popups(&settings, false)?;
        for (bar, value, commit, expected) in [
            (ui.dock, "0", true, Some(0)),
            (ui.toolbar, "47", true, Some(47)),
            (ui.dock, "100", true, Some(100)),
            (ui.dock, "200", true, Some(100)),
            (ui.dock, "", true, None),
            (ui.toolbar, "80", false, None),
        ] {
            edit_volume(bar, &ui.shared)?;
            let edit = ui.shared.volume_edit.get().unwrap();
            panel::set_text(edit, value);
            finish_volume(&ui.shared, commit);
            assert_eq!(
                ui.commands()
                    .iter()
                    .find_map(|c| if let Command::Volume(v) = c {
                        Some(*v)
                    } else {
                        None
                    }),
                expected
            );
            assert!(ui.shared.volume_edit.get().is_none());
        }
        Ok(())
    }

    #[test]
    fn window_defaults_to_inset_fit_and_can_switch_to_fill_and_back() -> Result<()> {
        let mut settings = Settings {
            window_width: 1280,
            window_height: 630,
            ..Default::default()
        };
        let mut ui = Ui::create(&settings, None)?;
        ui.source_size = Some((1920, 1080));
        let screen_rect = |window| -> Result<RECT> {
            let mut r = RECT::default();
            unsafe { GetWindowRect(window, &mut r)? };
            Ok(r)
        };
        assert!(!settings.window_fill);
        for fill in [settings.window_fill, true, false] {
            settings.window_fill = fill;
            ui.update_popups(&settings, false)?;
            assert!(!unsafe { IsWindowVisible(ui.window) }.as_bool());
            let clip = screen_rect(ui.video_clip)?;
            let image = screen_rect(ui.video_window)?;
            let footer = screen_rect(ui.footer)?;
            let mut origin = POINT::default();
            let mut client = RECT::default();
            unsafe {
                let _ = ClientToScreen(ui.window, &mut origin);
                GetClientRect(ui.window, &mut client)?;
            }
            let inset = if fill {
                0
            } else {
                18 * unsafe { GetDpiForWindow(ui.window) }.max(96) as i32 / 96
            };
            assert_eq!(
                (clip.left, clip.top, clip.right, clip.bottom),
                (
                    origin.x + inset,
                    origin.y + inset,
                    origin.x + client.right - inset,
                    footer.top - inset
                )
            );
            if fill {
                assert!(image.top < clip.top && image.bottom > clip.bottom);
            } else {
                assert_eq!(clip, image);
            }
        }
        Ok(())
    }

    #[test]
    fn fill_crops_symmetrically_while_fit_leaves_the_renderer_its_full_box() {
        let area = RECT {
            left: 0,
            top: 0,
            right: 2200,
            bottom: 1000,
        };
        let fill = picture_rect(area, Some((1920, 1080)), true);
        assert_eq!(
            (fill.left, fill.right, fill.top, fill.bottom),
            (0, 2200, -119, 1119)
        );
        assert_eq!(picture_rect(area, Some((1920, 1080)), false), area);
        let narrow = RECT { right: 800, ..area };
        let rect = picture_rect(narrow, Some((1920, 1080)), true);
        assert_eq!(
            (rect.left, rect.right, rect.top, rect.bottom),
            (-489, 1289, 0, 1000)
        );
        assert_eq!(picture_rect(area, None, true), area);
        assert_eq!(picture_rect(area, Some((16, 4320)), true), area);
    }
}
