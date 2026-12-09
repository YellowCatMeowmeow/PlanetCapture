use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::path::Path;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Deserialize)]
pub struct AutomationCatalog {
    #[serde(default)]
    pub version: u32,
    #[serde(default)]
    pub profiles: Vec<String>,
    #[serde(default, rename = "selectedProfile")]
    pub selected_profile: String,
    #[serde(default)]
    pub actions: Vec<AutomationAction>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct AutomationAction {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub fields: Vec<Value>,
    #[serde(default)]
    pub available: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApiResponse {
    pub ok: bool,
    #[serde(default)]
    pub message: String,
    #[serde(default)]
    pub error: String,
    #[serde(flatten)]
    pub payload: Value,
}

pub fn launch_planetcapture(executable: &Path, port: u16, token: &str) -> Result<(), String> {
    if !executable.is_file() {
        return Err("请在软件路径中选择随本启动器提供的 PlanetCapture.exe".to_owned());
    }
    Command::new(executable)
        .arg("--automation-port")
        .arg(port.to_string())
        .current_dir(executable.parent().unwrap_or_else(|| Path::new(".")))
        .env("PLANETCAPTURE_AUTOMATION_TOKEN", token)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| format!("PlanetCapture 启动失败：{error}"))?;
    Ok(())
}

pub fn wait_catalog(
    port: u16,
    token: &str,
    attempts: usize,
    interval: Duration,
) -> Result<AutomationCatalog, String> {
    let mut last_error = String::new();
    for _ in 0..attempts.max(1) {
        match catalog(port, token) {
            Ok(catalog) => return Ok(catalog),
            Err(error) => {
                last_error = error;
                thread::sleep(interval);
            }
        }
    }
    Err(format!("等待 PlanetCapture 接口超时：{last_error}"))
}

pub fn catalog(port: u16, token: &str) -> Result<AutomationCatalog, String> {
    let response = request(port, token, "GET", "catalog", None)?;
    if !response.ok {
        return Err(response_message(&response));
    }
    let payload = response.payload;
    serde_json::from_value(payload).map_err(|error| format!("动作目录格式无效：{error}"))
}

pub fn run_action(
    port: u16,
    token: &str,
    action: &str,
    parameters: &Value,
) -> Result<ApiResponse, String> {
    request(
        port,
        token,
        "POST",
        "run",
        Some(&json!({"action": action, "parameters": parameters})),
    )
}

pub fn job(port: u16, token: &str) -> Result<ApiResponse, String> {
    request(port, token, "GET", "job", None)
}

pub fn wait_job(
    port: u16,
    token: &str,
    id: &str,
    timeout: Duration,
) -> Result<ApiResponse, String> {
    let started = Instant::now();
    let mut consecutive_errors = 0;
    while started.elapsed() < timeout {
        match job(port, token) {
            Ok(response) if response.ok => {
                consecutive_errors = 0;
                let job = response
                    .payload
                    .get("job")
                    .and_then(Value::as_object)
                    .ok_or_else(|| "PlanetCapture 未返回自动化任务".to_owned())?;
                if job.get("id").and_then(Value::as_str) != Some(id) {
                    return Err("远端任务已改变，后续步骤已停止".to_owned());
                }
                match job.get("phase").and_then(Value::as_str) {
                    Some("completed") => return Ok(response),
                    Some("failed") => {
                        return Err(job
                            .get("message")
                            .and_then(Value::as_str)
                            .unwrap_or("远端动作失败")
                            .to_owned());
                    }
                    _ => {}
                }
            }
            Ok(response) => return Err(response_message(&response)),
            Err(error) => {
                consecutive_errors += 1;
                if consecutive_errors >= 5 {
                    return Err(format!(
                        "连接中断；当前动作可能仍在 PlanetCapture 中执行：{error}"
                    ));
                }
            }
        }
        thread::sleep(Duration::from_millis(500));
    }
    Err("等待 PlanetCapture 动作完成超时".to_owned())
}

pub fn request(
    port: u16,
    token: &str,
    method: &str,
    route: &str,
    body: Option<&Value>,
) -> Result<ApiResponse, String> {
    let body = body
        .map(serde_json::to_vec)
        .transpose()
        .map_err(|error| error.to_string())?
        .unwrap_or_default();
    let address = format!("127.0.0.1:{port}");
    let socket = address
        .to_socket_addrs()
        .map_err(|error| error.to_string())?
        .next()
        .ok_or_else(|| "本机端口地址无效".to_owned())?;
    let mut stream = TcpStream::connect_timeout(&socket, Duration::from_secs(3))
        .map_err(|error| format!("无法连接 PlanetCapture 本机接口：{error}"))?;
    stream
        .set_read_timeout(Some(Duration::from_secs(12)))
        .map_err(|error| error.to_string())?;
    stream
        .set_write_timeout(Some(Duration::from_secs(12)))
        .map_err(|error| error.to_string())?;
    let header = format!(
        "{method} /api/v1/automation/{route} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nX-PlanetCapture-Token: {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream
        .write_all(header.as_bytes())
        .and_then(|_| stream.write_all(&body))
        .map_err(|error| format!("无法发送 PlanetCapture 请求：{error}"))?;
    let mut response = Vec::new();
    stream
        .read_to_end(&mut response)
        .map_err(|error| format!("无法读取 PlanetCapture 响应：{error}"))?;
    let split = response
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .ok_or_else(|| "PlanetCapture 返回了无效 HTTP 响应".to_owned())?;
    let header = std::str::from_utf8(&response[..split])
        .map_err(|_| "PlanetCapture HTTP 头不是 UTF-8".to_owned())?;
    let status = header
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|value| value.parse::<u16>().ok())
        .ok_or_else(|| "PlanetCapture HTTP 状态无效".to_owned())?;
    let payload = &response[split + 4..];
    let mut parsed: ApiResponse = serde_json::from_slice(payload)
        .map_err(|error| format!("PlanetCapture 返回的 JSON 无效：{error}"))?;
    if status >= 400 && parsed.error.is_empty() {
        parsed.error = format!("HTTP {status}");
    }
    Ok(parsed)
}

fn response_message(response: &ApiResponse) -> String {
    if !response.error.is_empty() {
        response.error.clone()
    } else if !response.message.is_empty() {
        response.message.clone()
    } else {
        "PlanetCapture 请求失败".to_owned()
    }
}

pub fn action_field_values(action: &AutomationAction, previous: Option<&Value>) -> Value {
    let mut result = serde_json::Map::new();
    for field in &action.fields {
        let Some(object) = field.as_object() else {
            continue;
        };
        let Some(name) = object.get("name").and_then(Value::as_str) else {
            continue;
        };
        let value = previous
            .and_then(|previous| previous.get(name))
            .cloned()
            .or_else(|| object.get("value").cloned())
            .unwrap_or(Value::Null);
        result.insert(name.to_owned(), value);
    }
    Value::Object(result)
}

pub fn start_additional_program(path: &Path) -> Result<(), String> {
    if !path.is_file() {
        return Err(format!("附加软件不存在：{}", path.display()));
    }
    Command::new(path)
        .current_dir(path.parent().unwrap_or_else(|| Path::new(".")))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map(|_| ())
        .map_err(|error| format!("附加软件启动失败：{error}"))
}

pub fn open_directory(path: &Path) {
    #[cfg(windows)]
    {
        let _ = Command::new("explorer.exe").arg(path).spawn();
    }
    #[cfg(not(windows))]
    {
        let _ = path;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn reads_an_authenticated_catalog_response() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let worker = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = Vec::new();
            let mut buffer = [0_u8; 4096];
            loop {
                let count = stream.read(&mut buffer).unwrap();
                request.extend_from_slice(&buffer[..count]);
                if request.windows(4).any(|window| window == b"\r\n\r\n") || count == 0 {
                    break;
                }
            }
            assert!(
                String::from_utf8_lossy(&request).contains("X-PlanetCapture-Token: test-token")
            );
            let body = r#"{"ok":true,"version":1,"profiles":["Solar"],"selectedProfile":"Solar","actions":[{"id":"capture","label":"Capture","fields":[],"available":true}]}"#;
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
        });
        let catalog = catalog(port, "test-token").unwrap();
        worker.join().unwrap();
        assert_eq!(catalog.selected_profile, "Solar");
        assert_eq!(catalog.actions[0].id, "capture");
    }
}
