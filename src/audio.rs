use std::{
    collections::VecDeque,
    ptr,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU32, Ordering},
    },
    thread,
};

use anyhow::{Context, Result};
use windows::{
    Win32::{
        Devices::FunctionDiscovery::PKEY_Device_FriendlyName,
        Foundation::WAIT_FAILED,
        Media::Audio::*,
        System::{
            Com::{
                CLSCTX_INPROC_SERVER, CoCreateInstance, CoTaskMemFree, STGM_READ,
                StructuredStorage::{PropVariantClear, PropVariantToStringAlloc},
            },
            Threading::{
                AvRevertMmThreadCharacteristics, AvSetMmThreadCharacteristicsW,
                WaitForMultipleObjects,
            },
        },
    },
    core::w,
};

use crate::{
    config::Settings,
    platform::{Com, Event},
};

const EVENTS: u32 = AUDCLNT_STREAMFLAGS_EVENTCALLBACK;

struct Controls {
    volume: AtomicU32,
    delay_ms: AtomicU32,
    muted: AtomicBool,
    stop: Event,
    state: Mutex<String>,
}

pub struct Monitor {
    controls: Arc<Controls>,
    thread: Option<thread::JoinHandle<()>>,
}

impl Monitor {
    pub fn start(settings: Settings, muted: bool) -> Result<Self> {
        let controls = Arc::new(Controls {
            volume: AtomicU32::new(settings.volume),
            muted: AtomicBool::new(muted),
            delay_ms: AtomicU32::new(settings.audio_delay_ms),
            stop: Event::new()?,
            state: Mutex::new(String::from("Opening HDMI audio")),
        });
        let worker = controls.clone();
        let thread = thread::Builder::new()
            .name("hdmi-audio".into())
            .spawn(move || {
                if let Err(error) = run(&settings, &worker) {
                    let status = format!("Audio unavailable: {error:#}");
                    eprintln!("{status}");
                    *worker.state.lock().unwrap() = status;
                }
            })?;
        Ok(Self {
            controls,
            thread: Some(thread),
        })
    }

    pub fn set(&self, volume: u32, muted: bool, delay_ms: u32) {
        self.controls.delay_ms.store(delay_ms, Ordering::Relaxed);
        self.controls.volume.store(volume, Ordering::Relaxed);
        self.controls.muted.store(muted, Ordering::Relaxed);
    }

    pub fn status(&self) -> String {
        self.controls.state.lock().unwrap().clone()
    }

    pub fn stopped(&self) -> bool {
        self.thread
            .as_ref()
            .is_some_and(thread::JoinHandle::is_finished)
    }
}

impl Drop for Monitor {
    fn drop(&mut self) {
        self.controls.stop.signal();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

pub fn list() -> Result<()> {
    let enumerator = enumerator()?;
    for (flow, label) in [(eCapture, "Audio input"), (eRender, "Audio output")] {
        for (_, name) in endpoints(&enumerator, flow)? {
            println!("{label}: {name}");
        }
    }
    Ok(())
}

pub fn device_choices(input: bool) -> Result<Vec<(String, String)>> {
    let mut choices = Vec::new();
    for (device, name) in endpoints(&enumerator()?, if input { eCapture } else { eRender })? {
        unsafe {
            let id = device.GetId()?;
            let key = id.to_string();
            CoTaskMemFree(Some(id.0.cast()));
            choices.push((format!("wasapi:{}", key?), name));
        }
    }
    Ok(choices)
}
fn enumerator() -> Result<IMMDeviceEnumerator> {
    Ok(unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_INPROC_SERVER)? })
}

fn endpoints(
    enumerator: &IMMDeviceEnumerator,
    flow: EDataFlow,
) -> Result<Vec<(IMMDevice, String)>> {
    unsafe {
        let list = enumerator.EnumAudioEndpoints(flow, DEVICE_STATE_ACTIVE)?;
        let mut result = Vec::new();
        for index in 0..list.GetCount()? {
            let device = list.Item(index)?;
            if let Ok(name) = friendly_name(&device) {
                result.push((device, name));
            }
        }
        Ok(result)
    }
}

fn friendly_name(device: &IMMDevice) -> Result<String> {
    unsafe {
        let properties = device.OpenPropertyStore(STGM_READ)?;
        let mut value = properties.GetValue(&PKEY_Device_FriendlyName)?;
        let allocated = PropVariantToStringAlloc(&value);
        let _ = PropVariantClear(&mut value);
        let allocated = allocated?;
        let result = allocated.to_string();
        CoTaskMemFree(Some(allocated.0.cast()));
        Ok(result?)
    }
}

fn endpoint(enumerator: &IMMDeviceEnumerator, flow: EDataFlow, matcher: &str) -> Result<IMMDevice> {
    if let Some(id) = matcher.strip_prefix("wasapi:") {
        let wide: Vec<_> = id.encode_utf16().chain([0]).collect();
        return Ok(unsafe { enumerator.GetDevice(windows::core::PCWSTR(wide.as_ptr()))? });
    }
    let search = matcher.to_lowercase();
    endpoints(enumerator, flow)?
        .into_iter()
        .find(|(_, name)| name.to_lowercase().contains(&search))
        .map(|(device, _)| device)
        .with_context(|| format!("Audio device {matcher:?} was not found"))
}

struct Mix(*mut WAVEFORMATEX);

