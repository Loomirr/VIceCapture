use std::{
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    time::Duration,
};

use anyhow::Result;
use windows::Win32::{
    Foundation::HANDLE,
    System::{
        Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize},
        Threading::{
            CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, CreateEventW, CreateWaitableTimerExW, SetEvent,
            SetWaitableTimer, TIMER_ALL_ACCESS,
        },
    },
};

pub struct Com;

impl Com {
    pub fn init() -> Result<Self> {
        unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).ok()? };
        Ok(Self)
    }
}
pub fn attach_cli_console() {
    use windows::Win32::System::Console::*;
    if std::env::args_os().len() > 1 {
        unsafe {
            // Keep the handles supplied by a script that redirects CLI output.
            if GetStdHandle(STD_OUTPUT_HANDLE).is_err() && GetStdHandle(STD_ERROR_HANDLE).is_err() {
                let _ = AttachConsole(ATTACH_PARENT_PROCESS);
            }
        }
    }
}

pub fn show_error(message: &str) {
    use windows::{
        Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW},
        core::{HSTRING, w},
    };
    unsafe {
        MessageBoxW(
            None,
            &HSTRING::from(message),
            w!("VIce Capture"),
            MB_OK | MB_ICONERROR,
        );
    }
}

pub struct Timer(OwnedHandle);

impl Timer {
    pub fn new() -> Result<Self> {
        let handle = unsafe {
            CreateWaitableTimerExW(
                None,
                None,
                CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
                TIMER_ALL_ACCESS.0,
            )
            .or_else(|_| CreateWaitableTimerExW(None, None, 0, TIMER_ALL_ACCESS.0))?
        };
        Ok(Self(unsafe { OwnedHandle::from_raw_handle(handle.0) }))
    }

    pub fn handle(&self) -> HANDLE {
        HANDLE(self.0.as_raw_handle())
    }

    pub fn arm(&self, duration: Duration) -> Result<()> {
        let due = -(duration
            .as_nanos()
            .div_ceil(100)
            .max(1)
            .min(i64::MAX as u128) as i64);
        unsafe { SetWaitableTimer(self.handle(), &due, 0, None, None, false)? };
        Ok(())
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        unsafe { CoUninitialize() };
    }
}

pub struct Event(OwnedHandle);

impl Event {
    pub fn new() -> Result<Self> {
        let handle = unsafe { CreateEventW(None, false, false, None)? };
        Ok(Self(unsafe { OwnedHandle::from_raw_handle(handle.0) }))
    }

    pub fn handle(&self) -> HANDLE {
        HANDLE(self.0.as_raw_handle())
    }

    pub fn signal(&self) {
        let _ = unsafe { SetEvent(self.handle()) };
    }
}
