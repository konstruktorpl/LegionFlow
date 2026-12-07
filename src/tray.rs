use crate::autostart;
use crate::config::{Language, ProfileId};
use crate::controller::AppController;
use crate::ec::BackendMode;
use std::os::windows::process::CommandExt;
use std::process::{Child, Command};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::Graphics::Gdi::{CreateBitmap, DeleteObject, HBITMAP};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY,
    NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreateIconIndirect, CreatePopupMenu, CreateWindowExW, DefWindowProcW,
    DestroyIcon, DestroyMenu, DispatchMessageW, FindWindowW, GetCursorPos, GetMessageW,
    PostQuitMessage, RegisterClassW, SetForegroundWindow, SetTimer, ShowWindow, TrackPopupMenu,
    TranslateMessage, CS_HREDRAW, CS_VREDRAW, HICON, ICONINFO, MF_CHECKED, MF_SEPARATOR,
    MF_STRING, MF_UNCHECKED, MSG, SW_RESTORE, TPM_BOTTOMALIGN, TPM_LEFTALIGN, WM_APP, WM_COMMAND,
    WM_DESTROY, WM_LBUTTONDBLCLK, WM_LBUTTONUP, WM_RBUTTONUP, WM_TIMER, WNDCLASSW, WS_OVERLAPPED,
};
use windows::core::PCWSTR;

const WM_TRAY: u32 = WM_APP + 1;
const TIMER_UPDATE_ICON: usize = 1;
const TRAY_ID: u32 = 1;

const CMD_OPEN_UI: usize = 1001;
const CMD_PROFILE_SILENT: usize = 1010;
const CMD_PROFILE_BALANCED: usize = 1011;
const CMD_PROFILE_GAMING: usize = 1012;
const CMD_PROFILE_STOCK: usize = 1013;
const CMD_COOLDOWN: usize = 1020;
const CMD_AUTOSTART: usize = 1030;
const CMD_EXIT: usize = 1099;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

struct TrayCtx {
    ctrl: Arc<AppController>,
    port: u16,
    current_icon: HICON,
    last_color: u32,
}

unsafe impl Send for TrayCtx {}

static TRAY_CTX: OnceLock<Mutex<TrayCtx>> = OnceLock::new();
static UI_SPAWN_GUARD: OnceLock<Mutex<(Option<Child>, Option<Instant>)>> = OnceLock::new();

fn ui_guard() -> &'static Mutex<(Option<Child>, Option<Instant>)> {
    UI_SPAWN_GUARD.get_or_init(|| Mutex::new((None, None)))
}

pub fn run_tray_loop(ctrl: Arc<AppController>, port: u16) -> Result<(), String> {
    let _ = TRAY_CTX.set(std::sync::Mutex::new(TrayCtx {
        ctrl,
        port,
        current_icon: HICON::default(),
        last_color: 0,
    }));

    unsafe {
        let hinst = GetModuleHandleW(None).map_err(|e| e.to_string())?;
        let cls_name = to_wide("LegionFlowTrayClass");
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(wnd_proc),
            hInstance: hinst.into(),
            lpszClassName: PCWSTR(cls_name.as_ptr()),
            ..Default::default()
        };
        RegisterClassW(&wc);

        let win_title = to_wide("LegionFlowTray");
        let hwnd = CreateWindowExW(
            Default::default(),
            PCWSTR(cls_name.as_ptr()),
            PCWSTR(win_title.as_ptr()),
            WS_OVERLAPPED,
            0,
            0,
            0,
            0,
            None,
            None,
            hinst,
            None,
        )
        .map_err(|e| format!("CreateWindowExW failed: {e}"))?;

        add_tray_icon(hwnd);
        SetTimer(hwnd, TIMER_UPDATE_ICON, 2000, None);

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).into() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        remove_tray_icon(hwnd);
    }

    Ok(())
}

pub fn focus_existing_ui() -> bool {
    let title = to_wide("LegionFlow");
    unsafe {
        if let Ok(hwnd) = FindWindowW(None, PCWSTR(title.as_ptr())) {
            if !hwnd.0.is_null() {
                let _ = ShowWindow(hwnd, SW_RESTORE);
                let _ = SetForegroundWindow(hwnd);
                return true;
            }
        }
    }
    false
}

pub fn open_or_focus_ui(port: u16) {
    if focus_existing_ui() {
        return;
    }

    let Ok(mut guard) = ui_guard().lock() else {
        return;
    };

    // If a previously spawned --ui child is still alive (including during WebView2 startup),
    // never spawn a duplicate.
    if let Some(child) = guard.0.as_mut() {
        match child.try_wait() {
            Ok(None) => {
                let _ = focus_existing_ui();
                return;
            }
            _ => {
                guard.0 = None;
            }
        }
    }

    if let Some(last) = guard.1 {
        if last.elapsed() < Duration::from_millis(1500) {
            return;
        }
    }

    if let Ok(exe) = std::env::current_exe() {
        if let Ok(child) = Command::new(exe)
            .args(["--ui", "--port", &port.to_string()])
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
        {
            guard.0 = Some(child);
            guard.1 = Some(Instant::now());
        }
    }
}

