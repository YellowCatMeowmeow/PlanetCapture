use std::collections::HashMap;
use std::io::{ErrorKind, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, channel, sync_channel};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use eframe::egui;
use egui::Color32;
use serde_json::{Value, json};

const MAXIMUM_HEADER_BYTES: usize = 16 * 1024;
const MAXIMUM_REQUEST_BYTES: usize = 64 * 1024;

pub struct RemoteApiUi {
    port: u16,
    server: Option<RemoteApiServer>,
    commands: Option<Receiver<ApiCommand>>,
    status: Arc<Mutex<Value>>,
    message: String,
}

impl Default for RemoteApiUi {
    fn default() -> Self {
        Self {
            port: 8624,
            server: None,
            commands: None,
            status: Arc::new(Mutex::new(json!({}))),
            message: "仅监听 127.0.0.1".to_owned(),
        }
    }
}

impl RemoteApiUi {
    pub fn new(port: u16, auto_start: bool) -> Self {
        let mut ui = Self {
            port,
            ..Self::default()
        };
        if auto_start {
            ui.start();
        }
        ui
    }

    pub fn ui(&mut self, ui: &mut egui::Ui) {
        ui.heading("本机 HTTP API");
        ui.horizontal(|ui| {
            ui.label("端口");
            ui.add_enabled(
                self.server.is_none(),
                egui::DragValue::new(&mut self.port).range(1024..=u16::MAX),
            );
            if self.server.is_some() {
                if ui.button("停止 API").clicked() {
                    self.stop();
                }
            } else if ui.button("启动 API").clicked() {
                self.start();
            }
        });
        let color = if self.message.contains("失败") {
            Color32::LIGHT_RED
        } else {
            Color32::LIGHT_GREEN
        };
        ui.colored_label(color, &self.message);
        ui.separator();
        ui.label("端点");
        egui::Grid::new("remote-api-routes")
            .num_columns(2)
            .striped(true)
            .show(ui, |ui| {
                for (method, route) in [
                    ("GET", "/api/v1/status"),
                    ("POST", "/api/v1/capture/start"),
                    ("POST", "/api/v1/capture/stop"),
                    ("GET", "/api/v1/automation/catalog"),
                    ("GET", "/api/v1/automation/job"),
                    ("POST", "/api/v1/automation/run"),
                ] {
                    ui.monospace(method);
                    ui.monospace(route);
                    ui.end_row();
                }
            });
        ui.separator();
        ui.small(
            "自动化端点仅在设置 PLANETCAPTURE_AUTOMATION_TOKEN 后可用，并要求 X-PlanetCapture-Token。浏览器 Origin/Sec-Fetch-Site 请求会被拒绝。",
        );
    }

    pub fn set_status(&self, status: Value) {
        *self
            .status
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = status;
    }

    pub fn try_recv_command(&self) -> Option<ApiCommand> {
        self.commands.as_ref()?.try_recv().ok()
    }

    fn start(&mut self) {
        let token = std::env::var("PLANETCAPTURE_AUTOMATION_TOKEN").ok();
        match RemoteApiServer::start(self.port, Arc::clone(&self.status), token) {
            Ok((server, commands)) => {
                let port = server.port();
                self.server = Some(server);
                self.commands = Some(commands);
                self.message = format!("http://127.0.0.1:{port}/api/v1/status");
            }
            Err(error) => {
                self.message = format!("启动失败：{error}");
            }
        }
    }

    fn stop(&mut self) {
        self.commands = None;
        self.server = None;
        self.message = "仅监听 127.0.0.1".to_owned();
    }
}

pub enum ApiCommand {
    StartCapture {
        reply: SyncSender<CommandResponse>,
    },
    StopCapture {
        reply: SyncSender<CommandResponse>,
    },
    Automation {
        route: String,
        body: Value,
        reply: SyncSender<CommandResponse>,
    },
}

#[derive(Debug, Clone)]
pub struct CommandResponse {
    pub ok: bool,
    pub message: String,
    pub result: Value,
}

impl CommandResponse {
    pub fn success(message: impl Into<String>) -> Self {
        Self {
            ok: true,
            message: message.into(),
            result: Value::Null,
        }
    }

