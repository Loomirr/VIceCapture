use super::*;
use crate::replay::{ExportProgress, SlowMotion, SlowSpeed, Snapshot, output_dir};
use std::sync::{Arc, atomic::Ordering};
use std::thread::JoinHandle;
use windows::Win32::UI::Controls::{TBM_SETPOS, TBM_SETRANGE, TRACKBAR_CLASSW};
use windows::Win32::UI::WindowsAndMessaging::{WM_COMMAND, WM_HSCROLL};

const CLASS: PCWSTR = w!("VIceCapture.Rewind");
#[derive(Default)]
pub struct Review {
    window: Option<HWND>,
    state: Option<Box<State>>,
    slow: Option<Arc<ExportProgress>>,
    exports: Vec<JoinHandle<Result<std::path::PathBuf>>>,
}
struct State {
    snapshot: Snapshot,
    selected: usize,
    slider: HWND,
    buttons: [HWND; 3],
    save: Option<bool>,
    closed: bool,
    trim: [usize; 2],
    drag: Option<usize>,
    play_request: bool,
    playing: Option<Instant>,
    audio: Option<std::sync::Arc<crate::replay::Sound>>,
    play_button: HWND,
    speed: HWND,
    progress_label: Option<u32>,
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
        let mut state = Box::new(State {
            snapshot,
            selected,
            slider: HWND::default(),
            buttons: [HWND::default(); 3],
            save: None,
            closed: false,
            trim: [0, selected],
            drag: None,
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
                720,
                510,
                Some(parent),
                None,
                Some(instance),
                Some((&mut *state as *mut State).cast()),
            )?;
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
                s.slider = child(TRACKBAR_CLASSW, w!("Seek"), 100, WINDOW_STYLE(0))?;
                s.play_button = child(w!("BUTTON"), w!("Play selection"), 104, WINDOW_STYLE(0))?;
                s.buttons = [
                    child(w!("BUTTON"), w!("Save screenshot"), 101, WINDOW_STYLE(0))?,
                    child(w!("BUTTON"), w!("Save clip"), 102, WINDOW_STYLE(0))?,
                    child(w!("BUTTON"), w!("Back to live"), 103, WINDOW_STYLE(0))?,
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
                layout(hwnd, s);
                set_time(hwnd, s);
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
    }
    pub fn advance(
        &mut self,
        settings: &Settings,
        audio: &std::sync::Arc<crate::replay::Sound>,
        adapter: [u8; 8],
    ) -> Option<String> {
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
            let msg = match self.exports.remove(0).join() {
                Ok(Ok(path)) => format!("Saved {}", path.display()),
                Ok(Err(_)) if canceled => "Slow-motion export canceled".into(),
                Ok(Err(e)) => format!("Save failed · {e:#}"),
                Err(_) => "Save worker stopped".into(),
            };
            if let Some(w) = self.window {
                title(w, &msg);
            }
            return Some(msg);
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
        }
        set_time(w, self);
    }
}
fn set_time(w: HWND, s: &State) {
    let offset = s
        .snapshot
        .frames
        .last()
        .unwrap()
        .time
        .duration_since(s.snapshot.frames[s.selected].time)
        .as_secs_f32();
    title(
        w,
        &format!(
            "VIce Capture · Rewind · {offset:.2} s before live · selection {:.2} s",
            s.snapshot
                .frames
                .get(s.trim[1] + 1)
                .map_or(s.snapshot.end, |f| f.time)
                .duration_since(s.snapshot.frames[s.trim[0]].time.max(s.snapshot.start))
                .as_secs_f32()
        ),
    );
}
fn bounds(w: HWND) -> (RECT, i32) {
    let mut r = RECT::default();
    unsafe {
        let _ = GetClientRect(w, &mut r);
        (r, GetDpiForWindow(w).max(96) as i32)
    }
}
fn layout(w: HWND, s: &State) {
    let (r, dpi) = bounds(w);
    let dp = |n| n * dpi / 96;
    let flags = SWP_NOZORDER | SWP_NOACTIVATE;
    unsafe {
        if !s.slider.is_invalid() {
            let _ = SetWindowPos(
                s.slider,
                None,
                dp(10),
                r.bottom - dp(84),
                (r.right - dp(20)).max(1),
                dp(32),
                flags,
            );
        }
        for (i, b) in s
            .buttons
            .iter()
            .chain([&s.play_button, &s.speed])
            .enumerate()
        {
            if !b.is_invalid() {
                let unit = (r.right - dp(24)) / 5;
                let _ = SetWindowPos(
                    *b,
                    None,
                    dp(8) + unit * i as i32,
                    r.bottom - dp(44),
                    (unit - dp(5)).max(1),
                    if *b == s.speed { dp(120) } else { dp(32) },
                    flags,
                );
            }
        }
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
                WM_LBUTTONDOWN | WM_MOUSEMOVE | WM_LBUTTONUP => {
                    let s = &mut *data;
                    let (r, dpi) = bounds(w);
                    let dp = |v| v * dpi / 96;
                    let x = lp.0 as i16 as i32;
                    let y = (lp.0 >> 16) as i16 as i32;
                    let len = s.snapshot.frames.len().saturating_sub(1);
                    let pos = (((x - dp(22)) as f64 / (r.right - dp(44)).max(1) as f64)
                        .clamp(0., 1.)
                        * len as f64)
                        .round() as usize;
                    if msg == WM_LBUTTONDOWN && (r.bottom - dp(129)..r.bottom - dp(85)).contains(&y)
                    {
                        s.stop();
                        s.drag = Some(if s.trim[0] == s.trim[1] {
                            usize::from(pos >= s.trim[1])
                        } else {
                            usize::from(pos.abs_diff(s.trim[0]) > pos.abs_diff(s.trim[1]))
                        });
                        if IsWindowVisible(w).as_bool() {
                            SetCapture(w);
                        }
                    }
                    if let Some(edge) = s.drag {
                        s.trim[edge] = if edge == 0 {
                            pos.min(s.trim[1])
                        } else {
                            pos.max(s.trim[0])
                        };
                        s.selected = s.trim[edge];
                        s.update_seek(w);
                        if msg == WM_LBUTTONUP {
                            s.drag = None;
                            let _ = ReleaseCapture();
                        }
                        return LRESULT(0);
                    }
                }
                WM_CAPTURECHANGED => {
                    (*data).drag = None;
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
                        _ => {}
                    }
                    return LRESULT(0);
                }
                WM_HSCROLL => {
                    let s = &mut *data;
                    s.stop();
                    s.selected = (SendMessageW(s.slider, WM_USER, None, None).0 as usize)
                        .min(s.snapshot.frames.len() - 1);
                    set_time(w, s);
                    let _ = InvalidateRect(Some(w), None, false);
                    return LRESULT(0);
                }
                WM_PAINT => {
                    let s = &*data;
                    let f = &s.snapshot.frames[s.selected];
                    let (r, dpi) = bounds(w);
                    let mut paint = PAINTSTRUCT::default();
                    let dc = BeginPaint(w, &mut paint);
                    let brush = CreateSolidBrush(BLACK);
                    FillRect(dc, &r, brush);
                    let _ = DeleteObject(brush.into());
                    let h = (r.bottom - 133 * dpi / 96).max(1);
                    let scale = (r.right as f32 / f.w as f32).min(h as f32 / f.h as f32);
                    let dw = (f.w as f32 * scale) as i32;
                    let dh = (f.h as f32 * scale) as i32;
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
                    let dp = |v| v * dpi / 96;
                    let x = |i: usize| {
                        dp(22)
                            + (i as i32 * (r.right - dp(44)).max(1)
                                / (s.snapshot.frames.len() as i32 - 1).max(1))
                    };
                    let y = r.bottom - dp(101);
                    let block = |l, t, right, b, color| {
                        let brush = CreateSolidBrush(color);
                        FillRect(
                            dc,
                            &RECT {
                                left: l,
                                top: t,
                                right,
                                bottom: b,
                            },
                            brush,
                        );
                        let _ = DeleteObject(brush.into());
                    };
                    block(dp(22), y, r.right - dp(22), y + dp(4), MUTED);
                    block(x(s.trim[0]), y, x(s.trim[1]), y + dp(4), BLUE);
                    for (i, color) in [(s.trim[0], BLUE), (s.trim[1], PINK)] {
                        block(x(i) - dp(5), y - dp(6), x(i) + dp(5), y + dp(10), color);
                    }
                    SetBkMode(dc, TRANSPARENT);
                    SetTextColor(dc, BLUE);
                    let text: Vec<_> = "Trim selection · drag the blue start and pink end"
                        .encode_utf16()
                        .collect();
                    let _ = TextOutW(dc, dp(16), r.bottom - dp(131), &text);
                    let _ = EndPaint(w, &paint);
                    return LRESULT(0);
                }
                _ => {}
            }
        }
        DefWindowProcW(w, msg, wp, lp)
    }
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