impl Drop for Mix {
    fn drop(&mut self) {
        unsafe { CoTaskMemFree(Some(self.0.cast())) };
    }
}

fn run(settings: &Settings, controls: &Controls) -> Result<()> {
    let _com = Com::init()?;
    let enumerator = enumerator()?;
    let input = endpoint(&enumerator, eCapture, &settings.audio_input)?;
    let output = match &settings.audio_output {
        Some(name) => endpoint(&enumerator, eRender, name)?,
        None => unsafe { enumerator.GetDefaultAudioEndpoint(eRender, eConsole)? },
    };
    let input_name = friendly_name(&input)?;
    let output_name = friendly_name(&output)?;
    let captured = Event::new()?;
    let rendered = Event::new()?;
    unsafe {
        let recorder: IAudioClient = input.Activate(CLSCTX_INPROC_SERVER, None)?;
        let player: IAudioClient = output.Activate(CLSCTX_INPROC_SERVER, None)?;
        let mix = Mix(recorder.GetMixFormat()?);
        recorder
            .Initialize(AUDCLNT_SHAREMODE_SHARED, EVENTS, 0, 0, mix.0, None)
            .context("Opening HDMI audio input")?;
        player
            .Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                EVENTS
                    | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
                    | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
                0,
                0,
                mix.0,
                None,
            )
            .context("Opening audio playback")?;
        recorder.SetEventHandle(captured.handle())?;
        player.SetEventHandle(rendered.handle())?;
        let source: IAudioCaptureClient = recorder.GetService()?;
        let sink: IAudioRenderClient = player.GetService()?;
        let volume: ISimpleAudioVolume = player.GetService()?;
        let samples_per_second = (*mix.0).nSamplesPerSec;
        let frame_bytes = usize::from((*mix.0).nBlockAlign);
        let output_frames = player.GetBufferSize()?;
        let output_bytes = output_frames as usize * frame_bytes;
        let mut queue = VecDeque::with_capacity(output_bytes * 4);
        let mut task_index = 0;
        let mmcss = AvSetMmThreadCharacteristicsW(w!("Pro Audio"), &mut task_index).ok();
        let execute = (|| -> Result<()> {
            volume.SetMasterVolume(settings.volume as f32 / 100.0, ptr::null())?;
            recorder.Start()?;
            let start = player.Start();
            if start.is_err() {
                let _ = recorder.Stop();
            }
            start?;
            let status = format!("{input_name} → {output_name}");
            eprintln!("Audio: {status}");
            *controls.state.lock().unwrap() = status;
            let mut last = (settings.volume, false);
            let events = [controls.stop.handle(), captured.handle(), rendered.handle()];
            loop {
                let wait = WaitForMultipleObjects(&events, false, 200);
                if wait.0 == 0 {
                    break;
                }
                if wait == WAIT_FAILED {
                    return Err(windows::core::Error::from_thread().into());
                }
                while source.GetNextPacketSize()? > 0 {
                    let mut data = ptr::null_mut();
                    let mut count = 0;
                    let mut flags = 0;
                    source.GetBuffer(&mut data, &mut count, &mut flags, None, None)?;
                    let bytes = count as usize * frame_bytes;
                    if flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 || data.is_null() {
                        queue.resize(queue.len() + bytes, 0);
                    } else {
                        queue.extend(std::slice::from_raw_parts(data, bytes));
                    }
                    source.ReleaseBuffer(count)?;
                }
                let delay_bytes = (u64::from(samples_per_second)
                    * u64::from(controls.delay_ms.load(Ordering::Relaxed))
                    / 1000) as usize
                    * frame_bytes;
                let ceiling = delay_bytes + output_bytes * 3;
                if queue.len() > ceiling {
                    let old = queue.len() - (delay_bytes + output_bytes);
                    queue.drain(..old);
                }
                let current = (
                    controls.volume.load(Ordering::Relaxed),
                    controls.muted.load(Ordering::Relaxed),
                );
                if current.0 != last.0 {
                    volume.SetMasterVolume(current.0 as f32 / 100.0, ptr::null())?;
                }
                if current.1 != last.1 {
                    volume.SetMute(current.1, ptr::null())?;
                }
                last = current;
                let free = output_frames.saturating_sub(player.GetCurrentPadding()?);
                if free > 0 {
                    let output = sink.GetBuffer(free)?;
                    let bytes = free as usize * frame_bytes;
                    let written = bytes.min(queue.len().saturating_sub(delay_bytes));
                    if written == 0 {
                        sink.ReleaseBuffer(free, AUDCLNT_BUFFERFLAGS_SILENT.0 as u32)?;
                    } else {
                        let (first, second) = queue.as_slices();
                        let first_len = first.len().min(written);
                        ptr::copy_nonoverlapping(first.as_ptr(), output, first_len);
                        ptr::copy_nonoverlapping(
                            second.as_ptr(),
                            output.add(first_len),
                            written - first_len,
                        );
                        ptr::write_bytes(output.add(written), 0, bytes - written);
                        queue.drain(..written);
                        sink.ReleaseBuffer(free, 0)?;
                    }
                }
            }
            Ok(())
        })();
        let _ = player.Stop();
        let _ = recorder.Stop();
        if let Some(mmcss) = mmcss {
            let _ = AvRevertMmThreadCharacteristics(mmcss);
        }
        execute
    }
}
