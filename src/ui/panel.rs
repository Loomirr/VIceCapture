use super::devices::{Choices, Devices};
use super::fields::{
    CAP_FORMAT, CAP_HEIGHT, CAP_MODE, CAP_NEAREST, CAP_RATE, CAP_WIDTH, CAPTURE, FORMATS,
    NEW_PROFILE, PROFILE_ACTIONS, PROFILE_LIST, PROFILE_NAME, PROFILES,
};
use super::fields::{FAMILY, Input, PAGES, RTX, TABS, TIER, available_tier};
use super::*;
use crate::capture::ModeCatalog;
use crate::chrome;
use std::sync::Arc;
use windows::Win32::UI::{
    Controls::{
        DRAWITEMSTRUCT, EM_SETLIMITTEXT, EM_SETSEL, ICC_BAR_CLASSES, INITCOMMONCONTROLSEX,
        InitCommonControlsEx, ODS_FOCUS, ODS_SELECTED, SetScrollInfo, SetWindowTheme, TBM_SETPOS,
        TBM_SETRANGE, TBS_NOTICKS, TRACKBAR_CLASSW,
    },
    Input::KeyboardAndMouse::{EnableWindow, SetFocus},
};
const PANEL_CLASS: PCWSTR = w!("ViceCapture.Settings");
const BODY_CLASS: PCWSTR = w!("ViceCapture.SettingsBody");
// The Win32 metadata omits TBM_GETPOS, the first WM_USER trackbar message.
const TBM_GETPOS: u32 = WM_USER;
const TAB: u16 = 100;
const CLOSE: u16 = 110;
const APPLY: u16 = 111;
const ADVANCED: u16 = 112;
const WORDMARK: u16 = 113;
const CENTER: u16 = 114;
const DETAILS: u16 = 115;
const SECTION: u16 = 120;
const TITLE_HEIGHT: i32 = 64;
const ROW: i32 = 51;
const FIELD: u16 = 1000;
const STRIDE: u16 = 24;
const FOOT: i32 = 55;
const HEAD: i32 = 106;

#[derive(Clone, Copy)]
pub enum Event {
    Click(u16),
    Edited,
    Selection(HWND, u16, isize),
    Focus(u16),
    Strength(u16),
    Scroll(i32),
    ScrollTo(i32),
}

impl Event {
    pub const CLOSE: Self = Self::Click(CLOSE);
    pub fn closes_panel(self) -> bool {
        matches!(self, Self::Click(CLOSE))
    }
}

pub(super) fn caption(hwnd: HWND) -> String {
    unsafe {
        let mut buf = vec![0; GetWindowTextLengthW(hwnd) as usize + 1];
        let n = GetWindowTextW(hwnd, &mut buf) as usize;
        String::from_utf16_lossy(&buf[..n])
    }
}
pub(super) fn set_text(hwnd: HWND, text: &str) {
    unsafe {
        let _ = SetWindowTextW(hwnd, PCWSTR(wide(text).as_ptr()));
    }
}
pub(super) fn style(hwnd: HWND, kind: isize) {
    unsafe {
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, kind);
        let _ = InvalidateRect(Some(hwnd), None, false);
    }
}
fn ctrl(parent: HWND, class: PCWSTR, label: &str, id: u16, bits: u32) -> Result<HWND> {
    unsafe {
        Ok(CreateWindowExW(
            WINDOW_EX_STYLE(0),
            class,
            PCWSTR(wide(label).as_ptr()),
            WS_CHILD | WS_VISIBLE | WS_CLIPSIBLINGS | WINDOW_STYLE(bits),
            0,
            0,
            1,
            1,
            Some(parent),
            Some(HMENU(id as usize as *mut _)),
            Some(HINSTANCE(GetModuleHandleW(None)?.0)),
            None,
        )?)
    }
}
fn label(parent: HWND, text: &str, muted: bool) -> Result<HWND> {
    let h = ctrl(parent, w!("STATIC"), text, 0, 0x0d)?; // SS_OWNERDRAW
    style(h, if muted { 1 } else { 0 });
    Ok(h)
}
fn button(parent: HWND, name: &str, id: u16) -> Result<HWND> {
    ctrl(
        parent,
        w!("BUTTON"),
        name,
        id,
        WS_TABSTOP.0 | BS_OWNERDRAW as u32 | BS_NOTIFY as u32,
    )
}
pub(super) struct Fonts {
    heading: HFONT,
    pub(super) body: HFONT,
    pub(super) strong: HFONT,
    small: HFONT,
}
impl Fonts {
    pub(super) fn new(dpi: i32) -> Self {
        let create = |size: i32, weight| unsafe {
            CreateFontW(
                -(size * dpi + 48) / 96,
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
            )
        };
        Self {
            heading: create(23, 650),
            body: create(14, 400),
            strong: create(13, 600),
            small: create(12, 400),
        }
    }
}
impl Drop for Fonts {
    fn drop(&mut self) {
        unsafe {
            for font in [self.heading, self.body, self.strong, self.small] {
                let _ = DeleteObject(font.into());
            }
        }
    }
}
pub(super) fn font(hwnd: HWND, value: HFONT) {
    unsafe {
        SendMessageW(
            hwnd,
            WM_SETFONT,
            Some(WPARAM(value.0 as usize)),
            Some(LPARAM(1)),
        );
    }
}
fn fill_device_combo(combo: HWND, choices: Choices, value: &str) -> Vec<String> {
    let mut keys = Vec::with_capacity(choices.len());
    unsafe {
        SendMessageW(combo, CB_RESETCONTENT, None, None);
        for (key, name) in choices {
            SendMessageW(
                combo,
                CB_ADDSTRING,
                None,
                Some(LPARAM(wide(&name).as_ptr() as isize)),
            );
            keys.push(key);
        }
        if let Some(index) = keys.iter().position(|key| key == value) {
            SendMessageW(combo, CB_SETCURSEL, Some(WPARAM(index)), None);
        }
    }
    keys
}

struct Row {
    visible: bool,
    keys: Vec<String>,
    name: HWND,
    hint: HWND,
    controls: Vec<HWND>,
}

pub struct Panel {
    catalog: Option<Arc<ModeCatalog>>,
    devices: Devices,
    scan: Option<std::sync::mpsc::Receiver<Devices>>,
    pub hwnd: HWND,
    body: HWND,
    wordmark: HWND,
    heading: HWND,
    subtitle: HWND,
    tabs: Vec<HWND>,
    sections: Vec<HWND>,
    section: usize,
    quick: Option<Quick>,
    close: HWND,
    center: HWND,
    apply: HWND,
    advanced: HWND,
    details: HWND,
    show_details: bool,
    applied: Settings,
    note: HWND,
    rows: Vec<Row>,
    profile_names: Vec<String>,
    saved_names: Vec<String>,
    selected_profile: usize,
    next_profile: Option<usize>,
    confirm_delete: bool,
    page: usize,
    baseline: Vec<Vec<String>>,
    values: Vec<Vec<String>>,
    scroll: i32,
    limit: i32,
    body_height: i32,
    dpi: i32,
    fonts: Fonts,
    bounds: RECT,
}
impl Drop for Panel {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }
}
impl Panel {
    pub(super) fn new(owner: HWND, shared: &Shared, s: &Settings) -> Result<Self> {
        unsafe {
            InitCommonControlsEx(&INITCOMMONCONTROLSEX {
                dwSize: size_of::<INITCOMMONCONTROLSEX>() as u32,
                dwICC: ICC_BAR_CLASSES,
            })
            .ok()?;
            let instance = HINSTANCE(GetModuleHandleW(None)?.0);
            register(instance, PANEL_CLASS, proc::<true>)?;
            register(instance, BODY_CLASS, proc::<false>)?;
            let surface = |class, parent, flags| {
                CreateWindowExW(
                    WS_EX_CONTROLPARENT,
                    class,
                    w!("Settings"),
                    WS_CHILD | WS_CLIPSIBLINGS | WS_CLIPCHILDREN | flags,
                    0,
                    0,
                    1,
                    1,
                    Some(parent),
                    None,
                    Some(instance),
                    Some(ptr::from_ref(shared).cast()),
                )
            };
            let hwnd = surface(PANEL_CLASS, owner, WINDOW_STYLE(0))?;
            let result = (|| -> Result<Self> {
                let wordmark = ctrl(hwnd, w!("STATIC"), "VIce Capture", WORDMARK, 0x0d)?;
                let icon = LoadImageW(
                    Some(instance),
                    PCWSTR(ptr::without_provenance(2)),
                    IMAGE_ICON,
                    216,
                    140,
                    LR_SHARED,
                )?;
                SetWindowLongPtrW(wordmark, GWLP_USERDATA, icon.0 as isize);
                let heading = label(hwnd, "Settings", false)?;
                let subtitle = label(hwnd, "", true)?;
                let close = button(hwnd, "Close", CLOSE)?;
                let center = button(hwnd, "Center", CENTER)?;
                let mut tabs = Vec::new();
                for (i, title) in TABS.iter().enumerate() {
                    tabs.push(button(hwnd, title, TAB + i as u16)?);
                }
                let sections = (0..4)
                    .map(|i| button(hwnd, "", SECTION + i))
                    .collect::<Result<Vec<_>>>()?;
                let body = surface(BODY_CLASS, hwnd, WS_VISIBLE | WS_VSCROLL)?;
                let _ = SetWindowTheme(body, w!("DarkMode_Explorer"), PCWSTR::null());
                let note = label(hwnd, "", true)?;
                let advanced = button(hwnd, "Open JSON", ADVANCED)?;
                let details = button(hwnd, "Advanced", DETAILS)?;
                let apply = button(hwnd, "Apply & save", APPLY)?;
                style(apply, 2);
                let dpi = GetDpiForWindow(owner).max(96) as i32;
                let values: Vec<Vec<String>> = PAGES
                    .iter()
                    .map(|page| page.iter().map(|f| (f.read)(s)).collect())
                    .collect();
                Ok(Self {
                    hwnd,
                    catalog: None,
                    devices: Devices::default(),
                    scan: None,
                    body,
                    wordmark,
                    heading,
                    subtitle,
                    tabs,
                    sections,
                    section: 0,
                    quick: None,
                    close,
                    center,
                    apply,
                    advanced,
                    details,
                    show_details: false,
                    applied: s.clone(),
                    note,
                    rows: vec![],
                    profile_names: s.profiles.iter().map(|p| p.name.clone()).collect(),
                    saved_names: s.profiles.iter().map(|p| p.name.clone()).collect(),
                    selected_profile: s
                        .preferred_profile
                        .or_else(|| crate::profiles::active(s))
                        .unwrap_or(0),
                    next_profile: None,
                    confirm_delete: false,
                    page: 0,
                    baseline: values.clone(),
                    values,
                    scroll: 0,
                    limit: 0,
                    body_height: 0,
                    dpi,
                    fonts: Fonts::new(dpi),
                    bounds: RECT::default(),
                })
            })();
            let mut panel = match result {
                Ok(p) => p,
                Err(e) => {
                    let _ = DestroyWindow(hwnd);
                    return Err(e);
                }
            };
            panel.build_page()?;
            Ok(panel)
        }
    }
    pub(super) fn press_enter(&self, hwnd: HWND, shared: &Shared) {
        unsafe {
            if SendMessageW(hwnd, WM_GETDLGCODE, None, None).0 & DLGC_BUTTON as isize != 0 {
                SendMessageW(hwnd, BM_CLICK, None, None);
            } else {
                shared
                    .commands
                    .borrow_mut()
                    .push(Command::Panel(Event::Click(
                        if self.page == PROFILES && hwnd == self.rows[NEW_PROFILE].controls[0] {
                            FIELD + NEW_PROFILE as u16 * STRIDE + 1
                        } else {
                            APPLY
                        },
                    )));
            }
        }
    }
    pub fn ideal_size(&self) -> (i32, i32) {
        if self.quick.is_some() {
            let rows = self.rows.iter().filter(|r| r.visible).count() as i32;
            (590, TITLE_HEIGHT + rows * ROW + FOOT + 12)
        } else {
            (720, 630)
        }
    }
    pub fn select_quick(&mut self, kind: Quick, settings: &Settings) -> Result<()> {
        self.capture();
        // Toolbar actions can change playback while another panel is open.
        // Refresh untouched fields while carrying pending edits between panels.
        for (page, fields) in PAGES.iter().enumerate() {
            for (i, field) in fields.iter().enumerate() {
                let current = (field.read)(settings);
                if self.values[page][i] == self.baseline[page][i] {
                    self.values[page][i].clone_from(&current);
                }
                self.baseline[page][i] = current;
            }
        }
        self.applied = settings.clone();
        self.quick = Some(kind);
        self.page = match kind {
            Quick::Volume => 2,
            Quick::FrameGen => 0,
            _ => RTX,
        };
        self.scroll = 0;
        self.build_page()?;
        if let Some(control) = self
            .rows
            .iter()
            .zip(PAGES[self.page])
            .find(|(row, field)| row.visible && matches!(field.input, Input::Slider(_, _)))
            .and_then(|(row, _)| row.controls.first())
        {
            unsafe {
                let _ = SetFocus(Some(*control));
            }
        }
        Ok(())
    }
    pub fn select_profiles(&mut self) -> Result<()> {
        self.quick = None;
        self.section = 0;
        self.capture();
        self.page = PROFILES;
        self.confirm_delete = false;
        self.scroll = 0;
        self.build_page()
    }
    pub fn set_catalog(&mut self, catalog: Option<&Arc<ModeCatalog>>) {
        if self.catalog.is_none() && catalog.is_none()
            || self
                .catalog
                .as_ref()
                .zip(catalog)
                .is_some_and(|(a, b)| Arc::ptr_eq(a, b))
            || self.capture_list_open()
        {
            return;
        }
        self.catalog = catalog.cloned();
        self.refresh_mode_list();
    }

