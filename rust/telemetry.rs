use crate::wide;
use std::{
    collections::HashMap,
    ffi::c_void,
    mem,
    ptr::{null, null_mut},
};
use windows_sys::Win32::{
    Foundation::{FreeLibrary, FILETIME, HMODULE},
    System::{
        LibraryLoader::{GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32},
        Performance::*,
        SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX},
        Threading::GetSystemTimes,
    },
};

#[derive(Clone, Default)]
pub struct Snapshot {
    pub cpu: Option<u32>,
    pub memory: Option<u32>,
    pub gpu: Option<u32>,
    pub gpu_celsius: Option<u32>,
    pub zone_celsius: Option<i32>,
}

pub struct Monitor {
    last: Option<(u64, u64)>,
    nv: Option<Nvidia>,
    counters: Option<Performance>,
}

impl Monitor {
    pub fn new() -> Self {
        Self {
            last: None,
            nv: Nvidia::new(),
            counters: Performance::new(),
        }
    }

    pub fn read(&mut self) -> Snapshot {
        let mut snapshot = Snapshot::default();
        let mut idle = FILETIME::default();
        let mut kernel = FILETIME::default();
        let mut user = FILETIME::default();
        if unsafe { GetSystemTimes(&mut idle, &mut kernel, &mut user) } != 0 {
            let value =
                |time: FILETIME| (time.dwHighDateTime as u64) << 32 | time.dwLowDateTime as u64;
            let total = value(kernel).saturating_add(value(user));
            let idle = value(idle);
            if let Some((old_total, old_idle)) = self.last.replace((total, idle)) {
                let elapsed = total.saturating_sub(old_total);
                if elapsed > 0 {
                    let busy = elapsed.saturating_sub(idle.saturating_sub(old_idle));
                    snapshot.cpu = Some(
                        (100.0 * busy as f64 / elapsed as f64)
                            .round()
                            .clamp(0.0, 100.0) as u32,
                    );
                }
            }
        }
        let mut ram = MEMORYSTATUSEX {
            dwLength: mem::size_of::<MEMORYSTATUSEX>() as u32,
            ..Default::default()
        };
        if unsafe { GlobalMemoryStatusEx(&mut ram) } != 0 {
            snapshot.memory = Some(ram.dwMemoryLoad);
        }
        if let Some(gpu) = &self.nv {
            (snapshot.gpu, snapshot.gpu_celsius) = gpu.read();
        }
        if let Some(counters) = &self.counters {
            let (gpu, temp) = counters.read(snapshot.gpu.is_none());
            snapshot.gpu = snapshot.gpu.or(gpu);
            snapshot.zone_celsius = temp;
        }
        snapshot
    }
}

struct Performance {
    query: PDH_HQUERY,
    graphics: PDH_HCOUNTER,
    thermal: PDH_HCOUNTER,
}

impl Performance {
    fn new() -> Option<Self> {
        unsafe {
            let mut counters = Self {
                query: null_mut(),
                graphics: null_mut(),
                thermal: null_mut(),
            };
            if PdhOpenQueryW(null(), 0, &mut counters.query) != 0 {
                return None;
            }
            PdhAddEnglishCounterW(
                counters.query,
                wide(r"\GPU Engine(*)\Utilization Percentage").as_ptr(),
                0,
                &mut counters.graphics,
            );
            PdhAddEnglishCounterW(
                counters.query,
                wide(r"\Thermal Zone Information(*)\Temperature").as_ptr(),
                0,
                &mut counters.thermal,
            );
            if counters.graphics.is_null() && counters.thermal.is_null() {
                return None;
            }
            PdhCollectQueryData(counters.query);
            Some(counters)
        }
    }

    fn read(&self, read_gpu: bool) -> (Option<u32>, Option<i32>) {
        if unsafe { PdhCollectQueryData(self.query) } != 0 {
            return (None, None);
        }
        let mut engines: HashMap<String, f64> = HashMap::new();
        if read_gpu {
            visit(self.graphics, |name, value| {
                // A single physical engine has separate counters for each process.
                let engine = name.find("_luid_").map_or(name.as_str(), |i| &name[i..]);
                *engines.entry(engine.to_owned()).or_default() += value;
            });
        }
        let gpu = engines
            .values()
            .copied()
            .reduce(f64::max)
            .map(|x| x.clamp(0.0, 100.0).round() as u32);
        let mut zone = None;
        visit(self.thermal, |_, kelvin| {
            if (243.0..=423.0).contains(&kelvin) {
                let c = (kelvin - 273.15).round() as i32;
                zone = Some(zone.map_or(c, |old: i32| old.max(c)));
            }
        });
        (gpu, zone)
    }
}

