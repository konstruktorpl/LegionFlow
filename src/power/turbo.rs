use crate::config::Language;
use serde::{Deserialize, Serialize};
use windows::Win32::Foundation::{ERROR_SUCCESS, HLOCAL, LocalFree};
use windows::Win32::System::Power::{
    PowerGetActiveScheme, PowerReadACValueIndex, PowerSetActiveScheme, PowerWriteACValueIndex,
    PowerWriteDCValueIndex,
};
use windows::core::GUID;

// GUID_PROCESSOR_SETTINGS_SUBGROUP: 54533251-82be-4824-96c1-47b60b740d00
const SUB_PROCESSOR: GUID = GUID::from_u128(0x54533251_82be_4824_96c1_47b60b740d00);
// PERFBOOSTMODE: be337238-0d82-4146-a960-4f3749d470c7
const PERFBOOSTMODE: GUID = GUID::from_u128(0xbe337238_0d82_4146_a960_4f3749d470c7);

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum BoostMode {
    Disabled = 0,
    Enabled = 1,
    Aggressive = 2,
    EfficientEnabled = 3,
    EfficientAggressive = 4,
}

impl BoostMode {
    pub fn from_u32(v: u32) -> Self {
        match v {
            0 => BoostMode::Disabled,
            1 => BoostMode::Enabled,
            2 => BoostMode::Aggressive,
            3 => BoostMode::EfficientEnabled,
            4 => BoostMode::EfficientAggressive,
            _ => BoostMode::Aggressive,
        }
    }

    pub fn label(self, lang: Language) -> &'static str {
        match (self, lang) {
            (BoostMode::Disabled, Language::En) => "Off",
            (BoostMode::Enabled, Language::En) => "Enabled",
            (BoostMode::Aggressive, Language::En) => "Aggressive",
            (BoostMode::EfficientEnabled, Language::En) => "Efficient",
            (BoostMode::EfficientAggressive, Language::En) => "Efficient aggressive",
            (BoostMode::Disabled, Language::Ru) => "Отключён",
            (BoostMode::Enabled, Language::Ru) => "Включён",
            (BoostMode::Aggressive, Language::Ru) => "Агрессивный",
            (BoostMode::EfficientEnabled, Language::Ru) => "Эффективный",
            (BoostMode::EfficientAggressive, Language::Ru) => "Эфф. агрессивный",
        }
    }
}

pub struct TurboController {
    original_scheme: Option<GUID>,
    original_ac_mode: Option<u32>,
    current_mode: BoostMode,
    available: bool,
}

impl TurboController {
    pub fn new() -> Self {
        let mut ctrl = Self {
            original_scheme: None,
            original_ac_mode: None,
            current_mode: BoostMode::Aggressive,
            available: false,
        };
        if let Some((scheme, val)) = read_active_boost() {
            ctrl.original_scheme = Some(scheme);
            ctrl.original_ac_mode = Some(val);
            ctrl.current_mode = BoostMode::from_u32(val);
            ctrl.available = true;
        }
        ctrl
    }

    pub fn current_mode(&self) -> BoostMode {
        self.current_mode
    }

    pub fn is_available(&self) -> bool {
        self.available
    }

    pub fn set_mode(&mut self, mode: BoostMode) -> Result<(), String> {
        if !self.available || self.current_mode == mode {
            self.current_mode = mode;
            return Ok(());
        }
        let mut scheme_ptr: *mut GUID = std::ptr::null_mut();
        let rc = unsafe { PowerGetActiveScheme(None, &mut scheme_ptr) };
        if rc != ERROR_SUCCESS || scheme_ptr.is_null() {
            return Err(format!("PowerGetActiveScheme failed: {rc:?}"));
        }
        let scheme = unsafe { *scheme_ptr };
        unsafe {
            let _ = LocalFree(HLOCAL(scheme_ptr.cast()));
        }

        let val = mode as u32;
        let rc_ac = unsafe {
            PowerWriteACValueIndex(
                None,
                &scheme,
                Some(&SUB_PROCESSOR),
                Some(&PERFBOOSTMODE),
                val,
            )
        };
        let rc_dc = unsafe {
            PowerWriteDCValueIndex(
                None,
                &scheme,
                Some(&SUB_PROCESSOR),
                Some(&PERFBOOSTMODE),
                val,
            )
        };
        if rc_ac != ERROR_SUCCESS && rc_dc != ERROR_SUCCESS.0 {
            return Err(format!(
                "PowerWriteValueIndex failed (AC={rc_ac:?}, DC={rc_dc})"
            ));
        }
        let rc_apply = unsafe { PowerSetActiveScheme(None, Some(&scheme)) };
        if rc_apply != ERROR_SUCCESS {
            return Err(format!("PowerSetActiveScheme failed: {rc_apply:?}"));
        }
        self.current_mode = mode;
        Ok(())
    }

    pub fn restore_original(&mut self) {
        if !self.available {
            return;
        }
        if let (Some(scheme), Some(orig)) = (self.original_scheme, self.original_ac_mode) {
            unsafe {
                let _ = PowerWriteACValueIndex(
                    None,
                    &scheme,
                    Some(&SUB_PROCESSOR),
                    Some(&PERFBOOSTMODE),
                    orig,
                );
                let _ = PowerWriteDCValueIndex(
                    None,
                    &scheme,
                    Some(&SUB_PROCESSOR),
                    Some(&PERFBOOSTMODE),
                    orig,
                );
                let _ = PowerSetActiveScheme(None, Some(&scheme));
            }
            self.current_mode = BoostMode::from_u32(orig);
        }
    }
}

impl Drop for TurboController {
    fn drop(&mut self) {
        self.restore_original();
    }
}

fn read_active_boost() -> Option<(GUID, u32)> {
    let mut scheme_ptr: *mut GUID = std::ptr::null_mut();
    let rc = unsafe { PowerGetActiveScheme(None, &mut scheme_ptr) };
    if rc != ERROR_SUCCESS || scheme_ptr.is_null() {
        return None;
    }
    let scheme = unsafe { *scheme_ptr };
    unsafe {
        let _ = LocalFree(HLOCAL(scheme_ptr.cast()));
    }

    let mut val: u32 = 2;
    let rc2 = unsafe {
        PowerReadACValueIndex(
            None,
            Some(&scheme),
            Some(&SUB_PROCESSOR),
            Some(&PERFBOOSTMODE),
            &mut val,
        )
    };
    if rc2 == ERROR_SUCCESS {
        Some((scheme, val))
    } else {
        Some((scheme, 2))
    }
}
