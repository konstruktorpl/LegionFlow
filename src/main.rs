#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod autostart;
mod config;
mod controller;
mod ec;
mod monitor;
mod power;
mod server;
mod tray;
mod ui_window;

use controller::AppController;
use ec::{EcBackend, LiveEfcnBackend, MockEcBackend, MonitorOnlyBackend};
use std::sync::Arc;
use std::time::Duration;
use windows::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HANDLE};
use windows::Win32::System::Console::{AttachConsole, ATTACH_PARENT_PROCESS};
use windows::Win32::System::Threading::CreateMutexW;
use windows::core::PCWSTR;

struct DaemonMutexGuard(HANDLE);

impl Drop for DaemonMutexGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

fn acquire_daemon_mutex() -> Option<DaemonMutexGuard> {
    let mut name: Vec<u16> = "Local\\LegionFlowDaemonSingleInstance".encode_utf16().collect();
    name.push(0);
    unsafe {
        let h = CreateMutexW(None, false, PCWSTR(name.as_ptr())).ok()?;
        if GetLastError() == ERROR_ALREADY_EXISTS {
            let _ = CloseHandle(h);
            return None;
        }
        Some(DaemonMutexGuard(h))
    }
}

fn attach_parent_console_if_cli() {
    unsafe {
        let _ = AttachConsole(ATTACH_PARENT_PROCESS);
    }
}

fn parse_port_arg(args: &[String]) -> u16 {
    for i in 0..args.len() {
        if args[i] == "--port" {
            if let Some(val) = args.get(i + 1) {
                if let Ok(p) = val.parse::<u16>() {
                    return p;
                }
            }
        }
    }
    38421
}

fn run_probe() -> i32 {
    attach_parent_console_if_cli();
    println!("=== LegionFlow Hardware Probe (Legion 5 15IMH05 / EFCN) ===");
    match LiveEfcnBackend::connect() {
        Ok(ec) => {
            let st = ec.status();
            println!("Status: {}", st.message);
            if let Some(v) = st.pawnio_version {
                println!("PawnIO Version: 0x{v:08X}");
            }
            match ec.read_telemetry() {
                Ok(t) => {
                    println!(
                        "Telemetry: CPU={}°C GPU={}°C IC={}°C | Fan1={} RPM (target {}) | Fan2={} RPM (target {}) | Step={}/{} | Mode={} | MiniCurve={}",
                        t.cpu_temp,
                        t.gpu_temp,
                        t.ic_temp,
                        t.fan1_rpm,
                        t.fan1_target_rpm,
                        t.fan2_rpm,
                        t.fan2_target_rpm,
                        t.current_point + 1,
                        t.points_size,
                        t.power_mode,
                        t.minifancurve_on_cool
                    );
                }
                Err(e) => println!("Telemetry error: {e}"),
            }
            match ec.read_fancurve() {
                Ok(c) => {
                    println!(
                        "Factory EC Fan Curve ({} points, minifancurve={}):",
                        c.size, c.minifancurve_on_cool
                    );
                    for (i, p) in c.points.iter().enumerate() {
                        println!(
                            "  #{:02}: {:4} RPM | CPU {}/{}°C | GPU {}/{}°C | IC {}/{}°C | acc={} dec={}",
                            i + 1,
                            (p.speed1 as u16) * 100,
                            p.cpu_max,
                            p.cpu_min,
                            p.gpu_max,
                            p.gpu_min,
                            p.ic_max,
                            p.ic_min,
                            p.accel,
                            p.decel
                        );
                    }
                    config::save_stock_backup_if_missing(&c);
                    println!(
                        "Backup saved (if missing) at: {}",
                        config::stock_backup_path().display()
                    );
                }
                Err(e) => println!("FanCurve read error: {e}"),
            }
            0
        }
        Err(e) => {
            eprintln!("Probe failed: {e}");
            1
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();

    if args.iter().any(|a| a == "--probe") {
        std::process::exit(run_probe());
    }

    if args.iter().any(|a| a == "--ui") {
        let port = parse_port_arg(&args);
        if let Err(e) = ui_window::run_ui_window(port) {
            eprintln!("UI error: {e}");
            std::process::exit(1);
        }
        return;
    }

    let is_mock = args.iter().any(|a| a == "--mock");
    let open_ui_on_start = args.iter().any(|a| a == "--open-ui");

    // Prevent duplicate daemon instances; if already running, just open/focus its UI
    let _daemon_guard = if !is_mock {
        match acquire_daemon_mutex() {
            Some(g) => Some(g),
            None => {
                tray::open_or_focus_ui(38421);
                return;
            }
        }
    } else {
        None
    };

    let backend: Arc<dyn EcBackend> = if is_mock {
        Arc::new(MockEcBackend::new(config::preset_smart_silent()))
    } else {
        match LiveEfcnBackend::connect() {
            Ok(live) => Arc::new(live),
            Err(err) => Arc::new(MonitorOnlyBackend::new(err, config::preset_smart_silent())),
        }
    };

    let ctrl = Arc::new(AppController::new(backend));

    let port = match server::start_server(ctrl.clone()) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("Failed to start HTTP server: {e}");
            std::process::exit(1);
        }
    };

    // 1 Hz hardware & smart controller loop
    let loop_ctrl = ctrl.clone();
    std::thread::Builder::new()
        .name("legion-brain".to_string())
        .spawn(move || loop {
            if loop_ctrl.inner.lock().map(|g| g.should_exit).unwrap_or(true) {
                break;
            }
            loop_ctrl.tick();
            std::thread::sleep(Duration::from_secs(1));
        })
        .expect("Failed to spawn brain loop");

    if open_ui_on_start {
        tray::open_or_focus_ui(port);
    }

    if let Err(e) = tray::run_tray_loop(ctrl.clone(), port) {
        eprintln!("Tray error: {e}");
    }

    ctrl.shutdown();
}