fn close_spawned_ui() {
    if let Ok(mut guard) = ui_guard().lock() {
        if let Some(mut child) = guard.0.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_TIMER if wparam.0 == TIMER_UPDATE_ICON => {
            update_tray_icon(hwnd);
            LRESULT(0)
        }
        WM_TRAY => {
            let ev = (lparam.0 as u32) & 0xFFFF;
            if ev == WM_LBUTTONUP {
                if let Some(ctx) = TRAY_CTX.get() {
                    if let Ok(g) = ctx.lock() {
                        open_or_focus_ui(g.port);
                    }
                }
            } else if ev == WM_RBUTTONUP {
                show_context_menu(hwnd);
            }
            LRESULT(0)
        }
        WM_COMMAND => {
            let cmd = wparam.0 & 0xFFFF;
            handle_command(hwnd, cmd);
            LRESULT(0)
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

fn handle_command(hwnd: HWND, cmd: usize) {
    let Some(lock) = TRAY_CTX.get() else {
        return;
    };
    let Ok(ctx) = lock.lock() else {
        return;
    };
    let ctrl = ctx.ctrl.clone();
    let port = ctx.port;
    drop(ctx);

    match cmd {
        CMD_OPEN_UI => open_or_focus_ui(port),
        CMD_PROFILE_SILENT => {
            let _ = ctrl.set_profile(ProfileId::SmartSilent);
        }
        CMD_PROFILE_BALANCED => {
            let _ = ctrl.set_profile(ProfileId::BalancedFast);
        }
        CMD_PROFILE_GAMING => {
            let _ = ctrl.set_profile(ProfileId::GamingCool);
        }
        CMD_PROFILE_STOCK => {
            let _ = ctrl.set_profile(ProfileId::Stock);
        }
        CMD_COOLDOWN => {
            let _ = ctrl.manual_cooldown();
        }
        CMD_AUTOSTART => {
            let next = !autostart::is_enabled();
            let smart = ctrl.inner.lock().unwrap().config.smart.clone();
            let _ = ctrl.update_settings(smart, Some(next), None);
        }
        CMD_EXIT => {
            close_spawned_ui();
            ctrl.shutdown();
            unsafe {
                remove_tray_icon(hwnd);
                PostQuitMessage(0);
            }
        }
        _ => {}
    }
}

unsafe fn show_context_menu(hwnd: HWND) {
    let Some(lock) = TRAY_CTX.get() else {
        return;
    };
    let (active_profile, autostart_on, lang, snap_line) = {
        let g = lock.lock().unwrap();
        let snap = g.ctrl.snapshot();
        let line = format!(
            "CPU {}°C | GPU {}°C | {} RPM",
            snap.telemetry.cpu_temp,
            snap.telemetry.gpu_temp,
            snap.telemetry.fan1_rpm.max(snap.telemetry.fan2_rpm)
        );
        (
            snap.active_profile,
            snap.autostart_enabled,
            snap.language,
            line,
        )
    };
    let is_en = lang == Language::En;

    let Ok(menu) = CreatePopupMenu() else {
        return;
    };

    let open_lbl = to_wide(&if is_en {
        format!("Open LegionFlow ({snap_line})")
    } else {
        format!("Открыть LegionFlow ({snap_line})")
    });
    let _ = AppendMenuW(menu, MF_STRING, CMD_OPEN_UI, PCWSTR(open_lbl.as_ptr()));
    let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());

    let items = [
        (
            CMD_PROFILE_SILENT,
            ProfileId::SmartSilent,
            if is_en { "Profile: Silent 0 RPM" } else { "Профиль: Тихий 0 RPM" },
        ),
        (
            CMD_PROFILE_BALANCED,
            ProfileId::BalancedFast,
            if is_en { "Profile: Balanced" } else { "Профиль: Баланс" },
        ),
        (
            CMD_PROFILE_GAMING,
            ProfileId::GamingCool,
            if is_en { "Profile: Gaming" } else { "Профиль: Игры" },
        ),
        (
            CMD_PROFILE_STOCK,
            ProfileId::Stock,
            if is_en { "Profile: Stock EC" } else { "Профиль: Заводская EC" },
        ),
    ];
    for (id, prof, label) in items {
        let w = to_wide(label);
        let flags = if active_profile == prof {
            MF_STRING | MF_CHECKED
        } else {
            MF_STRING | MF_UNCHECKED
        };
        let _ = AppendMenuW(menu, flags, id, PCWSTR(w.as_ptr()));
    }

    let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
    let cd_lbl = to_wide(if is_en {
        "Reset fan hysteresis now"
    } else {
        "Сбросить обороты сейчас"
    });
    let _ = AppendMenuW(menu, MF_STRING, CMD_COOLDOWN, PCWSTR(cd_lbl.as_ptr()));

    let auto_lbl = to_wide(if is_en {
        "Start with Windows (no UAC)"
    } else {
        "Автозапуск с Windows (без UAC)"
    });
    let auto_flags = if autostart_on {
        MF_STRING | MF_CHECKED
    } else {
        MF_STRING | MF_UNCHECKED
    };
    let _ = AppendMenuW(menu, auto_flags, CMD_AUTOSTART, PCWSTR(auto_lbl.as_ptr()));

    let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
    let exit_lbl = to_wide(if is_en {
        "Quit"
    } else {
        "Выход"
    });
    let _ = AppendMenuW(menu, MF_STRING, CMD_EXIT, PCWSTR(exit_lbl.as_ptr()));

    let mut pt = POINT::default();
    let _ = GetCursorPos(&mut pt);
    let _ = SetForegroundWindow(hwnd);
    let _ = TrackPopupMenu(
        menu,
        TPM_LEFTALIGN | TPM_BOTTOMALIGN,
        pt.x,
        pt.y,
        0,
        hwnd,
        None,
    );
    let _ = DestroyMenu(menu);
}

fn pick_status_color_and_tip(ctx: &TrayCtx) -> ([u8; 3], u32, String) {
    let snap = ctx.ctrl.snapshot();
    let rpm = snap.telemetry.fan1_rpm.max(snap.telemetry.fan2_rpm);
    let rgb: [u8; 3] = if snap.backend.mode == BackendMode::MonitorOnly {
        [91, 91, 101] // Read-only muted gray
    } else if snap.telemetry.cpu_temp >= 84 || snap.telemetry.gpu_temp >= 78 {
        [248, 113, 113] // Hot coral
    } else if rpm == 0 {
        [52, 211, 153] // 0 RPM silent emerald
    } else if rpm >= 3200 {
        [245, 158, 11] // High RPM amber
    } else {
        [161, 161, 170] // Normal spin steel
    };
    let color_key = ((rgb[0] as u32) << 16) | ((rgb[1] as u32) << 8) | (rgb[2] as u32);

    let mode_tag = match snap.backend.mode {
        BackendMode::LiveEc => "EC",
        BackendMode::Mock => "SIM",
        BackendMode::MonitorOnly => "RO",
    };

    let tip = format!(
        "LegionFlow [{mode_tag}] | CPU {}°C GPU {}°C | {} RPM | {}",
        snap.telemetry.cpu_temp,
        snap.telemetry.gpu_temp,
        rpm,
        snap.active_profile_label
    );
    (rgb, color_key, tip)
}

unsafe fn add_tray_icon(hwnd: HWND) {
    let Some(lock) = TRAY_CTX.get() else {
        return;
    };
    let mut g = lock.lock().unwrap();
    let (rgb, color_key, tip) = pick_status_color_and_tip(&g);
    let icon = create_brand_tray_icon(rgb);
    g.current_icon = icon;
    g.last_color = color_key;

    let mut nid = build_nid(hwnd, icon, &tip);
    let _ = Shell_NotifyIconW(NIM_ADD, &mut nid);
}

unsafe fn update_tray_icon(hwnd: HWND) {
    let Some(lock) = TRAY_CTX.get() else {
        return;
    };
    let mut g = lock.lock().unwrap();
    let (rgb, color_key, tip) = pick_status_color_and_tip(&g);
    if color_key != g.last_color || g.current_icon.is_invalid() {
        let new_icon = create_brand_tray_icon(rgb);
        if !g.current_icon.is_invalid() {
            let _ = DestroyIcon(g.current_icon);
        }
        g.current_icon = new_icon;
        g.last_color = color_key;
    }

    let mut nid = build_nid(hwnd, g.current_icon, &tip);
    let _ = Shell_NotifyIconW(NIM_MODIFY, &mut nid);
}

unsafe fn remove_tray_icon(hwnd: HWND) {
    let mut nid = NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: TRAY_ID,
        ..Default::default()
    };
    let _ = Shell_NotifyIconW(NIM_DELETE, &mut nid);
    if let Some(lock) = TRAY_CTX.get() {
        if let Ok(mut g) = lock.lock() {
            if !g.current_icon.is_invalid() {
                let _ = DestroyIcon(g.current_icon);
                g.current_icon = HICON::default();
            }
        }
    }
}

fn build_nid(hwnd: HWND, icon: HICON, tip: &str) -> NOTIFYICONDATAW {
    let mut nid = NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: TRAY_ID,
        uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
        uCallbackMessage: WM_TRAY,
        hIcon: icon,
        ..Default::default()
    };
    let wide: Vec<u16> = tip.encode_utf16().take(127).collect();
    for (i, &c) in wide.iter().enumerate() {
        nid.szTip[i] = c;
    }
    nid
}

