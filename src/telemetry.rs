use std::{
    collections::HashMap,
    sync::{Arc, Mutex, mpsc},
    time::Duration,
};
use windows::{
    Win32::{
        Foundation::FILETIME,
        System::{
            Performance::*,
            ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS},
            SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX},
            Threading::{GetCurrentProcess, GetSystemTimes},
        },
    },
    core::{PCWSTR, w},
};

#[derive(Default, Clone, Copy)]
pub struct Sample {
    pub cpu: Option<f64>,
    pub ram: Option<(u64, u64)>,
    pub working_set: Option<u64>,
    pub gpu: Option<f64>,
    pub vram: Option<u64>,
}

pub struct Monitor {
    latest: Arc<Mutex<Sample>>,
    _stop: mpsc::Sender<()>,
    pub gpu_enabled: bool,
}

impl Monitor {
    pub fn start(luid: [u8; 8], gpu_enabled: bool) -> std::io::Result<Self> {
        let latest = Arc::new(Mutex::new(Sample::default()));
        let output = latest.clone();
        let (stop, wake) = mpsc::channel();
        std::thread::Builder::new()
            .name("performance-hud".into())
            .spawn(move || {
                let mut previous = None;
                let mut gpu = gpu_enabled.then(|| Gpu::open(luid)).flatten();
                loop {
                    let mut sample = system_sample(&mut previous);
                    if let Some(query) = &mut gpu {
                        (sample.gpu, sample.vram) = query.sample();
                    }
                    *output.lock().unwrap() = sample;
                    if wake.recv_timeout(Duration::from_secs(1))
                        != Err(mpsc::RecvTimeoutError::Timeout)
                    {
                        break;
                    }
                }
            })?;
        Ok(Self {
            latest,
            _stop: stop,
            gpu_enabled,
        })
    }
    pub fn sample(&self) -> Sample {
        *self.latest.lock().unwrap()
    }
}

pub fn working_set_bytes() -> Option<u64> {
    let mut process = PROCESS_MEMORY_COUNTERS {
        cb: size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
        ..Default::default()
    };
    unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut process, process.cb) }
        .as_bool()
        .then_some(process.WorkingSetSize as u64)
}

fn system_sample(previous: &mut Option<(u64, u64)>) -> Sample {
    unsafe {
        let mut sample = Sample::default();
        let mut memory = MEMORYSTATUSEX {
            dwLength: size_of::<MEMORYSTATUSEX>() as u32,
            ..Default::default()
        };
        if GlobalMemoryStatusEx(&mut memory).is_ok() {
            sample.ram = Some((
                memory.ullTotalPhys.saturating_sub(memory.ullAvailPhys),
                memory.ullTotalPhys,
            ));
        }
        sample.working_set = working_set_bytes();
        let mut idle = FILETIME::default();
        let mut kernel = FILETIME::default();
        let mut user = FILETIME::default();
        if GetSystemTimes(Some(&mut idle), Some(&mut kernel), Some(&mut user)).is_ok() {
            let ticks =
                |t: FILETIME| (u64::from(t.dwHighDateTime) << 32) | u64::from(t.dwLowDateTime);
            let total = ticks(kernel) + ticks(user);
            let idle = ticks(idle);
            if let Some((last_total, last_idle)) = previous.replace((total, idle))
                && total > last_total
            {
                let delta = total - last_total;
                sample.cpu = Some(
                    100.0 * delta.saturating_sub(idle.saturating_sub(last_idle)) as f64
                        / delta as f64,
                );
            }
        }
        sample
    }
}

struct Gpu {
    query: PDH_HQUERY,
    engine: PDH_HCOUNTER,
    memory: PDH_HCOUNTER,
    adapter: String,
}

