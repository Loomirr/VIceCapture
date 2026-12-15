use std::{
    ptr,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, AtomicU32, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail, ensure};
use windows::{
    Win32::{Media::MediaFoundation::*, System::Com::CoTaskMemFree},
    core::{GUID, Interface, PWSTR},
};

use crate::{
    config::Settings,
    platform::{Com, Event},
};

mod hd60x;

const VIDEO_STREAM: u32 = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;

pub struct Foundation;

impl Foundation {
    pub fn start() -> Result<Self> {
        unsafe { MFStartup(MF_VERSION, MFSTARTUP_LITE)? };
        Ok(Self)
    }
}
impl Drop for Foundation {
    fn drop(&mut self) {
        let _ = unsafe { MFShutdown() };
    }
}

pub struct Device {
    pub name: String,
    pub id: String,
    activator: IMFActivate,
}

pub fn devices() -> Result<Vec<Device>> {
    unsafe {
        let attrs = attributes(1)?;
        attrs.SetGUID(
            &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE,
            &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID,
        )?;
        let mut list = ptr::null_mut();
        let mut count = 0;
        MFEnumDeviceSources(&attrs, &mut list, &mut count)?;
        let mut devices = Vec::new();
        for index in 0..count as usize {
            if let Some(activator) = (*list.add(index)).take() {
                let mut name = PWSTR::null();
                let mut length = 0;
                if activator
                    .GetAllocatedString(
                        &MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME,
                        &mut name,
                        &mut length,
                    )
                    .is_ok()
                {
                    let text = name.to_string();
                    CoTaskMemFree(Some(name.0.cast()));
                    if let Ok(name) = text {
                        let mut link = PWSTR::null();
                        let id = if activator
                            .GetAllocatedString(
                                &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_SYMBOLIC_LINK,
                                &mut link,
                                &mut length,
                            )
                            .is_ok()
                        {
                            let id = link.to_string().ok();
                            CoTaskMemFree(Some(link.0.cast()));
                            id.map(|id| format!("mf:{id}"))
                                .unwrap_or_else(|| name.clone())
                        } else {
                            name.clone()
                        };
                        devices.push(Device {
                            name,
                            id,
                            activator,
                        });
                    }
                }
            }
        }
        CoTaskMemFree(Some(list.cast()));
        Ok(devices)
    }
}

unsafe fn attributes(size: u32) -> Result<IMFAttributes> {
    let mut attrs = None;
    unsafe { MFCreateAttributes(&mut attrs, size)? };
    attrs.context("Media Foundation returned no attribute store")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Nv12,
    P010,
    Yuy2,
    Uyvy,
    Bgrx,
    Mjpeg,
}

impl Format {
    #[allow(non_upper_case_globals)]
    fn from_guid(guid: GUID) -> Option<Self> {
        match guid {
            MFVideoFormat_P010 => Some(Self::P010),
            MFVideoFormat_NV12 => Some(Self::Nv12),
            MFVideoFormat_YUY2 => Some(Self::Yuy2),
            MFVideoFormat_UYVY => Some(Self::Uyvy),
            MFVideoFormat_RGB32 | MFVideoFormat_ARGB32 => Some(Self::Bgrx),
            MFVideoFormat_MJPG => Some(Self::Mjpeg),
            _ => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Nv12 => "NV12",
            Self::P010 => "P010",
            Self::Yuy2 => "YUY2",
            Self::Uyvy => "UYVY",
            Self::Bgrx => "RGB32",
            Self::Mjpeg => "MJPG",
        }
    }

    fn priority(self) -> u8 {
        match self {
            Self::Nv12 => 0,
            Self::P010 => 5,
            Self::Yuy2 => 1,
            Self::Uyvy => 2,
            Self::Bgrx => 3,
            Self::Mjpeg => 4,
        }
    }

    fn row_bytes(self, width: u32) -> u32 {
        match self {
            Self::Nv12 => width,
            Self::P010 | Self::Yuy2 | Self::Uyvy => width * 2,
            Self::Bgrx => width * 4,
            Self::Mjpeg => 0,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Mode {
    pub width: u32,
    pub height: u32,
    pub numerator: u32,
    pub denominator: u32,
    pub format: Format,
    pub stride: i32,
    pub full_range: bool,
    pub matrix_601: bool,
    pub hdr10: bool,
}

impl Mode {
    pub fn fps(self) -> f64 {
        f64::from(self.numerator) / f64::from(self.denominator)
    }

    pub fn accepts(self, settings: &Settings) -> bool {
        (settings.auto_capture_mode
            || (self.width == settings.width
                && self.height == settings.height
                && (self.fps() - settings.fps).abs() < 0.12))
            && settings
                .pixel_format
                .as_ref()
                .is_none_or(|f| self.format.label().eq_ignore_ascii_case(f))
    }

    pub fn fps_label(self) -> String {
        format!("{:.3}", self.fps())
            .trim_end_matches('0')
            .trim_end_matches('.')
            .to_owned()
    }

    pub fn period(self) -> Duration {
        Duration::from_secs_f64(1.0 / self.fps())
    }

    fn from_type(ty: &IMFMediaType) -> Option<Self> {
        unsafe {
            let format = Format::from_guid(ty.GetGUID(&MF_MT_SUBTYPE).ok()?)?;
            let size = ty.GetUINT64(&MF_MT_FRAME_SIZE).ok()?;
            let rate = ty.GetUINT64(&MF_MT_FRAME_RATE).ok()?;
            let (width, height) = ((size >> 32) as u32, size as u32);
            let (numerator, denominator) = ((rate >> 32) as u32, rate as u32);
            if width == 0 || height == 0 || numerator == 0 || denominator == 0 {
                return None;
            }
            Some(Self {
                width,
                height,
                numerator,
                denominator,
                format,
                stride: ty
                    .GetUINT32(&MF_MT_DEFAULT_STRIDE)
                    .map(|stride| stride as i32)
                    .unwrap_or(format.row_bytes(width) as i32),
                hdr10: format == Format::P010
                    && ty.GetUINT32(&MF_MT_TRANSFER_FUNCTION).ok()
                        == Some(MFVideoTransFunc_2084.0 as u32),
                full_range: ty.GetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE).ok()
                    == Some(MFNominalRange_0_255.0 as u32),
                matrix_601: ty
                    .GetUINT32(&MF_MT_YUV_MATRIX)
                    .ok()
                    .map_or(height < 720, |matrix| {
                        matrix == MFVideoTransferMatrix_BT601.0 as u32
                    }),
            })
        }
    }

    pub fn pattern(settings: &Settings) -> Self {
        Self {
            width: settings.width,
            height: settings.height,
            numerator: (settings.fps * 1000.0).round() as u32,
            denominator: 1000,
            format: Format::Bgrx,
            stride: (settings.width * 4) as i32,
            full_range: true,
            matrix_601: false,
            hdr10: false,
        }
    }
}

impl std::fmt::Display for Mode {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "{}×{} @ {:.3} {}",
            self.width,
            self.height,
            self.fps(),
            self.format.label()
        )
    }
}

