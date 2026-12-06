pub mod legion_efcn;
pub mod pawnio;

use legion_efcn::{
    decode_power_mode, regs, validate_and_clamp_safety, EcTelemetry, FanCurve, FanCurvePoint,
    PowerMode, MAX_FAN_CURVE_POINTS, TEMP_DISABLED,
};
use pawnio::PawnIoEc;
use serde::{Deserialize, Serialize};
use std::sync::Mutex;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum BackendMode {
    LiveEc,
    Mock,
    MonitorOnly,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackendStatus {
    pub mode: BackendMode,
    pub chip_id: Option<u16>,
    pub chip_ver: Option<u8>,
    pub pawnio_version: Option<u32>,
    pub writable: bool,
    pub message: String,
}

pub trait EcBackend: Send + Sync {
    fn status(&self) -> BackendStatus;
    fn read_telemetry(&self) -> Result<EcTelemetry, String>;
    fn read_fancurve(&self) -> Result<FanCurve, String>;
    fn write_fancurve(&self, curve: &FanCurve) -> Result<(), String>;
    fn write_fancurve_raw(&self, curve: &FanCurve) -> Result<(), String> {
        self.write_fancurve(curve)
    }
    fn reset_hysteresis(&self) -> Result<(), String>;
    fn trigger_mock_load(&self, _cpu_load: f32, _gpu_load: f32) {}
    fn mock_loads(&self) -> Option<(f32, f32)> {
        None
    }
}

/// Live hardware EC backend for Lenovo Legion 5 15IMH05 (EFCN / IT8227E) via PawnIO + LpcIO.bin
pub struct LiveEfcnBackend {
    io: PawnIoEc,
    chip_id: u16,
    chip_ver: u8,
    pawnio_ver: Option<u32>,
}

impl LiveEfcnBackend {
    pub fn connect() -> Result<Self, String> {
        let io = PawnIoEc::open()?;
        let pawnio_ver = io.driver_version().ok();

        let id1 = io.ec_read_u8(regs::ECHIPID1)?;
        let id2 = io.ec_read_u8(regs::ECHIPID2)?;
        let chip_ver = io.ec_read_u8(regs::ECHIPVER).unwrap_or(0);
        let chip_id = ((id1 as u16) << 8) | (id2 as u16);

        if chip_id != regs::EXPECTED_CHIP_ID {
            return Err(format!(
                "Неожиданный Chip ID контроллера: 0x{chip_id:04X} (ожидался 0x{:04X} для ITE IT8227E). Запись заблокирована для безопасности.",
                regs::EXPECTED_CHIP_ID
            ));
        }

        Ok(Self {
            io,
            chip_id,
            chip_ver,
            pawnio_ver,
        })
    }
}

impl EcBackend for LiveEfcnBackend {
    fn status(&self) -> BackendStatus {
        BackendStatus {
            mode: BackendMode::LiveEc,
            chip_id: Some(self.chip_id),
            chip_ver: Some(self.chip_ver),
            pawnio_version: self.pawnio_ver,
            writable: true,
            message: format!(
                "Подключено к IT8227E (ID 0x{:04X}, rev 0x{:02X}) через PawnIO",
                self.chip_id, self.chip_ver
            ),
        }
    }

    fn read_telemetry(&self) -> Result<EcTelemetry, String> {
        let cpu_temp = self.io.ec_read_u8(regs::EXT_CPU_TEMP_INPUT)?;
        let gpu_temp = self.io.ec_read_u8(regs::EXT_GPU_TEMP_INPUT)?;
        let ic_temp = self.io.ec_read_u8(regs::EXT_IC_TEMP_INPUT)?;

        let f1_lsb = self.io.ec_read_u8(regs::EXT_FAN1_RPM_LSB)? as u16;
        let f1_msb = self.io.ec_read_u8(regs::EXT_FAN1_RPM_MSB)? as u16;
        let f2_lsb = self.io.ec_read_u8(regs::EXT_FAN2_RPM_LSB)? as u16;
        let f2_msb = self.io.ec_read_u8(regs::EXT_FAN2_RPM_MSB)? as u16;

        let fan1_rpm = f1_lsb | (f1_msb << 8);
        let fan2_rpm = f2_lsb | (f2_msb << 8);

        let fan1_target_rpm = (self.io.ec_read_u8(regs::EXT_FAN1_TARGET_RPM)? as u16) * 100;
        let fan2_target_rpm = (self.io.ec_read_u8(regs::EXT_FAN2_TARGET_RPM)? as u16) * 100;

        let current_point = self.io.ec_read_u8(regs::EXT_FAN_CUR_POINT)?;
        let points_size = self.io.ec_read_u8(regs::EXT_FAN_POINTS_SIZE)?;
        let power_mode_raw = self.io.ec_read_u8(regs::EXT_POWERMODE)?;
        let lock_raw = self.io.ec_read_u8(regs::EXT_LOCKFANCONTROLLER)?;
        let mini_raw = self.io.ec_read_u8(regs::EXT_MINIFANCURVE_ON_COOL)?;

        Ok(EcTelemetry {
            cpu_temp,
            gpu_temp,
            ic_temp,
            fan1_rpm,
            fan2_rpm,
            fan1_target_rpm,
            fan2_target_rpm,
            current_point,
            points_size,
            power_mode: decode_power_mode(power_mode_raw),
            lock_fan_controller: lock_raw != 0,
            minifancurve_on_cool: mini_raw == regs::MINIFANCURVE_ON,
        })
    }

    fn read_fancurve(&self) -> Result<FanCurve, String> {
        let raw_size = self.io.ec_read_u8(regs::EXT_FAN_POINTS_SIZE)? as usize;
        let size = raw_size.clamp(1, MAX_FAN_CURVE_POINTS);
        let mini_raw = self.io.ec_read_u8(regs::EXT_MINIFANCURVE_ON_COOL)?;

        let mut points = Vec::with_capacity(size);
        for i in 0..size {
            let off = i as u16;
            points.push(FanCurvePoint {
                speed1: self.io.ec_read_u8(regs::EXT_FAN1_BASE + off)?,
                speed2: self.io.ec_read_u8(regs::EXT_FAN2_BASE + off)?,
                accel: self.io.ec_read_u8(regs::EXT_FAN_ACC_BASE + off)?,
                decel: self.io.ec_read_u8(regs::EXT_FAN_DEC_BASE + off)?,
                cpu_max: self.io.ec_read_u8(regs::EXT_CPU_TEMP + off)?,
                cpu_min: self.io.ec_read_u8(regs::EXT_CPU_TEMP_HYST + off)?,
                gpu_max: self.io.ec_read_u8(regs::EXT_GPU_TEMP + off)?,
                gpu_min: self.io.ec_read_u8(regs::EXT_GPU_TEMP_HYST + off)?,
                ic_max: self.io.ec_read_u8(regs::EXT_VRM_TEMP + off)?,
                ic_min: self.io.ec_read_u8(regs::EXT_VRM_TEMP_HYST + off)?,
            });
        }

        Ok(FanCurve {
            size,
            minifancurve_on_cool: mini_raw == regs::MINIFANCURVE_ON,
            points,
        })
    }

    fn write_fancurve(&self, input_curve: &FanCurve) -> Result<(), String> {
        let mut curve = input_curve.clone();
        validate_and_clamp_safety(&mut curve);
        self.write_fancurve_raw(&curve)
    }

    fn write_fancurve_raw(&self, curve: &FanCurve) -> Result<(), String> {
        if self.chip_id != regs::EXPECTED_CHIP_ID {
            return Err("Chip ID mismatch, refusing EC write".to_string());
        }
        let size = curve.points.len().clamp(1, MAX_FAN_CURVE_POINTS);

        // Reset fan update counters before modifying table
        self.io.ec_write_u8(regs::EC_UPDATE_CNT1, 0)?;
        self.io.ec_write_u8(regs::EC_UPDATE_CNT2, 0)?;

        let zero = FanCurvePoint::default();
        for i in 0..MAX_FAN_CURVE_POINTS {
            let p = if i < size { &curve.points[i] } else { &zero };
            let off = i as u16;
            self.io.ec_write_u8(regs::EXT_FAN1_BASE + off, p.speed1)?;
            self.io.ec_write_u8(regs::EXT_FAN2_BASE + off, p.speed2)?;
            self.io.ec_write_u8(regs::EXT_FAN_ACC_BASE + off, p.accel)?;
            self.io.ec_write_u8(regs::EXT_FAN_DEC_BASE + off, p.decel)?;
            self.io.ec_write_u8(regs::EXT_CPU_TEMP + off, p.cpu_max)?;
            self.io.ec_write_u8(regs::EXT_CPU_TEMP_HYST + off, p.cpu_min)?;
            self.io.ec_write_u8(regs::EXT_GPU_TEMP + off, p.gpu_max)?;
            self.io.ec_write_u8(regs::EXT_GPU_TEMP_HYST + off, p.gpu_min)?;
            self.io.ec_write_u8(regs::EXT_VRM_TEMP + off, p.ic_max)?;
            self.io.ec_write_u8(regs::EXT_VRM_TEMP_HYST + off, p.ic_min)?;
        }

        self.io.ec_write_u8(regs::EXT_FAN_POINTS_SIZE, size as u8)?;
        let mini_val = if curve.minifancurve_on_cool {
            regs::MINIFANCURVE_ON
        } else {
            regs::MINIFANCURVE_OFF
        };
        self.io
            .ec_write_u8(regs::EXT_MINIFANCURVE_ON_COOL, mini_val)?;

        self.reset_hysteresis()
    }

    fn reset_hysteresis(&self) -> Result<(), String> {
        self.io.ec_write_u8(regs::EXT_FAN_CUR_POINT, 0)?;
        self.io.ec_write_u8(regs::EC_INTERNAL_CPU_LVL, 0)?;
        self.io.ec_write_u8(regs::EC_INTERNAL_GPU_LVL, 0)?;
        self.io.ec_write_u8(regs::EC_INTERNAL_IC_LVL, 0)?;
        Ok(())
    }
}

/// Graceful fallback backend when PawnIO / Admin isn't available yet
pub struct MonitorOnlyBackend {
    reason: String,
    curve: Mutex<FanCurve>,
}

impl MonitorOnlyBackend {
    pub fn new(reason: String, default_curve: FanCurve) -> Self {
        Self {
            reason,
            curve: Mutex::new(default_curve),
        }
    }
}

impl EcBackend for MonitorOnlyBackend {
    fn status(&self) -> BackendStatus {
        BackendStatus {
            mode: BackendMode::MonitorOnly,
            chip_id: None,
            chip_ver: None,
            pawnio_version: None,
            writable: false,
            message: self.reason.clone(),
        }
    }

    fn read_telemetry(&self) -> Result<EcTelemetry, String> {
        let c = self.curve.lock().unwrap();
        Ok(EcTelemetry {
            cpu_temp: 0,
            gpu_temp: 0,
            ic_temp: 0,
            fan1_rpm: 0,
            fan2_rpm: 0,
            fan1_target_rpm: 0,
            fan2_target_rpm: 0,
            current_point: 0,
            points_size: c.size as u8,
            power_mode: PowerMode::Balanced,
            lock_fan_controller: false,
            minifancurve_on_cool: c.minifancurve_on_cool,
        })
    }

    fn read_fancurve(&self) -> Result<FanCurve, String> {
        Ok(self.curve.lock().unwrap().clone())
    }

    fn write_fancurve(&self, curve: &FanCurve) -> Result<(), String> {
        let mut c = curve.clone();
        validate_and_clamp_safety(&mut c);
        *self.curve.lock().unwrap() = c;
        Ok(())
    }

    fn reset_hysteresis(&self) -> Result<(), String> {
        Ok(())
    }
}

struct MockState {
    curve: FanCurve,
    cpu_temp: f32,
    gpu_temp: f32,
    ic_temp: f32,
    fan1_rpm: f32,
    fan2_rpm: f32,
    current_point: usize,
    synth_cpu_load: f32,
    synth_gpu_load: f32,
    load_ticks_left: u32,
}

/// Physics-based EC simulator (`--mock`) for full end-to-end testing without driver/admin
pub struct MockEcBackend {
    state: Mutex<MockState>,
}

impl MockEcBackend {
    pub fn new(mut initial_curve: FanCurve) -> Self {
        validate_and_clamp_safety(&mut initial_curve);
        Self {
            state: Mutex::new(MockState {
                curve: initial_curve,
                cpu_temp: 44.0,
                gpu_temp: 40.0,
                ic_temp: 39.0,
                fan1_rpm: 0.0,
                fan2_rpm: 0.0,
                current_point: 0,
                synth_cpu_load: 4.0,
                synth_gpu_load: 0.0,
                load_ticks_left: 0,
            }),
        }
    }

    fn step(&self) {
        let mut s = self.state.lock().unwrap();
        if s.load_ticks_left > 0 {
            s.load_ticks_left -= 1;
            if s.load_ticks_left == 0 {
                s.synth_cpu_load = 5.0;
                s.synth_gpu_load = 0.0;
            }
        }

        // Thermal target from synthetic load + cooling effect from current fans
        let fan_cool = (s.fan1_rpm + s.fan2_rpm) / 2.0 / 1000.0; // 0..5
        let cpu_target = 39.0 + s.synth_cpu_load * 0.56 - fan_cool * 4.2;
        let gpu_target = 36.0 + s.synth_gpu_load * 0.44 - fan_cool * 3.2;
        let ic_target = 35.0 + (s.cpu_temp - 35.0) * 0.35 + (s.gpu_temp - 35.0) * 0.25 - fan_cool * 1.4;

        s.cpu_temp += (cpu_target - s.cpu_temp) * 0.28;
        s.gpu_temp += (gpu_target - s.gpu_temp) * 0.22;
        s.ic_temp += (ic_target - s.ic_temp) * 0.09; // IC has realistic board thermal inertia

        // EC step hysteresis simulation (127 = TEMP_DISABLED sentinel)
        let cpu = s.cpu_temp as u8;
        let gpu = s.gpu_temp as u8;
        let ic = s.ic_temp as u8;

        let mut pt = s.current_point.min(s.curve.points.len().saturating_sub(1));
        while pt + 1 < s.curve.points.len() {
            let cur = &s.curve.points[pt];
            let trig_cpu = cur.cpu_max != TEMP_DISABLED && cpu >= cur.cpu_max;
            let trig_gpu = cur.gpu_max != TEMP_DISABLED && gpu >= cur.gpu_max;
            let trig_ic = cur.ic_max != TEMP_DISABLED && ic >= cur.ic_max;
            if trig_cpu || trig_gpu || trig_ic {
                pt += 1;
            } else {
                break;
            }
        }
        while pt > 0 {
            let cur = &s.curve.points[pt];
            let ok_cpu = cur.cpu_min == TEMP_DISABLED || cpu <= cur.cpu_min;
            let ok_gpu = cur.gpu_min == TEMP_DISABLED || gpu <= cur.gpu_min;
            let ok_ic = cur.ic_min == TEMP_DISABLED || ic <= cur.ic_min;
            if ok_cpu && ok_gpu && ok_ic {
                pt -= 1;
            } else {
                break;
            }
        }
        s.current_point = pt;

        let target1 = (s.curve.points[pt].speed1 as f32) * 100.0;
        let target2 = (s.curve.points[pt].speed2 as f32) * 100.0;
        s.fan1_rpm += (target1 - s.fan1_rpm) * 0.45;
        s.fan2_rpm += (target2 - s.fan2_rpm) * 0.45;
        if s.fan1_rpm < 80.0 && target1 == 0.0 {
            s.fan1_rpm = 0.0;
        }
        if s.fan2_rpm < 80.0 && target2 == 0.0 {
            s.fan2_rpm = 0.0;
        }
    }
}

impl EcBackend for MockEcBackend {
    fn status(&self) -> BackendStatus {
        BackendStatus {
            mode: BackendMode::Mock,
            chip_id: Some(regs::EXPECTED_CHIP_ID),
            chip_ver: Some(0x10),
            pawnio_version: Some(0x0002_0000),
            writable: true,
            message: "Режим симуляции (--mock): физическая модель IT8227E".to_string(),
        }
    }

    fn read_telemetry(&self) -> Result<EcTelemetry, String> {
        self.step();
        let s = self.state.lock().unwrap();
        let pt = s.current_point.min(s.curve.points.len().saturating_sub(1));
        Ok(EcTelemetry {
            cpu_temp: s.cpu_temp.round().clamp(20.0, 100.0) as u8,
            gpu_temp: s.gpu_temp.round().clamp(20.0, 95.0) as u8,
            ic_temp: s.ic_temp.round().clamp(20.0, 85.0) as u8,
            fan1_rpm: s.fan1_rpm.round() as u16,
            fan2_rpm: s.fan2_rpm.round() as u16,
            fan1_target_rpm: (s.curve.points[pt].speed1 as u16) * 100,
            fan2_target_rpm: (s.curve.points[pt].speed2 as u16) * 100,
            current_point: pt as u8,
            points_size: s.curve.size as u8,
            power_mode: PowerMode::Custom,
            lock_fan_controller: false,
            minifancurve_on_cool: s.curve.minifancurve_on_cool,
        })
    }

    fn read_fancurve(&self) -> Result<FanCurve, String> {
        Ok(self.state.lock().unwrap().curve.clone())
    }

    fn write_fancurve(&self, curve: &FanCurve) -> Result<(), String> {
        let mut c = curve.clone();
        validate_and_clamp_safety(&mut c);
        let mut s = self.state.lock().unwrap();
        s.curve = c;
        s.current_point = 0;
        Ok(())
    }

    fn reset_hysteresis(&self) -> Result<(), String> {
        let mut s = self.state.lock().unwrap();
        s.current_point = 0;
        Ok(())
    }

    fn trigger_mock_load(&self, cpu_load: f32, gpu_load: f32) {
        let mut s = self.state.lock().unwrap();
        s.synth_cpu_load = cpu_load.clamp(0.0, 100.0);
        s.synth_gpu_load = gpu_load.clamp(0.0, 100.0);
        s.load_ticks_left = if cpu_load > 15.0 || gpu_load > 15.0 {
            14
        } else {
            0
        };
    }

    fn mock_loads(&self) -> Option<(f32, f32)> {
        let s = self.state.lock().unwrap();
        Some((s.synth_cpu_load, s.synth_gpu_load))
    }
}