    fn capture_list_open(&self) -> bool {
        self.page == CAPTURE
            && self.rows.iter().zip(PAGES[CAPTURE]).any(|(row, field)| {
                matches!(field.input, Input::Device(_) | Input::NativeMode)
                    && unsafe { SendMessageW(row.controls[0], CB_GETDROPPEDSTATE, None, None) }.0
                        != 0
            })
    }

    fn selected_catalog(&self) -> Option<&ModeCatalog> {
        let device = &self.values[CAPTURE][0];
        self.catalog.as_deref().filter(|c| {
            c.request.eq_ignore_ascii_case(device) || c.device_id.eq_ignore_ascii_case(device)
        })
    }

    fn refresh_mode_list(&self) {
        if self.page != CAPTURE {
            return;
        }
        let combo = self.rows[CAP_MODE].controls[0];
        let catalog = self.selected_catalog();
        let prompt = match catalog {
            Some(c) if !c.modes.is_empty() => "Choose a supported mode…",
            None if self.catalog.is_some() => "Apply video input to list modes",
            _ => "Custom input settings",
        };
        unsafe {
            SendMessageW(combo, CB_RESETCONTENT, None, None);
            let append = |s: &str| {
                SendMessageW(
                    combo,
                    CB_ADDSTRING,
                    None,
                    Some(LPARAM(wide(s).as_ptr() as isize)),
                )
            };
            append(prompt);
            if let Some(c) = catalog {
                for mode in &c.modes {
                    append(&format!(
                        "{} × {} · {} FPS · {}",
                        mode.width,
                        mode.height,
                        mode.fps_label(),
                        mode.format.label()
                    ));
                }
            }
            let _ = EnableWindow(combo, catalog.is_some_and(|c| !c.modes.is_empty()));
        }
        self.sync_mode_selection();
    }

    fn sync_mode_selection(&self) {
        if self.page != CAPTURE {
            return;
        }
        let v = &self.values[CAPTURE];
        let width = v[CAP_WIDTH].parse::<u32>().ok();
        let height = v[CAP_HEIGHT].parse::<u32>().ok();
        let fps = v[CAP_RATE].parse::<f64>().ok();
        let format = v[CAP_FORMAT]
            .parse::<usize>()
            .ok()
            .and_then(|i| FORMATS.get(i));
        let selected = self.selected_catalog().and_then(|c| {
            c.modes.iter().position(|m| {
                v[CAP_NEAREST] == "0"
                    && width == Some(m.width)
                    && height == Some(m.height)
                    && fps.is_some_and(|f| (m.fps() - f).abs() < 0.0001)
                    && format == Some(&m.format.label())
            })
        });
        unsafe {
            SendMessageW(
                self.rows[CAP_MODE].controls[0],
                CB_SETCURSEL,
                Some(WPARAM(selected.map_or(0, |i| i + 1))),
                None,
            );
        }
    }

    pub fn poll_devices(&mut self) {
        if let Some(scan) = &self.scan
            && !self.capture_list_open()
            && let Ok(devices) = scan.try_recv()
        {
            self.scan = None;
            self.devices = devices;
            if self.page == CAPTURE {
                self.capture();
                for (i, row) in self.rows.iter_mut().enumerate() {
                    if let Input::Device(kind) = PAGES[CAPTURE][i].input {
                        let value = &self.values[CAPTURE][i];
                        row.keys = fill_device_combo(
                            row.controls[0],
                            self.devices.choices(kind, value),
                            value,
                        );
                    }
                }
                if let Some(error) = self.devices.errors.first() {
                    self.note(error);
                }
            }
        }
    }
    pub fn show_runtimes(&self, settings: &Settings, nvidia: bool) {
        if self.page != 1 {
            return;
        }
        if let Some((_, row)) = PAGES[self.page]
            .iter()
            .zip(&self.rows)
            .find(|(field, _)| matches!(field.input, Input::ScanNvidia))
        {
            let text = if !nvidia {
                "Select an NVIDIA preview GPU".to_owned()
            } else {
                settings.nvidia_runtimes.as_ref().map_or_else(
                    || "Look for installed NVIDIA effects".into(),
                    |r| r.summary(),
                )
            };
            if caption(row.hint) != text {
                set_text(row.hint, &text);
            }
        }
    }
    pub fn show_trial(&self, trial: &crate::trial::Trial) {
        if self.page != RTX {
            return;
        }
        for (row, f) in self.rows.iter().zip(PAGES[RTX]) {
            let (window, line) = match f.input {
                Input::Benchmark => (row.hint, &trial.lines[0]),
                Input::Reading(index) => (row.controls[0], &trial.lines[index]),
                _ => continue,
            };
            if caption(window) != *line {
                set_text(window, line);
            }
            if matches!(f.input, Input::Benchmark) {
                let name = if trial.active() {
                    "Cancel test"
                } else {
                    "Compare latency"
                };
                if caption(row.controls[0]) != name {
                    set_text(row.controls[0], name);
                }
            }
        }
    }
    pub fn first_tab(&self) -> HWND {
        self.tabs[self.page]
    }
    pub fn note(&self, message: &str) {
        set_text(self.note, message)
    }
    pub fn status(
        &self,
        fg: &str,
        rtx: &str,
        audio: &str,
        capture: &str,
        profile: &str,
        adapter: &str,
    ) {
        let message = match self.quick {
            Some(Quick::Neural) if rtx.starts_with("Native HDR10") => {
                "HDR preserves bright highlights. SDR uses the tone-mapped picture."
            }
            Some(Quick::Rtx) if rtx.starts_with("Native HDR10") => {
                "Choose 10-bit HDR or tone-mapped SDR for super resolution."
            }
            Some(Quick::Rtx | Quick::Neural) => rtx,
            Some(Quick::FrameGen) => fg,
            Some(_) => "Close saves your changes. Esc discards them.",
            None => match self.page {
                0 => fg,
                1 => rtx,
                2 => audio,
                3 => "Choose when the toolbar and shortcuts appear.",
                CAPTURE => capture,
                PROFILES => profile,
                super::fields::COMPARE => {
                    "Hold C during playback to compare the original capture with your effects."
                }
                _ => adapter,
            },
        };
        if caption(self.subtitle) != message {
            set_text(self.subtitle, message)
        }
    }
    fn build_page(&mut self) -> Result<()> {
        unsafe {
            for row in self.rows.drain(..) {
                for h in [row.name, row.hint].into_iter().chain(row.controls) {
                    let _ = DestroyWindow(h);
                }
            }
            for (i, &tab) in self.tabs.iter().enumerate() {
                style(tab, if i == self.page { 4 } else { 3 })
            }
            for (i, f) in PAGES[self.page].iter().enumerate() {
                let base = FIELD + (i as u16) * STRIDE;
                let value = &self.values[self.page][i];
                let name = label(self.body, f.label, false)?;
                let hint = label(self.body, f.hint, true)?;
                let mut controls = Vec::new();
                let mut keys = Vec::new();
                match f.input {
                    Input::Choices(labels) => {
                        for (index, &text) in labels.iter().enumerate() {
                            let h = button(self.body, text, base + index as u16)?;
                            style(h, isize::from(value == &index.to_string()));
                            controls.push(h);
                        }
                    }
                    Input::Device(_)
                    | Input::Selector(_)
                    | Input::NativeMode
                    | Input::ProfileList => {
                        let combo = ctrl(
                            self.body,
                            w!("COMBOBOX"),
                            "",
                            base,
                            WS_TABSTOP.0
                                | WS_VSCROLL.0
                                | CBS_DROPDOWNLIST as u32
                                | CBS_HASSTRINGS as u32,
                        )?;
                        let _ = SetWindowTheme(combo, w!("DarkMode_CFD"), PCWSTR::null());
                        if let Input::Device(kind) = f.input {
                            keys =
                                fill_device_combo(combo, self.devices.choices(kind, value), value);
                        }
                        if let Input::Selector(labels) = f.input {
                            let items = labels
                                .iter()
                                .enumerate()
                                .map(|(i, name)| (i.to_string(), (*name).to_owned()))
                                .collect();
                            keys = fill_device_combo(combo, items, value);
                        }
                        if let Input::ProfileList = f.input {
                            let choices = self
                                .profile_names
                                .iter()
                                .enumerate()
                                .map(|(i, name)| (i.to_string(), format!("{} · {name}", i + 1)))
                                .collect();
                            fill_device_combo(combo, choices, &self.selected_profile.to_string());
                            let _ = EnableWindow(combo, !self.profile_names.is_empty());
                        }
                        controls.push(combo);
                    }
                    Input::Benchmark => controls.push(button(self.body, "Compare latency", base)?),
                    Input::ResyncCapture => controls.push(button(self.body, "Refresh card", base)?),
                    Input::ScanNvidia => controls.push(button(self.body, "Scan again", base)?),
                    Input::SetupNeural => controls.push(button(self.body, "Set up DLSS 5", base)?),
                    Input::Reading(_) => controls.push(label(self.body, "—", false)?),
                    Input::ProfileName | Input::NewProfile => {
                        let existing = matches!(f.input, Input::ProfileName);
                        let text = if existing {
                            self.profile_names
                                .get(self.selected_profile)
                                .map_or("", String::as_str)
                        } else {
                            value
                        };
                        let h = ctrl(
                            self.body,
                            w!("EDIT"),
                            text,
                            base,
                            WS_TABSTOP.0 | WS_BORDER.0 | ES_AUTOHSCROLL as u32,
                        )?;
                        SendMessageW(h, EM_SETLIMITTEXT, Some(WPARAM(64)), None);
                        controls.push(h);
                        if existing {
                            let _ = EnableWindow(h, !self.profile_names.is_empty());
                        } else {
                            controls.push(button(self.body, "Create", base + 1)?);
                        }
                    }
                    Input::ProfileActions => {
                        let len = self.profile_names.len();
                        for (j, name) in ["Load", "Save here", "Move up", "Move down", "Delete"]
                            .iter()
                            .enumerate()
                        {
                            let h = button(self.body, name, base + j as u16)?;
                            let enabled = len > 0
                                && match j {
                                    2 => self.selected_profile > 0,
                                    3 => self.selected_profile + 1 < len,
                                    _ => true,
                                };
                            let _ = EnableWindow(h, enabled);
                            controls.push(h);
                        }
                    }
                    Input::Text | Input::Number | Input::Slider(_, _) => {
                        if let Input::Slider(min, max) = f.input {
                            let bar = ctrl(
                                self.body,
                                TRACKBAR_CLASSW,
                                "",
                                base,
                                WS_TABSTOP.0 | TBS_NOTICKS,
                            )?;
                            let _ = SetWindowTheme(bar, w!("DarkMode_Explorer"), PCWSTR::null());
                            SendMessageW(
                                bar,
                                TBM_SETRANGE,
                                None,
                                Some(LPARAM(((max << 16) | min) as isize)),
                            );
                            let pos: u32 = value.parse().unwrap_or(min);
                            SendMessageW(
                                bar,
                                TBM_SETPOS,
                                Some(WPARAM(1)),
                                Some(LPARAM(pos as isize)),
                            );
                            controls.push(bar);
                        }
                        let h = ctrl(
                            self.body,
                            w!("EDIT"),
                            value,
                            base + controls.len() as u16,
                            WS_TABSTOP.0 | WS_BORDER.0 | ES_AUTOHSCROLL as u32 | ES_CENTER as u32,
                        )?;
                        SendMessageW(
                            h,
                            EM_SETLIMITTEXT,
                            Some(WPARAM(if matches!(f.input, Input::Text) {
                                4096
                            } else {
                                24
                            })),
                            None,
                        );
                        controls.push(h);
                    }
                }
                self.rows.push(Row {
                    visible: true,
                    keys,
                    name,
                    hint,
                    controls,
                });
            }
            self.refresh_mode_list();
            self.refresh_tiers();
            self.refresh_fixed_controls();
            self.apply_fonts();
            self.refresh_visibility();
        }
        Ok(())
    }
    fn refresh_visibility(&mut self) {
        let fields = PAGES[self.page];
        let mut draft = self.applied.clone();
        for (i, field) in fields.iter().enumerate() {
            if self.values[self.page][i] != self.baseline[self.page][i]
                && matches!(
                    field.input,
                    Input::Choices(_) | Input::Selector(_) | Input::Device(_)
                )
            {
                let _ = (field.write)(&mut draft, &self.values[self.page][i]);
            }
        }
        let groups = super::fields::sections(self.page);
        let show = |h: HWND, v: bool| unsafe {
            let _ = ShowWindow(h, if v { SW_SHOWNA } else { SW_HIDE });
        };
        for &tab in &self.tabs {
            show(tab, self.quick.is_none());
        }
        for (i, &b) in self.sections.iter().enumerate() {
            if let Some(name) = groups.get(i) {
                set_text(b, name);
                style(b, isize::from(i == self.section));
            }
            show(b, self.quick.is_none() && i < groups.len());
        }
        let title = match self.quick {
            Some(Quick::Rtx) => "RTX settings",
            Some(Quick::Neural) => "DLSS 5 settings",
            Some(Quick::Filter) => "Sharpening",
            Some(Quick::Volume) => "Sound",
            Some(Quick::FrameGen) => "Frame generation",
            None => "Settings",
        };
        set_text(self.heading, title);
        let profile = draft.preferred_profile.and_then(|i| draft.profiles.get(i));
        set_text(
            self.apply,
            if profile.is_some() {
                "Save to profile"
            } else {
                "Save settings"
            },
        );
        show(self.apply, self.page != PROFILES || self.show_details);
        set_text(
            self.details,
            if self.quick.is_some() {
                "All settings"
            } else if self.show_details {
                "Fewer options"
            } else if self.page == PROFILES {
                "Manage"
            } else {
                "More options"
            },
        );
        for (row, field) in self.rows.iter_mut().zip(fields) {
            if self.page == RTX && field.label == "Upscaling filter" {
                set_text(
                    row.hint,
                    if draft.scale == Scale::Fsr31 && draft.hdr != crate::config::Hdr::Off {
                        "When scaling HDR frames, VIce uses FSR 1."
                    } else {
                        field.hint
                    },
                );
            }
            let included = if let Some(q) = self.quick {
                field.quick == Some(q)
            } else {
                (self.show_details || !field.detail) && field.in_section(self.page, self.section)
            };
            let visible = included
                && ((field.applies)(&draft)
                    || matches!(self.quick, Some(Quick::Rtx | Quick::Neural)));
            if matches!(field.input, Input::ProfileActions) {
                for (i, &h) in row.controls.iter().enumerate() {
                    show(h, visible && (self.show_details || !matches!(i, 2 | 3)));
                }
            }
            if row.visible != visible {
                row.visible = visible;
                for h in [row.name, row.hint]
                    .into_iter()
                    .chain(row.controls.iter().copied())
                {
                    unsafe {
                        let _ = ShowWindow(h, if visible { SW_SHOWNA } else { SW_HIDE });
                    }
                }
            }
        }
        unsafe {
            let _ = ShowWindow(
                self.advanced,
                if self.show_details && self.quick.is_none() {
                    SW_SHOWNA
                } else {
                    SW_HIDE
                },
            );
        }
        style(self.details, isize::from(self.show_details));
        self.layout();
    }

