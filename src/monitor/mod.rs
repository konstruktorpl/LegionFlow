pub mod nvml;

use crate::config::Language;
use crate::ec::legion_efcn::EcTelemetry;
use nvml::{GpuStatus, NvmlClient};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::time::Instant;
use windows::Win32::Foundation::{CloseHandle, FILETIME};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
use windows::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
use windows::Win32::System::Threading::{
    GetCurrentProcess, GetProcessTimes, GetSystemTimes, OpenProcess,
    PROCESS_QUERY_LIMITED_INFORMATION,
};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProcessLoad {
    pub pid: u32,
    pub name: String,
    pub cpu_pct: f32,
    pub gpu_vram_mb: Option<f32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SystemSnapshot {
    pub cpu_usage_pct: f32,
    pub gpu_usage_pct: f32,
    pub gpu_power_watts: f32,
    pub gpu_awake: bool,
    pub on_ac: bool,
    pub battery_pct: u8,
    pub daemon_ram_mb: f32,
    pub top_cpu_processes: Vec<ProcessLoad>,
    pub gpu_processes: Vec<ProcessLoad>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NoiseVerdict {
    pub level: String, // "silent" | "low" | "medium" | "high"
    pub title: String,
    pub detail: String,
    pub primary_source: String, // "none" | "cpu" | "gpu" | "ic" | "cooldown"
}

#[inline]
fn ft_to_u64(ft: FILETIME) -> u64 {
    ((ft.dwHighDateTime as u64) << 32) | (ft.dwLowDateTime as u64)
}

pub struct SystemMonitor {
    prev_idle: u64,
    prev_kernel: u64,
    prev_user: u64,
    prev_proc_times: HashMap<u32, u64>,
    last_proc_sample: Instant,
    cached_top_procs: Vec<ProcessLoad>,
    cached_proc_names: HashMap<u32, String>,
    num_cpus: f32,
    nvml: Option<NvmlClient>,
    nvml_init_attempted: bool,
}

impl SystemMonitor {
    pub fn new() -> Self {
        let mut monitor = Self {
            prev_idle: 0,
            prev_kernel: 0,
            prev_user: 0,
            prev_proc_times: HashMap::new(),
            last_proc_sample: Instant::now() - std::time::Duration::from_secs(5),
            cached_top_procs: Vec::new(),
            cached_proc_names: HashMap::new(),
            num_cpus: num_logical_cpus(),
            nvml: None,
            nvml_init_attempted: false,
        };
        let _ = monitor.sample_cpu_usage();
        monitor
    }

    pub fn sample_cpu_usage(&mut self) -> f32 {
        let mut idle = FILETIME::default();
        let mut kernel = FILETIME::default();
        let mut user = FILETIME::default();

        if unsafe { GetSystemTimes(Some(&mut idle), Some(&mut kernel), Some(&mut user)) }.is_err() {
            return 0.0;
        }

        let i = ft_to_u64(idle);
        let k = ft_to_u64(kernel);
        let u = ft_to_u64(user);

        let di = i.saturating_sub(self.prev_idle);
        let dk = k.saturating_sub(self.prev_kernel);
        let du = u.saturating_sub(self.prev_user);

        self.prev_idle = i;
        self.prev_kernel = k;
        self.prev_user = u;

        let total = dk + du;
        if total == 0 {
            return 0.0;
        }
        let busy = total.saturating_sub(di);
        ((busy as f64 / total as f64) * 100.0).clamp(0.0, 100.0) as f32
    }

    fn refresh_process_loads(&mut self, force: bool) {
        let now = Instant::now();
        let elapsed = now.duration_since(self.last_proc_sample).as_secs_f64();
        if !force && elapsed < 2.0 {
            return;
        }
        self.last_proc_sample = now;
        let elapsed_100ns = (elapsed * 10_000_000.0).max(1.0);

        let Ok(snap) = (unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) }) else {
            return;
        };

        let mut entry = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };

        let mut next_times: HashMap<u32, u64> = HashMap::with_capacity(256);
        let mut next_names: HashMap<u32, String> = HashMap::with_capacity(256);
        let mut loads: Vec<ProcessLoad> = Vec::new();

        unsafe {
            if Process32FirstW(snap, &mut entry).is_ok() {
                loop {
                    let pid = entry.th32ProcessID;
                    if pid > 4 {
                        let end = entry
                            .szExeFile
                            .iter()
                            .position(|&c| c == 0)
                            .unwrap_or(entry.szExeFile.len());
                        let name = String::from_utf16_lossy(&entry.szExeFile[..end]);
                        next_names.insert(pid, name.clone());

                        if let Ok(h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) {
                            let mut c = FILETIME::default();
                            let mut e = FILETIME::default();
                            let mut k = FILETIME::default();
                            let mut u = FILETIME::default();
                            if GetProcessTimes(h, &mut c, &mut e, &mut k, &mut u).is_ok() {
                                let total = ft_to_u64(k) + ft_to_u64(u);
                                if let Some(&prev) = self.prev_proc_times.get(&pid) {
                                    let delta = total.saturating_sub(prev) as f64;
                                    let pct = ((delta / elapsed_100ns) / self.num_cpus as f64
                                        * 100.0)
                                        .clamp(0.0, 100.0)
                                        as f32;
                                    if pct >= 0.4 {
                                        loads.push(ProcessLoad {
                                            pid,
                                            name,
                                            cpu_pct: (pct * 10.0).round() / 10.0,
                                            gpu_vram_mb: None,
                                        });
                                    }
                                }
                                next_times.insert(pid, total);
                            }
                            let _ = CloseHandle(h);
                        }
                    }

                    if Process32NextW(snap, &mut entry).is_err() {
                        break;
                    }
                }
            }
            let _ = CloseHandle(snap);
        }

        loads.sort_by(|a, b| b.cpu_pct.total_cmp(&a.cpu_pct));
        loads.truncate(5);
        self.prev_proc_times = next_times;
        self.cached_proc_names = next_names;
        self.cached_top_procs = loads;
    }

    pub fn sample(
        &mut self,
        ec_gpu_temp: u8,
        nvml_smart_poll: bool,
        mock_loads: Option<(f32, f32)>,
    ) -> SystemSnapshot {
        let mut cpu_usage_pct = self.sample_cpu_usage();
        self.refresh_process_loads(false);

        let (on_ac, battery_pct) = read_power_status();
        let daemon_ram_mb = read_self_ram_mb();

        // Guard: do not touch NVML if GTX 1650 is cool/asleep (< 40°C) when smart poll is enabled
        let allow_nvml = !nvml_smart_poll || ec_gpu_temp >= 40;
        let gpu_status: Option<GpuStatus> = if mock_loads.is_some() {
            None
        } else if allow_nvml {
            if !self.nvml_init_attempted {
                self.nvml_init_attempted = true;
                self.nvml = NvmlClient::try_load();
            }
            self.nvml.as_ref().and_then(|c| c.query())
        } else {
            None
        };

        let mut gpu_usage_pct = 0.0;
        let mut gpu_power_watts = 0.0;
        let mut gpu_awake = false;
        let mut gpu_processes = Vec::new();

        if let Some((m_cpu, m_gpu)) = mock_loads {
            if m_cpu > cpu_usage_pct {
                cpu_usage_pct = m_cpu;
            }
            gpu_usage_pct = m_gpu;
            gpu_power_watts = if m_gpu > 5.0 { 12.0 + m_gpu * 0.35 } else { 0.0 };
            gpu_awake = m_gpu > 5.0;
        } else if let Some(gs) = gpu_status {
            gpu_usage_pct = gs.util_pct as f32;
            gpu_power_watts = gs.power_watts;
            gpu_awake = gs.active;
            for (pid, mb) in gs.processes {
                let name = self
                    .cached_proc_names
                    .get(&pid)
                    .cloned()
                    .unwrap_or_else(|| format!("PID {pid}"));
                gpu_processes.push(ProcessLoad {
                    pid,
                    name,
                    cpu_pct: 0.0,
                    gpu_vram_mb: Some((mb * 10.0).round() / 10.0),
                });
            }
        }

        SystemSnapshot {
            cpu_usage_pct: (cpu_usage_pct * 10.0).round() / 10.0,
            gpu_usage_pct,
            gpu_power_watts: (gpu_power_watts * 10.0).round() / 10.0,
            gpu_awake,
            on_ac,
            battery_pct,
            daemon_ram_mb: (daemon_ram_mb * 10.0).round() / 10.0,
            top_cpu_processes: self.cached_top_procs.clone(),
            gpu_processes,
        }
    }
}