fn visit(counter: PDH_HCOUNTER, mut update: impl FnMut(String, f64)) {
    if counter.is_null() {
        return;
    }
    unsafe {
        let mut bytes = 0;
        let mut count = 0;
        const NO_CAP_100: u32 = 0x8000; // PDH_FMT_NOCAP100
        let flags = PDH_FMT_DOUBLE | NO_CAP_100;
        let _ = PdhGetFormattedCounterArrayW(counter, flags, &mut bytes, &mut count, null_mut());
        if bytes == 0 || bytes > 4 * 1024 * 1024 {
            return;
        }
        // A usize buffer gives PDH's records their native pointer alignment.
        let mut buffer = vec![0usize; (bytes as usize).div_ceil(mem::size_of::<usize>())];
        let items = buffer.as_mut_ptr().cast::<PDH_FMT_COUNTERVALUE_ITEM_W>();
        if PdhGetFormattedCounterArrayW(counter, flags, &mut bytes, &mut count, items) != 0 {
            return;
        }
        for item in std::slice::from_raw_parts(items, count as usize) {
            if item.szName.is_null() || item.FmtValue.CStatus > 1 {
                continue;
            }
            let value = item.FmtValue.Anonymous.doubleValue;
            if !value.is_finite() || value < 0.0 {
                continue;
            }
            let mut len = 0;
            while *item.szName.add(len) != 0 {
                len += 1;
            }
            update(
                String::from_utf16_lossy(std::slice::from_raw_parts(item.szName, len)),
                value,
            );
        }
    }
}

impl Drop for Performance {
    fn drop(&mut self) {
        if !self.query.is_null() {
            unsafe {
                PdhCloseQuery(self.query);
            }
        }
    }
}

type Device = *mut c_void;
type TempFn = unsafe extern "C" fn(Device, u32, *mut u32) -> i32;
type UtilFn = unsafe extern "C" fn(Device, *mut Utilization) -> i32;
type Shutdown = unsafe extern "C" fn() -> i32;

#[repr(C)]
#[derive(Default)]
struct Utilization {
    gpu: u32,
    memory: u32,
}

struct Nvidia {
    library: HMODULE,
    shutdown: Shutdown,
    temperature: Option<TempFn>,
    utilization: Option<UtilFn>,
    devices: Vec<Device>,
}

impl Nvidia {
    fn new() -> Option<Self> {
        unsafe {
            let library = LoadLibraryExW(
                wide("nvml.dll").as_ptr(),
                null_mut(),
                LOAD_LIBRARY_SEARCH_SYSTEM32,
            );
            if library.is_null() {
                return None;
            }
            let result = Self::initialize(library);
            if result.is_none() {
                FreeLibrary(library);
            }
            result
        }
    }

    unsafe fn initialize(library: HMODULE) -> Option<Self> {
        let get = |name: &[u8]| GetProcAddress(library, name.as_ptr());
        let init: unsafe extern "C" fn() -> i32 = mem::transmute(get(b"nvmlInit_v2\0")?);
        let shutdown: Shutdown = mem::transmute(get(b"nvmlShutdown\0")?);
        let count: unsafe extern "C" fn(*mut u32) -> i32 =
            mem::transmute(get(b"nvmlDeviceGetCount_v2\0")?);
        let handle: unsafe extern "C" fn(u32, *mut Device) -> i32 =
            mem::transmute(get(b"nvmlDeviceGetHandleByIndex_v2\0")?);
        let temperature =
            get(b"nvmlDeviceGetTemperature\0").map(|fnptr| mem::transmute::<_, TempFn>(fnptr));
        let utilization =
            get(b"nvmlDeviceGetUtilizationRates\0").map(|fnptr| mem::transmute::<_, UtilFn>(fnptr));
        if init() != 0 {
            return None;
        }
        let mut n = 0;
        let mut devices = Vec::new();
        if count(&mut n) == 0 {
            for index in 0..n.min(32) {
                let mut id = null_mut();
                if handle(index, &mut id) == 0 && !id.is_null() {
                    devices.push(id);
                }
            }
        }
        Some(Self {
            library,
            shutdown,
            temperature,
            utilization,
            devices,
        })
    }

    fn read(&self) -> (Option<u32>, Option<u32>) {
        let mut gpu = None;
        let mut temp = None;
        for &device in &self.devices {
            let mut utilization = Utilization::default();
            let mut temperature = 0;
            if self
                .utilization
                .is_some_and(|f| unsafe { f(device, &mut utilization) == 0 })
            {
                gpu = Some(gpu.map_or(utilization.gpu, |v: u32| v.max(utilization.gpu)));
            }
            if self
                .temperature
                .is_some_and(|f| unsafe { f(device, 0, &mut temperature) == 0 })
            {
                temp = Some(temp.map_or(temperature, |v: u32| v.max(temperature)));
            }
        }
        (gpu, temp)
    }
}

impl Drop for Nvidia {
    fn drop(&mut self) {
        unsafe {
            (self.shutdown)();
            FreeLibrary(self.library);
        }
    }
}