    fn refresh_fixed_controls(&self) {
        use super::fields::{FG_CADENCE, FG_MULTIPLIER, FG_OUTPUT};
        if self.page == 0 {
            let fixed = self.values[0][FG_OUTPUT] == "0";
            let experimental = self.values[0][1]
                .parse::<usize>()
                .is_ok_and(|index| index >= 3);
            for index in [FG_MULTIPLIER, FG_CADENCE] {
                for (choice, &button) in self.rows[index].controls.iter().enumerate() {
                    unsafe {
                        let capped = experimental && index == FG_MULTIPLIER;
                        let _ = EnableWindow(button, fixed && (!capped || choice == 0));
                        if index == FG_MULTIPLIER {
                            style(
                                button,
                                isize::from(if capped {
                                    choice == 0
                                } else {
                                    self.values[0][index] == choice.to_string()
                                }),
                            );
                        }
                    }
                }
            }
        }
    }
    fn refresh_tiers(&self) {
        if self.page == RTX {
            let family = self.values[RTX][FAMILY].parse().unwrap_or(0);
            for (index, &hwnd) in self.rows[TIER].controls.iter().enumerate() {
                unsafe {
                    let _ = EnableWindow(hwnd, available_tier(family, index) == index);
                }
                style(
                    hwnd,
                    isize::from(self.values[RTX][TIER] == index.to_string()),
                );
            }
        }
    }
    fn apply_fonts(&self) {
        font(self.heading, self.fonts.heading);
        font(self.subtitle, self.fonts.small);
        font(self.note, self.fonts.small);
        for &h in self.tabs.iter().chain(&self.sections).chain([
            &self.center,
            &self.close,
            &self.details,
            &self.advanced,
            &self.apply,
        ]) {
            font(h, self.fonts.strong);
        }
        for row in &self.rows {
            font(row.name, self.fonts.strong);
            font(row.hint, self.fonts.small);
            for &h in &row.controls {
                font(h, self.fonts.body);
            }
        }
    }
    fn px(&self, v: i32) -> i32 {
        (v * self.dpi + 48) / 96
    }
    fn place(&self, h: HWND, x: i32, y: i32, w: i32, height: i32) {
        unsafe {
            let _ = SetWindowPos(
                h,
                None,
                self.px(x),
                self.px(y),
                self.px(w.max(1)),
                self.px(height.max(1)),
                SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOCOPYBITS | SWP_NOREDRAW,
            );
        }
    }
    pub fn position(&mut self, bounds: RECT, dpi: i32) -> Result<()> {
        if self.bounds == bounds && self.dpi == dpi {
            return Ok(());
        }
        let resize = self.dpi != dpi
            || self.bounds.right - self.bounds.left != bounds.right - bounds.left
            || self.bounds.bottom - self.bounds.top != bounds.bottom - bounds.top;
        if self.dpi != dpi {
            self.dpi = dpi;
            let previous = std::mem::replace(&mut self.fonts, Fonts::new(dpi));
            self.apply_fonts();
            drop(previous);
        }
        unsafe {
            SetWindowPos(
                self.hwnd,
                Some(HWND_TOP),
                bounds.left,
                bounds.top,
                bounds.right - bounds.left,
                bounds.bottom - bounds.top,
                SWP_SHOWWINDOW | SWP_NOACTIVATE | if resize { SWP_NOCOPYBITS } else { SWP_NOSIZE },
            )?;
        }
        self.bounds = bounds;
        if resize {
            self.layout();
        }
        Ok(())
    }
    pub fn overlaps(&self, screen: RECT) -> bool {
        let mut r = RECT::default();
        unsafe { GetWindowRect(self.hwnd, &mut r) }.is_ok()
            && screen.right > r.left
            && screen.left < r.right
            && screen.bottom > r.top
            && screen.top < r.bottom
    }
    fn layout(&mut self) {
        let w = (self.bounds.right - self.bounds.left) * 96 / self.dpi;
        let h = (self.bounds.bottom - self.bounds.top) * 96 / self.dpi;
        if w < 100 || h < 100 {
            return;
        }
        self.place(self.wordmark, 20, 9, 75, 49);
        self.place(self.heading, 108, 8, w - 268, 31);
        self.place(self.subtitle, 109, 45, w - 138, 18);
        self.place(self.center, w - 152, 15, 62, 30);
        self.place(self.close, w - 83, 15, 62, 30);
        let tab_w = (w - 40) / TABS.len() as i32;
        for (i, &t) in self.tabs.iter().enumerate() {
            self.place(t, 20 + i as i32 * tab_w, 67, tab_w - 3, 32);
        }
        let groups = super::fields::sections(self.page);
        let head = if self.quick.is_some() {
            TITLE_HEIGHT
        } else if groups.is_empty() {
            HEAD
        } else {
            let each = (w - 40) / groups.len() as i32;
            for (i, &b) in self.sections.iter().take(groups.len()).enumerate() {
                self.place(b, 20 + i as i32 * each, HEAD, each - 4, 27);
            }
            HEAD + 36
        };
        self.body_height = (h - head - FOOT).max(1);
        self.place(self.body, 1, head, w - 2, self.body_height);
        let detail_left = if self.show_details && self.quick.is_none() {
            w - 333
        } else {
            w - 232
        };
        self.place(self.note, 20, h - 36, detail_left - 30, 24);
        self.place(self.details, detail_left, h - 43, 92, 31);
        self.place(self.advanced, w - 232, h - 43, 92, 31);
        self.place(self.apply, w - 132, h - 43, 112, 31);
        let count = self.rows.iter().filter(|row| row.visible).count() as i32;
        self.limit = (count * ROW + 8 - self.body_height).max(0);
        self.scroll = self.scroll.clamp(0, self.limit);
        unsafe {
            SetScrollInfo(
                self.body,
                SB_VERT,
                &SCROLLINFO {
                    cbSize: size_of::<SCROLLINFO>() as u32,
                    fMask: SIF_PAGE | SIF_RANGE | SIF_POS,
                    nMin: 0,
                    nMax: count * ROW + 7,
                    nPage: self.body_height as u32,
                    nPos: self.scroll,
                    ..Default::default()
                },
                true,
            );
        }
        let mut area = RECT::default();
        unsafe {
            let _ = GetClientRect(self.body, &mut area);
        }
        let bw = area.right * 96 / self.dpi;
        let split = (bw * 47 / 100).max(225);
        for (position, (i, row)) in self
            .rows
            .iter()
            .enumerate()
            .filter(|(_, row)| row.visible)
            .enumerate()
        {
            let top = 5 + position as i32 * ROW - self.scroll;
            self.place(row.name, 20, top + 3, split - 30, 19);
            self.place(row.hint, 20, top + 23, split - 25, 18);
            let field = &PAGES[self.page][i].input;
            let compact_actions = matches!(field, Input::ProfileActions) && !self.show_details;
            let n = if compact_actions {
                3
            } else {
                row.controls.len() as i32
            };
            let right = bw - 19;
            for (j, &item) in row.controls.iter().enumerate() {
                let j = if compact_actions {
                    match j {
                        2 | 3 => continue,
                        4 => 2,
                        _ => j,
                    }
                } else {
                    j
                };
                let start = if matches!(field, Input::Number) {
                    right - 108
                } else {
                    split
                };
                if matches!(field, Input::NewProfile | Input::Slider(_, _)) {
                    let entry_width = if matches!(field, Input::NewProfile) {
                        78
                    } else {
                        58
                    };
                    let (left, width) = if j == 0 {
                        (start, right - start - entry_width - 8)
                    } else {
                        (right - entry_width, entry_width)
                    };
                    self.place(item, left, top + 8, width, 28);
                    continue;
                }
                let x = start + (right - start) * j as i32 / n;
                let end = start + (right - start) * (j as i32 + 1) / n;
                self.place(
                    item,
                    x,
                    top + 8,
                    end - x - if n > 1 { 3 } else { 0 },
                    if matches!(
                        field,
                        Input::Device(_)
                            | Input::Selector(_)
                            | Input::NativeMode
                            | Input::ProfileList
                    ) {
                        260
                    } else if matches!(field, Input::Number | Input::Text) {
                        24
                    } else {
                        30
                    },
                );
            }
        }
        unsafe {
            // The panel and body clip their children. Moving rows can expose pixels
            // under a different control, including after rebuilding at a saved scroll offset.
            let _ = RedrawWindow(
                Some(self.hwnd),
                None,
                None,
                RDW_INVALIDATE | RDW_ERASE | RDW_FRAME | RDW_ALLCHILDREN,
            );
        }
    }
    fn capture(&mut self) -> bool {
        let mut edited = false;
        for (i, row) in self.rows.iter().enumerate() {
            let h = row.controls[0];
            let value = match PAGES[self.page][i].input {
                Input::Number | Input::Text | Input::NewProfile => Some(caption(h)),
                Input::ProfileName => {
                    if let Some(name) = self.profile_names.get_mut(self.selected_profile) {
                        let text = caption(h);
                        if text != *name {
                            *name = text;
                            edited = true;
                        }
                    }
                    None
                }
                Input::Slider(min, max) => {
                    let text = caption(row.controls[1]);
                    if self.values[self.page][i] != text
                        && let Ok(pos) = text.trim().parse::<u32>()
                        && (min..=max).contains(&pos)
                    {
                        unsafe {
                            SendMessageW(
                                h,
                                TBM_SETPOS,
                                Some(WPARAM(1)),
                                Some(LPARAM(pos as isize)),
                            );
                        }
                    }
                    Some(text)
                }
                Input::Device(_) | Input::Selector(_) => unsafe {
                    if SendMessageW(h, CB_GETDROPPEDSTATE, None, None).0 != 0 {
                        None
                    } else {
                        let idx = SendMessageW(h, CB_GETCURSEL, None, None).0 as usize;
                        row.keys.get(idx).cloned()
                    }
                },
                _ => None,
            };
            if let Some(value) = value
                && self.values[self.page][i] != value
            {
                self.values[self.page][i] = value;
                edited = true;
            }
        }
        edited
    }
    pub fn has_pending_edits(&mut self) -> bool {
        self.capture();
        self.values != self.baseline || self.profile_names != self.saved_names
    }

