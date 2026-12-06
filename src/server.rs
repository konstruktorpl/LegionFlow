use crate::config::{Language, ProfileId, SmartSettings};
use crate::controller::AppController;
use crate::ec::legion_efcn::FanCurve;
use serde::Deserialize;
use std::io::Read;
use std::sync::Arc;
use tiny_http::{Header, Method, Response, Server, StatusCode};

const INDEX_HTML: &str = include_str!("../ui/index.html");

#[derive(Deserialize)]
struct ProfileReq {
    profile: ProfileId,
}

#[derive(Deserialize)]
struct SettingsReq {
    smart: SmartSettings,
    autostart_enabled: Option<bool>,
    language: Option<Language>,
}

#[derive(Deserialize)]
struct MockLoadReq {
    cpu_load: f32,
    gpu_load: f32,
}

pub fn start_server(ctrl: Arc<AppController>) -> Result<u16, String> {
    let server = Server::http("127.0.0.1:38421")
        .or_else(|_| Server::http("127.0.0.1:0"))
        .map_err(|e| format!("HTTP server bind failed: {e}"))?;

    let port = server
        .server_addr()
        .to_ip()
        .map(|a| a.port())
        .ok_or_else(|| "Unable to inspect bound HTTP port".to_string())?;

    std::thread::Builder::new()
        .name("legion-http".to_string())
        .spawn(move || {
            for mut req in server.incoming_requests() {
                let url = req.url().split('?').next().unwrap_or("/").to_string();
                let method = req.method().clone();

                let resp = match (method, url.as_str()) {
                    (Method::Get, "/") => html_response(INDEX_HTML),
                    (Method::Get, "/api/state") => {
                        let snap = ctrl.snapshot();
                        json_response(200, &snap)
                    }
                    (Method::Get, "/api/history") => {
                        let hist = ctrl.history();
                        json_response(200, &hist)
                    }
                    (Method::Post, "/api/profile") => {
                        match read_json::<ProfileReq>(&mut req) {
                            Ok(body) => match ctrl.set_profile(body.profile) {
                                Ok(()) => json_ok(&ctrl),
                                Err(e) => json_err(400, &e),
                            },
                            Err(e) => json_err(400, &e),
                        }
                    }
                    (Method::Post, "/api/curve") => match read_json::<FanCurve>(&mut req) {
                        Ok(curve) => match ctrl.apply_custom_curve(curve) {
                            Ok(_) => json_ok(&ctrl),
                            Err(e) => json_err(400, &e),
                        },
                        Err(e) => json_err(400, &e),
                    },
                    (Method::Post, "/api/cooldown") => match ctrl.manual_cooldown() {
                        Ok(()) => json_ok(&ctrl),
                        Err(e) => json_err(400, &e),
                    },
                    (Method::Post, "/api/restore-stock") => {
                        match ctrl.set_profile(ProfileId::Stock) {
                            Ok(()) => json_ok(&ctrl),
                            Err(e) => json_err(400, &e),
                        }
                    }
                    (Method::Post, "/api/settings") => {
                        match read_json::<SettingsReq>(&mut req) {
                            Ok(body) => match ctrl.update_settings(
                                body.smart,
                                body.autostart_enabled,
                                body.language,
                            ) {
                                Ok(()) => json_ok(&ctrl),
                                Err(e) => json_err(400, &e),
                            },
                            Err(e) => json_err(400, &e),
                        }
                    }
                    (Method::Post, "/api/mock-load") => {
                        match read_json::<MockLoadReq>(&mut req) {
                            Ok(body) => {
                                ctrl.ec.trigger_mock_load(body.cpu_load, body.gpu_load);
                                json_ok(&ctrl)
                            }
                            Err(e) => json_err(400, &e),
                        }
                    }
                    _ => Response::from_string("Not Found").with_status_code(StatusCode(404)),
                };

                let _ = req.respond(resp);
            }
        })
        .map_err(|e| format!("Failed to spawn HTTP thread: {e}"))?;

    Ok(port)
}

fn read_json<T: for<'de> Deserialize<'de>>(req: &mut tiny_http::Request) -> Result<T, String> {
    let mut body = String::new();
    req.as_reader()
        .take(256 * 1024)
        .read_to_string(&mut body)
        .map_err(|e| format!("Read body error: {e}"))?;
    serde_json::from_str(&body).map_err(|e| format!("JSON parse error: {e}"))
}

fn html_response(html: &str) -> Response<std::io::Cursor<Vec<u8>>> {
    let mut r = Response::from_string(html).with_status_code(StatusCode(200));
    if let Ok(h) = Header::from_bytes(&b"Content-Type"[..], &b"text/html; charset=utf-8"[..]) {
        r.add_header(h);
    }
    r
}

fn json_response<T: serde::Serialize>(code: u16, val: &T) -> Response<std::io::Cursor<Vec<u8>>> {
    let body = serde_json::to_string(val).unwrap_or_else(|_| "{}".to_string());
    let mut r = Response::from_string(body).with_status_code(StatusCode(code));
    if let Ok(h) = Header::from_bytes(&b"Content-Type"[..], &b"application/json; charset=utf-8"[..]) {
        r.add_header(h);
    }
    r
}

fn json_ok(ctrl: &AppController) -> Response<std::io::Cursor<Vec<u8>>> {
    json_response(200, &ctrl.snapshot())
}

fn json_err(code: u16, msg: &str) -> Response<std::io::Cursor<Vec<u8>>> {
    json_response(code, &serde_json::json!({ "error": msg }))
}