pub struct ModeCatalog {
    pub device_id: String,
    pub request: String,
    pub modes: Vec<Mode>,
}

impl ModeCatalog {
    pub fn unsupported(&self, request: &Settings) -> Option<String> {
        if self.modes.is_empty() || self.modes.iter().any(|m| m.accepts(request)) {
            return None;
        }
        let mut rates: Vec<_> = self
            .modes
            .iter()
            .filter(|m| {
                m.width == request.width
                    && m.height == request.height
                    && request
                        .pixel_format
                        .as_ref()
                        .is_none_or(|f| m.format.label().eq_ignore_ascii_case(f))
            })
            .map(|m| m.fps_label())
            .collect();
        rates.dedup();
        Some(if rates.is_empty() {
            "Choose a supported USB capture mode for this input.".into()
        } else {
            format!(
                "{}×{} offers {} FPS.",
                request.width,
                request.height,
                rates.join(" / ")
            )
        })
    }
}

pub struct Source {
    device_id: String,
    reader: IMFSourceReader,
    media: IMFMediaSource,
    pub name: String,
}

impl Source {
    pub fn open(settings: &Settings) -> Result<Self> {
        let matcher = settings.device.as_str();
        let mut choices = devices()?;
        let search = matcher.to_lowercase();
        let index = choices
            .iter()
            .position(|d| {
                d.id.eq_ignore_ascii_case(matcher) || d.name.eq_ignore_ascii_case(matcher)
            })
            .or_else(|| {
                choices.iter().position(|d| {
                    !matcher.starts_with("mf:") && d.name.to_lowercase().contains(&search)
                })
            })
            .with_context(|| format!("Capture device {matcher:?} was not found"))?;
        let device = choices.swap_remove(index);
        unsafe {
            let media: IMFMediaSource = device
                .activator
                .ActivateObject()
                .with_context(|| format!("Opening {}", device.name))?;
            let opened = (|| -> Result<IMFSourceReader> {
                let attrs = attributes(3)?;
                attrs.SetUINT32(&MF_LOW_LATENCY, 1)?;
                // An unbound hardware decoder may use the Windows default GPU. Native formats
                // need no decoder. Keep compressed inputs on the CPU when the GPU is pinned.
                attrs.SetUINT32(
                    &MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS,
                    u32::from(settings.render_adapter.is_none()),
                )?;
                let reader = MFCreateSourceReaderFromMediaSource(&media, &attrs)?;
                reader.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false)?;
                reader.SetStreamSelection(VIDEO_STREAM, true)?;
                Ok(reader)
            })();
            match opened {
                Ok(reader) => Ok(Self {
                    device_id: device.id,
                    reader,
                    media,
                    name: device.name,
                }),
                Err(error) => {
                    let _ = media.Shutdown();
                    Err(error).with_context(|| format!("Initializing {}", device.name))
                }
            }
        }
    }

    fn types(&self) -> Vec<(IMFMediaType, Mode)> {
        (0..)
            .map_while(|index| unsafe { self.reader.GetNativeMediaType(VIDEO_STREAM, index).ok() })
            .filter_map(|ty| Mode::from_type(&ty).map(|mode| (ty, mode)))
            .collect()
    }

    pub fn modes(&self) -> Vec<Mode> {
        Self::listed_modes(&self.types())
    }

    fn listed_modes(types: &[(IMFMediaType, Mode)]) -> Vec<Mode> {
        let mut modes: Vec<_> = types.iter().map(|(_, mode)| *mode).collect();
        modes.sort_by_key(|mode| {
            (
                std::cmp::Reverse((
                    mode.width,
                    mode.height,
                    (mode.fps() * 1_000_000.).round() as u64,
                )),
                mode.format.priority(),
            )
        });
        modes.dedup_by_key(|mode| {
            (
                mode.width,
                mode.height,
                mode.numerator,
                mode.denominator,
                mode.format,
            )
        });
        modes
    }

    fn select(
        &self,
        settings: &Settings,
        types: Vec<(IMFMediaType, Mode)>,
    ) -> Result<(Mode, Mode)> {
        let mut candidates: Vec<_> = types
            .into_iter()
            .filter(|(_, mode)| mode.accepts(settings))
            .collect();
        candidates.sort_by_key(|(_, mode)| {
            (
                mode.width.abs_diff(settings.width) + mode.height.abs_diff(settings.height),
                ((mode.fps() - settings.fps).abs() * 1_000_000.).round() as u64,
                settings.hdr == crate::config::Hdr::Native && mode.format != Format::P010,
                mode.format.priority(),
            )
        });
        let reader: IMFSourceReaderEx = self.reader.cast()?;
        let mut errors = Vec::new();
        for (ty, native) in candidates {
            match self.configure_type(&reader, &ty, native, settings.hdr) {
                Ok(modes) => return Ok(modes),
                Err(error) => errors.push(format!("{native}: {error:#}")),
            }
        }
        let details = if errors.is_empty() {
            "Use --list-modes to see the device's supported formats.".into()
        } else {
            errors.join("; ")
        };
        bail!(
            "{} could not open {}×{} @ {:.3}. {details}",
            self.name,
            settings.width,
            settings.height,
            settings.fps
        );
    }

    fn configure_type(
        &self,
        reader: &IMFSourceReaderEx,
        ty: &IMFMediaType,
        native: Mode,
        hdr: crate::config::Hdr,
    ) -> Result<(Mode, Mode)> {
        unsafe {
            reader.SetNativeMediaType(VIDEO_STREAM, ty)?;
            if native.format == Format::Mjpeg {
                let decoded = MFCreateMediaType()?;
                decoded.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
                decoded.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)?;
                decoded.SetUINT64(&MF_MT_FRAME_SIZE, ty.GetUINT64(&MF_MT_FRAME_SIZE)?)?;
                decoded.SetUINT64(&MF_MT_FRAME_RATE, ty.GetUINT64(&MF_MT_FRAME_RATE)?)?;
                reader.SetCurrentMediaType(VIDEO_STREAM, None, &decoded)?;
            } else {
                reader.SetCurrentMediaType(VIDEO_STREAM, None, ty)?;
            }
            let device_type = reader
                .GetNativeMediaType(VIDEO_STREAM, MF_SOURCE_READER_CURRENT_TYPE_INDEX.0 as u32)?;
            let device =
                Mode::from_type(&device_type).context("Unsupported negotiated capture format")?;
            ensure!(
                device.width == native.width
                    && device.height == native.height
                    && device.format == native.format
                    && (device.fps() - native.fps()).abs() < 0.001,
                "Driver selected {device}"
            );
            let output_type = reader.GetCurrentMediaType(VIDEO_STREAM)?;
            let mut output =
                Mode::from_type(&output_type).context("Unsupported negotiated preview format")?;
            // An explicit native-HDR request also handles capture drivers which omit PQ tags.
            if output.format == Format::P010
                && hdr == crate::config::Hdr::Native
                && !hd60x::Signal::matches(&self.device_id)
                && output_type.GetUINT32(&MF_MT_TRANSFER_FUNCTION).unwrap_or(0) == 0
            {
                output.hdr10 = true;
            }
            if output.format == Format::P010 {
                let tf = output_type.GetUINT32(&MF_MT_TRANSFER_FUNCTION).ok();
                let primaries = output_type.GetUINT32(&MF_MT_VIDEO_PRIMARIES).ok();
                let matrix = output_type.GetUINT32(&MF_MT_YUV_MATRIX).ok();
                eprintln!(
                    "P010 capture · transfer {tf:?} · primaries {primaries:?} · matrix {matrix:?} · {}",
                    if output.hdr10 && tf.unwrap_or(0) == 0 {
                        "PQ assumed by Native HDR setting"
                    } else if output.hdr10 {
                        "PQ signaled by capture driver"
                    } else if hdr == crate::config::Hdr::Native
                        && hd60x::Signal::matches(&self.device_id)
                    {
                        "Checking HD60 X HDMI signal"
                    } else {
                        "SDR interpretation"
                    }
                );
            }
            Ok((device, output))
        }
    }

    pub fn probe(&self, settings: &Settings) -> Result<(Mode, Mode)> {
        self.select(settings, self.types())
    }

    fn read(&self, mode: Mode, sequence: &mut u64) -> Result<Option<Frame>> {
        let mut flags = 0;
        let mut timestamp = 0;
        let mut sample = None;
        unsafe {
            self.reader.ReadSample(
                VIDEO_STREAM,
                0,
                None,
                Some(&mut flags),
                Some(&mut timestamp),
                Some(&mut sample),
            )?;
        }
        let received = Instant::now();
        ensure!(
            flags & (MF_SOURCE_READERF_ERROR.0 | MF_SOURCE_READERF_ENDOFSTREAM.0) as u32 == 0,
            "Capture ended (flags 0x{flags:X})"
        );
        if flags & MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED.0 as u32 != 0 {
            let current = unsafe { self.reader.GetCurrentMediaType(VIDEO_STREAM)? };
            ensure!(
                Mode::from_type(&current).map(|mut m| {
                    if m.format == Format::P010
                        && unsafe { current.GetUINT32(&MF_MT_TRANSFER_FUNCTION) }.unwrap_or(0) == 0
                    {
                        m.hdr10 = mode.hdr10;
                    }
                    m
                }) == Some(mode),
                "Capture format changed. Reopen this source."
            );
        }
        let Some(sample) = sample else {
            return Ok(None);
        };
        let buffer = unsafe {
            if sample.GetBufferCount()? == 1 {
                sample.GetBufferByIndex(0)?
            } else {
                sample.ConvertToContiguousBuffer()?
            }
        };
        *sequence += 1;
        Ok(Some(Frame {
            signature: None,
            change: None,
            data: Data::Media(buffer),
            mode,
            sequence: *sequence,
            timestamp,
            received,
        }))
    }
}