    pub fn failure(message: impl Into<String>) -> Self {
        Self {
            ok: false,
            message: message.into(),
            result: Value::Null,
        }
    }
}

pub struct RemoteApiServer {
    port: u16,
    stop: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
}

impl RemoteApiServer {
    fn start(
        requested_port: u16,
        status: Arc<Mutex<Value>>,
        automation_token: Option<String>,
    ) -> Result<(Self, Receiver<ApiCommand>), String> {
        let listener = TcpListener::bind(("127.0.0.1", requested_port))
            .map_err(|error| format!("无法监听 127.0.0.1:{requested_port}：{error}"))?;
        listener
            .set_nonblocking(true)
            .map_err(|error| format!("无法设置监听套接字：{error}"))?;
        let port = listener
            .local_addr()
            .map_err(|error| format!("无法读取监听端口：{error}"))?
            .port();
        let stop = Arc::new(AtomicBool::new(false));
        let worker_stop = Arc::clone(&stop);
        let (command_tx, command_rx) = channel();
        let join = thread::Builder::new()
            .name("planetcapture-remote-api".to_owned())
            .spawn(move || {
                while !worker_stop.load(Ordering::Acquire) {
                    match listener.accept() {
                        Ok((stream, _)) => {
                            let _ = stream.set_nonblocking(false);
                            let command_tx = command_tx.clone();
                            let status = Arc::clone(&status);
                            let token = automation_token.clone();
                            let _ = thread::Builder::new()
                                .name("planetcapture-remote-request".to_owned())
                                .spawn(move || {
                                    let _ = handle_connection(
                                        stream,
                                        status,
                                        command_tx,
                                        token.as_deref(),
                                    );
                                });
                        }
                        Err(error) if error.kind() == ErrorKind::WouldBlock => {
                            thread::sleep(Duration::from_millis(20));
                        }
                        Err(_) => {
                            thread::sleep(Duration::from_millis(100));
                        }
                    }
                }
            })
            .map_err(|error| format!("无法启动 API 工作线程：{error}"))?;
        Ok((
            Self {
                port,
                stop,
                join: Some(join),
            },
            command_rx,
        ))
    }

    pub const fn port(&self) -> u16 {
        self.port
    }
}

impl Drop for RemoteApiServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

struct HttpRequest {
    method: String,
    path: String,
    headers: HashMap<String, String>,
    body: Vec<u8>,
}

fn handle_connection(
    mut stream: TcpStream,
    status: Arc<Mutex<Value>>,
    command_tx: std::sync::mpsc::Sender<ApiCommand>,
    automation_token: Option<&str>,
) -> Result<(), String> {
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .map_err(|error| error.to_string())?;
    let request = match read_request(&mut stream) {
        Ok(request) => request,
        Err(error) => {
            let _ = send_json(&mut stream, 400, json!({"ok": false, "error": error}));
            return Ok(());
        }
    };
    if request.path.starts_with("/api/v1/automation/") {
        return handle_automation(stream, request, command_tx, automation_token);
    }
    if request.method == "GET" && request.path == "/api/v1/status" {
        let mut response = status
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        if let Some(object) = response.as_object_mut() {
            object.insert("ok".to_owned(), Value::Bool(true));
        }
        return send_json(&mut stream, 200, response);
    }
    if request.method == "POST"
        && matches!(
            request.path.as_str(),
            "/api/v1/capture/start" | "/api/v1/capture/stop"
        )
    {
        let (reply, response) = sync_channel(1);
        let command = if request.path.ends_with("/start") {
            ApiCommand::StartCapture { reply }
        } else {
            ApiCommand::StopCapture { reply }
        };
        command_tx
            .send(command)
            .map_err(|_| "API command queue is unavailable".to_owned())?;
        return match response.recv_timeout(Duration::from_secs(5)) {
            Ok(response) => send_json(
                &mut stream,
                if response.ok { 200 } else { 409 },
                command_json(response),
            ),
            Err(_) => send_json(
                &mut stream,
                503,
                json!({"ok": false, "error": "Application command timed out"}),
            ),
        };
    }
    send_json(
        &mut stream,
        404,
        json!({"ok": false, "error": "Unknown endpoint"}),
    )
}

