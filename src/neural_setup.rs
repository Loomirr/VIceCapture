use std::{os::windows::process::CommandExt, path::Path, process::Command, sync::mpsc, thread};

use anyhow::{Context, Result, ensure};
use windows::Win32::System::{SystemInformation::GetSystemDirectoryW, Threading::CREATE_NO_WINDOW};

fn install(dir: &Path) -> Result<()> {
    let mut buf = [0; 32768];
    let len = unsafe { GetSystemDirectoryW(Some(&mut buf)) } as usize;
    ensure!(
        len > 0 && len < buf.len(),
        "Windows system directory unavailable"
    );
    let system = String::from_utf16(&buf[..len])?;
    let result = Command::new(Path::new(&system).join("WindowsPowerShell/v1.0/powershell.exe"))
        .args([
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            include_str!("../distribution/setup-dlss5.ps1"),
        ])
        .env("VICE_CAPTURE_SETUP_DIR", dir)
        // Windows PowerShell must resolve its own modules when launched from PowerShell 7.
        .env_remove("PSModulePath")
        .creation_flags(CREATE_NO_WINDOW.0)
        .output()
        .context("Starting Windows PowerShell for DLSS 5 setup")?;
    ensure!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr).trim()
    );
    Ok(())
}

pub fn start() -> Result<mpsc::Receiver<Result<()>>> {
    let dir = crate::nvidia_discovery::managed_neural_dir().context("Missing LOCALAPPDATA")?;
    let (send, recv) = mpsc::channel();
    thread::Builder::new()
        .name("DLSS 5 setup".into())
        .spawn(move || {
            let _ = send.send(install(&dir));
        })?;
    Ok(recv)
}

#[cfg(test)]
mod tests {
    #[test]
    #[ignore = "downloads the official 531 MiB RTX Remix release"]
    fn install_official_model_and_reuse_it() {
        let dir = std::env::temp_dir().join(format!("vice-remix-test-{}", std::process::id()));
        assert!(!dir.exists());
        super::install(&dir).unwrap();
        let model = dir.join("nvngx_dlssnr.dll");
        let installed = model.metadata().unwrap();
        assert_eq!(installed.len(), 266424944);
        super::install(&dir).unwrap();
        assert_eq!(
            installed.modified().unwrap(),
            model.metadata().unwrap().modified().unwrap()
        );
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        std::fs::remove_file(model).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }
}
