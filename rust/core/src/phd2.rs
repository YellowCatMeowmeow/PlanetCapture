use std::io::{ErrorKind, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SettlePhase {
    #[default]
    Idle,
    Pending,
    Succeeded,
    Failed,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Phd2Snapshot {
    pub app_state: String,
    pub last_event: String,
    pub last_error: String,
    pub settle_phase: SettlePhase,
    pub settle_distance: f64,
    pub settle_elapsed_seconds: f64,
    pub settle_required_seconds: f64,
    pub settle_star_locked: bool,
    pub settle_total_frames: i64,
    pub settle_dropped_frames: i64,
    pub guide_steps: u64,
    pub lock_updates: u64,
    pub lock_position: Option<(f64, f64)>,
}

impl Default for Phd2Snapshot {
    fn default() -> Self {
        Self {
            app_state: "Stopped".to_owned(),
            last_event: String::new(),
            last_error: String::new(),
            settle_phase: SettlePhase::Idle,
            settle_distance: 0.0,
            settle_elapsed_seconds: 0.0,
            settle_required_seconds: 0.0,
            settle_star_locked: false,
            settle_total_frames: 0,
            settle_dropped_frames: 0,
            guide_steps: 0,
            lock_updates: 0,
            lock_position: None,
        }
    }
}

impl Phd2Snapshot {
    pub fn is_pulse_guiding(&self) -> bool {
        matches!(self.app_state.as_str(), "Guiding" | "LostLock")
            || self.settle_phase == SettlePhase::Pending
    }

    pub fn reset(&mut self) {
        *self = Self::default();
    }

    fn set_app_state(&mut self, state: &str) {
        if !state.is_empty() {
            self.app_state = state.to_owned();
        }
    }

    fn begin_settle(&mut self) {
        self.settle_phase = SettlePhase::Pending;
        self.last_error.clear();
        self.settle_distance = 0.0;
        self.settle_elapsed_seconds = 0.0;
        self.settle_required_seconds = 0.0;
        self.settle_star_locked = false;
        self.settle_total_frames = 0;
        self.settle_dropped_frames = 0;
    }

    fn fail_settle(&mut self, error: impl Into<String>) {
        self.settle_phase = SettlePhase::Failed;
        self.last_error = error.into();
    }

    fn consume_event(&mut self, message: &Value) -> bool {
        let Some(event) = message.get("Event").and_then(Value::as_str) else {
            return false;
        };
        self.last_event = event.to_owned();
        if event == "GuideStep" {
            self.guide_steps = self.guide_steps.wrapping_add(1);
        }
        if event == "LockPositionSet"
            && let (Some(x), Some(y)) = (
                message.get("X").and_then(Value::as_f64),
                message.get("Y").and_then(Value::as_f64),
            )
        {
            self.lock_position = Some((x, y));
            self.lock_updates = self.lock_updates.wrapping_add(1);
        } else if event == "LockPositionLost" {
            self.lock_position = None;
            self.lock_updates = self.lock_updates.wrapping_add(1);
        }

        match event {
            "AppState" => {
                self.set_app_state(string_member(message, "State").unwrap_or_default());
            }
            "GuideStep" | "StartGuiding" | "Resumed" => {
                self.app_state = "Guiding".to_owned();
            }
            "Paused" => self.app_state = "Paused".to_owned(),
            "StartCalibration" | "Calibrating" => {
                self.app_state = "Calibrating".to_owned();
            }
            "LoopingExposures" => self.app_state = "Looping".to_owned(),
            "LoopingExposuresStopped" | "GuidingStopped" => {
                self.app_state = "Stopped".to_owned();
            }
            "StarSelected" => self.app_state = "Selected".to_owned(),
            "StarLost" | "LockPositionLost" => {
                self.app_state = "LostLock".to_owned();
                self.last_error = string_member(message, "Status")
                    .filter(|value| !value.is_empty())
                    .unwrap_or("Guide star lost")
                    .to_owned();
            }
            "SettleBegin" => self.begin_settle(),
            "Settling" => {
                self.settle_phase = SettlePhase::Pending;
                self.settle_distance = number_member(message, "Distance");
                self.settle_elapsed_seconds = number_member(message, "Time");
                self.settle_required_seconds = number_member(message, "SettleTime");
                self.settle_star_locked = bool_member(message, "StarLocked");
            }
            "SettleDone" => {
                let status = message.get("Status").and_then(Value::as_i64).unwrap_or(-1);
                self.settle_phase = if status == 0 {
                    SettlePhase::Succeeded
                } else {
                    SettlePhase::Failed
                };
                self.last_error = string_member(message, "Error")
                    .unwrap_or_default()
                    .to_owned();
                self.settle_total_frames = integer_member(message, "TotalFrames");
                self.settle_dropped_frames = integer_member(message, "DroppedFrames");
            }
            "CalibrationFailed" => {
                self.app_state = "Stopped".to_owned();
                self.last_error = string_member(message, "Reason")
                    .unwrap_or_default()
                    .to_owned();
                if self.settle_phase == SettlePhase::Pending {
                    self.settle_phase = SettlePhase::Failed;
                }
            }
            "Alert" => {
                if matches!(string_member(message, "Type"), Some("warning" | "error")) {
                    self.last_error = string_member(message, "Msg").unwrap_or_default().to_owned();
                }
            }
            _ => {}
        }
        true
    }
}

#[derive(Debug, thiserror::Error, Clone, PartialEq, Eq)]
#[error("{0}")]
pub struct Phd2Error(pub String);

pub type Phd2Result<T = Value> = Result<T, Phd2Error>;

enum WorkerCommand {
    SetConnected {
        request_id: u64,
        connected: bool,
    },
    Request {
        request_id: u64,
        method: String,
        parameters: Value,
        timeout: Duration,
    },
    Shutdown,
}

#[derive(Debug)]
pub enum Phd2Event {
    Opened(Result<Phd2Snapshot, Phd2Error>),
    State(Phd2Snapshot),
    Response { request_id: u64, result: Phd2Result },
    Closed(Phd2Error),
}

pub struct Phd2Worker {
    commands: Sender<WorkerCommand>,
    events: Receiver<Phd2Event>,
    join: Option<JoinHandle<()>>,
}

impl Phd2Worker {
    pub fn spawn(port: u16) -> Result<Self, Phd2Error> {
        let (command_tx, command_rx) = channel();
        let (event_tx, event_rx) = channel();
        let join = thread::Builder::new()
            .name("planetcapture-phd2".to_owned())
            .spawn(move || worker_loop(port, command_rx, event_tx))
            .map_err(|error| Phd2Error(format!("无法启动 PHD2 工作线程：{error}")))?;
        Ok(Self {
            commands: command_tx,
            events: event_rx,
            join: Some(join),
        })
    }

    pub fn set_connected(&self, request_id: u64, connected: bool) -> Phd2Result<()> {
        self.send(WorkerCommand::SetConnected {
            request_id,
            connected,
        })
    }

    pub fn request(
        &self,
        request_id: u64,
        method: impl Into<String>,
        parameters: Value,
    ) -> Phd2Result<()> {
        self.request_with_timeout(request_id, method, parameters, Duration::from_secs(4))
    }

    pub fn request_with_timeout(
        &self,
        request_id: u64,
        method: impl Into<String>,
        parameters: Value,
        timeout: Duration,
    ) -> Phd2Result<()> {
        self.send(WorkerCommand::Request {
            request_id,
            method: method.into(),
            parameters,
            timeout,
        })
    }

    pub fn try_recv(&self) -> Option<Phd2Event> {
        self.events.try_recv().ok()
    }

    fn send(&self, command: WorkerCommand) -> Phd2Result<()> {
        self.commands
            .send(command)
            .map_err(|_| Phd2Error("PHD2 工作线程已经停止".to_owned()))
    }
}

impl Drop for Phd2Worker {
    fn drop(&mut self) {
        let _ = self.commands.send(WorkerCommand::Shutdown);
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

fn worker_loop(port: u16, commands: Receiver<WorkerCommand>, events: Sender<Phd2Event>) {
    let address = SocketAddr::from(([127, 0, 0, 1], port));
    let stream = match TcpStream::connect_timeout(&address, Duration::from_millis(1_500)) {
        Ok(stream) => stream,
        Err(error) => {
            let _ = events.send(Phd2Event::Opened(Err(Phd2Error(format!(
                "无法连接 PHD2 127.0.0.1:{port}：{error}"
            )))));
            return;
        }
    };
    if let Err(error) = stream.set_nonblocking(true) {
        let _ = events.send(Phd2Event::Opened(Err(Phd2Error(format!(
            "无法设置 PHD2 连接为非阻塞：{error}"
        )))));
        return;
    }
    let mut stream = stream;
    let mut state = Phd2Snapshot::default();
    let mut buffer = Vec::new();
    let mut next_id = 1_u64;
    let initial = send_request(
        &mut stream,
        &mut buffer,
        &mut state,
        &events,
        &mut next_id,
        "get_app_state",
        Value::Object(Default::default()),
        Duration::from_secs(2),
    );
    match initial {
        Ok(value) => {
            if let Some(app_state) = value.as_str() {
                state.set_app_state(app_state);
            }
            let _ = events.send(Phd2Event::Opened(Ok(state.clone())));
        }
        Err(error) => {
            let _ = events.send(Phd2Event::Opened(Err(error)));
            return;
        }
    }

    let mut connected = true;
    while connected {
        loop {
            match read_messages(&mut stream, &mut buffer, None, &mut state, &events) {
                Ok(_) => {}
                Err(error) => {
                    let _ = events.send(Phd2Event::Closed(error));
                    return;
                }
            }
            if buffer.is_empty() {
                break;
            }
        }
        let command = match commands.recv_timeout(Duration::from_millis(20)) {
            Ok(command) => command,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
        };
        match command {
            WorkerCommand::SetConnected {
                request_id,
                connected: requested,
            } => {
                if requested {
                    let _ = events.send(Phd2Event::Response {
                        request_id,
                        result: Ok(json!(state.app_state)),
                    });
                } else {
                    state.begin_settle();
                    let result = send_request(
                        &mut stream,
                        &mut buffer,
                        &mut state,
                        &events,
                        &mut next_id,
                        "stop_capture",
                        Value::Object(Default::default()),
                        Duration::from_secs(2),
                    );
                    let _ = events.send(Phd2Event::Response { request_id, result });
                    connected = false;
                }
            }
            WorkerCommand::Request {
                request_id,
                method,
                parameters,
                timeout,
            } => {
                let settles = matches!(method.as_str(), "guide" | "dither");
                if settles {
                    state.begin_settle();
                }
                let result = send_request(
                    &mut stream,
                    &mut buffer,
                    &mut state,
                    &events,
                    &mut next_id,
                    &method,
                    parameters,
                    timeout,
                );
                if result.is_err() && settles {
                    state.fail_settle("PHD2 导星命令失败");
                    let _ = events.send(Phd2Event::State(state.clone()));
                }
                if method == "stop_capture" && result.is_ok() {
                    state.set_app_state("Stopped");
                    let _ = events.send(Phd2Event::State(state.clone()));
                }
                let _ = events.send(Phd2Event::Response { request_id, result });
            }
            WorkerCommand::Shutdown => connected = false,
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn send_request(
    stream: &mut TcpStream,
    buffer: &mut Vec<u8>,
    state: &mut Phd2Snapshot,
    events: &Sender<Phd2Event>,
    next_id: &mut u64,
    method: &str,
    parameters: Value,
    timeout: Duration,
) -> Phd2Result {
    let request_id = *next_id;
    *next_id = next_id.wrapping_add(1);
    let mut payload = json!({
        "jsonrpc": "2.0",
        "method": method,
        "id": request_id,
        "params": parameters,
    })
    .to_string()
    .into_bytes();
    payload.push(b'\n');
    write_all_nonblocking(stream, &payload, Duration::from_millis(750))?;
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if let Some(response) = read_messages(stream, buffer, Some(request_id), state, events)? {
            return response_value(method, response);
        }
        thread::sleep(Duration::from_millis(5));
    }
    Err(Phd2Error(format!("等待 PHD2 {method} 响应超时")))
}

fn write_all_nonblocking(
    stream: &mut TcpStream,
    mut payload: &[u8],
    timeout: Duration,
) -> Phd2Result<()> {
    let deadline = Instant::now() + timeout;
    while !payload.is_empty() {
        match stream.write(payload) {
            Ok(0) => {
                return Err(Phd2Error("写入 PHD2 连接时对端已关闭".to_owned()));
            }
            Ok(written) => payload = &payload[written..],
            Err(error) if error.kind() == ErrorKind::WouldBlock => {
                if Instant::now() >= deadline {
                    return Err(Phd2Error("发送 PHD2 命令超时".to_owned()));
                }
                thread::sleep(Duration::from_millis(2));
            }
            Err(error) => {
                return Err(Phd2Error(format!("发送 PHD2 命令失败：{error}")));
            }
        }
    }
    Ok(())
}

fn read_messages(
    stream: &mut TcpStream,
    buffer: &mut Vec<u8>,
    pending_request: Option<u64>,
    state: &mut Phd2Snapshot,
    events: &Sender<Phd2Event>,
) -> Phd2Result<Option<Value>> {
    let mut response = None;
    let mut chunk = [0_u8; 8192];
    let mut disconnected = false;
    loop {
        match stream.read(&mut chunk) {
            Ok(0) => {
                disconnected = true;
                break;
            }
            Ok(count) => buffer.extend_from_slice(&chunk[..count]),
            Err(error) if error.kind() == ErrorKind::WouldBlock => break,
            Err(error) => {
                return Err(Phd2Error(format!("读取 PHD2 消息失败：{error}")));
            }
        }
    }
    while let Some(newline) = buffer.iter().position(|byte| *byte == b'\n') {
        let line: Vec<_> = buffer.drain(..=newline).collect();
        let line = &line[..line.len().saturating_sub(1)];
        let line = trim_ascii(line);
        if line.is_empty() {
            continue;
        }
        let message: Value = serde_json::from_slice(line)
            .map_err(|error| Phd2Error(format!("PHD2 返回了无效 JSON：{error}")))?;
        if let Some(id) = message.get("id").and_then(Value::as_u64) {
            if Some(id) == pending_request {
                response = Some(message);
            }
            continue;
        }
        if state.consume_event(&message) {
            let _ = events.send(Phd2Event::State(state.clone()));
        }
    }
    if disconnected && response.is_none() {
        return Err(Phd2Error("PHD2 连接已关闭".to_owned()));
    }
    Ok(response)
}

fn response_value(method: &str, response: Value) -> Phd2Result {
    if let Some(error) = response.get("error") {
        let code = error.get("code").and_then(Value::as_i64).unwrap_or(-1);
        let message = error
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("未知错误");
        return Err(Phd2Error(format!(
            "PHD2 {method} 失败（{code}）：{message}"
        )));
    }
    response
        .get("result")
        .cloned()
        .ok_or_else(|| Phd2Error(format!("PHD2 {method} 返回缺少 result")))
}

fn trim_ascii(mut value: &[u8]) -> &[u8] {
    while value.first().is_some_and(u8::is_ascii_whitespace) {
        value = &value[1..];
    }
    while value.last().is_some_and(u8::is_ascii_whitespace) {
        value = &value[..value.len() - 1];
    }
    value
}

fn string_member<'a>(value: &'a Value, member: &str) -> Option<&'a str> {
    value.get(member).and_then(Value::as_str)
}

fn number_member(value: &Value, member: &str) -> f64 {
    value.get(member).and_then(Value::as_f64).unwrap_or(0.0)
}

fn bool_member(value: &Value, member: &str) -> bool {
    value.get(member).and_then(Value::as_bool).unwrap_or(false)
}

fn integer_member(value: &Value, member: &str) -> i64 {
    value.get(member).and_then(Value::as_i64).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::time::{Duration, Instant};

    use super::{Phd2Event, Phd2Snapshot, Phd2Worker, SettlePhase};
    use serde_json::json;

    #[test]
    fn tracks_guide_and_settle_events() {
        let mut state = Phd2Snapshot::default();
        assert!(state.consume_event(&json!({"Event": "StartGuiding"})));
        assert_eq!(state.app_state, "Guiding");
        assert!(state.consume_event(&json!({
            "Event": "Settling",
            "Distance": 0.8,
            "Time": 2.5,
            "SettleTime": 8.0,
            "StarLocked": true
        })));
        assert_eq!(state.settle_phase, SettlePhase::Pending);
        assert_eq!(state.settle_distance, 0.8);
        assert!(state.is_pulse_guiding());
    }

    #[test]
    fn records_settle_completion_and_lock_position() {
        let mut state = Phd2Snapshot::default();
        state.consume_event(&json!({
            "Event": "LockPositionSet",
            "X": 123.5,
            "Y": 88.0
        }));
        state.consume_event(&json!({
            "Event": "SettleDone",
            "Status": 0,
            "TotalFrames": 12,
            "DroppedFrames": 1
        }));
        assert_eq!(state.lock_position, Some((123.5, 88.0)));
        assert_eq!(state.settle_phase, SettlePhase::Succeeded);
        assert_eq!(state.settle_total_frames, 12);
        assert_eq!(state.lock_updates, 1);
    }

    #[test]
    fn worker_handshakes_and_exchanges_guide_commands() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind fake PHD2");
        let port = listener.local_addr().expect("listener address").port();
        let server = std::thread::spawn(move || {
            let (socket, _) = listener.accept().expect("accept worker");
            let mut reader = BufReader::new(socket.try_clone().expect("clone socket"));
            let mut writer = socket;

            let first = read_json_line(&mut reader);
            assert_eq!(first["method"], "get_app_state");
            write_json_line(
                &mut writer,
                json!({"jsonrpc": "2.0", "id": first["id"], "result": "Stopped"}),
            );
            write_json_line(
                &mut writer,
                json!({"Event": "AppState", "State": "Stopped"}),
            );

            let second = read_json_line(&mut reader);
            assert_eq!(second["method"], "guide");
            write_json_line(
                &mut writer,
                json!({
                    "Event": "Settling",
                    "Distance": 1.25,
                    "Time": 2.0,
                    "SettleTime": 8.0,
                    "StarLocked": true
                }),
            );
            write_json_line(
                &mut writer,
                json!({"jsonrpc": "2.0", "id": second["id"], "result": null}),
            );
        });

        let worker = Phd2Worker::spawn(port).expect("spawn worker");
        let deadline = Instant::now() + Duration::from_secs(3);
        let mut opened = false;
        let mut state_seen = false;
        let mut response_seen = false;
        let mut guide_sent = false;
        while Instant::now() < deadline && !response_seen {
            if let Some(event) = worker.try_recv() {
                match event {
                    Phd2Event::Opened(Ok(snapshot)) => {
                        assert_eq!(snapshot.app_state, "Stopped");
                        opened = true;
                        worker
                            .request(9, "guide", json!({"recalibrate": false}))
                            .expect("send guide");
                        guide_sent = true;
                    }
                    Phd2Event::State(snapshot) => {
                        state_seen |= snapshot.settle_phase == SettlePhase::Pending;
                    }
                    Phd2Event::Response {
                        request_id: 9,
                        result,
                    } => {
                        assert!(result.is_ok(), "guide response failed: {result:?}");
                        response_seen = true;
                    }
                    Phd2Event::Opened(Err(error)) | Phd2Event::Closed(error) => {
                        panic!("PHD2 worker failed: {error}");
                    }
                    Phd2Event::Response { .. } => {}
                }
            } else {
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        assert!(opened && guide_sent && state_seen && response_seen);
        drop(worker);
        server.join().expect("fake PHD2 server");
    }

    fn read_json_line(reader: &mut BufReader<std::net::TcpStream>) -> serde_json::Value {
        let mut line = String::new();
        reader.read_line(&mut line).expect("read JSON line");
        serde_json::from_str(line.trim()).expect("parse JSON line")
    }

    fn write_json_line(writer: &mut std::net::TcpStream, value: serde_json::Value) {
        writer
            .write_all(format!("{value}\n").as_bytes())
            .expect("write JSON line");
        writer.flush().expect("flush JSON line");
    }
}