fn handle_automation(
    mut stream: TcpStream,
    request: HttpRequest,
    command_tx: std::sync::mpsc::Sender<ApiCommand>,
    automation_token: Option<&str>,
) -> Result<(), String> {
    if automation_token.is_none_or(str::is_empty)
        || request
            .headers
            .get("x-planetcapture-token")
            .map(String::as_str)
            != automation_token
        || request.headers.contains_key("origin")
        || request.headers.contains_key("sec-fetch-site")
    {
        return send_json(
            &mut stream,
            403,
            json!({
                "ok": false,
                "error": "Start PlanetCapture from QuickStart to enable authenticated automation"
            }),
        );
    }
    let route = request
        .path
        .strip_prefix("/api/v1/automation/")
        .unwrap_or_default()
        .to_owned();
    let read = request.method == "GET" && matches!(route.as_str(), "catalog" | "job");
    let write = request.method == "POST" && route == "run";
    if !read && !write {
        return send_json(
            &mut stream,
            404,
            json!({"ok": false, "error": "Unknown automation endpoint"}),
        );
    }
    let body = if write {
        if !request
            .headers
            .get("content-type")
            .is_some_and(|value| value.starts_with("application/json"))
        {
            return send_json(
                &mut stream,
                400,
                json!({"ok": false, "error": "Expected a JSON object"}),
            );
        }
        match serde_json::from_slice::<Value>(&request.body) {
            Ok(value @ Value::Object(_)) => value,
            _ => {
                return send_json(
                    &mut stream,
                    400,
                    json!({"ok": false, "error": "Expected a JSON object"}),
                );
            }
        }
    } else {
        json!({})
    };
    let (reply, response) = sync_channel(1);
    command_tx
        .send(ApiCommand::Automation { route, body, reply })
        .map_err(|_| "API command queue is unavailable".to_owned())?;
    match response.recv_timeout(Duration::from_secs(10)) {
        Ok(response) => send_json(
            &mut stream,
            if response.ok { 200 } else { 409 },
            command_json(response),
        ),
        Err(_) => send_json(
            &mut stream,
            503,
            json!({"ok": false, "error": "Automation request timed out"}),
        ),
    }
}

fn command_json(response: CommandResponse) -> Value {
    let mut value = json!({
        "ok": response.ok,
        "message": response.message,
    });
    if !response.result.is_null()
        && let (Some(target), Some(source)) = (value.as_object_mut(), response.result.as_object())
    {
        for (key, value) in source {
            target.insert(key.clone(), value.clone());
        }
    }
    value
}

fn read_request(stream: &mut TcpStream) -> Result<HttpRequest, String> {
    let mut request = Vec::new();
    let mut chunk = [0_u8; 4096];
    let header_end = loop {
        if let Some(position) = find_bytes(&request, b"\r\n\r\n") {
            if position + 4 > MAXIMUM_HEADER_BYTES {
                return Err("Request headers are too large".to_owned());
            }
            break position + 4;
        }
        if request.len() > MAXIMUM_HEADER_BYTES {
            return Err("Request headers are too large".to_owned());
        }
        if request.len() > MAXIMUM_REQUEST_BYTES {
            return Err("Request is too large".to_owned());
        }
        let count = stream
            .read(&mut chunk)
            .map_err(|error| format!("Unable to read request: {error}"))?;
        if count == 0 {
            return Err("Malformed request".to_owned());
        }
        request.extend_from_slice(&chunk[..count]);
    };
    let header = std::str::from_utf8(&request[..header_end - 4])
        .map_err(|_| "Request headers are not UTF-8".to_owned())?;
    let mut lines = header.split("\r\n");
    let request_line = lines.next().ok_or_else(|| "Malformed request".to_owned())?;
    let mut parts = request_line.split_whitespace();
    let method = parts
        .next()
        .ok_or_else(|| "Malformed request".to_owned())?
        .to_owned();
    let path = parts
        .next()
        .ok_or_else(|| "Malformed request".to_owned())?
        .split('?')
        .next()
        .unwrap_or_default()
        .to_owned();
    let mut headers = HashMap::new();
    for line in lines {
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        let name = name.trim().to_ascii_lowercase();
        if name.is_empty() || headers.contains_key(&name) {
            return Err("Duplicate header".to_owned());
        }
        headers.insert(name, value.trim().to_owned());
    }
    if headers.contains_key("transfer-encoding") {
        return Err("Invalid request length".to_owned());
    }
    let content_length = headers
        .get("content-length")
        .map_or(Ok(0_usize), |value| value.parse::<usize>())
        .map_err(|_| "Invalid request length".to_owned())?;
    if header_end + content_length > MAXIMUM_REQUEST_BYTES {
        return Err("Request is too large".to_owned());
    }
    while request.len() < header_end + content_length {
        let count = stream
            .read(&mut chunk)
            .map_err(|error| format!("Unable to read request body: {error}"))?;
        if count == 0 {
            return Err("Malformed request body".to_owned());
        }
        request.extend_from_slice(&chunk[..count]);
    }
    Ok(HttpRequest {
        method,
        path,
        headers,
        body: request[header_end..header_end + content_length].to_vec(),
    })
}

