use super::devices::Devices;
use super::fields::{CAPTURE, PROFILES};
use super::fields::{FAMILY, Input, PAGES, RTX, TABS, TIER, available_tier};
use super::*;
use crate::chrome;
use windows::Win32::UI::{
    Controls::{
        DRAWITEMSTRUCT, EM_SETLIMITTEXT, ODS_FOCUS, ODS_SELECTED, SetScrollInfo, SetWindowTheme,
    },
    Input::KeyboardAndMouse::{EnableWindow, SetFocus},
};
const PANEL_CLASS: PCWSTR = w!("ViceCapture.Settings");
const BODY_CLASS: PCWSTR = w!("ViceCapture.SettingsBody");
const TAB: u16 = 100;
const CLOSE: u16 = 110;
const APPLY: u16 = 111;
const ADVANCED: u16 = 112;
const WORDMARK: u16 = 113;
const ROW: i32 = 51;
const FIELD: u16 = 1000;
const STRIDE: u16 = 24;
const FOOT: i32 = 55;
const HEAD: i32 = 106;

#[derive(Clone, Copy)]
pub enum Event {
    Click(u16),
    Edited,
    Focus(u16),
    Scroll(i32),
    ScrollTo(i32),
}

fn caption(hwnd: HWND) -> String {
    unsafe {
        let mut buf = vec![0; GetWindowTextLengthW(hwnd) as usize + 1];
        let n = GetWindowTextW(hwnd, &mut buf) as usize;
        String::from_utf16_lossy(&buf[..n])
    }
}
fn set_text(hwnd: HWND, text: &str) {
    unsafe {
        let _ = SetWindowTextW(hwnd, PCWSTR(wide(text).as_ptr()));
    }
}
fn style(hwnd: HWND, kind: isize) {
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
            WS_CHILD | WS_VISIBLE | WINDOW_STYLE(bits),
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
struct Fonts {
    heading: HFONT,
    body: HFONT,
    strong: HFONT,
    small: HFONT,
}
impl Fonts {
    fn new(dpi: i32) -> Self {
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
fn font(hwnd: HWND, value: HFONT) {
    unsafe {
        SendMessageW(
            hwnd,
            WM_SETFONT,
            Some(WPARAM(value.0 as usize)),
            Some(LPARAM(1)),
        );
    }
}
struct Row {
    keys: Vec<String>,
    name: HWND,
    hint: HWND,
    controls: Vec<HWND>,
}

pub struct Panel {
    devices: Devices,
    scan: Option<std::sync::mpsc::Receiver<Devices>>,
    pub hwnd: HWND,
    body: HWND,
    wordmark: HWND,
    heading: HWND,
    subtitle: HWND,
    tabs: Vec<HWND>,
    close: HWND,
    apply: HWND,
    advanced: HWND,
    note: HWND,
    rows: Vec<Row>,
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
            let instance = HINSTANCE(GetModuleHandleW(None)?.0);
            register(instance, PANEL_CLASS, proc)?;
            register(instance, BODY_CLASS, proc)?;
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
                let mut tabs = Vec::new();
                for (i, title) in TABS.iter().enumerate() {
                    tabs.push(button(hwnd, title, TAB + i as u16)?);
                }
                let body = surface(BODY_CLASS, hwnd, WS_VISIBLE | WS_VSCROLL)?;
                let _ = SetWindowTheme(body, w!("DarkMode_Explorer"), PCWSTR::null());
                let note = label(hwnd, "", true)?;
                let advanced = button(hwnd, "Open JSON", ADVANCED)?;
                let apply = button(hwnd, "Apply & save", APPLY)?;
                style(apply, 2);
                let dpi = GetDpiForWindow(owner).max(96) as i32;
                let values: Vec<Vec<String>> = PAGES
                    .iter()
                    .map(|page| page.iter().map(|f| (f.read)(s)).collect())
                    .collect();
                Ok(Self {
                    hwnd,
                    devices: Devices::default(),
                    scan: None,
                    body,
                    wordmark,
                    heading,
                    subtitle,
                    tabs,
                    close,
                    apply,
                    advanced,
                    note,
                    rows: vec![],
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
                    .push(Command::Panel(Event::Click(APPLY)));
            }
        }
    }
    pub fn select_profiles(&mut self) -> Result<()> {
        self.capture();
        self.page = PROFILES;
        self.scroll = 0;
        self.build_page()
    }
    pub fn poll_devices(&mut self) -> Result<()> {
        if let Some(scan) = &self.scan
            && let Ok(devices) = scan.try_recv()
        {
            self.scan = None;
            self.devices = devices;
            if self.page == CAPTURE {
                self.capture();
                self.build_page()?;
                if let Some(error) = self.devices.errors.first() {
                    self.note(error);
                }
            }
        }
        Ok(())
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
        let message = match self.page {
            0 => fg,
            1 => rtx,
            2 => audio,
            3 => "Fullscreen toolbar",
            CAPTURE => capture,
            PROFILES => profile,
            _ => adapter,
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
                    Input::Device(kind) => {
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
                        for (index, (key, name)) in
                            self.devices.choices(kind, value).into_iter().enumerate()
                        {
                            SendMessageW(
                                combo,
                                CB_ADDSTRING,
                                None,
                                Some(LPARAM(wide(&name).as_ptr() as isize)),
                            );
                            if &key == value {
                                SendMessageW(combo, CB_SETCURSEL, Some(WPARAM(index)), None);
                            }
                            keys.push(key);
                        }
                        controls.push(combo);
                    }
                    Input::Benchmark => controls.push(button(self.body, "Compare latency", base)?),
                    Input::Reading(_) => controls.push(label(self.body, "—", false)?),
                    Input::Profile(_) => {
                        let h = ctrl(
                            self.body,
                            w!("EDIT"),
                            value,
                            base,
                            WS_TABSTOP.0 | WS_BORDER.0 | ES_AUTOHSCROLL as u32,
                        )?;
                        SendMessageW(h, EM_SETLIMITTEXT, Some(WPARAM(32)), None);
                        controls.extend([
                            h,
                            button(self.body, "Use", base + 1)?,
                            button(self.body, "Store", base + 2)?,
                        ]);
                    }
                    Input::Number => {
                        let h = ctrl(
                            self.body,
                            w!("EDIT"),
                            value,
                            base,
                            WS_TABSTOP.0 | WS_BORDER.0 | ES_AUTOHSCROLL as u32 | ES_CENTER as u32,
                        )?;
                        SendMessageW(h, EM_SETLIMITTEXT, Some(WPARAM(24)), None);
                        controls.push(h);
                    }
                }
                self.rows.push(Row {
                    keys,
                    name,
                    hint,
                    controls,
                });
            }
            self.refresh_tiers();
            self.refresh_fixed_controls();
            self.apply_fonts();
            self.layout();
        }
        Ok(())
    }
    fn refresh_fixed_controls(&self) {
        use super::fields::{FG_CADENCE, FG_MULTIPLIER, FG_OUTPUT};
        if self.page == 0 {
            let fixed = self.values[0][FG_OUTPUT] == "0";
            for index in [FG_MULTIPLIER, FG_CADENCE] {
                for &button in &self.rows[index].controls {
                    unsafe {
                        let _ = EnableWindow(button, fixed);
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
        for &h in self
            .tabs
            .iter()
            .chain([&self.close, &self.advanced, &self.apply])
        {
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
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
    }
    pub fn position(&mut self, bounds: RECT, dpi: i32) -> Result<()> {
        if self.bounds == bounds && self.dpi == dpi {
            return Ok(());
        }
        self.bounds = bounds;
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
                SWP_SHOWWINDOW | SWP_NOACTIVATE,
            )?;
        }
        self.layout();
        Ok(())
    }
    fn layout(&mut self) {
        let w = (self.bounds.right - self.bounds.left) * 96 / self.dpi;
        let h = (self.bounds.bottom - self.bounds.top) * 96 / self.dpi;
        if w < 100 || h < 100 {
            return;
        }
        self.place(self.wordmark, 20, 9, 75, 49);
        self.place(self.heading, 108, 8, w - 217, 31);
        self.place(self.subtitle, 109, 40, w - 138, 19);
        self.place(self.close, w - 83, 15, 62, 30);
        let tab_w = (w - 40) / TABS.len() as i32;
        for (i, &t) in self.tabs.iter().enumerate() {
            self.place(t, 20 + i as i32 * tab_w, 67, tab_w - 3, 32);
        }
        self.body_height = (h - HEAD - FOOT).max(1);
        self.place(self.body, 1, HEAD, w - 2, self.body_height);
        self.place(self.note, 20, h - 36, w - 258, 24);
        self.place(self.advanced, w - 232, h - 43, 92, 31);
        self.place(self.apply, w - 132, h - 43, 112, 31);
        self.limit = (self.rows.len() as i32 * ROW + 8 - self.body_height).max(0);
        self.scroll = self.scroll.clamp(0, self.limit);
        unsafe {
            SetScrollInfo(
                self.body,
                SB_VERT,
                &SCROLLINFO {
                    cbSize: size_of::<SCROLLINFO>() as u32,
                    fMask: SIF_PAGE | SIF_RANGE | SIF_POS,
                    nMin: 0,
                    nMax: self.rows.len() as i32 * ROW + 7,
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
        for (i, row) in self.rows.iter().enumerate() {
            let top = 5 + i as i32 * ROW - self.scroll;
            self.place(row.name, 20, top + 3, split - 30, 19);
            self.place(row.hint, 20, top + 23, split - 25, 18);
            let n = row.controls.len() as i32;
            let field = &PAGES[self.page][i].input;
            let right = bw - 19;
            for (j, &item) in row.controls.iter().enumerate() {
                let start = if matches!(field, Input::Number) {
                    right - 108
                } else {
                    split
                };
                if matches!(field, Input::Profile(_)) {
                    let (left, width) = match j {
                        0 => (start, right - start - 118),
                        1 => (right - 112, 51),
                        _ => (right - 57, 57),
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
                    if matches!(field, Input::Device(_)) {
                        260
                    } else if matches!(field, Input::Number) {
                        24
                    } else {
                        30
                    },
                );
            }
        }
        unsafe {
            let _ = InvalidateRect(Some(self.body), None, false);
            let _ = InvalidateRect(Some(self.hwnd), None, false);
        }
    }
    fn capture(&mut self) {
        for (i, row) in self.rows.iter().enumerate() {
            let h = row.controls[0];
            match PAGES[self.page][i].input {
                Input::Number | Input::Profile(_) => self.values[self.page][i] = caption(h),
                Input::Device(_) => {
                    let idx = unsafe { SendMessageW(h, CB_GETCURSEL, None, None) }.0 as usize;
                    if let Some(key) = row.keys.get(idx) {
                        self.values[self.page][i] = key.clone();
                    }
                }
                _ => {}
            }
        }
    }
    fn dirty(&self) {
        self.note(if self.values != self.baseline {
            "Unsaved changes"
        } else {
            ""
        })
    }
    pub fn saved(&mut self, s: &Settings) -> Result<()> {
        self.baseline = PAGES
            .iter()
            .map(|p| p.iter().map(|f| (f.read)(s)).collect())
            .collect();
        self.values = self.baseline.clone();
        self.build_page()?;
        self.note("Settings saved");
        Ok(())
    }
    fn scroll_to(&mut self, y: i32) {
        let v = y.clamp(0, self.limit);
        if v != self.scroll {
            self.scroll = v;
            self.layout();
        }
    }
    fn reveal_row(&mut self, i: usize) {
        let y = i as i32 * ROW;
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
            Event::Edited => {
                self.capture();
                self.dirty();
            }
            Event::Click(CLOSE) => shared.commands.borrow_mut().push(Command::Settings),
            Event::Click(ADVANCED) => shared.commands.borrow_mut().push(Command::EditConfig),
            Event::Click(id)
                if id == APPLY
                    || (self.page == PROFILES
                        && id >= FIELD
                        && matches!((id - FIELD) % STRIDE, 1 | 2)) =>
            {
                self.capture();
                let mut next = s.clone();
                for (p, page) in PAGES.iter().enumerate() {
                    for (i, f) in page.iter().enumerate() {
                        if self.values[p][i] == self.baseline[p][i] {
                            continue;
                        }
                        if let Err(error) = (f.write)(&mut next, &self.values[p][i]) {
                            if self.page != p {
                                self.page = p;
                                self.build_page()?;
                            }
                            self.reveal_row(i);
                            unsafe {
                                let _ = SetFocus(Some(self.rows[i].controls[0]));
                            }
                            self.note(&format!("{} · {error}", f.label));
                            return Ok(None);
                        }
                    }
                }
                if id != APPLY {
                    let row = ((id - FIELD) / STRIDE) as usize;
                    let Some(Input::Profile(slot)) = PAGES[PROFILES].get(row).map(|f| &f.input)
                    else {
                        return Ok(None);
                    };
                    let slot = *slot;
                    if slot >= next.profiles.len() {
                        return Ok(None);
                    }
                    if (id - FIELD) % STRIDE == 1 {
                        let effects = next.profiles[slot].effects.clone();
                        effects.apply(&mut next);
                    } else {
                        next.profiles[slot].effects = crate::profiles::Effects::capture(&next);
                    }
                }
                return Ok(Some(next));
            }
            Event::Click(id) if (TAB..TAB + TABS.len() as u16).contains(&id) => {
                self.capture();
                self.page = (id - TAB) as usize;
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
                if self.rows.get(i).is_some()
                    && matches!(PAGES[self.page][i].input, Input::Benchmark)
                {
                    shared.commands.borrow_mut().push(Command::Benchmark);
                    return Ok(None);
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
                    self.dirty();
                }
            }
            Event::Click(_) => {}
        }
        Ok(None)
    }
}
unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        let shared = window_data(hwnd, msg, lp);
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
                if GetWindowLongPtrW(hwnd, GWL_STYLE) as u32 & WS_VSCROLL.0 == 0 {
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
                    EN_CHANGE | CBN_SELCHANGE => queue(Event::Edited),
                    BN_SETFOCUS | EN_SETFOCUS => queue(Event::Focus(id)),
                    _ => {}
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
unsafe fn draw_button(item: &DRAWITEMSTRUCT) {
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
    fn controls_fit_and_scroll_at_fractional_display_scales() -> Result<()> {
        let settings = Settings::default();
        let shared = Shared {
            view: RefCell::new(View::new(&settings)),
            commands: RefCell::default(),
            dragging: Cell::new(false),
        };
        let _graphics = chrome::Graphics::start()?;
        unsafe {
            let owner = CreateWindowExW(
                WINDOW_EX_STYLE(0),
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
            let mut panel = Panel::new(owner, &shared, &settings)?;
            let bounds = |h| {
                let mut r = RECT::default();
                GetWindowRect(h, &mut r).unwrap();
                r
            };
            for dpi in [96, 120, 144, 192] {
                for (width, height) in [(600, 290), (720, 620)] {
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
                    for row in &panel.rows {
                        let mut previous = bounds(row.name).right;
                        for &control in &row.controls {
                            let r = bounds(control);
                            assert!(r.left >= previous && r.right <= area.right);
                            previous = r.right;
                        }
                    }
                    panel.reveal_row(panel.rows.len() - 1);
                    let body = bounds(panel.body);
                    let last = bounds(panel.rows.last().unwrap().controls[0]);
                    assert!(last.bottom <= body.bottom && last.top >= body.top);
                }
            }
            drop(panel);
            DestroyWindow(owner)?;
        }
        Ok(())
    }
}
