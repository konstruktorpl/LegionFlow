use crate::autostart;
use crate::config::{
    load_config, load_stock_backup, resolve_curve_for_profile, save_config,
    save_stock_backup_if_missing, AppConfig, Language, ProfileId, SmartSettings,
};
use crate::ec::legion_efcn::{validate_and_clamp_safety, EcTelemetry, FanCurve};
use crate::ec::{BackendMode, BackendStatus, EcBackend};
use crate::monitor::{diagnose_noise, SystemMonitor, SystemSnapshot};
use crate::power::turbo::{BoostMode, TurboController};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

const HISTORY_CAP: usize = 300; // 5 minutes at 1 Hz

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum SmartState {
    IdleSilent,
    LightWork,
    ActiveLoad,
    SmartCooldown,
    SafetyOverride,
}

impl SmartState {
    pub fn label(self, lang: Language) -> &'static str {
        match (self, lang) {
            (SmartState::IdleSilent, Language::En) => "Idle",
            (SmartState::LightWork, Language::En) => "Light load",
            (SmartState::ActiveLoad, Language::En) => "Active load",
            (SmartState::SmartCooldown, Language::En) => "Cooldown",
            (SmartState::SafetyOverride, Language::En) => "Thermal guard",
            (SmartState::IdleSilent, Language::Ru) => "Простой",
            (SmartState::LightWork, Language::Ru) => "Лёгкая нагрузка",
            (SmartState::ActiveLoad, Language::Ru) => "Нагрузка",
            (SmartState::SmartCooldown, Language::Ru) => "Охлаждение",
            (SmartState::SafetyOverride, Language::Ru) => "Защита",
        }
    }

    pub fn code(self) -> &'static str {
        match self {
            SmartState::IdleSilent => "IdleSilent",
            SmartState::LightWork => "LightWork",
            SmartState::ActiveLoad => "ActiveLoad",
            SmartState::SmartCooldown => "SmartCooldown",
            SmartState::SafetyOverride => "SafetyOverride",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HistoryPoint {
    pub ts: u64,
    pub cpu_temp: u8,
    pub gpu_temp: u8,
    pub ic_temp: u8,
    pub fan1_rpm: u16,
    pub fan2_rpm: u16,
    pub cpu_usage: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppSnapshot {
    pub language: Language,
    pub backend: BackendStatus,
    pub telemetry: EcTelemetry,
    pub power_mode_label: String,
    pub system: SystemSnapshot,
    pub verdict: crate::monitor::NoiseVerdict,
    pub smart_state: SmartState,
    pub smart_state_label: String,
    pub cpu_ema: f32,
    pub cpu_dt: f32,
    pub active_profile: ProfileId,
    pub active_profile_label: String,
    pub curve: FanCurve,
    pub stock_curve_available: bool,
    pub turbo_available: bool,
    pub turbo_mode: BoostMode,
    pub turbo_label: String,
    pub smart: SmartSettings,
    pub autostart_enabled: bool,
    pub cooldown_pulses: u32,
    pub last_error: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct BrainActions {
    pub state: SmartState,
    pub reset_hysteresis: bool,
    pub target_boost: Option<BoostMode>,
    pub cpu_dt: f32,
}

/// Pure, deterministic thermal state machine (unit-tested independently of Windows/EC hardware).
pub struct SmartBrain {
    state: SmartState,
    ema_cpu: f32,
    ema_initialized: bool,
    ema_ring: VecDeque<f32>,
    active_load_secs: u32,
    had_heavy_load: bool,
    idle_after_load_secs: u32,
    sustained_idle_secs: u32,
    secs_since_cooldown_pulse: u32,
    pub cooldown_pulses: u32,
}

impl SmartBrain {
    pub fn new() -> Self {
        Self {
            state: SmartState::IdleSilent,
            ema_cpu: 45.0,
            ema_initialized: false,
            ema_ring: VecDeque::with_capacity(6),
            active_load_secs: 0,
            had_heavy_load: false,
            idle_after_load_secs: 0,
            sustained_idle_secs: 0,
            secs_since_cooldown_pulse: 99,
            cooldown_pulses: 0,
        }
    }

    pub fn ema_cpu(&self) -> f32 {
        self.ema_cpu
    }

    pub fn step(
        &mut self,
        cpu_temp: u8,
        gpu_temp: u8,
        ic_temp: u8,
        fan1_rpm: u16,
        fan2_rpm: u16,
        cpu_load: f32,
        gpu_load: f32,
        settings: &SmartSettings,
    ) -> BrainActions {
        let t_cpu = cpu_temp as f32;
        if !self.ema_initialized {
            self.ema_cpu = t_cpu;
            self.ema_initialized = true;
        } else {
            self.ema_cpu = self.ema_cpu * 0.65 + t_cpu * 0.35;
        }

        self.ema_ring.push_back(self.ema_cpu);
        if self.ema_ring.len() > 6 {
            self.ema_ring.pop_front();
        }
        let cpu_dt = if self.ema_ring.len() >= 2 {
            let first = *self.ema_ring.front().unwrap();
            let last = *self.ema_ring.back().unwrap();
            (last - first) / ((self.ema_ring.len() - 1) as f32)
        } else {
            0.0
        };

        self.secs_since_cooldown_pulse = self.secs_since_cooldown_pulse.saturating_add(1);

        // 1. Hardware safety override
        if cpu_temp >= 88 || gpu_temp >= 80 || ic_temp >= 74 {
            self.state = SmartState::SafetyOverride;
            self.had_heavy_load = true;
            self.idle_after_load_secs = 0;
            self.sustained_idle_secs = 0;
            return BrainActions {
                state: self.state,
                reset_hysteresis: false,
                target_boost: Some(BoostMode::Aggressive),
                cpu_dt,
            };
        }

        // 2. Load tracking
        let heavy_now = cpu_load >= 35.0 || gpu_load >= 25.0;
        let idle_now = cpu_load <= 14.0 && gpu_load <= 12.0;
        let light_now = cpu_load < 20.0 && gpu_load < 10.0;

        if heavy_now {
            self.active_load_secs = self.active_load_secs.saturating_add(1);
            if self.active_load_secs >= 4 {
                self.had_heavy_load = true;
            }
            self.idle_after_load_secs = 0;
            self.sustained_idle_secs = 0;
        } else {
            self.active_load_secs = 0;
            if idle_now && self.had_heavy_load {
                self.idle_after_load_secs = self.idle_after_load_secs.saturating_add(1);
            } else if !idle_now {
                self.idle_after_load_secs = 0;
            }

            if light_now {
                self.sustained_idle_secs = self.sustained_idle_secs.saturating_add(1);
            } else {
                self.sustained_idle_secs = 0;
            }
        }

        let fans_spinning = fan1_rpm > 0 || fan2_rpm > 0;
        let mut reset_hysteresis = false;

        // 3. State classification & Smart Cooldown trigger
        if heavy_now {
            self.state = SmartState::ActiveLoad;
        } else if settings.smart_cooldown_enabled
            && self.had_heavy_load
            && idle_now
            && self.idle_after_load_secs >= settings.cooldown_idle_secs.max(2)
            && cpu_dt <= 0.15
        {
            if fans_spinning {
                self.state = SmartState::SmartCooldown;
                if self.secs_since_cooldown_pulse >= 12 {
                    reset_hysteresis = true;
                    self.secs_since_cooldown_pulse = 0;
                    self.cooldown_pulses = self.cooldown_pulses.saturating_add(1);
                }
            } else {
                self.had_heavy_load = false;
                self.idle_after_load_secs = 0;
                self.state = SmartState::IdleSilent;
            }
        } else if !fans_spinning && idle_now {
            self.had_heavy_load = false;
            self.state = SmartState::IdleSilent;
        } else {
            self.state = SmartState::LightWork;
        }

        // 4. Idle Turbo Boost Suppression
        let target_boost = if settings.idle_turbo_suppress_enabled {
            if cpu_load > 35.0 || gpu_load > 15.0 || self.state == SmartState::ActiveLoad {
                Some(BoostMode::Aggressive)
            } else if light_now && self.sustained_idle_secs >= 10 {
                Some(settings.idle_turbo_mode)
            } else {
                None
            }
        } else {
            None
        };

        BrainActions {
            state: self.state,
            reset_hysteresis,
            target_boost,
            cpu_dt,
        }
    }
}

pub struct ControllerState {
    pub config: AppConfig,
    pub current_curve: FanCurve,
    pub telemetry: EcTelemetry,
    pub system: SystemSnapshot,
    pub smart_state: SmartState,
    pub cpu_ema: f32,
    pub cpu_dt: f32,
    pub last_error: Option<String>,
    pub history: VecDeque<HistoryPoint>,
    pub brain: SmartBrain,
    pub turbo: TurboController,
    pub monitor: SystemMonitor,
    pub autostart_enabled: bool,
    pub should_exit: bool,
}

pub struct AppController {
    pub ec: Arc<dyn EcBackend>,
    pub inner: Mutex<ControllerState>,
}

impl AppController {
    pub fn new(ec: Arc<dyn EcBackend>) -> Self {
        let mut config = load_config();
        let status = ec.status();

        // Backup factory curve on first live EC connection, then apply user's active profile
        if status.writable && status.mode == BackendMode::LiveEc {
            if let Ok(existing_ec_curve) = ec.read_fancurve() {
                save_stock_backup_if_missing(&existing_ec_curve);
            }
        }

        let initial_curve = resolve_curve_for_profile(config.active_profile, &config.custom_curve);
        let mut last_error = None;
        if status.writable && config.active_profile != ProfileId::Stock {
            if let Err(e) = ec.write_fancurve(&initial_curve) {
                last_error = Some(e);
            }
        }

        let mut monitor = SystemMonitor::new();
        let telemetry = ec.read_telemetry().unwrap_or(EcTelemetry {
            cpu_temp: 0,
            gpu_temp: 0,
            ic_temp: 0,
            fan1_rpm: 0,
            fan2_rpm: 0,
            fan1_target_rpm: 0,
            fan2_target_rpm: 0,
            current_point: 0,
            points_size: initial_curve.size as u8,
            power_mode: crate::ec::legion_efcn::PowerMode::Balanced,
            lock_fan_controller: false,
            minifancurve_on_cool: initial_curve.minifancurve_on_cool,
        });
        let system = monitor.sample(
            telemetry.gpu_temp,
            config.smart.nvml_smart_poll,
            ec.mock_loads(),
        );
        let autostart_enabled = autostart::is_enabled();
        validate_and_clamp_safety(&mut config.custom_curve);

        Self {
            ec,
            inner: Mutex::new(ControllerState {
                config,
                current_curve: initial_curve,
                telemetry,
                system,
                smart_state: SmartState::IdleSilent,
                cpu_ema: 45.0,
                cpu_dt: 0.0,
                last_error,
                history: VecDeque::with_capacity(HISTORY_CAP),
                brain: SmartBrain::new(),
                turbo: TurboController::new(),
                monitor,
                autostart_enabled,
                should_exit: false,
            }),
        }
    }

    pub fn tick(&self) {
        let telemetry = match self.ec.read_telemetry() {
            Ok(t) => t,
            Err(e) => {
                if let Ok(mut st) = self.inner.lock() {
                    st.last_error = Some(e);
                }
                return;
            }
        };

        let mock_loads = self.ec.mock_loads();
        let actions_to_run = {
            let Ok(mut st) = self.inner.lock() else {
                return;
            };
            let nvml_poll = st.config.smart.nvml_smart_poll;
            let system = st.monitor.sample(telemetry.gpu_temp, nvml_poll, mock_loads);
            let smart_cfg = st.config.smart.clone();
            let actions = st.brain.step(
                telemetry.cpu_temp,
                telemetry.gpu_temp,
                telemetry.ic_temp,
                telemetry.fan1_rpm,
                telemetry.fan2_rpm,
                system.cpu_usage_pct,
                system.gpu_usage_pct,
                &smart_cfg,
            );

            if let Some(boost) = actions.target_boost {
                if let Err(e) = st.turbo.set_mode(boost) {
                    st.last_error = Some(e);
                }
            }

            st.smart_state = actions.state;
            st.cpu_ema = (st.brain.ema_cpu() * 10.0).round() / 10.0;
            st.cpu_dt = (actions.cpu_dt * 100.0).round() / 100.0;
            st.telemetry = telemetry.clone();
            st.system = system.clone();

            let ts = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0);
            if st.history.len() >= HISTORY_CAP {
                st.history.pop_front();
            }
            st.history.push_back(HistoryPoint {
                ts,
                cpu_temp: telemetry.cpu_temp,
                gpu_temp: telemetry.gpu_temp,
                ic_temp: telemetry.ic_temp,
                fan1_rpm: telemetry.fan1_rpm,
                fan2_rpm: telemetry.fan2_rpm,
                cpu_usage: system.cpu_usage_pct,
            });

            actions
        };

        if actions_to_run.reset_hysteresis {
            if let Err(e) = self.ec.reset_hysteresis() {
                if let Ok(mut st) = self.inner.lock() {
                    st.last_error = Some(e);
                }
            }
        }
    }

    pub fn snapshot(&self) -> AppSnapshot {
        let backend = self.ec.status();
        let st = self.inner.lock().unwrap();
        let lang = st.config.language;
        let verdict = diagnose_noise(
            &st.telemetry,
            &st.system,
            st.cpu_dt,
            st.smart_state.code(),
            lang,
        );
        AppSnapshot {
            language: lang,
            backend,
            power_mode_label: st.telemetry.power_mode.label(lang),
            telemetry: st.telemetry.clone(),
            system: st.system.clone(),
            verdict,
            smart_state: st.smart_state,
            smart_state_label: st.smart_state.label(lang).to_string(),
            cpu_ema: st.cpu_ema,
            cpu_dt: st.cpu_dt,
            active_profile: st.config.active_profile,
            active_profile_label: st.config.active_profile.label(lang).to_string(),
            curve: st.current_curve.clone(),
            stock_curve_available: load_stock_backup().is_some(),
            turbo_available: st.turbo.is_available(),
            turbo_mode: st.turbo.current_mode(),
            turbo_label: st.turbo.current_mode().label(lang).to_string(),
            smart: st.config.smart.clone(),
            autostart_enabled: st.autostart_enabled,
            cooldown_pulses: st.brain.cooldown_pulses,
            last_error: st.last_error.clone(),
        }
    }

    pub fn history(&self) -> Vec<HistoryPoint> {
        self.inner.lock().unwrap().history.iter().cloned().collect()
    }

    pub fn set_profile(&self, profile: ProfileId) -> Result<(), String> {
        let curve = {
            let st = self.inner.lock().unwrap();
            resolve_curve_for_profile(profile, &st.config.custom_curve)
        };
        if self.ec.status().writable {
            if profile == ProfileId::Stock {
                self.ec.write_fancurve_raw(&curve)?;
            } else {
                self.ec.write_fancurve(&curve)?;
            }
        }
        let mut st = self.inner.lock().unwrap();
        st.config.active_profile = profile;
        st.current_curve = curve;
        st.last_error = None;
        save_config(&st.config)?;
        Ok(())
    }

    pub fn apply_custom_curve(&self, mut curve: FanCurve) -> Result<FanCurve, String> {
        validate_and_clamp_safety(&mut curve);
        if self.ec.status().writable {
            self.ec.write_fancurve(&curve)?;
        }
        let mut st = self.inner.lock().unwrap();
        st.config.active_profile = ProfileId::Custom;
        st.config.custom_curve = curve.clone();
        st.current_curve = curve.clone();
        st.last_error = None;
        save_config(&st.config)?;
        Ok(curve)
    }

    pub fn manual_cooldown(&self) -> Result<(), String> {
        self.ec.reset_hysteresis()?;
        let mut st = self.inner.lock().unwrap();
        st.brain.cooldown_pulses = st.brain.cooldown_pulses.saturating_add(1);
        Ok(())
    }

    pub fn update_settings(
        &self,
        smart: SmartSettings,
        want_autostart: Option<bool>,
        language: Option<Language>,
    ) -> Result<(), String> {
        let mut auto_err = None;
        if let Some(enable) = want_autostart {
            if let Err(e) = autostart::set_enabled(enable) {
                auto_err = Some(e);
            }
        }
        let mut st = self.inner.lock().unwrap();
        if !smart.idle_turbo_suppress_enabled && st.config.smart.idle_turbo_suppress_enabled {
            st.turbo.restore_original();
        }
        if let Some(lang) = language {
            st.config.language = lang;
        }
        st.config.smart = smart;
        st.autostart_enabled = autostart::is_enabled();
        save_config(&st.config)?;
        if let Some(e) = auto_err {
            st.last_error = Some(e.clone());
            return Err(e);
        }
        Ok(())
    }

    pub fn shutdown(&self) {
        let (restore_stock, turbo_restore) = {
            let mut st = self.inner.lock().unwrap();
            st.should_exit = true;
            st.turbo.restore_original();
            (st.config.smart.restore_stock_on_exit, true)
        };
        let _ = turbo_restore;
        if restore_stock && self.ec.status().writable {
            if let Some(stock) = load_stock_backup() {
                let _ = self.ec.write_fancurve_raw(&stock);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn smart_cooldown_triggers_after_heavy_load_drops() {
        let mut brain = SmartBrain::new();
        let settings = SmartSettings {
            smart_cooldown_enabled: true,
            cooldown_idle_secs: 4,
            idle_turbo_suppress_enabled: true,
            idle_turbo_mode: BoostMode::Disabled,
            restore_stock_on_exit: true,
            nvml_smart_poll: true,
        };

        // 6 seconds of heavy load heating up
        for i in 0..6 {
            let act = brain.step(68 + i, 58, 48, 3000, 3000, 75.0, 40.0, &settings);
            assert_eq!(act.state, SmartState::ActiveLoad);
            assert!(!act.reset_hysteresis);
        }

        // Load drops and temperatures start cooling down -> should trigger SmartCooldown & reset_hysteresis
        let mut pulsed = false;
        for i in 0..8 {
            let t = 72u8.saturating_sub(i * 2);
            let act = brain.step(t, 52, 46, 2600, 2600, 5.0, 0.0, &settings);
            if act.reset_hysteresis {
                assert_eq!(act.state, SmartState::SmartCooldown);
                pulsed = true;
                break;
            }
        }
        assert!(pulsed, "Smart Cooldown should pulse EC hysteresis reset");
    }

    #[test]
    fn idle_turbo_suppresses_on_idle_and_restores_on_spike() {
        let mut brain = SmartBrain::new();
        let settings = SmartSettings {
            idle_turbo_suppress_enabled: true,
            idle_turbo_mode: BoostMode::Disabled,
            ..Default::default()
        };

        let mut suppressed = false;
        for _ in 0..12 {
            let act = brain.step(48, 40, 39, 0, 0, 3.0, 0.0, &settings);
            if act.target_boost == Some(BoostMode::Disabled) {
                suppressed = true;
            }
        }
        assert!(suppressed, "Turbo should be suppressed on sustained idle");

        let spike = brain.step(62, 45, 42, 1800, 1800, 55.0, 0.0, &settings);
        assert_eq!(spike.target_boost, Some(BoostMode::Aggressive));
    }
}