pub fn diagnose_noise(
    telemetry: &EcTelemetry,
    sys: &SystemSnapshot,
    cpu_dt: f32,
    smart_state_label: &str,
    lang: Language,
) -> NoiseVerdict {
    let is_en = lang == Language::En;
    if telemetry.fan1_rpm == 0 && telemetry.fan2_rpm == 0 {
        return NoiseVerdict {
            level: "silent".to_string(),
            title: if is_en { "Silent (0 RPM)" } else { "Тишина (0 RPM)" }.to_string(),
            detail: if is_en {
                format!(
                    "Fans stopped — CPU {}°C, GPU {}°C, Board {}°C",
                    telemetry.cpu_temp, telemetry.gpu_temp, telemetry.ic_temp
                )
            } else {
                format!(
                    "Кулеры остановлены — CPU {}°C, GPU {}°C, плата {}°C",
                    telemetry.cpu_temp, telemetry.gpu_temp, telemetry.ic_temp
                )
            },
            primary_source: "none".to_string(),
        };
    }

    let max_rpm = telemetry.fan1_rpm.max(telemetry.fan2_rpm);
    let level = if max_rpm >= 3600 {
        "high"
    } else if max_rpm >= 2400 {
        "medium"
    } else {
        "low"
    }
    .to_string();

    if smart_state_label == "SmartCooldown" {
        return NoiseVerdict {
            level,
            title: if is_en { "Cooling down after load" } else { "Охлаждение после нагрузки" }.to_string(),
            detail: if is_en {
                format!(
                    "Load dropped (CPU {:.0}%), temp falling ({:+.1}°C/s) — resetting EC hysteresis",
                    sys.cpu_usage_pct, cpu_dt
                )
            } else {
                format!(
                    "Нагрузка ушла (CPU {:.0}%), температура падает ({:+.1}°C/с) — сброс гистерезиса EC",
                    sys.cpu_usage_pct, cpu_dt
                )
            },
            primary_source: "cooldown".to_string(),
        };
    }

    // Identify GPU waking up on shared heatpipes
    if sys.gpu_awake && (sys.gpu_usage_pct >= 5.0 || sys.gpu_power_watts >= 6.0 || !sys.gpu_processes.is_empty()) {
        let culprit = sys
            .gpu_processes
            .first()
            .map(|p| p.name.as_str())
            .unwrap_or(if is_en { "background GPU task" } else { "фоновый GPU-процесс" });
        return NoiseVerdict {
            level,
            title: if is_en {
                format!("GTX 1650 active ({:.1} W)", sys.gpu_power_watts)
            } else {
                format!("Активна GTX 1650 ({:.1} Вт)", sys.gpu_power_watts)
            },
            detail: if is_en {
                format!(
                    "dGPU at {}°C warming shared heatpipes ({culprit})",
                    telemetry.gpu_temp
                )
            } else {
                format!(
                    "Видеокарта {}°C греет общие теплотрубки ({culprit})",
                    telemetry.gpu_temp
                )
            },
            primary_source: "gpu".to_string(),
        };
    }

    // Check CPU process spike
    if let Some(top) = sys.top_cpu_processes.first() {
        if top.cpu_pct >= 6.0 || telemetry.cpu_temp >= 62 {
            return NoiseVerdict {
                level,
                title: format!("CPU {}°C — {}", telemetry.cpu_temp, top.name),
                detail: if is_en {
                    format!(
                        "{} using {:.1}% CPU (total load {:.1}%)",
                        top.name, top.cpu_pct, sys.cpu_usage_pct
                    )
                } else {
                    format!(
                        "{} нагружает процессор на {:.1}% (всего {:.1}%)",
                        top.name, top.cpu_pct, sys.cpu_usage_pct
                    )
                },
                primary_source: "cpu".to_string(),
            };
        }
    }

    // Check warm IC/VRM board thermal inertia when CPU & GPU load is low
    if sys.cpu_usage_pct < 12.0 && telemetry.ic_temp >= 45 && telemetry.cpu_temp < 58 {
        return NoiseVerdict {
            level,
            title: if is_en {
                format!("Board thermal soak (IC {}°C)", telemetry.ic_temp)
            } else {
                format!("Тепловая инерция платы (IC {}°C)", telemetry.ic_temp)
            },
            detail: if is_en {
                format!(
                    "CPU cooled to {}°C, board sensor still at {}°C ({:+.1}°C/s)",
                    telemetry.cpu_temp, telemetry.ic_temp, cpu_dt
                )
            } else {
                format!(
                    "CPU остыл до {}°C, датчик платы ещё {}°C ({:+.1}°C/с)",
                    telemetry.cpu_temp, telemetry.ic_temp, cpu_dt
                )
            },
            primary_source: "ic".to_string(),
        };
    }

    NoiseVerdict {
        level,
        title: if is_en {
            format!("Active cooling ({} RPM)", max_rpm)
        } else {
            format!("Охлаждение ({} RPM)", max_rpm)
        },
        detail: if is_en {
            format!(
                "CPU {}°C ({:.0}% load), GPU {}°C, Board {}°C, step #{}",
                telemetry.cpu_temp,
                sys.cpu_usage_pct,
                telemetry.gpu_temp,
                telemetry.ic_temp,
                telemetry.current_point + 1
            )
        } else {
            format!(
                "CPU {}°C ({:.0}%), GPU {}°C, плата {}°C, шаг #{}",
                telemetry.cpu_temp,
                sys.cpu_usage_pct,
                telemetry.gpu_temp,
                telemetry.ic_temp,
                telemetry.current_point + 1
            )
        },
        primary_source: "cpu".to_string(),
    }
}

fn read_power_status() -> (bool, u8) {
    let mut sps = SYSTEM_POWER_STATUS::default();
    if unsafe { GetSystemPowerStatus(&mut sps) }.is_ok() {
        let on_ac = sps.ACLineStatus == 1;
        let pct = if sps.BatteryLifePercent <= 100 {
            sps.BatteryLifePercent
        } else {
            100
        };
        (on_ac, pct)
    } else {
        (true, 100)
    }
}

pub fn read_self_ram_mb() -> f32 {
    let mut pmc = PROCESS_MEMORY_COUNTERS {
        cb: std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
        ..Default::default()
    };
    unsafe {
        if GetProcessMemoryInfo(
            GetCurrentProcess(),
            &mut pmc,
            std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
        )
        .is_ok()
        {
            return (pmc.WorkingSetSize as f32) / (1024.0 * 1024.0);
        }
    }
    0.0
}

fn num_logical_cpus() -> f32 {
    let n = std::thread::available_parallelism()
        .map(|p| p.get())
        .unwrap_or(12);
    n as f32
}