impl Gpu {
    fn open(luid: [u8; 8]) -> Option<Self> {
        unsafe {
            let mut query = PDH_HQUERY::default();
            if PdhOpenQueryW(PCWSTR::null(), 0, &mut query) != 0 {
                return None;
            }
            let value = u64::from_le_bytes(luid);
            let mut result = Self {
                query,
                engine: Default::default(),
                memory: Default::default(),
                adapter: format!("luid_0x{:08x}_0x{:08x}_", value >> 32, value as u32),
            };
            PdhAddEnglishCounterW(
                query,
                w!(r"\GPU Engine(*)\Utilization Percentage"),
                0,
                &mut result.engine,
            );
            PdhAddEnglishCounterW(
                query,
                w!(r"\GPU Adapter Memory(*)\Dedicated Usage"),
                0,
                &mut result.memory,
            );
            Some(result)
        }
    }
    fn sample(&mut self) -> (Option<f64>, Option<u64>) {
        if unsafe { PdhCollectQueryData(self.query) } != 0 {
            return (None, None);
        }
        let mut engines = HashMap::<String, f64>::new();
        self.values(self.engine, |name, load| {
            // Each process has one instance per physical engine. Sum across processes
            // before taking the busiest engine on this adapter.
            if let Some((_, engine)) = name.split_once(&self.adapter) {
                *engines.entry(engine.to_owned()).or_default() += load;
            }
        });
        let mut bytes = None;
        self.values(self.memory, |_, value| {
            *bytes.get_or_insert(0) += value as u64
        });
        (
            engines
                .values()
                .copied()
                .reduce(f64::max)
                .map(|v| v.clamp(0.0, 100.0)),
            bytes,
        )
    }
    fn values(&self, counter: PDH_HCOUNTER, mut consume: impl FnMut(&str, f64)) {
        if counter.is_invalid() {
            return;
        }
        unsafe {
            let mut bytes = 0;
            let mut count = 0;
            if PdhGetFormattedCounterArrayW(counter, PDH_FMT_DOUBLE, &mut bytes, &mut count, None)
                != PDH_MORE_DATA
            {
                return;
            }
            // PDH writes an array followed by strings into the same aligned buffer.
            let mut storage = vec![0usize; (bytes as usize).div_ceil(size_of::<usize>())];
            let items = storage.as_mut_ptr().cast::<PDH_FMT_COUNTERVALUE_ITEM_W>();
            if PdhGetFormattedCounterArrayW(
                counter,
                PDH_FMT_DOUBLE,
                &mut bytes,
                &mut count,
                Some(items),
            ) != 0
            {
                return;
            }
            for item in std::slice::from_raw_parts(items, count as usize) {
                if item.FmtValue.CStatus <= 1
                    && let Ok(mut name) = item.szName.to_string()
                {
                    name.make_ascii_lowercase();
                    if name.contains(&self.adapter) {
                        consume(&name, item.FmtValue.Anonymous.doubleValue);
                    }
                }
            }
        }
    }
}
impl Drop for Gpu {
    fn drop(&mut self) {
        unsafe {
            PdhCloseQuery(self.query);
        }
    }
}

fn percent(value: Option<f64>) -> String {
    value.map_or_else(|| "—".into(), |v| format!("{v:.0}%"))
}
fn pair(used: u64, total: u64) -> String {
    format!(
        "{:.1} / {:.1} GiB",
        used as f64 / 1_073_741_824.0,
        total as f64 / 1_073_741_824.0
    )
}
impl Sample {
    pub fn rows(
        self,
        settings: &crate::config::Settings,
        capacity: u64,
        compact: bool,
    ) -> Vec<String> {
        let mut rows = Vec::new();
        if settings.hud_cpu {
            rows.push(format!("CPU  {}", percent(self.cpu)));
        }
        if settings.hud_memory {
            rows.push(format!(
                "{}  {}",
                if compact { "RAM" } else { "System RAM" },
                self.ram.map_or_else(|| "—".into(), |(u, t)| pair(u, t))
            ));
            rows.push(format!(
                "App RAM  {}",
                self.working_set
                    .map_or_else(|| "—".into(), |v| format!("{} MiB", v.div_ceil(1_048_576)))
            ));
        }
        if settings.hud_gpu {
            rows.push(format!("GPU  {}", percent(self.gpu)));
            rows.push(format!(
                "{}  {}",
                if compact { "VRAM" } else { "Dedicated VRAM" },
                self.vram
                    .filter(|_| capacity > 0)
                    .map_or_else(|| "—".into(), |v| pair(v, capacity))
            ));
        }
        rows
    }
}
