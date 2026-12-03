//! Short, local Windows Graphics Capture bursts from a running VIce window.
use anyhow::{Context, Result, bail, ensure};
use clap::Parser;
use serde_json::json;
use std::{
    ffi::OsString,
    os::windows::ffi::OsStringExt,
    path::{Component, Path, PathBuf, Prefix},
    ptr, thread,
    time::{Duration, Instant},
};
use windows::{
    Graphics::{
        Capture::*,
        DirectX::{Direct3D11::IDirect3DDevice, DirectXPixelFormat},
        SizeInt32,
    },
    Win32::{
        Foundation::{CloseHandle, HWND},
        Graphics::{
            Direct3D::D3D_DRIVER_TYPE_UNKNOWN,
            Direct3D11::*,
            Dxgi::{Common::*, *},
            Gdi::{MONITOR_DEFAULTTONEAREST, MonitorFromWindow},
            GdiPlus::{
                GdipCreateBitmapFromScan0, GdipDisposeImage, GdipSaveImageToFile, GdiplusShutdown,
                GdiplusStartup, GdiplusStartupInput,
            },
        },
        System::{
            Threading::*,
            WinRT::{Direct3D11::*, Graphics::Capture::IGraphicsCaptureItemInterop, *},
        },
        UI::WindowsAndMessaging::*,
    },
    core::{GUID, Interface, PCWSTR, PWSTR, factory, w},
};

#[derive(Parser)]
#[command(about = "Save local PNG snapshots of the displayed VIce Capture window")]
struct Options {
    /// Local folder for timestamped PNGs. Existing images are never replaced.
    #[arg(long)]
    output_dir: PathBuf,
    /// Select the viewer process when multiple VIce windows are open.
    #[arg(long)]
    pid: Option<u32>,
    #[arg(long, default_value_t = 1, value_parser = clap::value_parser!(u32).range(1..=8))]
    frames: u32,
    /// Minimum time between compositor frames. Zero requests the next distinct submission.
    #[arg(long, default_value_t = 0, value_parser = clap::value_parser!(u64).range(0..=60_000))]
    interval_ms: u64,
    /// Use the window's native width to inspect single-pixel artifacts.
    #[arg(long, default_value_t = 1280, value_parser = clap::value_parser!(u32).range(320..=4096))]
    max_width: u32,
}

fn viewer(pid: Option<u32>) -> Result<(HWND, u32)> {
    let mut after = None;
    let mut found = Vec::new();
    while let Ok(hwnd) =
        unsafe { FindWindowExW(None, after, w!("ViceCapture.Main"), PCWSTR::null()) }
    {
        after = Some(hwnd);
        let mut actual = 0;
        unsafe { GetWindowThreadProcessId(hwnd, Some(&mut actual)) };
        if pid.is_some_and(|p| p != actual) || !unsafe { IsWindowVisible(hwnd) }.as_bool() {
            continue;
        }
        let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, actual) }?;
        let mut name = vec![0u16; 32768];
        let mut len = name.len() as u32;
        let result = unsafe {
            QueryFullProcessImageNameW(
                process,
                PROCESS_NAME_WIN32,
                PWSTR(name.as_mut_ptr()),
                &mut len,
            )
        };
        unsafe { CloseHandle(process)? };
        result?;
        let path = PathBuf::from(OsString::from_wide(&name[..len as usize]));
        if path.file_name().is_some_and(|n| {
            ["VIce Capture.exe", "VIceCapture.exe"]
                .iter()
                .any(|v| n.to_string_lossy().eq_ignore_ascii_case(v))
        }) {
            found.push((hwnd, actual));
        }
    }
    match found.as_slice() {
        [] => bail!(
            "No visible VIce Capture window in this desktop session matches the requested process"
        ),
        [v] => Ok(*v),
        _ => bail!(
            "Multiple VIce viewers are open. Select one with --pid. PIDs: {:?}",
            found.iter().map(|v| v.1).collect::<Vec<_>>()
        ),
    }
}