    fn dirty(&self) {
        self.note(
            if self.values != self.baseline || self.profile_names != self.saved_names {
                "Close to save · Esc to discard"
            } else {
                ""
            },
        )
    }
    pub fn hud_placed(&mut self, settings: &Settings) -> Result<()> {
        use super::fields::{HUD_PAGE, HUD_POSITION, HUD_SIZE};
        self.capture();
        for i in [HUD_POSITION, HUD_SIZE] {
            let value = (PAGES[HUD_PAGE][i].read)(settings);
            self.baseline[HUD_PAGE][i] = value.clone();
            self.values[HUD_PAGE][i] = value;
        }
        if self.page == HUD_PAGE {
            self.build_page()?;
        }
        self.dirty();
        Ok(())
    }

    pub fn saved(&mut self, s: &Settings) -> Result<()> {
        self.applied = s.clone();
        self.baseline = PAGES
            .iter()
            .map(|p| p.iter().map(|f| (f.read)(s)).collect())
            .collect();
        self.values = self.baseline.clone();
        self.profile_names = s.profiles.iter().map(|p| p.name.clone()).collect();
        self.saved_names.clone_from(&self.profile_names);
        self.selected_profile = self
            .next_profile
            .take()
            .unwrap_or(self.selected_profile)
            .min(self.profile_names.len().saturating_sub(1));
        self.confirm_delete = false;
        self.build_page()?;
        self.note("Settings saved");
        Ok(())
    }
    fn apply_profile_edits(&mut self, next: &mut Settings, id: u16) -> Result<Option<usize>> {
        let slot = self.selected_profile;
        let create = id == FIELD + NEW_PROFILE as u16 * STRIDE + 1;
        let action = id
            .checked_sub(FIELD + PROFILE_ACTIONS as u16 * STRIDE)
            .filter(|n| *n < 5);
        for (index, (profile, name)) in next
            .profiles
            .iter_mut()
            .zip(&self.profile_names)
            .enumerate()
        {
            if action == Some(4) && index == slot {
                continue;
            }
            if !crate::profiles::valid_name(name.trim()) {
                self.selected_profile = index;
                self.page = PROFILES;
                self.build_page()?;
                unsafe {
                    let _ = SetFocus(Some(self.rows[PROFILE_NAME].controls[0]));
                }
                self.note("Enter a profile name of 1–32 characters.");
                return Ok(None);
            }
            profile.name = name.trim().to_owned();
        }
        let mut select = slot;
        if create {
            let name = self.values[PROFILES][NEW_PROFILE].trim();
            if !crate::profiles::valid_name(name) {
                self.note("Give the new profile a name of 1–32 characters.");
                unsafe {
                    let _ = SetFocus(Some(self.rows[NEW_PROFILE].controls[0]));
                }
                return Ok(None);
            }
            select = next.profiles.len();
            next.preferred_profile = Some(select);
            next.profiles
                .push(crate::profiles::Profile::capture(name.to_owned(), next));
        } else if let Some(action) = action {
            if slot >= next.profiles.len() {
                return Ok(None);
            }
            match action {
                0 => {
                    crate::profiles::recall(next, slot);
                }
                1 => {
                    // Keep the scope of an existing profile unless the user explicitly changes it.
                    let saved_scope = next.profile_scope;
                    if self.values[PROFILES].last() == self.baseline[PROFILES].last() {
                        next.profile_scope = next.profiles[slot].scope();
                    }
                    next.profiles[slot] =
                        crate::profiles::Profile::capture(next.profiles[slot].name.clone(), next);
                    next.profile_scope = saved_scope;
                    next.preferred_profile = Some(slot);
                }
                2 if slot > 0 => {
                    select = slot - 1;
                    crate::profiles::move_profile(next, slot, select);
                }
                3 if slot + 1 < next.profiles.len() => {
                    select = slot + 1;
                    crate::profiles::move_profile(next, slot, select);
                }
                4 if self.confirm_delete => {
                    crate::profiles::remove_profile(next, slot);
                }
                4 => {
                    self.confirm_delete = true;
                    set_text(self.rows[PROFILE_ACTIONS].controls[4], "Confirm");
                    self.note(&format!(
                        "Delete “{}”? Click Confirm to remove it.",
                        next.profiles[slot].name
                    ));
                    return Ok(None);
                }
                _ => return Ok(None),
            }
        }
        Ok(Some(select))
    }
    fn scroll_to(&mut self, y: i32) {
        let v = y.clamp(0, self.limit);
        if v != self.scroll {
            self.scroll = v;
            self.layout();
        }
    }
    fn reveal_row(&mut self, i: usize) {
        if !self.rows.get(i).is_some_and(|r| r.visible) {
            return;
        }
        let y = self.rows[..i].iter().filter(|r| r.visible).count() as i32 * ROW;
        if y < self.scroll {
            self.scroll_to(y)
        } else if y + ROW > self.scroll + self.body_height {
            self.scroll_to(y + ROW - self.body_height);
        }
    }
    pub(super) fn event(
        &mut self,
        event: Event,
        s: &Settings,
        shared: &Shared,
    ) -> Result<Option<Settings>> {
        match event {
            Event::Scroll(d) => self.scroll_to(self.scroll + d),
            Event::ScrollTo(y) => self.scroll_to(y),
            Event::Focus(id) if id >= FIELD => self.reveal_row(((id - FIELD) / STRIDE) as usize),
            Event::Focus(_) => {}
            Event::Strength(id) => {
                if let Some(field) = id
                    .checked_sub(FIELD)
                    .and_then(|id| PAGES[self.page].get((id / STRIDE) as usize))
                {
                    let target = match field.label {
                        "Color look" => "Color look strength",
                        "Final sharpening" => "Sharpening strength",
                        "Upscaling filter" => "Filter sharpness",
                        "Record game audio" => "Game recording level",
                        "Mic input" => "Mic recording level",
                        "RTX Video Super Resolution" => "RTX strength",
                        "DLSS 5 neural rendering" => "DLSS 5 blend",
                        _ => return Ok(None),
                    };
                    if let Some(index) = self
                        .rows
                        .iter()
                        .zip(PAGES[self.page])
                        .position(|(r, f)| r.visible && f.label == target)
                    {
                        self.reveal_row(index);
                        unsafe {
                            let edit = self.rows[index].controls[1];
                            let _ = SetFocus(Some(edit));
                            SendMessageW(edit, EM_SETSEL, Some(WPARAM(0)), Some(LPARAM(-1)));
                        }
                    } else if matches!(
                        field.quick,
                        Some(Quick::Rtx | Quick::Neural | Quick::Filter)
                    ) {
                        self.select_quick(field.quick.unwrap(), s)?;
                    } else {
                        self.note("Enable this effect or input to adjust its level.");
                    }
                }
            }
            Event::Edited => {
                if self.capture() {
                    self.sync_mode_selection();
                    self.dirty();
                }
            }
            // Commands from an already rebuilt page may have the same field IDs.
            Event::Selection(source, id, _)
                if unsafe { GetDlgItem(Some(self.body), i32::from(id)) }.ok() != Some(source) => {}
            Event::Selection(_, id, index)
                if self.page == PROFILES && id == FIELD + PROFILE_LIST as u16 * STRIDE =>
            {
                if index >= 0 && (index as usize) < self.profile_names.len() {
                    self.capture();
                    self.selected_profile = index as usize;
                    self.confirm_delete = false;
                    self.build_page()?;
                    self.dirty();
                }
            }
            Event::Selection(_, id, index) => {
                let old_device = self.values[CAPTURE][0].clone();
                self.capture();
                self.refresh_fixed_controls();
                if self.page == CAPTURE && id == FIELD + CAP_MODE as u16 * STRIDE {
                    if index > 0
                        && let Some(mode) = self
                            .selected_catalog()
                            .and_then(|c| c.modes.get(index as usize - 1))
                            .copied()
                    {
                        let draft = &mut self.values[CAPTURE];
                        draft[CAP_WIDTH] = mode.width.to_string();
                        draft[CAP_HEIGHT] = mode.height.to_string();
                        draft[CAP_RATE] = mode.fps().to_string();
                        draft[CAP_FORMAT] = FORMATS
                            .iter()
                            .position(|f| *f == mode.format.label())
                            .unwrap()
                            .to_string();
                        draft[CAP_NEAREST] = "0".into();
                        for i in [CAP_WIDTH, CAP_HEIGHT, CAP_RATE] {
                            set_text(self.rows[i].controls[0], &draft[i]);
                        }
                        for i in [CAP_FORMAT, CAP_NEAREST] {
                            for (j, &button) in self.rows[i].controls.iter().enumerate() {
                                style(button, isize::from(draft[i] == j.to_string()));
                            }
                        }
                        self.sync_mode_selection();
                    }
                } else if old_device != self.values[CAPTURE][0] {
                    self.refresh_mode_list();
                }
                self.refresh_visibility();
                self.dirty();
            }
            Event::Click(id) if (SECTION..SECTION + 4).contains(&id) => {
                let index = (id - SECTION) as usize;
                if index < super::fields::sections(self.page).len() {
                    self.capture();
                    self.section = index;
                    self.scroll = 0;
                    self.refresh_visibility();
                }
            }
            Event::Click(DETAILS) => {
                self.capture();
                if let Some(q) = self.quick.take() {
                    self.section = match q {
                        Quick::Rtx | Quick::Volume => 1,
                        Quick::Neural => 2,
                        _ => 0,
                    };
                } else {
                    self.show_details = !self.show_details;
                }
                self.scroll = 0;
                self.refresh_visibility();
            }
            Event::Click(CENTER) => {
                if shared.panel_position.take().is_some() {
                    shared
                        .commands
                        .borrow_mut()
                        .push(Command::PlaceSettings(None));
                }
            }
            Event::Click(ADVANCED) => shared.commands.borrow_mut().push(Command::EditConfig),
            Event::Click(id)
                if matches!(id, APPLY | CLOSE)
                    || self.page == PROFILES
                        && id >= FIELD
                        && ((id - FIELD) / STRIDE == PROFILE_ACTIONS as u16
                            || id == FIELD + NEW_PROFILE as u16 * STRIDE + 1) =>
            {
                self.capture();
                if id == CLOSE && !self.values[PROFILES][NEW_PROFILE].trim().is_empty() {
                    self.quick = None;
                    self.page = PROFILES;
                    self.build_page()?;
                    self.note("Click Create to keep the new profile, or clear its name to close.");
                    return Ok(None);
                }
                let mut next = s.clone();
                for (p, page) in PAGES.iter().enumerate() {
                    for (i, f) in page.iter().enumerate() {
                        if self.values[p][i] == self.baseline[p][i] {
                            continue;
                        }
                        if let Err(error) = (f.write)(&mut next, &self.values[p][i]) {
                            if !(f.applies)(&next) {
                                continue;
                            }
                            self.quick = None;
                            self.section = (0..super::fields::sections(p).len())
                                .find(|&i| f.in_section(p, i))
                                .unwrap_or(0);
                            self.show_details |= f.detail;
                            if self.page != p {
                                self.page = p;
                                self.build_page()?;
                            }
                            self.refresh_visibility();
                            self.reveal_row(i);
                            unsafe {
                                let _ = SetFocus(self.rows[i].controls.last().copied());
                            }
                            self.note(&format!("{} · {error}", f.label));
                            return Ok(None);
                        }
                    }
                }
                let Some(select) = self.apply_profile_edits(&mut next, id)? else {
                    return Ok(None);
                };
                if let Some(catalog) = self.catalog.as_deref().filter(|c| {
                    c.request.eq_ignore_ascii_case(&next.device)
                        || c.device_id.eq_ignore_ascii_case(&next.device)
                }) && (s.device != next.device
                    || s.width != next.width
                    || s.height != next.height
                    || s.fps != next.fps
                    || s.pixel_format != next.pixel_format
                    || s.auto_capture_mode != next.auto_capture_mode)
                    && let Some(reason) = catalog.unsupported(&next)
                {
                    self.quick = None;
                    self.section = 0;
                    self.page = CAPTURE;
                    self.build_page()?;
                    self.reveal_row(CAP_MODE);
                    self.note(&reason);
                    return Ok(None);
                }
                if next.color_look == crate::looks::Look::Cube
                    && next.color_strength > 0
                    && (s.color_look != next.color_look
                        || s.cube_path != next.cube_path
                        || s.color_strength == 0)
                    && let Err(e) = crate::looks::Lut::load(&next.cube_path)
                {
                    self.note(&format!("Choose a valid custom LUT · {e}"));
                    return Ok(None);
                }
                if next.clip_before + next.clip_after == 0
                    || next.nvenc_before + next.nvenc_after == 0
                {
                    self.note("Choose at least one second before or after F4");
                    return Ok(None);
                }
                if matches!(id, APPLY | CLOSE) {
                    crate::profiles::update_loaded(&mut next);
                }
                self.next_profile = Some(select);
                return Ok(Some(next));
            }
            Event::Click(id) if (TAB..TAB + TABS.len() as u16).contains(&id) => {
                self.capture();
                self.page = (id - TAB) as usize;
                self.quick = None;
                self.section = 0;
                self.confirm_delete = false;
                if self.page == CAPTURE {
                    match Devices::scan() {
                        Ok(scan) => self.scan = Some(scan),
                        Err(e) => self.note(&format!("Device scan failed · {e}")),
                    }
                }
                self.scroll = 0;
                self.build_page()?;
                self.dirty();
            }
            Event::Click(id) if id >= FIELD => {
                let i = ((id - FIELD) / STRIDE) as usize;
                let index = ((id - FIELD) % STRIDE) as usize;
                if self.rows.get(i).is_some() {
                    let command = match PAGES[self.page][i].input {
                        Input::Benchmark => Some(Command::Benchmark),
                        Input::ResyncCapture => Some(Command::ResyncCapture),
                        Input::ScanNvidia => Some(Command::ScanNvidia),
                        Input::SetupNeural => Some(Command::SetupNeural),
                        _ => None,
                    };
                    if let Some(command) = command {
                        shared.commands.borrow_mut().push(command);
                        return Ok(None);
                    }
                }
                if let Some(row) = self.rows.get(i)
                    && matches!(PAGES[self.page][i].input, Input::Choices(_))
                    && index < row.controls.len()
                {
                    self.values[self.page][i] = index.to_string();
                    if self.page == 0 && i == super::fields::FG_OUTPUT {
                        if index != 0 {
                            self.values[0][0] = "1".into();
                            for (choice, &button) in self.rows[0].controls.iter().enumerate() {
                                style(button, isize::from(choice == 1));
                            }
                        }
                        self.refresh_fixed_controls();
                    }
                    if self.page == RTX && i == FAMILY {
                        let tier = self.values[RTX][TIER].parse()?;
                        self.values[RTX][TIER] = available_tier(index, tier).to_string();
                        self.refresh_tiers();
                    }
                    for (j, &h) in row.controls.iter().enumerate() {
                        style(h, isize::from(j == index));
                    }
                    self.sync_mode_selection();
                    self.refresh_visibility();
                    self.dirty();
                }
            }
            Event::Click(_) => {}
        }
        Ok(None)
    }
}
#[derive(Clone, Copy)]
pub(super) struct Drag {
    grab: POINT,
    origin: POINT,
    saved: Option<[f64; 2]>,
}

