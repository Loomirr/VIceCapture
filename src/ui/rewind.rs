use super::*;
#[path = "rewind_preview.rs"]
mod preview;
use crate::replay::{ExportProgress, SlowMotion, SlowSpeed, Snapshot, output_dir};
use preview::Preview;
use std::sync::{Arc, atomic::Ordering};
use std::thread::JoinHandle;
use windows::Win32::UI::Controls::{TBM_SETPOS, TBM_SETRANGE, TRACKBAR_CLASSW};
use windows::Win32::UI::WindowsAndMessaging::{WM_COMMAND, WM_HSCROLL};
use windows::Win32::UI::{
    Controls::{DRAWITEMSTRUCT, SetWindowTheme, TBS_NOTICKS},
    Input::KeyboardAndMouse::GetFocus,
    Shell::{DefSubclassProc, SetWindowSubclass},
};

const CLASS: PCWSTR = w!("VIceCapture.Rewind");
pub struct ExportNotice {
    pub message: String,
    pub file: Option<std::path::PathBuf>,
}
#[derive(Default)]
pub struct Review {
    window: Option<HWND>,
    state: Option<Box<State>>,
    slow: Option<Arc<ExportProgress>>,
    exports: Vec<JoinHandle<Result<std::path::PathBuf>>>,
}
struct State {
    media_notice: media_notice::MediaNotice,
    snapshot: Snapshot,
    selected: usize,
    slider: HWND,
    buttons: [HWND; 3],
    save: Option<bool>,
    closed: bool,
    trim: [usize; 2],
    drag: Option<Drag>,
    preview: Preview,
    fonts: panel::Fonts,
    play_request: bool,
    playing: Option<Instant>,
    audio: Option<std::sync::Arc<crate::replay::Sound>>,
    play_button: HWND,
    speed: HWND,
    progress_label: Option<u32>,
}
#[derive(Clone, Copy)]
enum Drag {
    Start,
    End,
    Seek,
}