impl Drop for Source {
    fn drop(&mut self) {
        let _ = unsafe { self.media.Shutdown() };
    }
}

enum Data {
    Media(IMFMediaBuffer),
    Pattern(Vec<u8>),
}

struct CaptureChange {
    signature: crate::video::Signature,
    timing: ChangeTiming,
}

#[derive(Clone, Copy)]
pub struct ChangeTiming {
    /// Capture sequence on which this picture first appeared. Copies keep the same ID.
    pub sequence: u64,
    previous_sequence: Option<u64>,
    /// Source PTS of the first capture that showed this picture, including on later copies.
    pub timestamp: i64,
    pub received: Instant,
    pub period: Option<Duration>,
}

impl ChangeTiming {
    pub fn lost_picture_since(self, last: u64) -> bool {
        self.previous_sequence.is_some_and(|prior| prior > last)
    }
}

pub struct Frame {
    pub signature: Option<crate::video::Signature>,
    pub change: Option<ChangeTiming>,
    data: Data,
    pub mode: Mode,
    pub sequence: u64,
    pub timestamp: i64,
    pub received: Instant,
}

// The source and renderer both run in the same COM multithreaded apartment.
// Sampling on the producer finishes before the frame is handed to the renderer.
unsafe impl Send for Frame {}

pub struct Plane<'a> {
    pub data: &'a [u8],
    pub stride: usize,
    pub offset: usize,
    pub flipped: bool,
}

