use serde::{Deserialize, Serialize};
use std::fmt;

/// Verification & register offsets for Lenovo Legion 5 15IMH05 (model_efcn / ec_register_offsets_v0)
/// Source: LenovoLegionLinux (legion-laptop.c)
pub mod regs {
    pub const ECHIPID1: u16 = 0x2000;
    pub const ECHIPID2: u16 = 0x2001;
    pub const ECHIPVER: u16 = 0x2002;
    pub const EXPECTED_CHIP_ID: u16 = 0x8227; // ITE IT8227E

    pub const EXT_FAN_CUR_POINT: u16 = 0xC534;
    pub const EXT_FAN_POINTS_SIZE: u16 = 0xC535;
    pub const EXT_MINIFANCURVE_ON_COOL: u16 = 0xC536;

    pub const EXT_CPU_TEMP_INPUT: u16 = 0xC538;
    pub const EXT_GPU_TEMP_INPUT: u16 = 0xC539;
    pub const EXT_IC_TEMP_INPUT: u16 = 0xC5E8;

    pub const EXT_FAN1_BASE: u16 = 0xC540;
    pub const EXT_FAN2_BASE: u16 = 0xC550;
    pub const EXT_FAN_ACC_BASE: u16 = 0xC560;
    pub const EXT_FAN_DEC_BASE: u16 = 0xC570;

    pub const EXT_CPU_TEMP: u16 = 0xC580;
    pub const EXT_CPU_TEMP_HYST: u16 = 0xC590;
    pub const EXT_GPU_TEMP: u16 = 0xC5A0;
    pub const EXT_GPU_TEMP_HYST: u16 = 0xC5B0;
    pub const EXT_VRM_TEMP: u16 = 0xC5C0;
    pub const EXT_VRM_TEMP_HYST: u16 = 0xC5D0;

    pub const EXT_FAN1_RPM_LSB: u16 = 0xC5E0;
    pub const EXT_FAN1_RPM_MSB: u16 = 0xC5E1;
    pub const EXT_FAN2_RPM_LSB: u16 = 0xC5E2;
    pub const EXT_FAN2_RPM_MSB: u16 = 0xC5E3;

    pub const EXT_POWERMODE: u16 = 0xC420;
    pub const EXT_LOCKFANCONTROLLER: u16 = 0xC4AB;
    pub const EXT_FAN1_TARGET_RPM: u16 = 0xC600;
    pub const EXT_FAN2_TARGET_RPM: u16 = 0xC601;

    pub const EC_UPDATE_CNT1: u16 = 0xC5FE;
    pub const EC_UPDATE_CNT2: u16 = 0xC5FF;
    pub const EC_INTERNAL_CPU_LVL: u16 = 0xC634;
    pub const EC_INTERNAL_GPU_LVL: u16 = 0xC635;
    pub const EC_INTERNAL_IC_LVL: u16 = 0xC636;

    pub const MINIFANCURVE_ON: u8 = 0x04;
    pub const MINIFANCURVE_OFF: u8 = 0x0A;
}

pub const MAX_FAN_CURVE_POINTS: usize = 10;
/// EFCN56WW EC sentinel meaning "sensor ignored / no upper limit at this step"
pub const TEMP_DISABLED: u8 = 127;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct FanCurvePoint {
    /// Speed in 100 RPM units (e.g. 17 = 1700 RPM, 0 = 0 RPM)
    pub speed1: u8,
    pub speed2: u8,
    /// Acceleration time (EC units, 1..=20)
    pub accel: u8,
    /// Deceleration time (EC units, 1..=20; lower = faster drop)
    pub decel: u8,
    pub cpu_max: u8,
    pub cpu_min: u8,
    pub gpu_max: u8,
    pub gpu_min: u8,
    pub ic_max: u8,
    pub ic_min: u8,
}

