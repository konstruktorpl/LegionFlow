use crate::ec::legion_efcn::{validate_and_clamp_safety, FanCurve, FanCurvePoint, TEMP_DISABLED};
use crate::power::turbo::BoostMode;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum Language {
    #[default]
    En,
    Ru,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ProfileId {
    SmartSilent,
    BalancedFast,
    GamingCool,
    Stock,
    Custom,
}

impl ProfileId {
    pub fn label(self, lang: Language) -> &'static str {
        match (self, lang) {
            (ProfileId::SmartSilent, Language::En) => "Silent 0 RPM",
            (ProfileId::BalancedFast, Language::En) => "Balanced",
            (ProfileId::GamingCool, Language::En) => "Gaming",
            (ProfileId::Stock, Language::En) => "Stock EC",
            (ProfileId::Custom, Language::En) => "Custom",
            (ProfileId::SmartSilent, Language::Ru) => "Тихий 0 RPM",
            (ProfileId::BalancedFast, Language::Ru) => "Баланс",
            (ProfileId::GamingCool, Language::Ru) => "Игры",
            (ProfileId::Stock, Language::Ru) => "Заводская EC",
            (ProfileId::Custom, Language::Ru) => "Своя кривая",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SmartSettings {
    pub smart_cooldown_enabled: bool,
    pub cooldown_idle_secs: u32,
    pub idle_turbo_suppress_enabled: bool,
    pub idle_turbo_mode: BoostMode,
    pub restore_stock_on_exit: bool,
    pub nvml_smart_poll: bool,
}

impl Default for SmartSettings {
    fn default() -> Self {
        Self {
            smart_cooldown_enabled: true,
            cooldown_idle_secs: 6,
            idle_turbo_suppress_enabled: true,
            idle_turbo_mode: BoostMode::Disabled,
            restore_stock_on_exit: true,
            nvml_smart_poll: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppConfig {
    #[serde(default)]
    pub language: Language,
    pub active_profile: ProfileId,
    pub custom_curve: FanCurve,
    pub smart: SmartSettings,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            language: Language::En,
            active_profile: ProfileId::SmartSilent,
            custom_curve: preset_smart_silent(),
            smart: SmartSettings::default(),
        }
    }
}

pub fn app_data_dir() -> PathBuf {
    let base = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    let dir = base.join("LegionFlow");
    let _ = fs::create_dir_all(&dir);
    dir
}

pub fn config_path() -> PathBuf {
    app_data_dir().join("config.json")
}

pub fn stock_backup_path() -> PathBuf {
    app_data_dir().join("stock_curve_backup.json")
}

pub fn load_config() -> AppConfig {
    let path = config_path();
    if let Ok(text) = fs::read_to_string(&path) {
        if let Ok(mut cfg) = serde_json::from_str::<AppConfig>(&text) {
            validate_and_clamp_safety(&mut cfg.custom_curve);
            return cfg;
        }
    }
    AppConfig::default()
}

pub fn save_config(cfg: &AppConfig) -> Result<(), String> {
    let json = serde_json::to_string_pretty(cfg).map_err(|e| e.to_string())?;
    fs::write(config_path(), json).map_err(|e| format!("Ошибка записи config.json: {e}"))
}

pub fn load_stock_backup() -> Option<FanCurve> {
    let text = fs::read_to_string(stock_backup_path()).ok()?;
    serde_json::from_str::<FanCurve>(&text).ok()
}

pub fn save_stock_backup_if_missing(curve: &FanCurve) {
    let path = stock_backup_path();
    if path.exists() {
        return;
    }
    if let Ok(json) = serde_json::to_string_pretty(curve) {
        let _ = fs::write(path, json);
    }
}

fn pt(
    rpm_hundreds: u8,
    accel: u8,
    decel: u8,
    cpu_max: u8,
    cpu_min: u8,
    gpu_max: u8,
    gpu_min: u8,
    ic_max: u8,
    ic_min: u8,
) -> FanCurvePoint {
    FanCurvePoint {
        speed1: rpm_hundreds,
        speed2: rpm_hundreds,
        accel,
        decel,
        cpu_max,
        cpu_min,
        gpu_max,
        gpu_min,
        ic_max,
        ic_min,
    }
}

/// «Тихий 0 RPM»: бесшумный простой до 58°C CPU / 56°C GPU / 53°C IC и быстрый спад после нагрузки.
pub fn preset_smart_silent() -> FanCurve {
    let mut c = FanCurve {
        size: 9,
        minifancurve_on_cool: true,
        points: vec![
            pt(0, 4, 1, 58, 0, 56, 0, 53, 0),
            pt(17, 3, 1, 64, 53, 60, 52, 58, 49),
            pt(20, 3, 1, 69, 59, 64, 56, TEMP_DISABLED, 54),
            pt(22, 2, 1, 73, 64, 67, 60, TEMP_DISABLED, TEMP_DISABLED),
            pt(25, 2, 1, 77, 69, 70, 63, TEMP_DISABLED, TEMP_DISABLED),
            pt(29, 2, 2, 80, 73, 73, 66, TEMP_DISABLED, TEMP_DISABLED),
            pt(33, 1, 2, 83, 76, 75, 69, TEMP_DISABLED, TEMP_DISABLED),
            pt(37, 1, 2, 85, 79, 77, 71, TEMP_DISABLED, TEMP_DISABLED),
            pt(42, 1, 2, TEMP_DISABLED, 82, TEMP_DISABLED, 74, TEMP_DISABLED, TEMP_DISABLED),
        ],
    };
    validate_and_clamp_safety(&mut c);
    c
}

/// «Баланс + быстрый спад»: 0 RPM до 53°C, сбалансированное охлаждение при работе, мгновенный сброс в простое.
pub fn preset_balanced_fast() -> FanCurve {
    let mut c = FanCurve {
        size: 9,
        minifancurve_on_cool: true,
        points: vec![
            pt(0, 3, 1, 53, 0, 53, 0, 50, 0),
            pt(17, 2, 1, 59, 49, 57, 49, 55, 46),
            pt(20, 2, 1, 64, 55, 61, 53, TEMP_DISABLED, 51),
            pt(23, 2, 1, 69, 60, 65, 57, TEMP_DISABLED, TEMP_DISABLED),
            pt(26, 2, 1, 74, 65, 68, 61, TEMP_DISABLED, TEMP_DISABLED),
            pt(30, 1, 2, 78, 70, 71, 64, TEMP_DISABLED, TEMP_DISABLED),
            pt(34, 1, 2, 82, 74, 74, 67, TEMP_DISABLED, TEMP_DISABLED),
            pt(38, 1, 2, 85, 78, 77, 70, TEMP_DISABLED, TEMP_DISABLED),
            pt(43, 1, 2, TEMP_DISABLED, 82, TEMP_DISABLED, 74, TEMP_DISABLED, TEMP_DISABLED),
        ],
    };
    validate_and_clamp_safety(&mut c);
    c
}

/// «Игры / Макс. охлаждение»: раннее включение под нагрузку и усиленный обдув, но быстрый сброс после выхода из игры.
pub fn preset_gaming_cool() -> FanCurve {
    let mut c = FanCurve {
        size: 9,
        minifancurve_on_cool: false,
        points: vec![
            pt(0, 2, 1, 48, 0, 48, 0, 46, 0),
            pt(18, 2, 1, 54, 44, 52, 44, 51, 42),
            pt(22, 2, 1, 60, 50, 57, 48, TEMP_DISABLED, 47),
            pt(26, 1, 1, 65, 56, 61, 53, TEMP_DISABLED, TEMP_DISABLED),
            pt(31, 1, 1, 70, 61, 65, 57, TEMP_DISABLED, TEMP_DISABLED),
            pt(35, 1, 2, 75, 66, 69, 61, TEMP_DISABLED, TEMP_DISABLED),
            pt(39, 1, 2, 80, 71, 73, 65, TEMP_DISABLED, TEMP_DISABLED),
            pt(43, 1, 2, 84, 76, 76, 69, TEMP_DISABLED, TEMP_DISABLED),
            pt(45, 1, 2, TEMP_DISABLED, 80, TEMP_DISABLED, 73, TEMP_DISABLED, TEMP_DISABLED),
        ],
    };
    validate_and_clamp_safety(&mut c);
    c
}

pub fn resolve_curve_for_profile(profile: ProfileId, custom: &FanCurve) -> FanCurve {
    if profile == ProfileId::Stock {
        if let Some(stock) = load_stock_backup() {
            return stock;
        }
    }
    let mut c = match profile {
        ProfileId::SmartSilent => preset_smart_silent(),
        ProfileId::BalancedFast => preset_balanced_fast(),
        ProfileId::GamingCool => preset_gaming_cool(),
        ProfileId::Stock => preset_balanced_fast(),
        ProfileId::Custom => custom.clone(),
    };
    validate_and_clamp_safety(&mut c);
    c
}