enum Lock<'a> {
    Flat(&'a IMFMediaBuffer),
    TwoDimensional(IMF2DBuffer2),
}

impl Drop for Lock<'_> {
    fn drop(&mut self) {
        let _ = unsafe {
            match self {
                Self::Flat(buffer) => buffer.Unlock(),
                Self::TwoDimensional(buffer) => buffer.Unlock2D(),
            }
        };
    }
}

impl Frame {
    pub fn repeats_picture(
        &self,
        previous_id: Option<u64>,
        signature: crate::video::Signature,
        previous: crate::video::Signature,
        threshold: f32,
    ) -> bool {
        match (self.change, previous_id) {
            (Some(change), Some(id)) => change.sequence == id,
            _ => signature.repeats(previous, threshold),
        }
    }

    #[cfg(test)]
    pub(crate) fn from_pattern(mode: Mode, bytes: Vec<u8>, sequence: u64) -> Self {
        Self {
            mode,
            data: Data::Pattern(bytes),
            sequence,
            timestamp: 0,
            received: Instant::now(),
            signature: None,
            change: None,
        }
    }

    pub fn with_plane<T>(&self, use_plane: impl FnOnce(Plane<'_>) -> Result<T>) -> Result<T> {
        if let Data::Pattern(bytes) = &self.data {
            return use_plane(Plane {
                data: bytes,
                stride: self.mode.stride as usize,
                offset: 0,
                flipped: false,
            });
        }
        let Data::Media(buffer) = &self.data else {
            unreachable!()
        };
        let mut base = ptr::null_mut();
        let mut row = ptr::null_mut();
        let mut length = 0;
        let mut stride = self.mode.stride;
        let _lock;
        unsafe {
            if let Ok(buffer) = buffer.cast::<IMF2DBuffer2>() {
                buffer.Lock2DSize(
                    MF2DBuffer_LockFlags_Read,
                    &mut row,
                    &mut stride,
                    &mut base,
                    &mut length,
                )?;
                _lock = Lock::TwoDimensional(buffer);
            } else {
                buffer.Lock(&mut base, None, Some(&mut length))?;
                _lock = Lock::Flat(buffer);
            }
        }
        let pitch = stride.unsigned_abs() as usize;
        let rows = self.mode.height as usize;
        let row_bytes = self.mode.format.row_bytes(self.mode.width) as usize;
        ensure!(
            !base.is_null() && row_bytes > 0 && pitch >= row_bytes && rows > 0,
            "Capture buffer has an invalid layout"
        );
        let span = pitch * (rows - 1);
        let first_row = if row.is_null() {
            if stride < 0 { span } else { 0 }
        } else {
            (row as usize)
                .checked_sub(base as usize)
                .context("Capture buffer has an invalid row address")?
        };
        let offset = if stride < 0 {
            first_row
                .checked_sub(span)
                .context("Capture buffer has an invalid negative stride")?
        } else {
            first_row
        };
        let required = if matches!(self.mode.format, Format::Nv12 | Format::P010) {
            ensure!(stride > 0, "Inverted NV12 capture is unsupported");
            pitch * (rows + rows / 2 - 1) + row_bytes
        } else {
            span + row_bytes
        };
        ensure!(
            offset
                .checked_add(required)
                .is_some_and(|end| end <= length as usize),
            "Capture buffer is shorter than its video layout"
        );
        let data = unsafe { std::slice::from_raw_parts(base, length as usize) };
        use_plane(Plane {
            data,
            stride: pitch,
            offset,
            flipped: stride < 0,
        })
    }
}

pub enum Update {
    Ready(String, Mode, Mode),
    Fault(String),
}

pub fn reconnect_due(
    now: Instant,
    opened_or_failed: Option<Instant>,
    last_delivery: Option<Instant>,
) -> bool {
    // An outstanding open owns the device until it reports Ready or Fault.
    // Repeated identical pictures still count as a healthy capture stream.
    opened_or_failed.is_some_and(|start| {
        now.saturating_duration_since(last_delivery.map_or(start, |t| t.max(start)))
            >= Duration::from_secs(5)
    })
}

#[derive(Clone, Copy)]
pub enum Pattern {
    Motion(u32),
    Pan(u32),
    Hdr(u32),
    Hud { repeat: u32, banded_sky: bool },
    VariableCadence,
    Dropout,
}

impl Pattern {
    pub fn mode(self, settings: &Settings) -> Mode {
        let mut mode = Mode::pattern(settings);
        if matches!(self, Self::Hdr(_)) {
            mode.format = Format::P010;
            mode.stride = (mode.width * 2) as i32;
            mode.hdr10 = true;
            mode.full_range = false;
        }
        mode
    }

