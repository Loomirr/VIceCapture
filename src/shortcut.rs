use anyhow::{Context, Result};
use std::{
    ffi::OsString,
    fs,
    os::windows::ffi::OsStringExt,
    path::{Path, PathBuf},
};
use windows::{
    Win32::{
        Storage::FileSystem::MoveFileW,
        System::Com::{
            CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateGuid, CoCreateInstance,
            CoInitializeEx, CoTaskMemFree, CoUninitialize, IPersistFile,
        },
        UI::Shell::{
            FOLDERID_Desktop, FOLDERID_LocalAppData, IShellLinkW, KF_FLAG_DEFAULT,
            SHGetKnownFolderPath, ShellLink,
        },
    },
    core::{GUID, HSTRING, Interface, w},
};

const LINK_NAME: &str = "VIce Capture.lnk";
const MARKER: &str = "desktop-shortcut-created";

fn known_folder(id: &GUID) -> Result<PathBuf> {
    unsafe {
        let raw = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None)?;
        let path = OsString::from_wide(raw.as_wide());
        CoTaskMemFree(Some(raw.0.cast()));
        Ok(path.into())
    }
}

fn create_once(marker: &Path, desktop: &Path, exe: &Path) -> Result<()> {
    if marker.try_exists()? {
        return Ok(());
    }
    fs::create_dir_all(marker.parent().context("Missing shortcut state folder")?)?;
    let destination = desktop.join(LINK_NAME);
    if !destination.try_exists()? {
        let working_dir = exe.parent().context("Missing executable folder")?;
        unsafe {
            let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
            let target = HSTRING::from(exe.as_os_str());
            link.SetPath(&target)?;
            link.SetWorkingDirectory(&HSTRING::from(working_dir.as_os_str()))?;
            link.SetDescription(w!("Open VIce Capture"))?;
            link.SetIconLocation(&target, 0)?;
            let file: IPersistFile = link.cast()?;
            let stage = desktop.join(format!(".vice-{:?}.lnk", CoCreateGuid()?));
            let stage_name = HSTRING::from(stage.as_os_str());
            // Publish a complete shortcut. MoveFileW preserves an existing link if two
            // viewers launch simultaneously or the user creates one during startup.
            let publish = file
                .Save(&stage_name, false)
                .and_then(|()| MoveFileW(&stage_name, &HSTRING::from(destination.as_os_str())));
            if let Err(error) = publish {
                let _ = fs::remove_file(stage);
                if !destination.try_exists()? {
                    return Err(error.into());
                }
            }
        }
    }
    fs::write(marker, b"")?;
    Ok(())
}

fn first_launch() -> Result<()> {
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
    }
    let result = (|| {
        let marker = known_folder(&FOLDERID_LocalAppData)?
            .join("ViceCapture")
            .join(MARKER);
        if marker.try_exists()? {
            return Ok(());
        }
        create_once(
            &marker,
            &known_folder(&FOLDERID_Desktop)?,
            &std::env::current_exe()?,
        )
    })();
    unsafe {
        CoUninitialize();
    }
    result
}

pub fn on_first_launch() {
    if let Err(error) = std::thread::Builder::new()
        .name("desktop-shortcut".into())
        .spawn(|| {
            if let Err(error) = first_launch() {
                eprintln!("Desktop shortcut: {error:#}");
            }
        })
    {
        eprintln!("Desktop shortcut: {error}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::null_mut;
    use windows::Win32::{System::Com::STGM_READ, UI::Shell::SLGP_RAWPATH};

    #[test]
    fn shortcut_opens_portable_exe_and_respects_deletion_and_existing_links() -> Result<()> {
        let _com = crate::platform::Com::init()?;
        let root =
            std::env::temp_dir().join(format!("vice-shortcut-{:?}", unsafe { CoCreateGuid()? }));
        let desktop = root.join("Redirected Desktop");
        let marker = root.join("state").join(MARKER);
        let exe = root.join("Games É").join("VIce Capture.exe");
        fs::create_dir_all(exe.parent().unwrap())?;
        fs::write(&exe, b"test")?;
        assert!(create_once(&marker, &desktop, &exe).is_err());
        assert!(!marker.exists());
        fs::create_dir_all(&desktop)?;
        create_once(&marker, &desktop, &exe)?;
        let path = desktop.join(LINK_NAME);
        unsafe {
            let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
            link.cast::<IPersistFile>()?
                .Load(&HSTRING::from(path.as_os_str()), STGM_READ)?;
            let decode = |buf: &[u16]| {
                PathBuf::from(OsString::from_wide(
                    &buf[..buf.iter().position(|&ch| ch == 0).unwrap()],
                ))
            };
            let mut value = vec![0u16; 32768];
            link.GetPath(&mut value, null_mut(), SLGP_RAWPATH.0 as u32)?;
            assert_eq!(fs::canonicalize(decode(&value))?, fs::canonicalize(&exe)?);
            link.GetWorkingDirectory(&mut value)?;
            assert_eq!(
                fs::canonicalize(decode(&value))?,
                fs::canonicalize(exe.parent().unwrap())?
            );
            let mut index = -1;
            link.GetIconLocation(&mut value, &mut index)?;
            assert_eq!(fs::canonicalize(decode(&value))?, fs::canonicalize(&exe)?);
            assert_eq!(index, 0);
        }
        fs::remove_file(&path)?;
        create_once(&marker, &desktop, &exe)?;
        assert!(!path.exists());
        fs::remove_file(&marker)?;
        fs::write(&path, b"existing user shortcut")?;
        create_once(&marker, &desktop, &exe)?;
        assert_eq!(fs::read(path)?, b"existing user shortcut");
        assert!(marker.is_file());
        fs::remove_dir_all(root)?;
        Ok(())
    }
}
