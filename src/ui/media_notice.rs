use super::*;
use std::{
    ffi::OsStr,
    os::windows::ffi::OsStrExt,
    path::{Path, PathBuf},
};
use windows::Win32::{
    System::DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData},
    UI::{Controls::DRAWITEMSTRUCT, Shell::ShellExecuteW},
};

const ACTION: i32 = 82;
const CF_BITMAP_FORMAT: u32 = 2;

#[derive(Default)]
pub(super) struct MediaNotice {
    path: RefCell<Option<PathBuf>>,
    fonts: RefCell<Option<(i32, panel::Fonts)>>,
}

impl MediaNotice {
    pub(super) fn show(&self, owner: HWND, path: &Path) -> Result<()> {
        let label = match path.extension().and_then(OsStr::to_str) {
            Some("bmp") => "Screenshot saved   ·   Copy image",
            Some("mp4") => "Clip saved   ·   Open clip",
            _ => anyhow::bail!("Unsupported saved media"),
        };
        unsafe {
            let button = GetDlgItem(Some(owner), ACTION).or_else(|_| {
                CreateWindowExW(
                    WS_EX_NOACTIVATE,
                    w!("BUTTON"),
                    w!(""),
                    WS_CHILD | WS_TABSTOP | WINDOW_STYLE(BS_OWNERDRAW as u32),
                    0,
                    0,
                    1,
                    1,
                    Some(owner),
                    Some(HMENU(ACTION as usize as *mut c_void)),
                    None,
                    None,
                )
            })?;
            SetWindowLongPtrW(button, GWLP_USERDATA, 1);
            SetWindowTextW(button, PCWSTR(wide(label).as_ptr()))?;
            let mut rect = RECT::default();
            GetClientRect(owner, &mut rect)?;
            let dpi = GetDpiForWindow(owner).max(96) as i32;
            let mut fonts = self.fonts.borrow_mut();
            if fonts.as_ref().is_none_or(|(scale, _)| *scale != dpi) {
                let new = panel::Fonts::new(dpi);
                SendMessageW(
                    button,
                    WM_SETFONT,
                    Some(WPARAM(new.strong.0 as usize)),
                    Some(LPARAM(0)),
                );
                *fonts = Some((dpi, new));
            }
            drop(fonts);
            let width = (rect.right - 8).clamp(1, 285 * dpi / 96);
            self.path.replace(Some(path.to_owned()));
            SetWindowPos(
                button,
                Some(HWND_TOP),
                (rect.right - width) / 2,
                12 * dpi / 96,
                width,
                34 * dpi / 96,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            )?;
            SetTimer(Some(owner), ACTION as usize, 9000, None);
        }
        Ok(())
    }

    pub(super) fn dismiss(&self, owner: HWND) {
        self.path.replace(None);
        unsafe {
            if let Ok(button) = GetDlgItem(Some(owner), ACTION) {
                let _ = KillTimer(Some(owner), ACTION as usize);
                if windows::Win32::UI::Input::KeyboardAndMouse::GetFocus() == button {
                    let _ = SetFocus(Some(owner));
                }
                let _ = ShowWindow(button, SW_HIDE);
            }
        }
    }

    pub(super) fn message(&self, owner: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
        unsafe {
            match msg {
                WM_DRAWITEM if wp.0 == ACTION as usize && lp.0 != 0 => {
                    panel::draw_button(&*(lp.0 as *const DRAWITEMSTRUCT));
                    Some(LRESULT(1))
                }
                WM_TIMER if wp.0 == ACTION as usize => {
                    self.dismiss(owner);
                    Some(LRESULT(0))
                }
                WM_COMMAND
                    if wp.0 as u32 == ACTION as u32
                        && GetDlgItem(Some(owner), ACTION).ok()
                            == Some(HWND(lp.0 as *mut c_void)) =>
                {
                    let path = self.path.borrow().clone()?;
                    let result = if path.extension() == Some(OsStr::new("bmp")) {
                        copy_image(owner, &path).map(|_| "Image copied")
                    } else {
                        open_clip(owner, &path).map(|_| "Clip opened")
                    };
                    let button = HWND(lp.0 as *mut c_void);
                    let (text, timeout) = match result {
                        Ok(label) => {
                            self.path.replace(None);
                            (label, 2000)
                        }
                        Err(error) => {
                            eprintln!("Saved media action: {error:#}");
                            ("Couldn't complete action   ·   Retry", 9000)
                        }
                    };
                    let _ = SetWindowTextW(button, PCWSTR(wide(text).as_ptr()));
                    SetTimer(Some(owner), ACTION as usize, timeout, None);
                    Some(LRESULT(0))
                }
                _ => None,
            }
        }
    }
}