    fn picture(self, tick: u64) -> u64 {
        match self {
            Self::Dropout => tick / 2,
            Self::Motion(repeat)
            | Self::Pan(repeat)
            | Self::Hdr(repeat)
            | Self::Hud { repeat, .. } => tick / u64::from(repeat),
            Self::VariableCadence => {
                // Each phase is 180 HDMI samples. At 60 Hz that is three seconds per phase.
                let offset = tick % 180;
                let phase = match (tick / 180) % 5 {
                    0 => offset / 2,
                    1 => 90 + offset * 2 / 5,
                    2 => 162 + offset / 3,
                    3 => 222 + offset,
                    _ => 402,
                };
                tick / 900 * 403 + phase
            }
        }
    }
}

#[derive(Default, Clone, Copy, Debug, PartialEq)]
pub struct CaptureCounts {
    pub received: u64,
    pub sampled: u64,
    pub changed: u64,
    pub replaced_unique: u64,
}

#[derive(Default)]
struct Latest {
    frame: Option<Frame>,
    taken_picture: Option<u64>,
    counts: CaptureCounts,
    gaps: crate::timing::GapHistory,
}

// Media Foundation capture sources are free-threaded. Both callers initialize the MTA.
struct ActiveSource(IMFMediaSource);
unsafe impl Send for ActiveSource {}
pub struct Inbox {
    pub catalog: OnceLock<Arc<ModeCatalog>>,
    worker: Mutex<Option<thread::JoinHandle<()>>>,
    active: Mutex<Option<ActiveSource>>,
    signature_threshold: AtomicU32,
    pub event: Event,
    pub stop: AtomicBool,
    latest: Mutex<Latest>,
    update: Mutex<Option<Update>>,
}

// The viewer owns this handle. Joining on every return path also restores the card's HDR setting.
pub struct Session(Arc<Inbox>);
impl std::ops::Deref for Session {
    type Target = Inbox;
    fn deref(&self) -> &Inbox {
        &self.0
    }
}
impl Session {
    pub fn reopen(&mut self, settings: Settings, pattern: Option<Pattern>) -> Result<()> {
        self.0 = Inbox::replace(settings, pattern, Some(self.0.clone()))?;
        Ok(())
    }
}
impl Drop for Session {
    fn drop(&mut self) {
        self.0.shutdown();
    }
}
impl Inbox {
    pub fn start(settings: Settings, pattern: Option<Pattern>) -> Result<Session> {
        Ok(Session(Self::replace(settings, pattern, None)?))
    }
    fn shutdown(&self) {
        self.stop.store(true, Ordering::Release);
        drop(self.take());
        if let Some(handle) = self.worker.lock().unwrap().take() {
            let deadline = Instant::now() + Duration::from_millis(350);
            while !handle.is_finished() && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(5));
            }
            if !handle.is_finished()
                && let Some(source) = self.active.lock().unwrap().take()
            {
                let _ = unsafe { source.0.Shutdown() };
            }
            let _ = handle.join();
        }
        drop(self.take());
    }
    pub fn replace(
        settings: Settings,
        pattern: Option<Pattern>,
        previous: Option<Arc<Self>>,
    ) -> Result<Arc<Self>> {
        let inbox = Arc::new(Self {
            catalog: OnceLock::new(),
            worker: Mutex::default(),
            active: Mutex::default(),
            signature_threshold: AtomicU32::new(f32::NAN.to_bits()),
            event: Event::new()?,
            stop: AtomicBool::new(false),
            latest: Mutex::default(),
            update: Mutex::new(None),
        });
        let worker = inbox.clone();
        inbox.track(&settings, false);
        let handle = thread::Builder::new()
            .name("hdmi-capture".into())
            .spawn(move || {
                if let Some(old) = previous {
                    let _com = Com::init().ok();
                    old.shutdown();
                    eprintln!("Previous capture worker released");
                }
                if worker.stop.load(Ordering::Acquire) {
                    return;
                }
                if let Err(error) = worker.capture(&settings, pattern) {
                    worker.post(Update::Fault(format!("{error:#}")));
                }
            })?;
        *inbox.worker.lock().unwrap() = Some(handle);
        Ok(inbox)
    }

    fn post(&self, update: Update) {
        *self.update.lock().unwrap() = Some(update);
        self.event.signal();
    }

    pub fn track(&self, settings: &Settings, observing: bool) {
        let t = if observing
            || (settings.idle_pause_minutes > 0 && settings.idle_pause_watch_picture)
            || (settings.stats && settings.hud_timing)
            || (settings.framegen
                && (settings.target_fps.fps().is_some()
                    || settings.cadence == crate::config::Cadence::Deduplicate))
        {
            settings.duplicate_threshold
        } else {
            f32::NAN
        };
        self.signature_threshold
            .store(t.to_bits(), Ordering::Relaxed);
    }
    pub fn counts(&self) -> CaptureCounts {
        self.latest.lock().unwrap().counts
    }
    pub fn last_delivery(&self) -> Option<Instant> {
        self.latest.lock().unwrap().gaps.last()
    }
    pub fn peak_gap(&self, now: Instant) -> Option<Duration> {
        self.latest.lock().unwrap().gaps.peak(now)
    }
    fn deliver(&self, mut frame: Frame, previous: &mut Option<CaptureChange>) {
        let threshold = f32::from_bits(self.signature_threshold.load(Ordering::Relaxed));
        let mut changed = false;
        if threshold.is_finite()
            && let Ok(signature) = crate::video::Video::signature(&frame)
        {
            // Observe before latest-frame replacement so a busy renderer cannot look like a slow game.
            if previous
                .as_ref()
                .is_none_or(|p| !signature.repeats(p.signature, threshold))
            {
                let interval = previous.as_ref().and_then(|p| {
                    let ticks = frame.timestamp.checked_sub(p.timing.timestamp)?;
                    (ticks > 0).then(|| Duration::from_secs_f64(ticks as f64 / 10_000_000.0))
                });
                changed = true;
                *previous = Some(CaptureChange {
                    signature,
                    timing: ChangeTiming {
                        sequence: frame.sequence,
                        previous_sequence: previous.as_ref().map(|p| p.timing.sequence),
                        timestamp: frame.timestamp,
                        received: frame.received,
                        period: interval,
                    },
                });
            }
            frame.change = previous.as_ref().map(|p| p.timing);
            frame.signature = Some(signature);
        } else {
            *previous = None;
        }
        let replaced = {
            let mut latest = self.latest.lock().unwrap();
            latest.gaps.observe(frame.received);
            latest.counts.received += 1;
            latest.counts.sampled += u64::from(frame.signature.is_some());
            latest.counts.changed += u64::from(changed);
            if changed
                && let Some(old) = latest.frame.as_ref().and_then(|f| f.change)
                && Some(old.sequence) != latest.taken_picture
            {
                latest.counts.replaced_unique += 1;
            }
            latest.frame.replace(frame)
        };
        self.event.signal();
        // Returning an old Media Foundation sample to the driver must not hold up take().
        drop(replaced);
    }

    pub fn take_update(&self) -> Option<Update> {
        self.update.lock().unwrap().take()
    }

    pub fn take(&self) -> Option<Frame> {
        let mut latest = self.latest.lock().unwrap();
        let frame = latest.frame.take()?;
        latest.taken_picture = frame.change.map(|picture| picture.sequence);
        Some(frame)
    }

    pub fn has_new_picture(&self, last: u64) -> bool {
        self.latest
            .lock()
            .unwrap()
            .frame
            .as_ref()
            .and_then(|frame| frame.change)
            .is_some_and(|change| change.sequence > last)
    }

    pub fn lost_picture_since(&self, last: u64) -> bool {
        self.latest
            .lock()
            .unwrap()
            .frame
            .as_ref()
            .and_then(|f| f.change)
            .is_some_and(|change| change.lost_picture_since(last))
    }

    fn capture(&self, settings: &Settings, pattern: Option<Pattern>) -> Result<()> {
        if let Some(repeat) = pattern {
            return self.pattern(settings, repeat);
        }
        let _com = Com::init()?;
        let _foundation = Foundation::start()?;
        let source = Source::open(settings)?;
        *self.active.lock().unwrap() = Some(ActiveSource(source.media.clone()));
        let types = source.types();
        // Keep capabilities even if a saved mode cannot open. Settings can recover
        // using this reader without acquiring the capture device a second time.
        let _ = self.catalog.set(Arc::new(ModeCatalog {
            device_id: source.device_id.clone(),
            request: settings.device.clone(),
            modes: Source::listed_modes(&types),
        }));
        let (native, negotiated) = source.select(settings, types)?;
        let signal = if settings.hdr == crate::config::Hdr::Native
            && negotiated.format == Format::P010
            && hd60x::Signal::matches(&source.device_id)
        {
            Some(hd60x::Signal::start(&source.device_id)?)
        } else {
            None
        };
        let current_mode = || Mode {
            hdr10: signal
                .as_ref()
                .map_or(negotiated.hdr10, |s| s.pq.load(Ordering::Acquire)),
            ..negotiated
        };
        let mut mode = current_mode();
        self.post(Update::Ready(source.name.clone(), native, mode));
        let mut sequence = 0;
        let mut previous = None;
        while !self.stop.load(Ordering::Relaxed) {
            if let Some(mut frame) = source
                .read(negotiated, &mut sequence)
                .context("Reading HDMI frames")?
            {
                let actual = current_mode();
                if mode != actual {
                    mode = actual;
                    previous = None;
                    self.post(Update::Ready(source.name.clone(), native, mode));
                }
                frame.mode = mode;
                self.deliver(frame, &mut previous);
            }
        }
        Ok(())
    }

    fn pattern(&self, settings: &Settings, pattern: Pattern) -> Result<()> {
        let mode = pattern.mode(settings);
        let mut deadline = Instant::now();
        let mut sequence = 0;
        let mut previous = None;
        self.post(Update::Ready("Test pattern".into(), mode, mode));
        let width = mode.width as usize;
        let height = mode.height as usize;
        let hdr = matches!(pattern, Pattern::Hdr(_));
        anyhow::ensure!(
            !hdr || width.is_multiple_of(2) && height.is_multiple_of(2),
            "P010 test dimensions must be even"
        );
        let mut base = if hdr {
            pq_pattern_background(width, height)
        } else {
            vec![0; width * height * 4]
        };
        let colors = [
            [33, 14, 21, 255],
            [50, 29, 37, 255],
            [75, 41, 61, 255],
            [89, 64, 76, 255],
        ];
        if !hdr {
            for (y, row) in base.chunks_exact_mut(width * 4).enumerate() {
                if matches!(
                    pattern,
                    Pattern::Hud {
                        banded_sky: true,
                        ..
                    }
                ) && y < height / 2
                {
                    // A shallow six-code-value staircase from the sky down to a hazy horizon.
                    let step = (y * 32 / height * 6) as u8;
                    for pixel in row.chunks_exact_mut(4) {
                        pixel.copy_from_slice(&[110 + step, 83 + step, 63 + step, 255]);
                    }
                    continue;
                }
                for (x, pixel) in row.chunks_exact_mut(4).enumerate() {
                    if matches!(pattern, Pattern::Pan(_)) {
                        let tile = (x * 160 / width + y * 90 / height * 160) as u32;
                        let shade = 40
                            + (tile
                                .wrapping_mul(0x9e3779b9)
                                .rotate_left(13)
                                .wrapping_mul(0x85ebca6b)
                                >> 25) as u8;
                        pixel.copy_from_slice(&[shade, shade + 18, shade + 32, 255]);
                        continue;
                    }
                    let section = (x.div_ceil(48) + y.div_ceil(48)) % 2 + (2 * y / height) * 2;
                    pixel.copy_from_slice(&colors[section]);
                }
            }
        }
        while !self.stop.load(Ordering::Relaxed) {
            thread::sleep(deadline.saturating_duration_since(Instant::now()));
            if matches!(pattern, Pattern::Dropout) && sequence >= (mode.fps() * 2.0).round() as u64
            {
                eprintln!("Test pattern · simulated signal loss");
                while !self.stop.load(Ordering::Relaxed) {
                    thread::sleep(Duration::from_millis(20));
                }
                return Ok(());
            }
            let mut bytes = base.clone();
            let picture = pattern.picture(sequence);
            if matches!(pattern, Pattern::Pan(_)) {
                let phase = (picture % 180) as usize;
                let offset = (phase.min(180 - phase) * width / 80) % width;
                for row in bytes.chunks_exact_mut(width * 4) {
                    row.rotate_right(offset * 4);
                }
            } else if hdr {
                pq_pattern_motion(&mut bytes, width, height, picture);
            } else {
                for (y, row) in bytes.chunks_exact_mut(width * 4).enumerate() {
                    let bar = (picture as usize * 19 + y / 2) % width;
                    let end = (bar + width / 8).min(width);
                    for pixel in row[bar * 4..end * 4].chunks_exact_mut(4) {
                        pixel.copy_from_slice(if y < height / 2 {
                            &[255, 207, 133, 255]
                        } else {
                            &[157, 53, 255, 255]
                        });
                    }
                }
                if matches!(pattern, Pattern::Hud { .. }) {
                    game_hud(&mut bytes, width, height, picture);
                }
            }
            self.deliver(
                Frame {
                    signature: None,
                    change: None,
                    data: Data::Pattern(bytes),
                    mode,
                    sequence: sequence + 1,
                    timestamp: (sequence as f64 * 10_000_000.0 / mode.fps()) as i64,
                    received: Instant::now(),
                },
                &mut previous,
            );
            sequence += 1;
            deadline = (deadline + mode.period()).max(Instant::now());
        }
        Ok(())
    }
}