fn sdf_rrect(px: f32, py: f32, x0: f32, y0: f32, x1: f32, y1: f32, r: f32) -> f32 {
    let cx = (x0 + x1) * 0.5;
    let cy = (y0 + y1) * 0.5;
    let hx = (x1 - x0) * 0.5 - r;
    let hy = (y1 - y0) * 0.5 - r;
    let dx = ((px - cx).abs() - hx).max(0.0);
    let dy = ((py - cy).abs() - hy).max(0.0);
    (dx * dx + dy * dy).sqrt() - r
}

fn blend_bgra(dst: [u8; 4], rgb: [u8; 3], a: f32) -> [u8; 4] {
    if a <= 0.0 {
        return dst;
    }
    if a >= 1.0 {
        return [rgb[2], rgb[1], rgb[0], 255];
    }
    let inv = 1.0 - a;
    [
        (dst[0] as f32 * inv + rgb[2] as f32 * a + 0.5) as u8,
        (dst[1] as f32 * inv + rgb[1] as f32 * a + 0.5) as u8,
        (dst[2] as f32 * inv + rgb[0] as f32 * a + 0.5) as u8,
        ((dst[3] as f32 + 255.0 * a * (1.0 - dst[3] as f32 / 255.0) + 0.5).min(255.0)) as u8,
    ]
}