fn available(hwnd: HWND) -> Result<()> {
    ensure!(
        unsafe { IsWindow(Some(hwnd)).as_bool() },
        "The selected viewer closed"
    );
    ensure!(
        !unsafe { IsIconic(hwnd) }.as_bool(),
        "The selected viewer is minimized"
    );
    let mut affinity = 0;
    if unsafe { GetWindowDisplayAffinity(hwnd, &mut affinity) }.is_ok() {
        ensure!(
            affinity == 0,
            "Windows reports capture protection on the selected viewer"
        );
    }
    Ok(())
}

fn device(hwnd: HWND) -> Result<(ID3D11Device, ID3D11DeviceContext, Option<bool>)> {
    unsafe {
        let factory: IDXGIFactory1 = CreateDXGIFactory1()?;
        let factory6: IDXGIFactory6 = factory.cast()?;
        let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        let mut first = None;
        let mut nvidia = None;
        let mut hdr = None;
        for i in 0.. {
            let Ok(adapter) = factory6.EnumAdapterByGpuPreference::<IDXGIAdapter1>(
                i,
                DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE,
            ) else {
                break;
            };
            let info = adapter.GetDesc1()?;
            if info.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0 {
                continue;
            }
            first.get_or_insert_with(|| adapter.clone());
            if info.VendorId == 0x10de && nvidia.is_none() {
                nvidia = Some(adapter.clone());
            }
            for j in 0.. {
                let Ok(output) = adapter.EnumOutputs(j) else {
                    break;
                };
                if let Ok(desc) = output.cast::<IDXGIOutput6>().and_then(|o| o.GetDesc1())
                    && desc.Monitor == monitor
                {
                    hdr = Some(desc.ColorSpace == DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020);
                }
            }
        }
        let adapter: IDXGIAdapter = nvidia
            .or(first)
            .context("No hardware graphics adapter")?
            .cast()?;
        let (mut d, mut c) = (None, None);
        D3D11CreateDevice(
            &adapter,
            D3D_DRIVER_TYPE_UNKNOWN,
            windows::Win32::Foundation::HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut d),
            None,
            Some(&mut c),
        )?;
        Ok((d.unwrap(), c.unwrap(), hdr))
    }
}

fn valid_size(size: SizeInt32) -> Result<()> {
    ensure!(
        size.Width > 0
            && size.Height > 0
            && i64::from(size.Width) * i64::from(size.Height) <= 12_000_000,
        "Window size {}×{} is empty or exceeds the 12 MP snapshot limit",
        size.Width,
        size.Height
    );
    Ok(())
}

fn linear_half(word: u16) -> f32 {
    if word & 0x8000 != 0 {
        return 0.;
    }
    let exponent = u32::from(word >> 10);
    let mantissa = u32::from(word & 1023);
    match exponent {
        0 => mantissa as f32 / 16_777_216.,
        31 => 0.,
        _ => f32::from_bits(((exponent + 112) << 23) | (mantissa << 13)),
    }
}

fn srgb_byte(x: f32) -> u8 {
    let v = if x <= 0.0031308 {
        12.92 * x
    } else {
        1.055 * x.powf(1. / 2.4) - 0.055
    };
    (v.clamp(0., 1.) * 255.).round() as u8
}

struct Snapshot {
    width: u32,
    height: u32,
    bgra: Vec<u8>,
    timestamp: i64,
    black: bool,
}