impl Default for FanCurvePoint {
    fn default() -> Self {
        Self {
            speed1: 0,
            speed2: 0,
            accel: 2,
            decel: 2,
            cpu_max: 0,
            cpu_min: 0,
            gpu_max: 0,
            gpu_min: 0,
            ic_max: 0,
            ic_min: 0,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FanCurve {
    pub size: usize,
    pub minifancurve_on_cool: bool,
    pub points: Vec<FanCurvePoint>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum PowerMode {
    Balanced,
    Quiet,
    Performance,
    Custom,
    Unknown(u8),
}

impl PowerMode {
    pub fn label(self, lang: crate::config::Language) -> String {
        match (self, lang) {
            (PowerMode::Balanced, crate::config::Language::En) => "Balanced".to_string(),
            (PowerMode::Quiet, crate::config::Language::En) => "Quiet".to_string(),
            (PowerMode::Performance, crate::config::Language::En) => "Performance".to_string(),
            (PowerMode::Custom, crate::config::Language::En) => "Custom".to_string(),
            (PowerMode::Unknown(v), crate::config::Language::En) => format!("Unknown (0x{v:02X})"),
            (PowerMode::Balanced, crate::config::Language::Ru) => "Баланс".to_string(),
            (PowerMode::Quiet, crate::config::Language::Ru) => "Тихий".to_string(),
            (PowerMode::Performance, crate::config::Language::Ru) => "Производительный".to_string(),
            (PowerMode::Custom, crate::config::Language::Ru) => "Кастом".to_string(),
            (PowerMode::Unknown(v), crate::config::Language::Ru) => format!("Неизвестно (0x{v:02X})"),
        }
    }
}

impl fmt::Display for PowerMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PowerMode::Balanced => write!(f, "Баланс"),
            PowerMode::Quiet => write!(f, "Тихий"),
            PowerMode::Performance => write!(f, "Производительный"),
            PowerMode::Custom => write!(f, "Кастом"),
            PowerMode::Unknown(v) => write!(f, "Неизвестно (0x{v:02X})"),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EcTelemetry {
    pub cpu_temp: u8,
    pub gpu_temp: u8,
    pub ic_temp: u8,
    pub fan1_rpm: u16,
    pub fan2_rpm: u16,
    pub fan1_target_rpm: u16,
    pub fan2_target_rpm: u16,
    pub current_point: u8,
    pub points_size: u8,
    pub power_mode: PowerMode,
    pub lock_fan_controller: bool,
    pub minifancurve_on_cool: bool,
}

fn clamp_hyst(max_v: u8, min_v: u8) -> u8 {
    if max_v == TEMP_DISABLED {
        if min_v == TEMP_DISABLED {
            TEMP_DISABLED
        } else {
            min_v.min(95)
        }
    } else if min_v == TEMP_DISABLED {
        max_v.saturating_sub(4)
    } else {
        min_v.min(max_v.saturating_sub(2))
    }
}

/// Validates and enforces immutable hardware safety invariants on a fan curve
/// while preserving EFCN56WW `127` (`TEMP_DISABLED`) sentinel semantics.
pub fn validate_and_clamp_safety(curve: &mut FanCurve) {
    if curve.points.is_empty() {
        curve.points.push(FanCurvePoint {
            speed1: 0,
            speed2: 0,
            accel: 3,
            decel: 1,
            cpu_max: 58,
            cpu_min: 0,
            gpu_max: 56,
            gpu_min: 0,
            ic_max: 53,
            ic_min: 0,
        });
        curve.points.push(FanCurvePoint {
            speed1: 42,
            speed2: 42,
            accel: 1,
            decel: 2,
            cpu_max: TEMP_DISABLED,
            cpu_min: 82,
            gpu_max: TEMP_DISABLED,
            gpu_min: 74,
            ic_max: TEMP_DISABLED,
            ic_min: TEMP_DISABLED,
        });
    }

    if curve.points.len() > MAX_FAN_CURVE_POINTS {
        curve.points.truncate(MAX_FAN_CURVE_POINTS);
    }
    if curve.points.len() < 2 {
        let mut last = curve.points[0];
        last.speed1 = last.speed1.max(38);
        last.speed2 = last.speed2.max(38);
        last.cpu_max = TEMP_DISABLED;
        last.cpu_min = 82;
        last.gpu_max = TEMP_DISABLED;
        last.gpu_min = 74;
        last.ic_max = TEMP_DISABLED;
        last.ic_min = TEMP_DISABLED;
        curve.points.push(last);
    }
    curve.size = curve.points.len();
    let len = curve.points.len();

    // Clamp per-point hardware ranges (respecting TEMP_DISABLED = 127)
    for (idx, p) in curve.points.iter_mut().enumerate() {
        p.speed1 = p.speed1.min(50);
        p.speed2 = p.speed2.min(50);
        p.accel = p.accel.clamp(1, 20);
        p.decel = p.decel.clamp(1, 20);

        let is_last = idx + 1 == len;
        if p.cpu_max != TEMP_DISABLED || !is_last {
            p.cpu_max = p.cpu_max.clamp(35, 95);
        }
        if p.gpu_max != TEMP_DISABLED || !is_last {
            p.gpu_max = p.gpu_max.clamp(35, 86);
        }
        if p.ic_max != TEMP_DISABLED {
            p.ic_max = p.ic_max.clamp(30, 78);
        }

        p.cpu_min = clamp_hyst(p.cpu_max, p.cpu_min);
        p.gpu_min = clamp_hyst(p.gpu_max, p.gpu_min);
        p.ic_min = clamp_hyst(p.ic_max, p.ic_min);
    }

    // Ensure monotonic ascending speeds and non-127 thresholds
    for i in 1..len {
        let prev = curve.points[i - 1];
        let cur = &mut curve.points[i];
        cur.speed1 = cur.speed1.max(prev.speed1);
        cur.speed2 = cur.speed2.max(prev.speed2);

        if cur.cpu_max != TEMP_DISABLED && prev.cpu_max != TEMP_DISABLED {
            cur.cpu_max = cur.cpu_max.max(prev.cpu_max.saturating_add(1)).min(95);
        }
        if cur.gpu_max != TEMP_DISABLED && prev.gpu_max != TEMP_DISABLED {
            cur.gpu_max = cur.gpu_max.max(prev.gpu_max.saturating_add(1)).min(86);
        }
        if cur.ic_max != TEMP_DISABLED && prev.ic_max != TEMP_DISABLED {
            cur.ic_max = cur.ic_max.max(prev.ic_max.saturating_add(1)).min(78);
        }

        cur.cpu_min = clamp_hyst(cur.cpu_max, cur.cpu_min);
        cur.gpu_min = clamp_hyst(cur.gpu_max, cur.gpu_min);
        cur.ic_min = clamp_hyst(cur.ic_max, cur.ic_min);
    }

    // Immutable hardware safety floor on the top two points
    if len >= 2 {
        let pre_last = &mut curve.points[len - 2];
        if pre_last.cpu_max != TEMP_DISABLED {
            pre_last.cpu_max = pre_last.cpu_max.min(85);
        }
        if pre_last.gpu_max != TEMP_DISABLED {
            pre_last.gpu_max = pre_last.gpu_max.min(77);
        }
        if pre_last.ic_max != TEMP_DISABLED {
            pre_last.ic_max = pre_last.ic_max.min(72);
        }
        pre_last.cpu_min = clamp_hyst(pre_last.cpu_max, pre_last.cpu_min);
        pre_last.gpu_min = clamp_hyst(pre_last.gpu_max, pre_last.gpu_min);
        pre_last.ic_min = clamp_hyst(pre_last.ic_max, pre_last.ic_min);
        pre_last.speed1 = pre_last.speed1.max(34);
        pre_last.speed2 = pre_last.speed2.max(34);
    }

    if let Some(last) = curve.points.last_mut() {
        last.cpu_max = TEMP_DISABLED;
        last.gpu_max = TEMP_DISABLED;
        last.ic_max = TEMP_DISABLED;
        last.cpu_min = last.cpu_min.min(82);
        last.gpu_min = last.gpu_min.min(74);
        if last.ic_min != TEMP_DISABLED {
            last.ic_min = last.ic_min.min(70);
        }
        last.speed1 = last.speed1.max(38);
        last.speed2 = last.speed2.max(38);
    }
}

pub fn decode_power_mode(raw: u8) -> PowerMode {
    match raw {
        0 => PowerMode::Balanced,
        1 => PowerMode::Performance,
        2 => PowerMode::Quiet,
        3 => PowerMode::Custom,
        v => PowerMode::Unknown(v),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn safety_clamp_fixes_zero_high_temp_curve() {
        let mut curve = FanCurve {
            size: 3,
            minifancurve_on_cool: true,
            points: vec![
                FanCurvePoint {
                    speed1: 0,
                    speed2: 0,
                    accel: 2,
                    decel: 1,
                    cpu_max: 58,
                    cpu_min: 0,
                    gpu_max: 56,
                    gpu_min: 0,
                    ic_max: 53,
                    ic_min: 0,
                },
                FanCurvePoint {
                    speed1: 0,
                    speed2: 0,
                    accel: 2,
                    decel: 1,
                    cpu_max: 99,
                    cpu_min: 99,
                    gpu_max: 95,
                    gpu_min: 95,
                    ic_max: 90,
                    ic_min: 90,
                },
                FanCurvePoint {
                    speed1: 10,
                    speed2: 10,
                    accel: 2,
                    decel: 1,
                    cpu_max: 127,
                    cpu_min: 105,
                    gpu_max: 127,
                    gpu_min: 100,
                    ic_max: 127,
                    ic_min: 127,
                },
            ],
        };

        validate_and_clamp_safety(&mut curve);

        assert_eq!(curve.size, 3);
        let p1 = &curve.points[1];
        let p2 = &curve.points[2];
        assert!(p1.speed1 >= 34 && p1.speed2 >= 34);
        assert!(p1.cpu_max <= 85 && p1.gpu_max <= 77 && p1.ic_max <= 72);
        assert!(p2.speed1 >= 38 && p2.speed2 >= 38);
        assert_eq!(p2.cpu_max, TEMP_DISABLED);
        assert_eq!(p2.gpu_max, TEMP_DISABLED);
        assert_eq!(p2.ic_max, TEMP_DISABLED);
        assert!(p2.cpu_min <= 82);
        assert!(p2.gpu_min <= 74);
        assert_eq!(p2.ic_min, TEMP_DISABLED);
    }
}