// P010 limited-range PQ. The lower band includes one-code steps and colored patches.
pub(crate) fn pq_pattern_background(width: usize, height: usize) -> Vec<u8> {
    let mut data = Vec::with_capacity(width * height * 3);
    let mut code = |v: usize| data.extend_from_slice(&((v as u16) << 6).to_le_bytes());
    for y in 0..height {
        for x in 0..width {
            code(if y >= height * 3 / 4 {
                180 + x % 512
            } else {
                150 + 48 * ((x / 32 + y / 24) % 2)
            });
        }
    }
    for y in 0..height / 2 {
        for x in 0..width / 2 {
            let tint = y >= height * 3 / 8 && x >= width / 4;
            code(if tint { 472 } else { 512 });
            code(if tint { 576 } else { 512 });
        }
    }
    data
}

pub(crate) fn pq_pattern_motion(data: &mut [u8], width: usize, height: usize, picture: u64) {
    let span = (width / 5).max(1);
    let left = (width / 8 + picture as usize * 18) % (width - span).max(1);
    for y in height / 4..height / 2 {
        let start = (y * width + left) * 2;
        for (x, p) in data[start..start + span * 2]
            .chunks_exact_mut(2)
            .enumerate()
        {
            let y_code = 650 + ((x / 11 + y / 9) % 4) as u16 * 35;
            p.copy_from_slice(&(y_code << 6).to_le_bytes());
        }
    }
}