fn file_arg(path: &Path) -> Vec<u16> {
    path.as_os_str().encode_wide().chain([0]).collect()
}

fn open_clip(owner: HWND, path: &Path) -> Result<()> {
    anyhow::ensure!(
        path.is_file() && path.extension() == Some(OsStr::new("mp4")),
        "Saved clip is missing"
    );
    let path = file_arg(path);
    let result = unsafe {
        ShellExecuteW(
            Some(owner),
            w!("open"),
            PCWSTR(path.as_ptr()),
            None,
            None,
            SW_SHOWNORMAL,
        )
    };
    anyhow::ensure!(
        result.0 as isize > 32,
        "Windows could not open the clip ({})",
        result.0 as isize
    );
    Ok(())
}

fn copy_image(owner: HWND, path: &Path) -> Result<()> {
    let name = file_arg(path);
    unsafe {
        let bitmap = LoadImageW(
            None,
            PCWSTR(name.as_ptr()),
            IMAGE_BITMAP,
            0,
            0,
            LR_LOADFROMFILE | LR_CREATEDIBSECTION,
        )
        .context("Reading the saved screenshot")?;
        let result = OpenClipboard(Some(owner)).and_then(|()| {
            let result =
                EmptyClipboard().and_then(|()| SetClipboardData(CF_BITMAP_FORMAT, Some(bitmap)));
            let _ = CloseClipboard();
            result
        });
        if result.is_err() {
            let _ = DeleteObject(HGDIOBJ(bitmap.0));
        }
        result.context("Copying the saved screenshot to the clipboard")?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn saved_actions_follow_the_latest_export_and_expire() -> Result<()> {
        let ui = Ui::create(&Settings::default(), None)?;
        let clip = Path::new("unavailable-notification-test.mp4");
        let screenshot = Path::new("unavailable-notification-test.bmp");
        ui.saved_media(clip, "Saved clip");
        let button = unsafe { GetDlgItem(Some(ui.window), ACTION)? };
        fn label(button: HWND) -> String {
            let mut buf = [0; 100];
            let count = unsafe { GetWindowTextW(button, &mut buf) };
            String::from_utf16_lossy(&buf[..count as usize])
        }
        assert!(label(button).contains("Open clip"));
        ui.saved_media(screenshot, "Saved image");
        assert!(label(button).contains("Copy image"));
        unsafe {
            SendMessageW(button, BM_CLICK, None, None);
        }
        assert!(label(button).contains("Retry"));
        unsafe {
            SendMessageW(ui.window, WM_TIMER, Some(WPARAM(ACTION as usize)), None);
        }
        assert!(ui.shared.media_notice.path.borrow().is_none());
        unsafe {
            assert_eq!(
                GetWindowLongPtrW(button, GWL_STYLE) as u32 & WS_VISIBLE.0,
                0
            );
        }
        ui.notice("Unrelated message");
        if let Some(file) = std::env::var_os("VICE_CAPTURE_TEST_PRIVATE_CLIPBOARD_BMP") {
            // Keep clipboard tests isolated from whatever the person has copied.
            use windows::Win32::{Foundation::HANDLE, System::StationsAndDesktops::*};
            let mut name = [0u16; 96];
            unsafe {
                GetUserObjectInformationW(
                    HANDLE(GetProcessWindowStation()?.0),
                    UOI_NAME,
                    Some(name.as_mut_ptr().cast()),
                    size_of_val(&name) as u32,
                    None,
                )?;
            }
            let station_name = String::from_utf16_lossy(&name);
            let station_name = station_name.trim_end_matches('\0');
            assert_eq!(
                station_name,
                std::env::var("VICE_CAPTURE_TEST_PRIVATE_STATION")?
            );
            assert!(!station_name.is_empty() && !station_name.eq_ignore_ascii_case("WinSta0"));
            let path = std::path::PathBuf::from(file);
            ui.saved_media(&path, "Saved screenshot");
            unsafe {
                SendMessageW(button, BM_CLICK, None, None);
            }
            assert_eq!(label(button), "Image copied");
            unsafe {
                OpenClipboard(Some(ui.window))?;
                let copied =
                    windows::Win32::System::DataExchange::GetClipboardData(CF_BITMAP_FORMAT);
                CloseClipboard()?;
                let bitmap = copied?;
                let mut info = BITMAP::default();
                assert_ne!(
                    GetObjectW(
                        HGDIOBJ(bitmap.0),
                        size_of::<BITMAP>() as i32,
                        Some((&raw mut info).cast())
                    ),
                    0
                );
                assert_eq!((info.bmWidth, info.bmHeight), (3, 2));
            }
        }
        Ok(())
    }
}