fn read_frame(
    d: &ID3D11Device,
    c: &ID3D11DeviceContext,
    frame: &Direct3D11CaptureFrame,
    max_width: u32,
    hdr: bool,
    staging: &mut Option<ID3D11Texture2D>,
) -> Result<Snapshot> {
    let src: ID3D11Texture2D = unsafe {
        frame
            .Surface()?
            .cast::<IDirect3DDxgiInterfaceAccess>()?
            .GetInterface()?
    };
    let size = frame.ContentSize()?;
    let (w, h) = (size.Width as u32, size.Height as u32);
    let timestamp = frame.SystemRelativeTime()?.Duration;
    let mut desc = D3D11_TEXTURE2D_DESC::default();
    unsafe { src.GetDesc(&mut desc) };
    ensure!(
        w <= desc.Width && h <= desc.Height,
        "Window resized during readback"
    );
    if staging.is_none() {
        desc.Usage = D3D11_USAGE_STAGING;
        desc.BindFlags = 0;
        desc.MiscFlags = 0;
        desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
        unsafe { d.CreateTexture2D(&desc, None, Some(staging))? };
    }
    let stage = staging.as_ref().unwrap();
    let mut map = D3D11_MAPPED_SUBRESOURCE::default();
    unsafe {
        c.CopyResource(stage, &src);
        c.Map(stage, 0, D3D11_MAP_READ, 0, Some(&mut map))?
    };
    let width = w.min(max_width);
    let height =
        ((u64::from(h) * u64::from(width) + u64::from(w / 2)) / u64::from(w)).max(1) as u32;
    let mut bgra = vec![255u8; (width * height * 4) as usize];
    let data =
        unsafe { std::slice::from_raw_parts(map.pData.cast::<u8>(), (map.RowPitch * h) as usize) };
    let mut black = true;
    for y in 0..height {
        let row = (u64::from(2 * y + 1) * u64::from(h) / u64::from(2 * height)) as usize
            * map.RowPitch as usize;
        for x in 0..width {
            let col = (u64::from(2 * x + 1) * u64::from(w) / u64::from(2 * width)) as usize;
            let dst = ((y * width + x) * 4) as usize;
            if hdr {
                let p = &data[row + col * 8..];
                let [r, g, b] =
                    [0, 2, 4].map(|i| linear_half(u16::from_le_bytes([p[i], p[i + 1]])));
                // WGC scRGB uses 80 nits/unit. Match the viewer's SDR screenshot tone curve.
                let denom = 1.25 + 0.2126 * r + 0.7152 * g + 0.0722 * b;
                bgra[dst..dst + 3].copy_from_slice(&[b, g, r].map(|v| srgb_byte(v / denom)));
            } else {
                bgra[dst..dst + 3].copy_from_slice(&data[row + col * 4..row + col * 4 + 3]);
            }
            black &= bgra[dst..dst + 3].iter().all(|v| *v <= 1);
        }
    }
    unsafe { c.Unmap(stage, 0) };
    Ok(Snapshot {
        width,
        height,
        bgra,
        timestamp,
        black,
    })
}

fn save_png(snap: &Snapshot, path: &Path) -> Result<()> {
    use std::os::windows::ffi::OsStrExt;
    let wide = path
        .as_os_str()
        .encode_wide()
        .chain([0])
        .collect::<Vec<_>>();
    let mut token = 0;
    let startup = GdiplusStartupInput {
        GdiplusVersion: 1,
        ..Default::default()
    };
    ensure!(
        unsafe { GdiplusStartup(&mut token, &startup, ptr::null_mut()) }.0 == 0,
        "Starting Windows PNG encoder failed"
    );
    let mut bitmap = ptr::null_mut();
    let result = unsafe {
        let create = GdipCreateBitmapFromScan0(
            snap.width as i32,
            snap.height as i32,
            (snap.width * 4) as i32,
            0x26200a,
            Some(snap.bgra.as_ptr()),
            &mut bitmap,
        );
        let status = if create.0 == 0 {
            let code = GdipSaveImageToFile(
                bitmap.cast(),
                PCWSTR(wide.as_ptr()),
                &GUID::from_u128(0x557cf406_1a04_11d3_9a73_0000f81ef32e),
                ptr::null(),
            );
            GdipDisposeImage(bitmap.cast());
            code
        } else {
            create
        };
        GdiplusShutdown(token);
        status
    };
    ensure!(
        result.0 == 0,
        "PNG encoding failed (Windows status {})",
        result.0
    );
    Ok(())
}

fn local_output(path: &Path) -> Result<PathBuf> {
    let abs = std::path::absolute(path)?;
    let check = |p: &Path| -> Result<()> {
        let Some(Component::Prefix(prefix)) = p.components().next() else {
            bail!("Choose a local output drive")
        };
        let (Prefix::Disk(letter) | Prefix::VerbatimDisk(letter)) = prefix.kind() else {
            bail!("Choose a local output drive")
        };
        let root = [u16::from(letter), 58, 92, 0];
        let kind =
            unsafe { windows::Win32::Storage::FileSystem::GetDriveTypeW(PCWSTR(root.as_ptr())) };
        ensure!(matches!(kind, 2 | 3 | 6), "Choose a local output drive");
        Ok(())
    };
    check(&abs)?;
    let parent = abs
        .ancestors()
        .find(|p| p.exists())
        .context("No accessible output drive")?;
    check(&parent.canonicalize()?)?;
    std::fs::create_dir_all(&abs)?;
    check(&abs.canonicalize()?)?;
    Ok(abs)
}

