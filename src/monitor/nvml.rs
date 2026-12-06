use std::ffi::{c_char, c_int, c_uint, c_void, CStr};
use std::path::Path;
use windows::Win32::Foundation::{HMODULE, FreeLibrary};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows::core::{PCSTR, PCWSTR};

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct NvmlUtilization {
    gpu: c_uint,
    memory: c_uint,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct NvmlProcessInfo {
    pid: c_uint,
    used_gpu_memory: u64,
    gpu_instance_id: c_uint,
    compute_instance_id: c_uint,
}

#[derive(Debug, Clone)]
pub struct GpuStatus {
    pub active: bool,
    pub util_pct: u32,
    pub power_watts: f32,
    #[allow(dead_code)]
    pub temp_c: u32,
    pub processes: Vec<(u32, f32)>, // (pid, vram_mb)
}

type FnInit = unsafe extern "C" fn() -> c_int;
type FnShutdown = unsafe extern "C" fn() -> c_int;
type FnGetHandle = unsafe extern "C" fn(c_uint, *mut *mut c_void) -> c_int;
type FnGetUtil = unsafe extern "C" fn(*mut c_void, *mut NvmlUtilization) -> c_int;
type FnGetPower = unsafe extern "C" fn(*mut c_void, *mut c_uint) -> c_int;
type FnGetTemp = unsafe extern "C" fn(*mut c_void, c_uint, *mut c_uint) -> c_int;
type FnGetProcs = unsafe extern "C" fn(*mut c_void, *mut c_uint, *mut NvmlProcessInfo) -> c_int;
type FnGetSysName = unsafe extern "C" fn(*mut c_void, *mut c_char, c_uint) -> c_int;

pub struct NvmlClient {
    module: HMODULE,
    device: *mut c_void,
    fn_shutdown: Option<FnShutdown>,
    fn_get_util: Option<FnGetUtil>,
    fn_get_power: Option<FnGetPower>,
    fn_get_temp: Option<FnGetTemp>,
    fn_get_gfx_procs: Option<FnGetProcs>,
    fn_get_comp_procs: Option<FnGetProcs>,
}

unsafe impl Send for NvmlClient {}
unsafe impl Sync for NvmlClient {}

impl Drop for NvmlClient {
    fn drop(&mut self) {
        if let Some(f) = self.fn_shutdown {
            unsafe {
                let _ = f();
            }
        }
        if !self.module.is_invalid() {
            unsafe {
                let _ = FreeLibrary(self.module);
            }
        }
    }
}

unsafe fn sym<T>(module: HMODULE, name: &[u8]) -> Option<T> {
    let ptr = GetProcAddress(module, PCSTR(name.as_ptr()))?;
    Some(std::mem::transmute_copy(&ptr))
}

impl NvmlClient {
    pub fn try_load() -> Option<Self> {
        let candidates = [
            "nvml.dll",
            r"C:\Windows\System32\nvml.dll",
            r"C:\Program Files\NVIDIA Corporation\NVSMI\nvml.dll",
        ];

        let mut module = HMODULE::default();
        for path in candidates {
            if path.contains('\\') && !Path::new(path).exists() {
                continue;
            }
            let mut w: Vec<u16> = path.encode_utf16().collect();
            w.push(0);
            if let Ok(m) = unsafe { LoadLibraryW(PCWSTR(w.as_ptr())) } {
                if !m.is_invalid() {
                    module = m;
                    break;
                }
            }
        }
        if module.is_invalid() {
            return None;
        }

        unsafe {
            let fn_init: Option<FnInit> = sym(module, b"nvmlInit_v2\0");
            let fn_shutdown: Option<FnShutdown> = sym(module, b"nvmlShutdown\0");
            let fn_get_handle: Option<FnGetHandle> = sym(module, b"nvmlDeviceGetHandleByIndex_v2\0");
            let fn_get_util: Option<FnGetUtil> = sym(module, b"nvmlDeviceGetUtilizationRates\0");
            let fn_get_power: Option<FnGetPower> = sym(module, b"nvmlDeviceGetPowerUsage\0");
            let fn_get_temp: Option<FnGetTemp> = sym(module, b"nvmlDeviceGetTemperature\0");
            let fn_get_gfx_procs: Option<FnGetProcs> =
                sym(module, b"nvmlDeviceGetGraphicsRunningProcesses_v3\0")
                    .or_else(|| sym(module, b"nvmlDeviceGetGraphicsRunningProcesses_v2\0"))
                    .or_else(|| sym(module, b"nvmlDeviceGetGraphicsRunningProcesses\0"));
            let fn_get_comp_procs: Option<FnGetProcs> =
                sym(module, b"nvmlDeviceGetComputeRunningProcesses_v3\0")
                    .or_else(|| sym(module, b"nvmlDeviceGetComputeRunningProcesses_v2\0"))
                    .or_else(|| sym(module, b"nvmlDeviceGetComputeRunningProcesses\0"));
            let _fn_name: Option<FnGetSysName> = sym(module, b"nvmlDeviceGetName\0");

            let (Some(init), Some(get_handle)) = (fn_init, fn_get_handle) else {
                let _ = FreeLibrary(module);
                return None;
            };

            if init() != 0 {
                let _ = FreeLibrary(module);
                return None;
            }

            let mut device: *mut c_void = std::ptr::null_mut();
            if get_handle(0, &mut device) != 0 || device.is_null() {
                if let Some(s) = fn_shutdown {
                    let _ = s();
                }
                let _ = FreeLibrary(module);
                return None;
            }

            let mut buf = [0i8; 64];
            if let Some(get_n) = _fn_name {
                if get_n(device, buf.as_mut_ptr(), buf.len() as u32) == 0 {
                    let _ = CStr::from_ptr(buf.as_ptr());
                }
            }

            Some(Self {
                module,
                device,
                fn_shutdown,
                fn_get_util,
                fn_get_power,
                fn_get_temp,
                fn_get_gfx_procs,
                fn_get_comp_procs,
            })
        }
    }

    pub fn query(&self) -> Option<GpuStatus> {
        let mut util = NvmlUtilization::default();
        let util_pct = if let Some(f) = self.fn_get_util {
            if unsafe { f(self.device, &mut util) } == 0 {
                util.gpu
            } else {
                0
            }
        } else {
            0
        };

        let mut mw: c_uint = 0;
        let power_watts = if let Some(f) = self.fn_get_power {
            if unsafe { f(self.device, &mut mw) } == 0 {
                (mw as f32) / 1000.0
            } else {
                0.0
            }
        } else {
            0.0
        };

        let mut temp: c_uint = 0;
        let temp_c = if let Some(f) = self.fn_get_temp {
            if unsafe { f(self.device, 0, &mut temp) } == 0 {
                temp
            } else {
                0
            }
        } else {
            0
        };

        let mut processes = Vec::new();
        for getter in [self.fn_get_gfx_procs, self.fn_get_comp_procs]
            .into_iter()
            .flatten()
        {
            let mut count: c_uint = 16;
            let mut infos = vec![NvmlProcessInfo::default(); 16];
            let rc = unsafe { getter(self.device, &mut count, infos.as_mut_ptr()) };
            if rc == 0 || rc == 7 {
                // 7 = NVML_ERROR_INSUFFICIENT_SIZE (partial)
                let n = (count as usize).min(infos.len());
                for info in &infos[..n] {
                    if info.pid != 0 && !processes.iter().any(|(p, _)| *p == info.pid) {
                        let mb = if info.used_gpu_memory == u64::MAX {
                            0.0
                        } else {
                            (info.used_gpu_memory as f32) / (1024.0 * 1024.0)
                        };
                        processes.push((info.pid, mb));
                    }
                }
            }
        }

        Some(GpuStatus {
            active: util_pct > 0 || power_watts > 3.5 || !processes.is_empty(),
            util_pct,
            power_watts,
            temp_c,
            processes,
        })
    }
}