unsafe fn create_brand_tray_icon(dot_rgb: [u8; 3]) -> HICON {
    const SZ: usize = 32;
    let s = SZ as f32;
    let mut bgra = vec![0u8; SZ * SZ * 4];

    let bg = [17u8, 17, 20];
    let border = [54u8, 54, 64];
    let white = [244u8, 244, 245];
    let muted = [120u8, 120, 132];

    let pad = s * 0.05;
    let rad = s * 0.22;
    let bw = 1.4f32;
    let rects = [
        (0.24f32, 0.24f32, 0.46f32, 0.46f32, white),
        (0.54, 0.24, 0.76, 0.46, muted),
        (0.24, 0.54, 0.46, 0.76, muted),
        (0.54, 0.54, 0.76, 0.76, white),
        (0.62, 0.62, 0.82, 0.82, dot_rgb),
    ];

    for y in 0..SZ {
        for x in 0..SZ {
            let px = x as f32 + 0.5;
            let py = y as f32 + 0.5;
            let d = sdf_rrect(px, py, pad, pad, s - pad, s - pad, rad);
            let aa = (0.5 - d).clamp(0.0, 1.0);
            let mut col = [0u8, 0, 0, 0];
            if aa > 0.0 {
                col = [bg[2], bg[1], bg[0], (255.0 * aa + 0.5) as u8];
                if d > -bw {
                    let ba = (d + bw).clamp(0.0, 1.0) * aa;
                    col = blend_bgra(col, border, ba * 0.9);
                }
                for &(rx0, ry0, rx1, ry1, rc) in &rects {
                    let rd = sdf_rrect(px, py, rx0 * s, ry0 * s, rx1 * s, ry1 * s, 1.2);
                    let ra = (0.5 - rd).clamp(0.0, 1.0);
                    if ra > 0.0 {
                        col = blend_bgra(col, rc, ra);
                    }
                }
            }
            let idx = (y * SZ + x) * 4;
            bgra[idx..idx + 4].copy_from_slice(&col);
        }
    }

    let color_bmp: HBITMAP = CreateBitmap(SZ as i32, SZ as i32, 1, 32, Some(bgra.as_ptr().cast()));
    let mask_bytes = vec![0u8; (SZ / 8) * SZ];
    let mask_bmp: HBITMAP = CreateBitmap(SZ as i32, SZ as i32, 1, 1, Some(mask_bytes.as_ptr().cast()));

    let ii = ICONINFO {
        fIcon: true.into(),
        xHotspot: 0,
        yHotspot: 0,
        hbmMask: mask_bmp,
        hbmColor: color_bmp,
    };
    let icon = CreateIconIndirect(&ii).unwrap_or_default();
    let _ = DeleteObject(color_bmp);
    let _ = DeleteObject(mask_bmp);
    icon
}

fn to_wide(s: &str) -> Vec<u16> {
    let mut v: Vec<u16> = s.encode_utf16().collect();
    v.push(0);
    v
}