// Deterministic scene with a bright rectangular map edge, outlined subtitle glyphs
// and a menu that replaces both. The large moving bar supplies optical flow.
pub(crate) fn game_hud(bytes: &mut [u8], width: usize, height: usize, picture: u64) {
    let mut rect = |l: usize, t: usize, r: usize, b: usize, c: [u8; 4]| {
        for y in t.min(height)..b.min(height) {
            for p in bytes[(y * width + l.min(width)) * 4..(y * width + r.min(width)) * 4]
                .chunks_exact_mut(4)
            {
                p.copy_from_slice(&c);
            }
        }
    };
    if picture % 120 >= 90 {
        rect(0, 0, width, height, [47, 32, 22, 255]);
        rect(
            width / 4,
            height / 4,
            width * 3 / 4,
            height * 3 / 4,
            [80, 59, 43, 255],
        );
        // The menu cursor moves each game tick so target-rate tests keep a 30 FPS source.
        let shade = if picture.is_multiple_of(2) { 90 } else { 104 };
        rect(
            width / 3,
            height / 3,
            width * 2 / 3,
            height / 2,
            [shade, shade, shade, 255],
        );
        return;
    }
    let (x, y, r, b) = (width / 16, height * 3 / 4, width / 4, height * 15 / 16);
    rect(
        x.saturating_sub(6),
        y.saturating_sub(6),
        r + 6,
        b + 6,
        [12, 12, 12, 255],
    );
    rect(x, y, r, b, [242, 242, 242, 255]);
    rect(
        x + 5,
        y + 5,
        r.saturating_sub(5).max(x + 5),
        b.saturating_sub(5),
        [55, 90, 61, 255],
    );
    let dx = (width / 640).max(1);
    let top = height * 7 / 8;
    for i in 0..16 {
        let left = width * 3 / 8 + 8 * i * dx;
        if left + 7 * dx >= width {
            break;
        }
        rect(left, top, left + 7 * dx, top + 12 * dx, [12, 12, 12, 255]);
        rect(
            left + 2 * dx,
            top + 2 * dx,
            left + 4 * dx,
            top + 10 * dx,
            [244, 244, 244, 255],
        );
        rect(
            left + 2 * dx,
            top + 2 * dx,
            left + 6 * dx,
            top + 4 * dx,
            [244, 244, 244, 255],
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn variable_scene_has_known_distinct_picture_counts() {
        let pattern = Pattern::VariableCadence;
        for (phase, expected) in [90, 72, 60, 180, 1, 90].into_iter().enumerate() {
            let start = phase as u64 * 180;
            let changes = (start..start + 180)
                .filter(|&tick| tick == 0 || pattern.picture(tick) != pattern.picture(tick - 1))
                .count();
            assert_eq!(changes, expected);
        }
    }

    #[test]
    fn recovery_waits_for_the_open_and_uses_delivery_even_on_still_scenes() {
        let start = Instant::now();
        let now = start + Duration::from_secs(6);
        assert!(!reconnect_due(now, None, None));
        assert!(!reconnect_due(now, Some(start), Some(now)));
        assert!(reconnect_due(now, Some(start), None));
        assert!(!reconnect_due(now, Some(now), Some(start)));
    }
    #[test]
    fn validate_4k_rates_against_the_selected_device() {
        let request = Settings {
            width: 3840,
            height: 2160,
            fps: 60.0,
            ..Default::default()
        };
        let mut mode = Mode::pattern(&request);
        mode.format = Format::Nv12;
        mode.numerator = 30_000;
        let mut card = ModeCatalog {
            device_id: "test".into(),
            request: "test".into(),
            modes: vec![mode],
        };
        assert_eq!(
            card.unsupported(&request).as_deref(),
            Some("3840×2160 offers 30 FPS.")
        );
        mode.numerator = 60_000;
        card.modes.push(mode);
        assert!(card.unsupported(&request).is_none());
        mode.denominator = 1001;
        assert_eq!(mode.fps_label(), "59.94");
    }

    #[test]
    fn capture_and_unique_count_before_preview_replacement() -> Result<()> {
        let settings = Settings {
            width: 48,
            height: 32,
            stats: true,
            framegen: false,
            ..Default::default()
        };
        let inbox = Inbox {
            catalog: OnceLock::new(),
            worker: Mutex::default(),
            active: Mutex::default(),
            signature_threshold: 0.into(),
            stop: false.into(),
            event: Event::new()?,
            latest: Mutex::default(),
            update: Mutex::default(),
        };
        let hidden_hud = Settings {
            stats: false,
            idle_pause_minutes: 0,
            ..settings.clone()
        };
        inbox.track(&hidden_hud, true);
        let threshold = || f32::from_bits(inbox.signature_threshold.load(Ordering::Relaxed));
        assert!(threshold().is_finite());
        inbox.track(&hidden_hud, false);
        assert!(threshold().is_nan());
        let idle_detection = Settings {
            idle_pause_minutes: 5,
            idle_pause_watch_picture: true,
            ..hidden_hud
        };
        inbox.track(&idle_detection, false);
        assert!(threshold().is_finite());
        inbox.track(&settings, false);
        let mode = Mode::pattern(&settings);
        let mut previous = None;
        let start = Instant::now();
        let tick = mode.period();
        for i in 0..60 {
            inbox.deliver(
                Frame {
                    signature: None,
                    change: None,
                    data: Data::Pattern(vec![(i / 2 * 4) as u8; 48 * 32 * 4]),
                    mode,
                    sequence: i + 1,
                    timestamp: (i * 10_000_000 / 60) as i64,
                    received: start + tick * i as u32,
                },
                &mut previous,
            );
        }
        assert_eq!(
            inbox.counts(),
            CaptureCounts {
                received: 60,
                sampled: 60,
                changed: 30,
                replaced_unique: 29,
            }
        );
        let newest = inbox.take().unwrap();
        assert_eq!(newest.sequence, 60);
        let change = newest.change.unwrap();
        assert_eq!(change.timestamp, 58 * 10_000_000 / 60);
        assert!(change.timestamp < newest.timestamp);
        assert_eq!(change.received, start + tick * 58);
        assert_eq!(newest.received - change.received, tick);
        assert!(
            change
                .period
                .unwrap()
                .abs_diff(Duration::from_secs_f64(1.0 / 30.0))
                < Duration::from_micros(1)
        );
        let mut deliver = |id: u64, pixel: u8| {
            let mut f = Frame::from_pattern(mode, vec![pixel; 48 * 32 * 4], id);
            f.timestamp = (id * 10_000_000 / 60) as i64;
            inbox.deliver(f, &mut previous);
        };
        let first = change.sequence;
        let same_pixels = newest.signature.unwrap();
        // The renderer consumed A. An unread copy of A is harmless. B then changes
        // back to A before the renderer runs again, with the intervening B truly lost.
        deliver(61, 116);
        deliver(62, 180);
        assert!(!inbox.lost_picture_since(first));
        assert_eq!(inbox.counts().replaced_unique, 29);
        deliver(63, 116);
        deliver(64, 116);
        assert!(inbox.lost_picture_since(first));
        assert_eq!(inbox.counts().replaced_unique, 30);
        let returned = inbox.take().unwrap();
        let s = returned.signature.unwrap();
        assert!(s.repeats(same_pixels, settings.duplicate_threshold));
        assert!(!returned.repeats_picture(
            Some(first),
            s,
            same_pixels,
            settings.duplicate_threshold
        ));
        assert!(returned.repeats_picture(Some(63), s, same_pixels, settings.duplicate_threshold));
        // Six new pictures arrive during a stall. Only the freshest is consumed.
        for id in 65..=70 {
            deliver(id, if id % 2 == 0 { 20 } else { 210 });
        }
        assert_eq!(inbox.counts().replaced_unique, 35);
        assert_eq!(inbox.take().unwrap().change.unwrap().sequence, 70);
        Ok(())
    }
}