fn main() -> Result<()> {
    let opt = Options::parse();
    unsafe { RoInitialize(RO_INIT_MULTITHREADED)? };
    ensure!(
        GraphicsCaptureSession::IsSupported()
            .context("Checking Windows Graphics Capture access for this desktop session")?,
        "Windows Graphics Capture is unavailable"
    );
    let (hwnd, pid) = viewer(opt.pid).context("Selecting the VIce viewer")?;
    available(hwnd)?;
    let interop: IGraphicsCaptureItemInterop = factory::<GraphicsCaptureItem, _>()?;
    let item: GraphicsCaptureItem = unsafe { interop.CreateForWindow(hwnd) }
        .context("Opening a window-only Graphics Capture item")?;
    let size = item.Size()?;
    valid_size(size)?;
    let (d, c, display_hdr) = device(hwnd).context("Opening the graphics readback device")?;
    let hdr = display_hdr.unwrap_or(true);
    let format = if hdr {
        DirectXPixelFormat::R16G16B16A16Float
    } else {
        DirectXPixelFormat::B8G8R8A8UIntNormalized
    };
    let dxgi: IDXGIDevice = d.cast()?;
    let winrt: IDirect3DDevice = unsafe { CreateDirect3D11DeviceFromDXGIDevice(&dxgi)? }.cast()?;
    let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(&winrt, format, 2, size)?;
    let session = pool.CreateCaptureSession(&item)?;
    let _ = session.SetIsCursorCaptureEnabled(false);
    let _ = session.SetIncludeSecondaryWindows(false);
    if opt.interval_ms != 0 {
        let _ = session.SetMinUpdateInterval(windows::Foundation::TimeSpan {
            Duration: opt.interval_ms as i64 * 10_000,
        });
    }
    let output_dir = local_output(&opt.output_dir)?;
    session
        .StartCapture()
        .context("Windows declined capture of the selected VIce window")?;
    let mut staging = None;
    let mut last = None;
    for _ in 0..opt.frames {
        let deadline = Instant::now() + Duration::from_millis(opt.interval_ms + 4_000);
        let frame = loop {
            available(hwnd)?;
            ensure!(
                Instant::now() < deadline,
                "No fresh VIce frame arrived. The window may be static, protected, closed or minimized"
            );
            // A successful TryGetNextFrame can return a null interface while the queue
            // is empty. Preserve that result instead of projecting it as a WinRT error.
            let mut raw = ptr::null_mut();
            unsafe { (pool.vtable().TryGetNextFrame)(pool.as_raw(), &mut raw).ok()? };
            if !raw.is_null() {
                let frame = unsafe { Direct3D11CaptureFrame::from_raw(raw) };
                let t = frame.SystemRelativeTime()?.Duration;
                if last.is_none_or(|prev| t > prev && t - prev >= opt.interval_ms as i64 * 10_000) {
                    break frame;
                }
            }
            thread::sleep(Duration::from_millis(2));
        };
        ensure!(
            frame.ContentSize()? == size && item.Size()? == size,
            "Viewer resized during burst. Run a new snapshot for the new size"
        );
        let snap = read_frame(&d, &c, &frame, opt.max_width, hdr, &mut staging)
            .context("Reading the composited frame")?;
        frame.Close()?;
        last = Some(snap.timestamp);
        let path = output_dir.join(format!(
            "vice-{pid}-{}-{}.png",
            std::process::id(),
            snap.timestamp
        ));
        ensure!(!path.exists(), "Snapshot file already exists");
        save_png(&snap, &path)?;
        println!(
            "{}",
            json!({"file":path,"pid":pid,"qpc_100ns":snap.timestamp,"window_width":size.Width,"window_height":size.Height,
            "width":snap.width,"height":snap.height,"desktop_hdr":display_hdr,"preview":if hdr {"scRGB tone-mapped to SDR"} else {"SDR"},
            "sample_status":if snap.black {"black frame; may be a black scene or protected content"} else {"captured"}})
        );
    }
    session.Close()?;
    pool.Close()?;
    Ok(())
}
