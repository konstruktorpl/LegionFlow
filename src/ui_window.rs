use std::path::PathBuf;
use tao::dpi::LogicalSize;
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoop};
use tao::platform::windows::{WindowBuilderExtWindows, WindowExtWindows};
use tao::window::{Icon, WindowBuilder};
use windows::Win32::Foundation::{
    CloseHandle, GetLastError, BOOL, ERROR_ALREADY_EXISTS, HANDLE, HWND,
};
use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_USE_IMMERSIVE_DARK_MODE};
use windows::Win32::System::Threading::CreateMutexW;
use windows::core::PCWSTR;
use wry::{WebContext, WebViewBuilder};

struct SingleInstanceGuard(HANDLE);

impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

fn acquire_ui_mutex() -> Option<SingleInstanceGuard> {
    let mut name: Vec<u16> = "Local\\LegionFlowUiSingleInstance".encode_utf16().collect();
    name.push(0);
    unsafe {
        let h = CreateMutexW(None, false, PCWSTR(name.as_ptr())).ok()?;
        if GetLastError() == ERROR_ALREADY_EXISTS {
            let _ = CloseHandle(h);
            return None;
        }
        Some(SingleInstanceGuard(h))
    }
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

fn blend_rgba(dst: [u8; 4], src: [u8; 3], a: f32) -> [u8; 4] {
    if a <= 0.0 {
        return dst;
    }
    if a >= 1.0 {
        return [src[0], src[1], src[2], 255];
    }
    let inv = 1.0 - a;
    [
        (dst[0] as f32 * inv + src[0] as f32 * a + 0.5) as u8,
        (dst[1] as f32 * inv + src[1] as f32 * a + 0.5) as u8,
        (dst[2] as f32 * inv + src[2] as f32 * a + 0.5) as u8,
        ((dst[3] as f32 + 255.0 * a * (1.0 - dst[3] as f32 / 255.0) + 0.5).min(255.0)) as u8,
    ]
}

fn build_app_icon(size: u32) -> Option<Icon> {
    let s = size as f32;
    let mut rgba = vec![0u8; (size * size * 4) as usize];

    let bg = [17u8, 17, 20];
    let border = [54u8, 54, 64];
    let white = [244u8, 244, 245];
    let muted = [120u8, 120, 132];
    let emerald = [52u8, 211, 153];

    let pad = s * 0.06;
    let rad = s * 0.22;
    let bw = (s * 0.04).max(1.0);
    let rects = [
        (0.26f32, 0.26f32, 0.47f32, 0.47f32, white),
        (0.53, 0.26, 0.74, 0.47, muted),
        (0.26, 0.53, 0.47, 0.74, muted),
        (0.53, 0.53, 0.74, 0.74, white),
        (0.64, 0.64, 0.78, 0.78, emerald),
    ];

    for y in 0..size {
        for x in 0..size {
            let px = x as f32 + 0.5;
            let py = y as f32 + 0.5;
            let d = sdf_rrect(px, py, pad, pad, s - pad, s - pad, rad);
            let aa = (0.5 - d).clamp(0.0, 1.0);
            let mut col = [0u8, 0, 0, 0];
            if aa > 0.0 {
                col = [bg[0], bg[1], bg[2], (255.0 * aa + 0.5) as u8];
                if d > -bw {
                    let ba = (d + bw).clamp(0.0, 1.0) * aa;
                    col = blend_rgba(col, border, ba * 0.9);
                }
                for &(rx0, ry0, rx1, ry1, rc) in &rects {
                    let rd = sdf_rrect(
                        px,
                        py,
                        rx0 * s,
                        ry0 * s,
                        rx1 * s,
                        ry1 * s,
                        (s * 0.035).max(0.8),
                    );
                    let ra = (0.5 - rd).clamp(0.0, 1.0);
                    if ra > 0.0 {
                        col = blend_rgba(col, rc, ra);
                    }
                }
            }
            let idx = ((y * size + x) * 4) as usize;
            rgba[idx..idx + 4].copy_from_slice(&col);
        }
    }

    Icon::from_rgba(rgba, size, size).ok()
}

pub fn run_ui_window(port: u16) -> Result<(), String> {
    let Some(_ui_guard) = acquire_ui_mutex() else {
        let _ = crate::tray::focus_existing_ui();
        return Ok(());
    };

    let event_loop = EventLoop::new();
    let window = WindowBuilder::new()
        .with_title("LegionFlow")
        .with_window_icon(build_app_icon(32))
        .with_taskbar_icon(build_app_icon(64))
        .with_inner_size(LogicalSize::new(1120.0, 740.0))
        .with_min_inner_size(LogicalSize::new(900.0, 620.0))
        .build(&event_loop)
        .map_err(|e| format!("Window build failed: {e}"))?;

    // Enable dark titlebar on Windows 11
    let hwnd = HWND(window.hwnd() as *mut _);
    let dark: BOOL = true.into();
    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            (&dark as *const BOOL).cast(),
            std::mem::size_of::<BOOL>() as u32,
        );
    }

    // Store WebView2 profile in %LOCALAPPDATA%\LegionFlow\WebView2 (important when elevated)
    let data_dir = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
        .join("LegionFlow")
        .join("WebView2");
    let _ = std::fs::create_dir_all(&data_dir);

    let mut web_ctx = WebContext::new(Some(data_dir));
    let url = format!("http://127.0.0.1:{port}/");

    let _webview = WebViewBuilder::with_web_context(&mut web_ctx)
        .with_url(&url)
        .build(&window)
        .map_err(|e| format!("WebView2 init failed: {e}"))?;

    event_loop.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::Wait;
        if let Event::WindowEvent {
            event: WindowEvent::CloseRequested,
            ..
        } = event
        {
            // Exiting the --ui child process frees 100% of WebView2 RAM immediately
            *control_flow = ControlFlow::Exit;
        }
    });
}