fn owner_origin(hwnd: HWND) -> Option<(HWND, POINT)> {
    let mut origin = POINT::default();
    unsafe {
        let parent = GetParent(hwnd).ok()?;
        (ClientToScreen(hwnd, &mut origin).as_bool()
            && ScreenToClient(parent, &mut origin).as_bool())
        .then_some((parent, origin))
    }
}

impl Drag {
    fn track(self, hwnd: HWND, point: POINT, shared: &Shared) {
        let Some((parent, origin)) = owner_origin(hwnd) else {
            return;
        };
        let mut owner = RECT::default();
        let mut panel = RECT::default();
        unsafe {
            if GetClientRect(parent, &mut owner).is_err()
                || GetClientRect(hwnd, &mut panel).is_err()
            {
                return;
            }
        }
        let travel = [
            (owner.right - panel.right).max(0),
            (owner.bottom - panel.bottom).max(0),
        ];
        let x = (origin.x + point.x - self.grab.x).clamp(0, travel[0]);
        let y = (origin.y + point.y - self.grab.y).clamp(0, travel[1]);
        let next = if (x, y) == (self.origin.x, self.origin.y) {
            self.saved
        } else {
            let mut position = self.saved.unwrap_or([0.5; 2]);
            for (axis, pixel) in [x, y].into_iter().enumerate() {
                if travel[axis] > 0 {
                    position[axis] = f64::from(pixel) / f64::from(travel[axis]);
                }
            }
            Some(position)
        };
        if shared.panel_position.replace(next) != next {
            shared.layout_changed.set(true);
        }
    }
}

unsafe fn title_mouse(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    shared: &Shared,
) -> Option<LRESULT> {
    unsafe {
        let point = POINT {
            x: lp.0 as i16 as i32,
            y: (lp.0 >> 16) as i16 as i32,
        };
        let in_title =
            |y| (0..TITLE_HEIGHT * GetDpiForWindow(hwnd).max(96) as i32 / 96).contains(&y);
        match msg {
            WM_SETCURSOR if wp.0 == hwnd.0 as usize => {
                let mut cursor = POINT::default();
                if (shared.panel_drag.get().is_some()
                    || (GetCursorPos(&mut cursor).is_ok()
                        && ScreenToClient(hwnd, &mut cursor).as_bool()
                        && in_title(cursor.y)))
                    && let Ok(shape) = LoadCursorW(None, IDC_SIZEALL)
                {
                    SetCursor(Some(shape));
                    return Some(LRESULT(1));
                }
            }
            WM_LBUTTONDOWN if in_title(point.y) => {
                let (_, origin) = owner_origin(hwnd)?;
                SetCapture(hwnd);
                shared.panel_drag.set(Some(Drag {
                    grab: point,
                    origin,
                    saved: shared.panel_position.get(),
                }));
                return Some(LRESULT(0));
            }
            WM_MOUSEMOVE | WM_LBUTTONUP => {
                if let Some(drag) = shared.panel_drag.get() {
                    drag.track(hwnd, point, shared);
                    if msg == WM_LBUTTONUP {
                        shared.panel_drag.set(None);
                        let _ = ReleaseCapture();
                        let position = shared.panel_position.get();
                        if position != drag.saved {
                            shared
                                .commands
                                .borrow_mut()
                                .push(Command::PlaceSettings(position));
                        }
                    }
                    return Some(LRESULT(0));
                }
            }
            WM_CANCELMODE | WM_CAPTURECHANGED | WM_DESTROY => {
                if let Some(drag) = shared.panel_drag.take() {
                    shared.panel_position.set(drag.saved);
                    shared.layout_changed.set(true);
                    if msg == WM_CANCELMODE {
                        let _ = ReleaseCapture();
                    }
                }
            }
            _ => {}
        }
        None
    }
}