fn title(window: HWND, text: &str) {
    let txt: Vec<_> = text.encode_utf16().chain([0]).collect();
    unsafe {
        let _ = SetWindowTextW(window, PCWSTR(txt.as_ptr()));
    }
}
impl Review {
    pub fn toggle(&mut self, parent: HWND, snapshot: Result<Snapshot>) -> Result<()> {
        if self.window.is_some() {
            self.close();
            return Ok(());
        }
        let snapshot = snapshot?;
        let selected = snapshot.frames.len() - 1;
        let dpi = unsafe { GetDpiForWindow(parent) }.max(96) as i32;
        let mut state = Box::new(State {
            media_notice: Default::default(),
            snapshot,
            selected,
            slider: HWND::default(),
            buttons: [HWND::default(); 3],
            save: None,
            closed: false,
            trim: [0, selected],
            drag: None,
            preview: Preview::open()?,
            fonts: panel::Fonts::new(dpi),
            play_request: false,
            playing: None,
            audio: None,
            play_button: HWND::default(),
            speed: HWND::default(),
            progress_label: None,
        });
        unsafe {
            use windows::Win32::UI::Controls::{
                ICC_BAR_CLASSES, INITCOMMONCONTROLSEX, InitCommonControlsEx,
            };
            InitCommonControlsEx(&INITCOMMONCONTROLSEX {
                dwSize: size_of::<INITCOMMONCONTROLSEX>() as u32,
                dwICC: ICC_BAR_CLASSES,
            })
            .ok()?;
            let instance = HINSTANCE(GetModuleHandleW(None)?.0);
            let class = WNDCLASSW {
                lpfnWndProc: Some(proc),
                hInstance: instance,
                lpszClassName: CLASS,
                hCursor: LoadCursorW(None, IDC_ARROW)?,
                ..Default::default()
            };
            RegisterClassW(&class);
            let hwnd = CreateWindowExW(
                WS_EX_TOOLWINDOW,
                CLASS,
                w!("VIce Capture · Rewind"),
                WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                900 * dpi / 96,
                660 * dpi / 96,
                Some(parent),
                None,
                Some(instance),
                Some((&mut *state as *mut State).cast()),
            )?;
            for (attr, color) in [(DWMWA_CAPTION_COLOR, BLACK), (DWMWA_TEXT_COLOR, BLUE)] {
                let _ = DwmSetWindowAttribute(
                    hwnd,
                    attr,
                    ptr::from_ref(&color).cast(),
                    size_of::<COLORREF>() as u32,
                );
            }
            self.window = Some(hwnd);
            self.state = Some(state);
            let s = self.state.as_mut().unwrap();
            let result = (|| -> Result<()> {
                let child = |class, txt, id, style: WINDOW_STYLE| -> Result<HWND> {
                    Ok(CreateWindowExW(
                        WINDOW_EX_STYLE(0),
                        class,
                        txt,
                        WS_CHILD | WS_VISIBLE | WS_TABSTOP | style,
                        0,
                        0,
                        1,
                        1,
                        Some(hwnd),
                        Some(HMENU(id as *mut c_void)),
                        Some(instance),
                        None,
                    )?)
                };
                s.speed = child(
                    w!("COMBOBOX"),
                    w!("Export speed"),
                    105,
                    WINDOW_STYLE(CBS_DROPDOWNLIST as u32),
                )?;
                for label in [w!("Export 1×"), w!("Export ½×"), w!("Export ¼×")] {
                    SendMessageW(
                        s.speed,
                        CB_ADDSTRING,
                        None,
                        Some(LPARAM(label.as_ptr() as isize)),
                    );
                }
                SendMessageW(s.speed, CB_SETCURSEL, Some(WPARAM(0)), None);
                let _ = SetWindowTheme(s.speed, w!("DarkMode_CFD"), PCWSTR::null());
                SetWindowSubclass(s.speed, Some(speed_proc), 1, 0).ok()?;
                s.slider = child(
                    TRACKBAR_CLASSW,
                    w!("Seek and trim"),
                    100,
                    WINDOW_STYLE(TBS_NOTICKS),
                )?;
                SetWindowSubclass(s.slider, Some(timeline_proc), 1, hwnd.0 as usize).ok()?;
                let button = WINDOW_STYLE(BS_OWNERDRAW as u32);
                s.play_button = child(w!("BUTTON"), w!("Play selection"), 104, button)?;
                s.buttons = [
                    child(w!("BUTTON"), w!("Save screenshot"), 101, button)?,
                    child(w!("BUTTON"), w!("Save clip"), 102, button)?,
                    child(w!("BUTTON"), w!("Back to live"), 103, button)?,
                ];
                SendMessageW(
                    s.slider,
                    TBM_SETRANGE,
                    None,
                    Some(LPARAM((selected << 16) as isize)),
                );
                SendMessageW(
                    s.slider,
                    TBM_SETPOS,
                    Some(WPARAM(1)),
                    Some(LPARAM(selected as isize)),
                );
                panel::style(s.buttons[1], 2);
                panel::style(s.play_button, 1);
                s.apply_fonts();
                layout(hwnd, s);
                s.preview
                    .update(s.selected, &s.snapshot.frames[s.selected], false);
                if IsWindowVisible(parent).as_bool() {
                    let _ = ShowWindow(hwnd, SW_SHOW);
                    let _ = SetFocus(Some(s.slider));
                }
                Ok(())
            })();
            if result.is_err() {
                self.close();
            }
            result
        }
    }
    fn close(&mut self) {
        if let Some(s) = self.state.as_mut() {
            s.stop();
        }
        if let Some(w) = self.window.take() {
            unsafe {
                let _ = DestroyWindow(w);
            }
        }
        self.state = None;
    }
    pub fn screenshot(&mut self, frame: crate::capture::Frame, folder: &str) {
        if self.exports.is_empty() {
            let folder = folder.to_owned();
            self.exports.push(std::thread::spawn(move || {
                let _com = crate::platform::Com::init()?;
                crate::replay::screenshot(frame, &output_dir(&folder)?)
            }));
        }
    }
    pub fn saving(&self) -> bool {
        !self.exports.is_empty()
    }
    pub fn export_clip(&mut self, snap: Snapshot, folder: &str) {
        let folder = folder.to_owned();
        self.exports.push(std::thread::spawn(move || {
            let _com = crate::platform::Com::init()?;
            snap.export(&output_dir(&folder)?, 0, true)
        }));
    }
    #[cfg(test)]
    pub fn tick(&mut self, folder: &str) -> Option<String> {
        self.advance(
            &Settings {
                media_folder: folder.into(),
                ..Default::default()
            },
            &Default::default(),
            [0; 8],
        )
        .map(|notice| notice.message)
    }
    pub fn advance(
        &mut self,
        settings: &Settings,
        audio: &std::sync::Arc<crate::replay::Sound>,
        adapter: [u8; 8],
    ) -> Option<ExportNotice> {
        if let (Some(s), Some(hwnd)) = (&mut self.state, self.window)
            && s.preview.update(
                s.selected,
                &s.snapshot.frames[s.selected],
                s.playing.is_some(),
            )
        {
            unsafe {
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
        }
        if let (Some(s), Some(job)) = (&mut self.state, &self.slow) {
            let percent = job.percent.load(Ordering::Relaxed);
            if s.progress_label != Some(percent) {
                title(s.buttons[1], &format!("Cancel · {percent}%"));
                s.progress_label = Some(percent);
            }
            if s.save.take() == Some(true) {
                job.canceled.store(true, Ordering::Relaxed);
            }
        }
        if let (Some(s), Some(hwnd)) = (&mut self.state, self.window)
            && std::mem::take(&mut s.play_request)
        {
            if s.playing.is_some() {
                s.stop();
            } else {
                let range = s.snapshot.trim(s.trim[0], s.trim[1]).ok()?;
                s.selected = s.trim[0];
                unsafe {
                    let samples = range.pcm();
                    let start = Instant::now();
                    audio.preview(start, samples);
                    s.audio = Some(audio.clone());
                    s.playing = Some(start);
                    SetTimer(Some(hwnd), 1, 16, None);
                    title(s.play_button, "Stop");
                }
            }
        }
        if self.state.as_ref().is_some_and(|s| s.closed) {
            self.close();
        }
        if let Some(s) = &mut self.state
            && let Some(clip) = s.save.take()
            && self.exports.is_empty()
        {
            let folder = settings.media_folder.clone();
            let snap = if clip {
                s.snapshot.trim(s.trim[0], s.trim[1]).ok()?
            } else {
                s.snapshot.clone()
            };
            let index = s.selected;
            let speed = match unsafe { SendMessageW(s.speed, CB_GETCURSEL, None, None).0 } {
                1 if clip => Some(SlowSpeed::Half),
                2 if clip => Some(SlowSpeed::Quarter),
                _ => None,
            };
            let sdk = settings
                .sdk_dir
                .clone()
                .or_else(|| settings.nvidia_runtimes.as_ref()?.vfg.clone());
            let slow = speed.map(|speed| {
                let progress = Arc::new(ExportProgress::default());
                self.slow = Some(progress.clone());
                (speed, progress)
            });
            self.exports.push(std::thread::spawn(move || {
                let _com = crate::platform::Com::init()?;
                let dir = output_dir(&folder)?;
                if let Some((speed, progress)) = slow {
                    snap.export_slow(
                        &dir,
                        &SlowMotion {
                            speed,
                            adapter,
                            sdk,
                            progress,
                        },
                    )
                } else {
                    snap.export(&dir, index, clip)
                }
            }));
            if let Some(w) = self.window {
                title(w, "VIce Capture · Saving…");
            }
        }
        if self.exports.first().is_some_and(|j| j.is_finished()) {
            let canceled = self
                .slow
                .take()
                .is_some_and(|p| p.canceled.load(Ordering::Relaxed));
            if let Some(s) = &mut self.state
                && s.progress_label.take().is_some()
            {
                title(s.buttons[1], "Save clip");
            }
            let (msg, saved) = match self.exports.remove(0).join() {
                Ok(Ok(path)) => (format!("Saved {}", path.display()), Some(path)),
                Ok(Err(_)) if canceled => ("Slow-motion export canceled".into(), None),
                Ok(Err(e)) => (format!("Save failed · {e:#}"), None),
                Err(_) => ("Save worker stopped".into(), None),
            };
            if let Some(w) = self.window {
                title(w, &msg);
            }
            if let (Some(state), Some(window), Some(path)) = (&self.state, self.window, &saved) {
                let _ = state.media_notice.show(window, path);
            }
            return Some(ExportNotice {
                message: msg,
                file: saved,
            });
        }
        None
    }
}
impl Drop for Review {
    fn drop(&mut self) {
        self.close();
        if let Some(job) = &self.slow {
            job.canceled.store(true, Ordering::Relaxed);
        }
        for j in self.exports.drain(..) {
            let _ = j.join();
        }
    }
}
impl State {
    fn stop(&mut self) {
        if self.playing.take().is_some() {
            title(self.play_button, "Play selection");
        }
        if let Some(audio) = self.audio.take() {
            audio.end_preview();
        }
    }
    fn update_seek(&self, w: HWND) {
        unsafe {
            SendMessageW(
                self.slider,
                TBM_SETPOS,
                Some(WPARAM(1)),
                Some(LPARAM(self.selected as isize)),
            );
            let _ = InvalidateRect(Some(w), None, false);
            let _ = InvalidateRect(Some(self.slider), None, false);
        }
    }
    fn apply_fonts(&self) {
        for h in self
            .buttons
            .into_iter()
            .chain([self.play_button, self.speed])
        {
            panel::font(h, self.fonts.strong);
        }
    }
}
fn bounds(w: HWND) -> (RECT, i32) {
    let mut r = RECT::default();
    unsafe {
        let _ = GetClientRect(w, &mut r);
        (r, GetDpiForWindow(w).max(96) as i32)
    }
}
const FOOT_HEIGHT: i32 = 146;
const TRACK_TOP: i32 = 108;
const TRACK_HEIGHT: i32 = 29;

fn rect(left: i32, top: i32, right: i32, bottom: i32) -> RECT {
    RECT {
        left,
        top,
        right,
        bottom,
    }
}

fn layout(w: HWND, s: &State) {
    let (r, dpi) = bounds(w);
    let dp = |n| n * dpi / 96;
    let place = |h: HWND, x, y, width, height| unsafe {
        if !h.is_invalid() {
            let _ = SetWindowPos(h, None, x, y, width, height, SWP_NOZORDER | SWP_NOACTIVATE);
        }
    };
    place(
        s.slider,
        dp(14),
        r.bottom - dp(TRACK_TOP),
        (r.right - dp(28)).max(1),
        dp(TRACK_HEIGHT),
    );
    let y = r.bottom - dp(46);
    let right = r.right - dp(16);
    place(s.play_button, dp(16), y, dp(108), dp(32));
    place(s.buttons[2], dp(132), y, dp(94), dp(32));
    place(s.buttons[1], right - dp(100), y, dp(100), dp(32));
    place(s.speed, right - dp(222), y + dp(2), dp(114), dp(150));
    place(s.buttons[0], right - dp(358), y, dp(128), dp(32));
}

fn clock(d: Duration) -> String {
    let tenths = d.as_millis() / 100;
    format!("{}:{:02}.{}", tenths / 600, tenths / 10 % 60, tenths % 10)
}

fn timeline_fraction(s: &State, index: usize) -> f64 {
    let start = s.snapshot.start;
    let span = s
        .snapshot
        .frames
        .last()
        .unwrap()
        .time
        .saturating_duration_since(start)
        .as_secs_f64();
    if span == 0. {
        return 0.;
    }
    (s.snapshot.frames[index]
        .time
        .saturating_duration_since(start)
        .as_secs_f64()
        / span)
        .clamp(0., 1.)
}

fn timeline_index(s: &State, fraction: f64) -> usize {
    let frames = &s.snapshot.frames;
    if fraction <= 0. {
        return 0;
    }
    if fraction >= 1. {
        return frames.len() - 1;
    }
    let span = frames
        .last()
        .unwrap()
        .time
        .saturating_duration_since(s.snapshot.start);
    let at = s.snapshot.start + span.mul_f64(fraction);
    frames.partition_point(|f| f.time <= at).saturating_sub(1)
}

fn draw_timeline(dc: HDC, child: HWND, s: &State) {
    let (r, dpi) = bounds(child);
    let dp = |n| n * dpi / 96;
    let left = dp(8);
    let span = (r.right - 2 * left).max(1);
    let x = |i| left + (timeline_fraction(s, i) * f64::from(span)).round() as i32;
    let y = r.bottom / 2;
    chrome::fill(dc, r, BLACK);
    chrome::rounded(
        dc,
        rect(left, y - dp(3), left + span, y + dp(3)),
        dp(3) as f32,
        STROKE,
    );
    let (a, b) = (x(s.trim[0]), x(s.trim[1]));
    chrome::rounded(
        dc,
        rect(a, y - dp(3), b, y + dp(3)),
        dp(3) as f32,
        rgb(112, 105, 143),
    );
    for (pos, color) in [(a, BLUE), (b, PINK)] {
        chrome::rounded(
            dc,
            rect(pos - dp(5), y - dp(8), pos + dp(5), y + dp(8)),
            dp(3) as f32,
            color,
        );
    }
    let cursor = x(s.selected);
    chrome::fill(
        dc,
        rect(cursor - dp(1), y - dp(11), cursor + dp(1) + 1, y + dp(11)),
        WHITE,
    );
    if unsafe { GetFocus() } == child {
        chrome::rounded(
            dc,
            rect(cursor - dp(3), y - dp(12), cursor + dp(3), y - dp(8)),
            2.,
            WHITE,
        );
    }
}

unsafe extern "system" fn speed_proc(
    child: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    _: usize,
    _: usize,
) -> LRESULT {
    unsafe {
        if msg == WM_ERASEBKGND {
            return LRESULT(1);
        }
        if matches!(msg, WM_PAINT | WM_PRINTCLIENT) {
            let mut paint = PAINTSTRUCT::default();
            let dc = if msg == WM_PRINTCLIENT {
                HDC(wp.0 as *mut _)
            } else {
                BeginPaint(child, &mut paint)
            };
            let (r, dpi) = bounds(child);
            let dp = |v| v * dpi / 96;
            chrome::fill(dc, r, BLACK);
            let edge = if GetFocus() == child { BLUE } else { STROKE };
            chrome::button(dc, r, dp(5) as f32, edge, BUTTON, dp(1));
            let font = HGDIOBJ(SendMessageW(child, WM_GETFONT, None, None).0 as *mut _);
            let old = SelectObject(dc, font);
            chrome::text(
                dc,
                rect(dp(10), 0, r.right - dp(20), r.bottom),
                &panel::caption(child),
                WHITE,
                false,
            );
            chrome::text(
                dc,
                rect(r.right - dp(22), 0, r.right - dp(5), r.bottom),
                "▾",
                MUTED,
                true,
            );
            SelectObject(dc, old);
            if msg == WM_PAINT {
                let _ = EndPaint(child, &paint);
            }
            return LRESULT(0);
        }
        let result = DefSubclassProc(child, msg, wp, lp);
        if matches!(msg, WM_SETFOCUS | WM_KILLFOCUS | CB_SETCURSEL) {
            let _ = InvalidateRect(Some(child), None, false);
        }
        result
    }
}

unsafe extern "system" fn timeline_proc(
    child: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    _: usize,
    owner: usize,
) -> LRESULT {
    unsafe {
        let w = HWND(owner as *mut _);
        let data = GetWindowLongPtrW(w, GWLP_USERDATA) as *mut State;
        if !data.is_null() {
            match msg {
                WM_ERASEBKGND => return LRESULT(1),
                WM_PRINTCLIENT => {
                    draw_timeline(HDC(wp.0 as *mut _), child, &*data);
                    return LRESULT(0);
                }
                WM_PAINT => {
                    let mut paint = PAINTSTRUCT::default();
                    let dc = BeginPaint(child, &mut paint);
                    draw_timeline(dc, child, &*data);
                    let _ = EndPaint(child, &paint);
                    return LRESULT(0);
                }
                WM_LBUTTONDOWN | WM_MOUSEMOVE | WM_LBUTTONUP => {
                    let s = &mut *data;
                    let (r, dpi) = bounds(child);
                    let margin = 8 * dpi / 96;
                    let span = (r.right - 2 * margin).max(1);
                    let x = lp.0 as i16 as i32;
                    let fraction = f64::from(x - margin) / f64::from(span);
                    let pos = timeline_index(s, fraction);
                    if msg == WM_LBUTTONDOWN {
                        let _ = SetFocus(Some(child));
                        s.stop();
                        let distance = |i| {
                            x - (margin
                                + (timeline_fraction(s, i) * f64::from(span)).round() as i32)
                        };
                        let a = distance(s.trim[0]);
                        let b = distance(s.trim[1]);
                        s.drag = Some(if a.abs().min(b.abs()) > 9 * dpi / 96 {
                            Drag::Seek
                        } else if a.abs() < b.abs() || a.abs() == b.abs() && a < 0 {
                            Drag::Start
                        } else {
                            Drag::End
                        });
                        if IsWindowVisible(child).as_bool() {
                            SetCapture(child);
                        }
                    }
                    if let Some(drag) = s.drag {
                        s.selected = match drag {
                            Drag::Seek => pos,
                            Drag::Start => {
                                s.trim[0] = pos.min(s.trim[1]);
                                s.trim[0]
                            }
                            Drag::End => {
                                s.trim[1] = pos.max(s.trim[0]);
                                s.trim[1]
                            }
                        };
                        s.update_seek(w);
                        if msg == WM_LBUTTONUP {
                            s.drag = None;
                            let _ = ReleaseCapture();
                        }
                    }
                    return LRESULT(0);
                }
                WM_CAPTURECHANGED => (*data).drag = None,
                WM_KEYDOWN if matches!(wp.0, 0x49 | 0x4f | 0x20) => {
                    let s = &mut *data;
                    if wp.0 == 0x20 {
                        if lp.0 & (1 << 30) == 0 {
                            s.play_request = true;
                        }
                    } else {
                        s.stop();
                        if wp.0 == 0x49 {
                            s.trim[0] = s.selected.min(s.trim[1]);
                        } else {
                            s.trim[1] = s.selected.max(s.trim[0]);
                        }
                        s.update_seek(w);
                    }
                    return LRESULT(0);
                }
                _ => {}
            }
        }
        DefSubclassProc(child, msg, wp, lp)
    }
}

unsafe extern "system" fn proc(w: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        if msg == WM_NCCREATE {
            let cs = &*(lp.0 as *const CREATESTRUCTW);
            SetWindowLongPtrW(w, GWLP_USERDATA, cs.lpCreateParams as isize);
        }
        let data = GetWindowLongPtrW(w, GWLP_USERDATA) as *mut State;
        if !data.is_null() {
            if let Some(result) = (*data).media_notice.message(w, msg, wp, lp) {
                return result;
            }
            match msg {
                WM_TIMER if wp.0 == 1 => {
                    let s = &mut *data;
                    if let Some(started) = s.playing {
                        let start = s.snapshot.frames[s.trim[0]].time.max(s.snapshot.start);
                        let now = start + started.elapsed();
                        let end = s
                            .snapshot
                            .frames
                            .get(s.trim[1] + 1)
                            .map_or(s.snapshot.end, |f| f.time);
                        if now >= end {
                            s.selected = s.trim[1];
                            s.stop();
                        } else {
                            s.selected = s
                                .snapshot
                                .frames
                                .partition_point(|f| f.time <= now)
                                .saturating_sub(1)
                                .clamp(s.trim[0], s.trim[1]);
                        }
                        s.update_seek(w);
                    } else {
                        let _ = KillTimer(Some(w), 1);
                    }
                    return LRESULT(0);
                }
                WM_GETMINMAXINFO => {
                    let dpi = GetDpiForWindow(w).max(96) as i32;
                    let info = &mut *(lp.0 as *mut MINMAXINFO);
                    info.ptMinTrackSize = POINT {
                        x: 640 * dpi / 96,
                        y: 320 * dpi / 96,
                    };
                    return LRESULT(0);
                }
                WM_DPICHANGED => {
                    let s = &mut *data;
                    let fonts = panel::Fonts::new((wp.0 & 0xffff) as i32);
                    let old = std::mem::replace(&mut s.fonts, fonts);
                    s.apply_fonts();
                    drop(old);
                    let r = &*(lp.0 as *const RECT);
                    let _ = SetWindowPos(
                        w,
                        None,
                        r.left,
                        r.top,
                        r.right - r.left,
                        r.bottom - r.top,
                        SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                    layout(w, s);
                    return LRESULT(0);
                }
                WM_DRAWITEM => {
                    let item = &*(lp.0 as *const DRAWITEMSTRUCT);
                    if (101..=104).contains(&item.CtlID) {
                        panel::draw_button(item);
                        return LRESULT(1);
                    }
                }
                WM_CTLCOLORLISTBOX | WM_CTLCOLORSTATIC => {
                    let dc = HDC(wp.0 as *mut _);
                    SetTextColor(dc, WHITE);
                    SetBkColor(dc, BUTTON);
                    SetDCBrushColor(dc, BUTTON);
                    return LRESULT(GetStockObject(DC_BRUSH).0 as isize);
                }
                WM_NCDESTROY => {
                    SetWindowLongPtrW(w, GWLP_USERDATA, 0);
                }
                WM_CLOSE => {
                    (*data).closed = true;
                    return LRESULT(0);
                }
                WM_SIZE => {
                    layout(w, &*data);
                    let _ = InvalidateRect(Some(w), None, false);
                }
                WM_ERASEBKGND => return LRESULT(1),
                WM_COMMAND => {
                    match wp.0 & 0xffff {
                        101 => (*data).save = Some(false),
                        102 => (*data).save = Some(true),
                        103 => (*data).closed = true,
                        104 => (*data).play_request = true,
                        105 => {
                            let _ = InvalidateRect(Some((*data).speed), None, false);
                        }
                        _ => {}
                    }
                    return LRESULT(0);
                }
                WM_HSCROLL => {
                    let s = &mut *data;
                    s.stop();
                    s.selected = (SendMessageW(s.slider, WM_USER, None, None).0 as usize)
                        .min(s.snapshot.frames.len() - 1);
                    s.update_seek(w);
                    let _ = InvalidateRect(Some(w), None, false);
                    return LRESULT(0);
                }
                WM_PRINTCLIENT => {
                    paint_review(w, HDC(wp.0 as *mut _), &*data);
                    return LRESULT(0);
                }
                WM_PAINT => {
                    let mut paint = PAINTSTRUCT::default();
                    let dc = BeginPaint(w, &mut paint);
                    paint_review(w, dc, &*data);
                    let _ = EndPaint(w, &paint);
                    return LRESULT(0);
                }
                _ => {}
            }
        }
        DefWindowProcW(w, msg, wp, lp)
    }
}

unsafe fn paint_review(w: HWND, dc: HDC, s: &State) {
    unsafe {
        let source = &s.snapshot.frames[s.selected];
        let f = s
            .preview
            .picture(s.selected, s.playing.is_some(), s.trim[0])
            .unwrap_or(source);
        let (r, dpi) = bounds(w);
        let dp = |v| v * dpi / 96;
        let h = (r.bottom - dp(FOOT_HEIGHT)).max(1);
        let scale = (r.right as f32 / f.w as f32).min(h as f32 / f.h as f32);
        let dw = (f.w as f32 * scale).round() as i32;
        let dh = (f.h as f32 * scale).round() as i32;
        let x = (r.right - dw) / 2;
        let y = (h - dh) / 2;
        for bar in [
            rect(0, 0, r.right, y),
            rect(0, y, x, y + dh),
            rect(x + dw, y, r.right, y + dh),
            rect(0, y + dh, r.right, h),
        ] {
            chrome::fill(dc, bar, rgb(8, 7, 12));
        }
        SetStretchBltMode(dc, HALFTONE);
        let _ = SetBrushOrgEx(dc, 0, 0, None);
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: f.w as i32,
                biHeight: f.h as i32,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let pixels = f.bgrx();
        StretchDIBits(
            dc,
            (r.right - dw) / 2,
            (h - dh) / 2,
            dw,
            dh,
            0,
            0,
            f.w as i32,
            f.h as i32,
            Some(pixels.as_ptr().cast()),
            &info,
            DIB_RGB_COLORS,
            SRCCOPY,
        );
        chrome::fill(dc, rect(0, h, r.right, r.bottom), BLACK);
        chrome::fill(dc, rect(0, h, r.right, h + dp(1)), STROKE);
        let start = s.snapshot.start;
        let offset = s
            .snapshot
            .end
            .saturating_duration_since(source.time.max(start));
        let (record_w, record_h) = source
            .encoded
            .as_ref()
            .map_or((source.w, source.h), |p| (p.width, p.height));
        let left = dp(16);
        let right = r.right - dp(16);
        let old = SelectObject(dc, s.fonts.strong.into());
        chrome::text(
            dc,
            rect(left, h + dp(4), r.right / 2, h + dp(35)),
            &format!("{} before live", clock(offset)),
            WHITE,
            false,
        );
        let quality = if s.preview.failed == Some(s.selected) {
            format!(
                "Thumbnail preview  ·  {} × {} recording",
                record_w, record_h
            )
        } else {
            format!("{record_w} × {record_h}  ·  {} FPS", s.snapshot.fps)
        };
        let right_text = |top, bottom, text: &str, color| {
            let mut area = rect(r.right / 2, top, right, bottom);
            SetTextColor(dc, color);
            let mut value: Vec<u16> = text.encode_utf16().collect();
            DrawTextW(
                dc,
                &mut value,
                &mut area,
                DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
            );
        };
        SetBkMode(dc, TRANSPARENT);
        SelectObject(dc, s.fonts.body.into());
        right_text(h + dp(4), h + dp(35), &quality, MUTED);
        let first = s.snapshot.frames[s.trim[0]].time.max(start);
        let end = s
            .snapshot
            .frames
            .get(s.trim[1] + 1)
            .map_or(s.snapshot.end, |f| f.time.min(s.snapshot.end));
        let top = r.bottom - dp(78);
        let bottom = r.bottom - dp(52);
        SelectObject(dc, s.fonts.strong.into());
        chrome::text(
            dc,
            rect(left, top, left + dp(112), bottom),
            &format!("In   {}", clock(first - start)),
            BLUE,
            false,
        );
        chrome::text(
            dc,
            rect(left + dp(118), top, left + dp(235), bottom),
            &format!("Out   {}", clock(end.saturating_duration_since(start))),
            PINK,
            false,
        );
        right_text(
            top,
            bottom,
            &format!(
                "Selection   {}",
                clock(end.saturating_duration_since(first))
            ),
            WHITE,
        );
        SelectObject(dc, old);
    }
}

#[cfg(test)]
pub(crate) fn verify_nvenc_preview(parent: HWND, snapshot: Snapshot, bmp: &[u8]) -> Result<()> {
    let mut review = Review::default();
    review.toggle(parent, Ok(snapshot))?;
    let state = review.state.as_mut().unwrap();
    let source = &state.snapshot.frames[0];
    assert_eq!((source.w, source.h), (320, 180));
    let slider = state.slider;
    let window = review.window.unwrap();
    // Seek while the last frame is still being decoded. A previous result must
    // never replace the frame that the user stopped on.
    unsafe {
        SendMessageW(slider, TBM_SETPOS, Some(WPARAM(1)), Some(LPARAM(0)));
        SendMessageW(window, WM_HSCROLL, None, Some(LPARAM(slider.0 as isize)));
    }
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        review.tick("");
        let s = review.state.as_ref().unwrap();
        if let Some(picture) = s.preview.picture(0, false, 0) {
            assert_eq!((picture.w, picture.h), (1920, 1080));
            assert!(!picture.nv12);
            assert!(
                picture.pixels.as_ref() == &bmp[54..],
                "Preview differs from the native-resolution screenshot"
            );
            break;
        }
        anyhow::ensure!(
            Instant::now() < deadline,
            "Timed out decoding the selected rewind frame"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        capture::{Frame, Mode},
        config::Settings,
        replay::Replay,
    };
    #[test]
    fn hidden_rewind_scrubs_and_returns_to_live() -> Result<()> {
        let s = Settings {
            width: 640,
            height: 360,
            ..Default::default()
        };
        let ui = Ui::background_test(&s, Some((640, 360)))?;
        let mode = Mode::pattern(&s);
        let mut ring = Replay::default();
        ring.reset(5);
        let start = Instant::now();
        for i in 0..4 {
            let mut f = Frame::from_pattern(mode, [0, 0, i as u8, 255].repeat(640 * 360), i);
            f.received = start + Duration::from_millis(80 * i);
            ring.record(&f)?;
        }
        let mut review = Review::default();
        review.toggle(ui.window, ring.snapshot())?;
        let hwnd = review.window.unwrap();
        let slider = review.state.as_ref().unwrap().slider;
        unsafe {
            assert!(!IsWindowVisible(hwnd).as_bool());
            SendMessageW(slider, TBM_SETPOS, Some(WPARAM(1)), Some(LPARAM(1)));
            SendMessageW(hwnd, WM_HSCROLL, None, Some(LPARAM(slider.0 as isize)));
        }
        assert_eq!(review.state.as_ref().unwrap().selected, 1);
        let (r, dpi) = bounds(slider);
        let margin = 8 * dpi / 96;
        let span = r.right - 2 * margin;
        let pointer = |msg, x: i32| unsafe {
            SendMessageW(
                slider,
                msg,
                None,
                Some(LPARAM(((r.bottom / 2) << 16 | x) as isize)),
            );
        };
        pointer(WM_LBUTTONDOWN, margin);
        pointer(WM_LBUTTONUP, margin + (span + 2) / 3);
        assert_eq!(review.state.as_ref().unwrap().trim, [1, 3]);
        pointer(WM_LBUTTONDOWN, margin + span);
        pointer(WM_LBUTTONUP, margin + (2 * span + 2) / 3);
        assert_eq!(review.state.as_ref().unwrap().trim, [1, 2]);
        pointer(WM_LBUTTONDOWN, margin + span / 2);
        pointer(WM_LBUTTONUP, margin + span);
        let s = review.state.as_ref().unwrap();
        assert_eq!(s.trim, [1, 2]);
        assert_eq!(s.selected, 3);
        let mut later = Frame::from_pattern(mode, vec![0; 640 * 360 * 4], 5);
        later.received = start + Duration::from_secs(1);
        ring.record(&later)?;
        assert_eq!(review.state.as_ref().unwrap().snapshot.frames.len(), 4);
        unsafe {
            SendMessageW(hwnd, WM_COMMAND, Some(WPARAM(103)), None);
        }
        review.tick("");
        assert!(review.window.is_none());
        assert_eq!(ring.snapshot()?.frames.len(), 5);
        Ok(())
    }
}