fn send_json(stream: &mut TcpStream, status: u16, body: Value) -> Result<(), String> {
    let payload = body.to_string();
    let reason = match status {
        200 => "OK",
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        409 => "Conflict",
        503 => "Service Unavailable",
        _ => "Error",
    };
    let response = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json; charset=utf-8\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
        payload.len()
    );
    stream
        .write_all(response.as_bytes())
        .map_err(|error| format!("Unable to write response: {error}"))
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::TcpStream;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use serde_json::json;

    use super::{ApiCommand, RemoteApiServer};

    #[test]
    fn serves_status_and_capture_commands() {
        let status = Arc::new(Mutex::new(json!({"application": "PlanetCapture"})));
        let (server, commands) =
            RemoteApiServer::start(0, Arc::clone(&status), None).expect("start API");
        let response = request(
            server.port(),
            "GET /api/v1/status HTTP/1.1\r\nHost: localhost\r\n\r\n",
        );
        assert!(response.starts_with("HTTP/1.1 200 OK"));
        assert!(response.contains("\"application\":\"PlanetCapture\""));

        let request_thread = std::thread::spawn(move || {
            request(
                server.port(),
                "POST /api/v1/capture/start HTTP/1.1\r\nHost: localhost\r\nContent-Length: 0\r\n\r\n",
            )
        });
        let command = commands
            .recv_timeout(Duration::from_secs(2))
            .expect("capture command");
        let ApiCommand::StartCapture { reply } = command else {
            panic!("unexpected API command");
        };
        reply
            .send(super::CommandResponse::success("Capture started"))
            .unwrap();
        let response = request_thread.join().unwrap();
        assert!(response.starts_with("HTTP/1.1 200 OK"));
        assert!(response.contains("\"ok\":true"));
    }

    #[test]
    fn accepts_authenticated_json_automation_body() {
        let status = Arc::new(Mutex::new(json!({})));
        let (server, commands) =
            RemoteApiServer::start(0, status, Some("automation-token".to_owned()))
                .expect("start API");
        let body = r#"{"action":"script","parameters":{"script":"CAPTURE_FRAMES 1"}}"#;
        let request_text = format!(
            "POST /api/v1/automation/run HTTP/1.1\r\nHost: localhost\r\nX-PlanetCapture-Token: automation-token\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        let port = server.port();
        let request_thread = std::thread::spawn(move || request(port, &request_text));
        let command = commands
            .recv_timeout(Duration::from_secs(2))
            .expect("automation command");
        let ApiCommand::Automation { route, body, reply } = command else {
            panic!("unexpected API command");
        };
        assert_eq!(route, "run");
        assert_eq!(body["action"], "script");
        let mut response = super::CommandResponse::success("accepted");
        response.result = json!({"job": {"phase": "running"}});
        reply.send(response).unwrap();
        let response = request_thread.join().unwrap();
        assert!(response.starts_with("HTTP/1.1 200 OK"));
        assert!(response.contains("\"phase\":\"running\""));
    }

    fn request(port: u16, request: &str) -> String {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect API");
        stream
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        stream.write_all(request.as_bytes()).unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).unwrap();
        response
    }
}