unsafe extern "system" fn proc<const IS_PANEL: bool>(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
) -> LRESULT {
    unsafe {
        let shared = window_data(hwnd, msg, lp);
        if IS_PANEL && let Some(result) = shared.and_then(|s| title_mouse(hwnd, msg, wp, lp, s)) {
            return result;
        }
        let queue = |event| {
            if let Some(s) = shared {
                s.commands.borrow_mut().push(Command::Panel(event));
            }
        };
        match msg {
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let dc = BeginPaint(hwnd, &mut ps);
                let mut r = RECT::default();
                let _ = GetClientRect(hwnd, &mut r);
                chrome::fill(dc, ps.rcPaint, BLACK);
                if IS_PANEL {
                    // A one-pixel frame keeps the sheet distinct over both light and dark video.
                    SetDCBrushColor(dc, STROKE);
                    FrameRect(dc, &r, HBRUSH(GetStockObject(DC_BRUSH).0));
                }
                let _ = EndPaint(hwnd, &ps);
                return LRESULT(0);
            }
            WM_ERASEBKGND => return LRESULT(1),
            WM_CTLCOLORSTATIC | WM_CTLCOLOREDIT => {
                let dc = HDC(wp.0 as *mut _);
                let child = HWND(lp.0 as *mut _);
                let base = if msg == WM_CTLCOLORSTATIC {
                    BLACK
                } else {
                    BUTTON
                };
                let ink =
                    if msg == WM_CTLCOLORSTATIC && GetWindowLongPtrW(child, GWLP_USERDATA) == 1 {
                        MUTED
                    } else {
                        WHITE
                    };
                SetTextColor(dc, ink);
                SetBkColor(dc, base);
                SetDCBrushColor(dc, base);
                return LRESULT(GetStockObject(DC_BRUSH).0 as isize);
            }
            WM_DRAWITEM => {
                let item = &*(lp.0 as *const DRAWITEMSTRUCT);
                if item.CtlID == u32::from(WORDMARK) {
                    let r = item.rcItem;
                    chrome::fill(item.hDC, r, BLACK);
                    let icon = HICON(GetWindowLongPtrW(item.hwndItem, GWLP_USERDATA) as *mut _);
                    let _ = DrawIconEx(
                        item.hDC,
                        r.left,
                        r.top,
                        icon,
                        r.right - r.left,
                        r.bottom - r.top,
                        0,
                        None,
                        DI_NORMAL,
                    );
                } else if item.CtlType == windows::Win32::UI::Controls::ODT_STATIC {
                    let dc = item.hDC;
                    let old = SelectObject(
                        dc,
                        HGDIOBJ(SendMessageW(item.hwndItem, WM_GETFONT, None, None).0 as *mut _),
                    );
                    let muted = GetWindowLongPtrW(item.hwndItem, GWLP_USERDATA) == 1;
                    chrome::fill(dc, item.rcItem, BLACK);
                    chrome::text(
                        dc,
                        item.rcItem,
                        &caption(item.hwndItem),
                        if muted { MUTED } else { WHITE },
                        false,
                    );
                    SelectObject(dc, old);
                } else {
                    draw_button(item);
                }
                return LRESULT(1);
            }
            WM_COMMAND if lp.0 != 0 => {
                let id = wp.0 as u16;
                let code = (wp.0 >> 16) as u32;
                match code {
                    BN_CLICKED => queue(Event::Click(id)),
                    EN_CHANGE => queue(Event::Edited),
                    // A highlighted item can still be canceled with Escape. Relayout
                    // only after acceptance, or for keyboard changes on a closed list.
                    CBN_SELENDOK | CBN_SELCHANGE
                        if code == CBN_SELENDOK
                            || SendMessageW(
                                HWND(lp.0 as *mut _),
                                CB_GETDROPPEDSTATE,
                                None,
                                None,
                            )
                            .0 == 0 =>
                    {
                        let selected =
                            SendMessageW(HWND(lp.0 as *mut _), CB_GETCURSEL, None, None).0;
                        queue(Event::Selection(HWND(lp.0 as *mut _), id, selected));
                    }
                    BN_SETFOCUS | EN_SETFOCUS => queue(Event::Focus(id)),
                    _ => {}
                }
                return LRESULT(0);
            }
            WM_CONTEXTMENU if !IS_PANEL && wp.0 != 0 => {
                let id = GetDlgCtrlID(HWND(wp.0 as *mut _));
                if id >= i32::from(FIELD) {
                    queue(Event::Strength(id as u16));
                    return LRESULT(0);
                }
            }
            WM_HSCROLL if lp.0 != 0 => {
                let bar = HWND(lp.0 as *mut _);
                if let Ok(edit) = GetDlgItem(Some(hwnd), GetDlgCtrlID(bar) + 1) {
                    let pos = SendMessageW(bar, TBM_GETPOS, None, None).0.to_string();
                    if caption(edit) != pos {
                        set_text(edit, &pos);
                    }
                }
                return LRESULT(0);
            }
            WM_VSCROLL => {
                let mut s = SCROLLINFO {
                    cbSize: size_of::<SCROLLINFO>() as u32,
                    fMask: SIF_ALL,
                    ..Default::default()
                };
                let _ = GetScrollInfo(hwnd, SB_VERT, &mut s);
                match wp.0 as u16 {
                    0 => queue(Event::Scroll(-ROW)),
                    1 => queue(Event::Scroll(ROW)),
                    2 => queue(Event::Scroll(-(s.nPage as i32))),
                    3 => queue(Event::Scroll(s.nPage as i32)),
                    4 | 5 => queue(Event::ScrollTo(s.nTrackPos)),
                    6 => queue(Event::ScrollTo(0)),
                    7 => queue(Event::ScrollTo(s.nMax)),
                    _ => {}
                }
                return LRESULT(0);
            }
            WM_MOUSEWHEEL => {
                queue(Event::Scroll(-((wp.0 >> 16) as i16 as i32) * ROW / 120));
                return LRESULT(0);
            }
            _ => {}
        }
        DefWindowProcW(hwnd, msg, wp, lp)
    }
}
pub(super) unsafe fn draw_button(item: &DRAWITEMSTRUCT) {
    unsafe {
        let dc = item.hDC;
        let k = GetWindowLongPtrW(item.hwndItem, GWLP_USERDATA);
        let pressed = item.itemState.0 & ODS_SELECTED.0 != 0;
        let focus = item.itemState.0 & ODS_FOCUS.0 != 0;
        let (face, edge, ink) = match k {
            1 => (rgb(52, 45, 64), BLUE, BLUE),
            2 => (PINK, PINK, BLACK),
            3 => (BLACK, BLACK, MUTED),
            4 => (PANEL, PANEL, WHITE),
            _ => (BUTTON, STROKE, WHITE),
        };
        let r = item.rcItem;
        let scale = GetDpiForWindow(item.hwndItem).max(96) as f32 / 96.;
        chrome::fill(dc, r, BLACK);
        chrome::button(
            dc,
            r,
            5.0 * scale,
            if focus { BLUE } else { edge },
            if pressed { STROKE } else { face },
            scale.ceil() as i32,
        );
        if k == 4 {
            chrome::fill(
                dc,
                RECT {
                    left: r.left + 7,
                    top: r.bottom - (2. * scale).round() as i32,
                    right: r.right - 7,
                    bottom: r.bottom,
                },
                PINK,
            );
        }
        let old = SelectObject(
            dc,
            HGDIOBJ(SendMessageW(item.hwndItem, WM_GETFONT, None, None).0 as *mut _),
        );
        let color = if item.itemState.0 & windows::Win32::UI::Controls::ODS_DISABLED.0 != 0 {
            rgb(116, 109, 127)
        } else {
            ink
        };
        chrome::text(dc, r, &caption(item.hwndItem), color, true);
        SelectObject(dc, old);
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "requires an explicitly selected GPU"]
    fn pause_button_releases_effects_and_restores_the_profile() -> Result<()> {
        let adapter = std::env::var("VICE_CAPTURE_TEST_ADAPTER")?;
        let mut settings = Settings {
            width: 640,
            height: 360,
            framegen: true,
            engine: crate::config::Engine::OpticalFlow,
            scale: Scale::Fsr1,
            ..Settings::default()
        };
        settings.profiles.push(crate::profiles::Profile::capture(
            "Console".into(),
            &settings,
        ));
        settings.preferred_profile = Some(settings.profiles.len() - 1);
        let ui = Ui::background_test(&settings, Some((640, 360)))?;
        let mut playback =
            crate::Playback::new(crate::video::Video::new(ui.video_window, Some(&adapter))?);
        playback.set_mode(crate::capture::Mode::pattern(&settings), &settings)?;
        for paused in [true, false] {
            let x = isize::try_from((PAUSE_LEFT + PAUSE_RIGHT) / 2)?;
            for bar in [ui.dock, ui.toolbar] {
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
                    SendMessageW(bar, WM_LBUTTONUP, None, Some(LPARAM(x + (68 << 16))));
                }
                assert!(
                    ui.commands()
                        .iter()
                        .any(|command| matches!(command, Command::PauseEffects))
                );
            }
            playback.set_effects_paused(paused, &settings)?;
            assert_eq!(playback.interpolating(&settings), !paused);
            assert_eq!(
                playback.preview_filter(&settings),
                if paused { Scale::Linear } else { Scale::Fsr1 }
            );
            assert!(settings.framegen);
            assert_eq!(settings.scale, Scale::Fsr1);
        }
        Ok(())
    }

    #[test]
    fn toolbar_adjustments_use_the_selected_filter_and_saved_profile() -> Result<()> {
        let mut s = Settings {
            rtx: true,
            neural: true,
            scale: Scale::Nis,
            ..Settings::default()
        };
        s.profiles
            .push(crate::profiles::Profile::capture("Console".into(), &s));
        s.preferred_profile = Some(s.profiles.len() - 1);
        let mut ui = Ui::create(&s, None)?;
        for bar in [ui.dock, ui.toolbar] {
            unsafe {
                SetWindowPos(
                    bar,
                    None,
                    0,
                    0,
                    BAR_WIDTH,
                    58,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                )?;
            }
            for (x, kind) in [
                (170, Quick::Volume),
                (331, Quick::Rtx),
                (404, Quick::Neural),
                (474, Quick::FrameGen),
                (548, Quick::Filter),
            ] {
                unsafe {
                    SendMessageW(bar, WM_RBUTTONUP, None, Some(LPARAM(x + (29 << 16))));
                }
                assert!(
                    ui.commands()
                        .iter()
                        .any(|c| matches!(c,Command::Adjust(q) if *q==kind))
                );
            }
            unsafe {
                SendMessageW(bar, WM_LBUTTONUP, None, Some(LPARAM(404 + (29 << 16))));
            }
            assert!(ui.commands().iter().any(|c| matches!(c, Command::Neural)));
            unsafe {
                SendMessageW(bar, WM_LBUTTONUP, None, Some(LPARAM(548 + (29 << 16))));
            }
            let commands = ui.commands();
            assert!(
                commands
                    .iter()
                    .any(|c| matches!(c, Command::Adjust(Quick::Filter)))
            );
            assert!(!commands.iter().any(|c| matches!(c, Command::Scale)));
        }
        for (quick, label) in [
            (Quick::Rtx, "RTX color mode"),
            (Quick::Neural, "DLSS 5 color mode"),
        ] {
            ui.adjust(quick, &s)?;
            let panel = ui.panel.as_mut().unwrap();
            let i = PAGES[RTX].iter().position(|f| f.label == label).unwrap();
            assert!(panel.rows[i].visible);
            panel.event(Event::Click(FIELD + i as u16 * STRIDE + 1), &s, &ui.shared)?;
            s = panel.event(Event::Click(APPLY), &s, &ui.shared)?.unwrap();
            let slot = s.preferred_profile.unwrap();
            crate::profiles::recall(&mut s, slot);
            assert_eq!(s.rtx_color, crate::config::EffectColor::Sdr);
            assert_eq!(
                s.neural_color == crate::config::EffectColor::Sdr,
                quick == Quick::Neural
            );
        }
        ui.adjust(Quick::Filter, &s)?;
        let panel = ui.panel.as_mut().unwrap();
        let index = panel
            .rows
            .iter()
            .zip(PAGES[RTX])
            .position(|(r, f)| r.visible && f.label == "Filter sharpness")
            .unwrap();
        assert_eq!(caption(panel.heading), "Sharpening");
        set_text(panel.rows[index].controls[1], "73");
        let mut saved = panel.event(Event::Click(APPLY), &s, &ui.shared)?.unwrap();
        assert_eq!(
            (saved.nis_sharpness, saved.fsr_sharpness),
            (73, s.fsr_sharpness)
        );
        saved.nis_sharpness = 11;
        let slot = saved.preferred_profile.unwrap();
        crate::profiles::recall(&mut saved, slot);
        assert_eq!(saved.nis_sharpness, 73);
        for (page, sections) in [(RTX, 4), (2, 3), (CAPTURE, 2)] {
            panel.event(Event::Click(TAB + page as u16), &saved, &ui.shared)?;
            for i in 0..sections {
                panel.event(Event::Click(SECTION + i as u16), &saved, &ui.shared)?;
                assert!(
                    panel
                        .rows
                        .iter()
                        .zip(PAGES[page])
                        .any(|(r, f)| r.visible && f.in_section(page, i))
                );
                assert!(
                    panel
                        .rows
                        .iter()
                        .zip(PAGES[page])
                        .all(|(r, f)| !r.visible || f.in_section(page, i))
                );
            }
        }
        Ok(())
    }

    #[test]
    fn native_menu_selections_survive_save_close_and_startup() -> Result<()> {
        use clap::Parser;
        let mut s = Settings {
            framegen: true,
            stats: true,
            ..Settings::default()
        };
        s.profiles
            .push(crate::profiles::Profile::capture("Menu test".into(), &s));
        s.preferred_profile = Some(s.profiles.len() - 1);
        let path =
            std::env::temp_dir().join(format!("vice-menu-roundtrip-{}.json", std::process::id()));
        let args =
            crate::config::Args::try_parse_from(["vice", "--config", path.to_str().unwrap()])?;
        let mut ui = Ui::create(&s, None)?;
        for (page, label, quick, choice, button) in [
            (RTX, "Upscaling filter", Some(Quick::Filter), 4, CLOSE),
            (0, "Frame generation model", Some(Quick::FrameGen), 2, APPLY),
            (RTX, "Color look", None, 1, CLOSE),
            (
                super::super::fields::HUD_PAGE,
                "HUD position",
                None,
                3,
                CLOSE,
            ),
        ] {
            ui.toggle_settings(&s)?;
            let p = ui.panel.as_mut().unwrap();
            let index = PAGES[page].iter().position(|f| f.label == label).unwrap();
            let open = |p: &mut Panel, settings: &Settings, shared: &Shared| -> Result<()> {
                if let Some(q) = quick {
                    p.select_quick(q, settings)?;
                } else {
                    p.event(Event::Click(TAB + page as u16), settings, shared)?;
                    if label == "Color look" {
                        p.event(Event::Click(SECTION + 3), settings, shared)?;
                    }
                }
                assert!(p.rows[index].visible);
                Ok(())
            };
            open(p, &s, &ui.shared)?;
            let combo = p.rows[index].controls[0];
            // Let the native dropdown raise its own change notifications.
            unsafe {
                SendMessageW(combo, WM_KEYDOWN, Some(WPARAM(0x24)), None);
                for _ in 0..choice {
                    SendMessageW(combo, WM_KEYDOWN, Some(WPARAM(0x28)), None);
                }
            }
            for command in ui.commands() {
                if let Command::Panel(event) = command {
                    ui.panel_event(event, &s)?;
                }
            }
            let p = ui.panel.as_mut().unwrap();
            assert_eq!(
                p.values[page][index],
                choice.to_string(),
                "{label} notification"
            );
            assert!(p.has_pending_edits());
            if quick == Some(Quick::Filter) {
                let row = p
                    .rows
                    .iter()
                    .zip(PAGES[page])
                    .find(|(r, f)| r.visible && f.label == "Filter sharpness")
                    .unwrap()
                    .0;
                set_text(row.controls[1], "61");
            }
            let saved = p
                .event(Event::Click(button), &s, &ui.shared)?
                .expect("valid menu change");
            crate::config::save(&path, &saved)?;
            ui.panel.take();
            s = args.settings()?.1;
            assert_eq!(
                (PAGES[page][index].read)(&s),
                choice.to_string(),
                "{label} startup"
            );
            assert_eq!(s.nis_sharpness, 61);
            let mut reopened = Panel::new(ui.window, &ui.shared, &s)?;
            open(&mut reopened, &s, &ui.shared)?;
            assert_eq!(
                unsafe { SendMessageW(reopened.rows[index].controls[0], CB_GETCURSEL, None, None) }
                    .0,
                choice,
                "{label} reopened"
            );
        }
        std::fs::remove_file(path)?;
        Ok(())
    }

    #[test]
    fn basic_capture_resync_queues_one_action_without_saving_a_profile() -> Result<()> {
        let settings = Settings::default();
        let ui = Ui::create(&settings, None)?;
        let mut panel = Panel::new(ui.window, &ui.shared, &settings)?;
        panel.event(Event::Click(TAB + CAPTURE as u16), &settings, &ui.shared)?;
        let row = PAGES[CAPTURE]
            .iter()
            .position(|field| matches!(field.input, Input::ResyncCapture))
            .unwrap();
        assert!(!panel.show_details && panel.rows[row].visible);
        assert_eq!(caption(panel.rows[row].controls[0]), "Refresh card");
        let saved = panel.event(
            Event::Click(FIELD + row as u16 * STRIDE),
            &settings,
            &ui.shared,
        )?;
        assert!(saved.is_none() && !panel.has_pending_edits());
        assert_eq!(
            ui.commands()
                .iter()
                .filter(|c| matches!(c, Command::ResyncCapture))
                .count(),
            1
        );
        Ok(())
    }

    #[test]
    fn capture_mode_audio_and_pending_quick_edits_survive_panel_switches() -> Result<()> {
        let mut s = Settings {
            device: "Test card".into(),
            audio_input: "Test HDMI".into(),
            profile_scope: crate::profiles::Scope::Full,
            ..Settings::default()
        };
        s.profiles
            .push(crate::profiles::Profile::capture("Full setup".into(), &s));
        let slot = s.profiles.len() - 1;
        s.preferred_profile = Some(slot);
        let ui = Ui::create(&s, None)?;
        let mut p = Panel::new(ui.window, &ui.shared, &s)?;
        p.event(Event::Click(TAB + CAPTURE as u16), &s, &ui.shared)?;
        let mut mode = crate::capture::Mode::pattern(&s);
        mode.format = crate::capture::Format::Nv12;
        mode.width = 2560;
        mode.height = 1440;
        let catalog = Arc::new(ModeCatalog {
            device_id: s.device.clone(),
            request: s.device.clone(),
            modes: vec![mode],
        });
        p.set_catalog(Some(&catalog));
        let native = p.rows[CAP_MODE].controls[0];
        unsafe {
            SendMessageW(native, CB_SETCURSEL, Some(WPARAM(1)), None);
        }
        let mode_change = Event::Selection(native, FIELD + CAP_MODE as u16 * STRIDE, 1);
        p.event(mode_change, &s, &ui.shared)?;
        p.event(Event::Click(SECTION + 1), &s, &ui.shared)?;
        let audio = PAGES[CAPTURE]
            .iter()
            .position(|f| f.label == "Audio input")
            .unwrap();
        let device = p.rows[audio].controls[0];
        let off = p.rows[audio].keys.iter().position(|k| k == "off").unwrap();
        unsafe {
            SendMessageW(device, CB_SETCURSEL, Some(WPARAM(off)), None);
        }
        p.event(
            Event::Selection(device, FIELD + audio as u16 * STRIDE, off as isize),
            &s,
            &ui.shared,
        )?;
        p.select_quick(Quick::Volume, &s)?;
        let volume = p
            .rows
            .iter()
            .zip(PAGES[p.page])
            .find(|(row, f)| row.visible && f.label == "HDMI volume")
            .unwrap()
            .0
            .controls[1];
        set_text(volume, "37");
        // An independent toolbar action while the panel is open should be reflected
        // on the next right click, without losing the pending capture and sound edits.
        s.scale = Scale::Nis;
        p.select_quick(Quick::Filter, &s)?;
        p.event(mode_change, &s, &ui.shared)?;
        let filter = PAGES[RTX]
            .iter()
            .position(|f| f.label == "Upscaling filter")
            .unwrap();
        assert_eq!(
            unsafe { SendMessageW(p.rows[filter].controls[0], CB_GETCURSEL, None, None) }.0,
            4
        );
        let mut saved = p.event(Event::CLOSE, &s, &ui.shared)?.unwrap();
        assert!(crate::profiles::recall(&mut saved, slot));
        assert_eq!(
            (saved.width, saved.height, saved.volume, saved.scale),
            (2560, 1440, 37, Scale::Nis)
        );
        assert_eq!(saved.audio_input, "off");
        assert_eq!(saved.pixel_format.as_deref(), Some("NV12"));
        let mut reopened = Panel::new(ui.window, &ui.shared, &saved)?;
        reopened.event(Event::Click(TAB + CAPTURE as u16), &saved, &ui.shared)?;
        reopened.set_catalog(Some(&catalog));
        assert_eq!(
            unsafe {
                SendMessageW(
                    reopened.rows[CAP_MODE].controls[0],
                    CB_GETCURSEL,
                    None,
                    None,
                )
            }
            .0,
            1
        );
        Ok(())
    }

    #[test]
    fn filter_choices_keep_each_draft_and_only_show_relevant_controls() -> Result<()> {
        let mut s = Settings {
            scale: crate::config::Scale::Fsr1,
            ..Settings::default()
        };
        let ui = Ui::create(&s, None)?;
        let shared = &ui.shared;
        let mut panel = Panel::new(ui.window, shared, &s)?;
        panel.event(Event::Click(TAB + RTX as u16), &s, shared)?;
        let sharpness = |p: &Panel| {
            p.rows
                .iter()
                .zip(PAGES[RTX])
                .filter(|(r, f)| r.visible && f.label == "Filter sharpness")
                .map(|(r, _)| r.controls[1])
                .collect::<Vec<_>>()
        };
        let selector = PAGES[RTX]
            .iter()
            .position(|f| f.label == "Upscaling filter")
            .unwrap();
        let pick = |p: &mut Panel, choice: usize| -> Result<()> {
            unsafe {
                SendMessageW(
                    p.rows[selector].controls[0],
                    CB_SETCURSEL,
                    Some(WPARAM(choice)),
                    None,
                );
            }
            p.event(
                Event::Selection(
                    p.rows[selector].controls[0],
                    FIELD + selector as u16 * STRIDE,
                    choice as isize,
                ),
                &s,
                shared,
            )?;
            Ok(())
        };
        assert_eq!(sharpness(&panel).len(), 1);
        set_text(sharpness(&panel)[0], "23");
        pick(&mut panel, 5)?;
        assert_eq!(sharpness(&panel).len(), 1);
        set_text(sharpness(&panel)[0], "76");
        pick(&mut panel, 1)?;
        assert!(sharpness(&panel).is_empty());
        pick(&mut panel, 3)?;
        assert_eq!(caption(sharpness(&panel)[0]), "23");
        pick(&mut panel, 4)?;
        set_text(sharpness(&panel)[0], "41");
        let applied = panel.event(Event::Click(APPLY), &s, shared)?.unwrap();
        assert_eq!(
            (
                applied.fsr_sharpness,
                applied.fsr31_sharpness,
                applied.nis_sharpness
            ),
            (23, 76, 41)
        );
        s = applied;
        panel.saved(&s)?;
        let advanced = |p: &Panel| {
            p.rows
                .iter()
                .zip(PAGES[RTX])
                .any(|(r, f)| r.visible && f.detail)
        };
        panel.event(Event::Click(SECTION + 1), &s, shared)?;
        assert!(!advanced(&panel));
        panel.event(Event::Click(DETAILS), &s, shared)?;
        assert!(advanced(&panel));
        Ok(())
    }

    #[test]
    fn sliders_and_profile_library_use_real_controls() -> Result<()> {
        let mut s = Settings {
            rtx: true,
            ..Settings::default()
        };
        let ui = Ui::create(&s, None)?;
        let shared = &ui.shared;
        let mut p = Panel::new(ui.window, shared, &s)?;
        p.event(Event::Click(TAB + RTX as u16), &s, shared)?;
        let index = PAGES[RTX]
            .iter()
            .position(|f| f.label == "RTX strength")
            .unwrap();
        let (bar, edit) = (p.rows[index].controls[0], p.rows[index].controls[1]);
        unsafe {
            SendMessageW(bar, TBM_SETPOS, Some(WPARAM(1)), Some(LPARAM(0)));
            SendMessageW(p.body, WM_HSCROLL, None, Some(LPARAM(bar.0 as isize)));
        }
        assert_eq!(caption(edit), "0");
        set_text(edit, "101");
        assert!(p.event(Event::Click(APPLY), &s, shared)?.is_none());
        set_text(edit, "47");
        p.event(Event::Edited, &s, shared)?;
        assert_eq!(unsafe { SendMessageW(bar, TBM_GETPOS, None, None) }.0, 47);
        p.select_profiles()?;
        let create = FIELD + NEW_PROFILE as u16 * STRIDE + 1;
        let actions = FIELD + PROFILE_ACTIONS as u16 * STRIDE;
        let commit = |p: &mut Panel, s: &mut Settings, id| -> Result<()> {
            *s = p
                .event(Event::Click(id), s, shared)?
                .expect("valid settings");
            p.saved(s)
        };
        assert!(p.event(Event::Click(create), &s, shared)?.is_none());
        set_text(p.rows[NEW_PROFILE].controls[0], "Night drive");
        commit(&mut p, &mut s, create)?;
        assert_eq!(s.profiles.len(), 4);
        assert_eq!(
            (s.profiles[3].name.as_str(), s.rtx_strength),
            ("Night drive", 47)
        );
        assert_eq!(crate::profiles::active(&s), Some(3));
        set_text(p.rows[PROFILE_NAME].controls[0], "Night");
        commit(&mut p, &mut s, actions + 2)?;
        assert_eq!(s.profiles[2].name, "Night");
        assert_eq!(crate::profiles::active(&s), Some(2));
        s.rtx_strength = 12;
        commit(&mut p, &mut s, actions)?;
        assert_eq!(s.rtx_strength, 47);
        s.rtx_strength = 31;
        commit(&mut p, &mut s, actions + 1)?;
        s.rtx_strength = 68;
        commit(&mut p, &mut s, actions)?;
        assert_eq!(s.rtx_strength, 31);
        while !s.profiles.is_empty() {
            assert!(p.event(Event::Click(actions + 4), &s, shared)?.is_none());
            commit(&mut p, &mut s, actions + 4)?;
        }
        let mut restored: Settings = serde_json::from_str(&serde_json::to_string(&s)?)?;
        assert!(restored.profiles.is_empty());
        assert!(!crate::profiles::recall(&mut restored, 0));
        set_text(p.rows[NEW_PROFILE].controls[0], "Fresh start");
        commit(&mut p, &mut s, create)?;
        assert_eq!(s.profiles[0].name, "Fresh start");
        assert_eq!(p.selected_profile, 0);
        Ok(())
    }

    #[test]
    fn settings_title_drag_stays_in_owner_and_preserves_controls() -> Result<()> {
        let settings = Settings {
            window_width: 1440,
            window_height: 940,
            ..Default::default()
        };
        let mut ui = Ui::create(&settings, None)?;
        ui.panel = Some(Panel::new(ui.window, &ui.shared, &settings)?);
        ui.update_popups(&settings, false)?;
        let panel = ui.panel.as_ref().unwrap();
        let hwnd = panel.hwnd;
        let centered = panel.bounds;
        let xy = |x: i32, y: i32| LPARAM((((y as u16 as u32) << 16) | x as u16 as u32) as isize);
        let send = |msg, x, y| unsafe { SendMessageW(hwnd, msg, None, Some(xy(x, y))) };
        unsafe {
            // The display labels let mouse hits through to the draggable header. Buttons keep their own hits.
            for (child, hit) in [
                (panel.heading, HTTRANSPARENT as isize),
                (panel.wordmark, HTTRANSPARENT as isize),
                (panel.subtitle, HTTRANSPARENT as isize),
                (panel.center, HTCLIENT as isize),
                (panel.close, HTCLIENT as isize),
            ] {
                let mut r = RECT::default();
                GetWindowRect(child, &mut r)?;
                assert_eq!(
                    SendMessageW(child, WM_NCHITTEST, None, Some(xy(r.left + 2, r.top + 2))).0,
                    hit,
                    "hit target for {}",
                    caption(child)
                );
            }
        }
        let body = panel.body;
        unsafe {
            SendMessageW(body, WM_LBUTTONDOWN, None, Some(xy(5, 5)));
        }
        assert!(ui.shared.panel_drag.get().is_none());
        send(WM_LBUTTONDOWN, 40, 20);
        send(WM_MOUSEMOVE, 4000, 4000);
        ui.update_popups(&settings, false)?;
        let mut client = RECT::default();
        unsafe {
            GetClientRect(ui.window, &mut client)?;
        }
        let moved = ui.panel.as_ref().unwrap().bounds;
        assert_eq!((moved.right, moved.bottom), (client.right, client.bottom));
        send(WM_LBUTTONUP, 40, 20);
        assert!(
            ui.commands()
                .iter()
                .any(|cmd| matches!(cmd, Command::PlaceSettings(Some([1.0, 1.0]))))
        );

        send(WM_LBUTTONDOWN, 40, 20);
        send(WM_MOUSEMOVE, -4000, -4000);
        ui.update_popups(&settings, false)?;
        let corner = ui.panel.as_ref().unwrap().bounds;
        assert_eq!((corner.left, corner.top), (0, 0));
        send(WM_CANCELMODE, 0, 0);
        ui.update_popups(&settings, false)?;
        assert_eq!(ui.panel.as_ref().unwrap().bounds, moved);
        assert!(
            !ui.commands()
                .iter()
                .any(|cmd| matches!(cmd, Command::PlaceSettings(_)))
        );

        // Exercise the fullscreen layout without showing or activating a window.
        ui.placement = Some(WINDOWPLACEMENT::default());
        unsafe {
            SetWindowPos(
                ui.window,
                None,
                0,
                0,
                820,
                500,
                SWP_NOACTIVATE | SWP_NOZORDER,
            )?;
        }
        ui.update_popups(&settings, false)?;
        unsafe {
            GetClientRect(ui.window, &mut client)?;
        }
        let resized = ui.panel.as_ref().unwrap().bounds;
        assert_eq!(
            (resized.right, resized.bottom),
            (client.right, client.bottom)
        );
        assert!(resized.left >= 0 && resized.top >= 0);
        ui.placement = None;
        unsafe {
            SetWindowPos(
                ui.window,
                None,
                0,
                0,
                1440,
                940,
                SWP_NOACTIVATE | SWP_NOZORDER,
            )?;
        }
        ui.panel_event(Event::Click(CENTER), &settings)?;
        ui.update_popups(&settings, false)?;
        assert_eq!(ui.panel.as_ref().unwrap().bounds, centered);
        assert!(
            ui.commands()
                .iter()
                .any(|cmd| matches!(cmd, Command::PlaceSettings(None)))
        );
        Ok(())
    }

    #[test]
    fn controls_fit_and_scroll_at_fractional_display_scales() -> Result<()> {
        let settings = Settings {
            framegen: true,
            rtx: true,
            neural: true,
            ..Settings::default()
        };
        let shared = Shared::new(&settings);
        let _graphics = chrome::Graphics::start()?;
        unsafe {
            // USER32 tracks child paint regions only while their ancestors are shown.
            // Use a fully transparent, click-through, nonactivating test host.
            let owner = CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
                w!("STATIC"),
                w!(""),
                WS_POPUP,
                0,
                0,
                1800,
                1400,
                None,
                None,
                None,
                None,
            )?;
            SetLayeredWindowAttributes(owner, COLORREF(0), 0, LWA_ALPHA)?;
            let _ = ShowWindow(owner, SW_SHOWNOACTIVATE);
            let mut panel = Panel::new(owner, &shared, &settings)?;
            let bounds = |h| {
                let mut r = RECT::default();
                GetWindowRect(h, &mut r).unwrap();
                r
            };
            for dpi in [96, 120, 144, 192] {
                for (width, height, page) in [
                    (600, 290, 0),
                    (720, 620, 0),
                    (600, 290, RTX),
                    (720, 620, RTX),
                ] {
                    panel.event(Event::Click(TAB + page as u16), &settings, &shared)?;
                    if page == RTX {
                        panel.event(Event::Click(SECTION + 1), &settings, &shared)?;
                        if !panel.show_details {
                            panel.event(Event::Click(DETAILS), &settings, &shared)?;
                        }
                    }
                    panel.position(
                        RECT {
                            left: 0,
                            top: 0,
                            right: width * dpi / 96,
                            bottom: height * dpi / 96,
                        },
                        dpi,
                    )?;
                    let area = bounds(panel.hwnd);
                    let apply = bounds(panel.apply);
                    assert_eq!(apply.right - apply.left, panel.px(112));
                    assert!(apply.bottom <= area.bottom && apply.right <= area.right);
                    for row in panel.rows.iter().filter(|row| row.visible) {
                        let mut previous = bounds(row.name).right;
                        for &control in &row.controls {
                            let r = bounds(control);
                            assert!(r.left >= previous && r.right <= area.right);
                            previous = r.right;
                        }
                    }
                    let last_visible = panel.rows.iter().rposition(|r| r.visible).unwrap();
                    panel.reveal_row(last_visible);
                    let scroll = panel.scroll;
                    panel.saved(&settings)?;
                    assert_eq!(panel.scroll, scroll);
                    let body = bounds(panel.body);
                    let last = bounds(panel.rows[last_visible].controls[0]);
                    assert!(last.bottom <= body.bottom && last.top >= body.top);
                    if page != RTX || scroll == 0 {
                        continue;
                    }
                    let visible: Vec<_> = panel
                        .rows
                        .iter()
                        .filter(|row| row.visible)
                        .flat_map(|row| row.controls.iter().copied())
                        .filter(|&hwnd| {
                            let r = bounds(hwnd);
                            r.top >= body.top && r.bottom <= body.bottom
                        })
                        .collect();
                    assert!(!visible.is_empty());
                    for &hwnd in &visible {
                        let _ = ValidateRect(Some(hwnd), None);
                    }
                    panel.scroll_to(scroll - 3);
                    for hwnd in visible {
                        let mut client = RECT::default();
                        GetClientRect(hwnd, &mut client)?;
                        let mut dirty = RECT::default();
                        assert!(
                            GetUpdateRect(hwnd, Some(&mut dirty), false).as_bool(),
                            "missing repaint for {}",
                            caption(hwnd)
                        );
                        assert_eq!(dirty, client, "partial repaint for {}", caption(hwnd));
                    }
                    // Flush pending paints, without adding any invalidation of our own.
                    let _ = RedrawWindow(
                        Some(panel.hwnd),
                        None,
                        None,
                        RDW_UPDATENOW | RDW_ALLCHILDREN,
                    );
                    for (i, row) in panel.rows.iter().enumerate().filter(|(_, row)| row.visible) {
                        for &hwnd in &row.controls {
                            let face = match PAGES[RTX][i].input {
                                Input::Reading(_) => BLACK,
                                Input::Choices(_)
                                    if GetWindowLongPtrW(hwnd, GWLP_USERDATA) == 1 =>
                                {
                                    rgb(52, 45, 64)
                                }
                                Input::Choices(_) => BUTTON,
                                _ => continue,
                            };
                            let rect = bounds(hwnd);
                            if rect.top < body.top || rect.bottom > body.bottom {
                                continue;
                            }
                            let dc = GetDC(Some(hwnd));
                            let color = GetPixel(
                                dc,
                                rect.right - rect.left - 6,
                                (rect.bottom - rect.top) / 2,
                            );
                            ReleaseDC(Some(hwnd), dc);
                            assert_eq!(color, face, "stale pixels in {}", PAGES[RTX][i].label);
                        }
                    }
                }
            }
            drop(panel);
            DestroyWindow(owner)?;
        }
        Ok(())
    }
}
