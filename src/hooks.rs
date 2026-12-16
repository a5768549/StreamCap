//! Native Rust lifecycle hooks replacing legacy Python plugin callbacks.
//! Extension points are strictly opt-in via config.txt and never run downloaded code.
use crate::config::{Room, Settings};
use anyhow::{ensure, Result};
use chrono::Utc;
use serde_json::{json, Value};
use std::{
    fs::{self, OpenOptions},
    io::Write,
    net::IpAddr,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};
use url::Url;

#[derive(Clone, Debug)]
pub struct Event {
    pub kind: &'static str,
    pub gui: Option<bool>,
    pub room_id: Option<String>,
    pub room_name: Option<String>,
    pub platform: Option<String>,
    pub path: Option<String>,
    pub message: Option<String>,
}

impl Event {
    pub fn open(gui: bool) -> Self {
        Self {
            kind: "open",
            gui: Some(gui),
            room_id: None,
            room_name: None,
            platform: None,
            path: None,
            message: None,
        }
    }

    pub fn loaded(gui: bool) -> Self {
        Self {
            kind: "loaded",
            gui: Some(gui),
            room_id: None,
            room_name: None,
            platform: None,
            path: None,
            message: None,
        }
    }

    pub fn live_start(room: &Room, path: &Path) -> Self {
        Self {
            kind: "live_start",
            gui: None,
            room_id: Some(room.id.clone()),
            room_name: Some(room.name.clone()),
            platform: Some(room.platform.clone()),
            path: Some(path.to_string_lossy().into_owned()),
            message: None,
        }
    }

    pub fn live_end(room: &Room, path: &Path) -> Self {
        Self {
            kind: "live_end",
            gui: None,
            room_id: Some(room.id.clone()),
            room_name: Some(room.name.clone()),
            platform: Some(room.platform.clone()),
            path: Some(path.to_string_lossy().into_owned()),
            message: None,
        }
    }

    pub fn error(room: Option<&Room>, message: impl Into<String>) -> Self {
        Self {
            kind: "error",
            gui: None,
            room_id: room.map(|r| r.id.clone()),
            room_name: room.map(|r| r.name.clone()),
            platform: room.map(|r| r.platform.clone()),
            path: None,
            message: Some(message.into()),
        }
    }

    pub fn close() -> Self {
        Self {
            kind: "close",
            gui: None,
            room_id: None,
            room_name: None,
            platform: None,
            path: None,
            message: None,
        }
    }

    fn payload(&self, ts: i64) -> Value {
        let mut obj = serde_json::Map::new();
        obj.insert("event".into(), json!(self.kind));
        obj.insert("ts".into(), json!(ts));
        if let Some(gui) = self.gui {
            obj.insert("gui".into(), json!(gui));
        }
        if let Some(id) = &self.room_id {
            obj.insert("room_id".into(), json!(id));
        }
        if let Some(name) = &self.room_name {
            obj.insert("room_name".into(), json!(name));
        }
        if let Some(platform) = &self.platform {
            obj.insert("platform".into(), json!(platform));
        }
        if let Some(path) = &self.path {
            obj.insert("path".into(), json!(path));
        }
        if let Some(message) = &self.message {
            obj.insert("message".into(), json!(message));
        }
        Value::Object(obj)
    }
}

pub fn validate_webhook_url(raw: &str) -> Result<Url> {
    let url = Url::parse(raw.trim())?;
    ensure!(
        url.scheme() == "http" && url.username().is_empty() && url.password().is_none(),
        "lifecycle_webhook must be a local HTTP URL without credentials"
    );
    let host = url.host_str().unwrap_or_default();
    let is_loopback = host.eq_ignore_ascii_case("localhost")
        || host
            .trim_matches(['[', ']'])
            .parse::<IpAddr>()
            .is_ok_and(|ip| ip.is_loopback());
    ensure!(is_loopback, "lifecycle_webhook must target loopback only");
    Ok(url)
}

fn validate_command_path(root: &Path, raw: &str) -> Result<PathBuf> {
    let trimmed = raw.trim();
    ensure!(
        !trimmed.is_empty() && !trimmed.contains("://") && !trimmed.contains(['\r', '\n', '\0']),
        "invalid lifecycle_command"
    );
    let path = Path::new(trimmed);
    #[cfg(windows)]
    ensure!(
        !trimmed.starts_with("\\\\")
            && !trimmed.starts_with("//")
            && path
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("exe")),
        "lifecycle_command requires a local .exe"
    );
    let full = if path.is_absolute() {
        path.to_owned()
    } else {
        root.join(path)
    };
    let meta = fs::symlink_metadata(&full)?;
    ensure!(
        meta.is_file() && !meta.file_type().is_symlink(),
        "lifecycle_command must be an existing regular local file"
    );
    Ok(full)
}

fn append_log(root: &Path, raw_path: &str, payload: &Value) -> Result<()> {
    let trimmed = raw_path.trim();
    if trimmed.is_empty() {
        return Ok(());
    }
    let path = Path::new(trimmed);
    let target = if path.is_absolute() {
        path.to_owned()
    } else {
        root.join(path)
    };
    if let Ok(meta) = fs::symlink_metadata(&target) {
        ensure!(
            meta.is_file() && !meta.file_type().is_symlink(),
            "lifecycle_log must not be a symlink or directory"
        );
    }
    if let Some(parent) = target.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }
    let mut file = OpenOptions::new().create(true).append(true).open(&target)?;
    writeln!(file, "{payload}")?;
    file.flush()?;
    Ok(())
}

fn run_command(exe: &Path, event: &Event, ts: i64) -> Result<()> {
    let mut cmd = Command::new(exe);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .env("STREAMCAP_EVENT", event.kind)
        .env("STREAMCAP_TS", ts.to_string());
    if let Some(gui) = event.gui {
        cmd.env("STREAMCAP_GUI", if gui { "1" } else { "0" });
    }
    if let Some(id) = &event.room_id {
        cmd.env("STREAMCAP_ROOM_ID", id);
    }
    if let Some(name) = &event.room_name {
        cmd.env("STREAMCAP_ROOM_NAME", name);
    }
    if let Some(platform) = &event.platform {
        cmd.env("STREAMCAP_PLATFORM", platform);
    }
    if let Some(path) = &event.path {
        cmd.env("STREAMCAP_PATH", path);
    }
    if let Some(msg) = &event.message {
        cmd.env("STREAMCAP_MESSAGE", msg);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let mut child = cmd.spawn()?;
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if child.try_wait()?.is_some() {
            return Ok(());
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            anyhow::bail!("lifecycle_command timed out");
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

async fn post_webhook(url: Url, payload: Value) -> Result<()> {
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(2))
        .timeout(Duration::from_secs(3))
        .build()?;
    client
        .post(url)
        .json(&payload)
        .send()
        .await?
        .error_for_status()?;
    Ok(())
}

/// Dispatch one lifecycle event synchronously for local JSONL logging, and asynchronously
/// (or with a short bounded wait on `close`) for configured local webhook / command hooks.
pub fn emit(root: &Path, cfg: &Settings, event: Event) {
    let ts = Utc::now().timestamp();
    let payload = event.payload(ts);
    tracing::debug!(event = event.kind, "lifecycle event");
    if !cfg.lifecycle_log.trim().is_empty() {
        if let Err(err) = append_log(root, &cfg.lifecycle_log, &payload) {
            tracing::warn!(event = event.kind, %err, "lifecycle_log failed");
        }
    }
    let webhook = cfg.lifecycle_webhook.trim();
    if !webhook.is_empty() {
        match validate_webhook_url(webhook) {
            Ok(url) => {
                let body = payload.clone();
                if let Ok(handle) = tokio::runtime::Handle::try_current() {
                    handle.spawn(async move {
                        if let Err(err) = post_webhook(url, body).await {
                            tracing::warn!(%err, "lifecycle_webhook failed");
                        }
                    });
                }
            }
            Err(err) => tracing::warn!(%err, "ignoring invalid lifecycle_webhook"),
        }
    }
    let command = cfg.lifecycle_command.trim();
    if !command.is_empty() {
        match validate_command_path(root, command) {
            Ok(exe) => {
                let ev = event.clone();
                std::thread::spawn(move || {
                    if let Err(err) = run_command(&exe, &ev, ts) {
                        tracing::warn!(event = ev.kind, %err, "lifecycle_command failed");
                    }
                });
            }
            Err(err) => tracing::warn!(%err, "ignoring invalid lifecycle_command"),
        }
    }
}

/// Emit `close` with a short bounded flush for webhook delivery during shutdown.
pub async fn emit_close(root: &Path, cfg: &Settings) {
    let event = Event::close();
    let ts = Utc::now().timestamp();
    let payload = event.payload(ts);
    if !cfg.lifecycle_log.trim().is_empty() {
        if let Err(err) = append_log(root, &cfg.lifecycle_log, &payload) {
            tracing::warn!(%err, "lifecycle_log close failed");
        }
    }
    let webhook = cfg.lifecycle_webhook.trim();
    if !webhook.is_empty() {
        if let Ok(url) = validate_webhook_url(webhook) {
            let _ =
                tokio::time::timeout(Duration::from_secs(2), post_webhook(url, payload.clone()))
                    .await;
        }
    }
    let command = cfg.lifecycle_command.trim();
    if !command.is_empty() {
        if let Ok(exe) = validate_command_path(root, command) {
            let _ = tokio::time::timeout(
                Duration::from_secs(3),
                tokio::task::spawn_blocking(move || run_command(&exe, &event, ts)),
            )
            .await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[tokio::test]
    async fn lifecycle_log_and_loopback_webhook_capture_all_events() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let server = tokio::spawn(async move {
            let mut bodies = Vec::new();
            for _ in 0..2 {
                let (mut sock, _) = listener.accept().await.unwrap();
                let mut buf = vec![0u8; 4096];
                let n = sock.read(&mut buf).await.unwrap();
                bodies.push(String::from_utf8_lossy(&buf[..n]).into_owned());
                sock.write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                )
                .await
                .unwrap();
            }
            bodies
        });

        let cfg = Settings {
            lifecycle_log: "logs/events.jsonl".into(),
            lifecycle_webhook: format!("http://{addr}/hook"),
            ..Settings::default()
        };
        let room = Room {
            id: "123".into(),
            name: "主播".into(),
            ..Room::default()
        };
        emit(tmp.path(), &cfg, Event::open(false));
        emit_close(tmp.path(), &cfg).await;
        let received = tokio::time::timeout(Duration::from_secs(5), server).await??;
        assert!(received.iter().any(|r| r.contains("\"event\":\"open\"")));
        assert!(received.iter().any(|r| r.contains("\"event\":\"close\"")));

        emit(
            tmp.path(),
            &Settings {
                lifecycle_log: "logs/events.jsonl".into(),
                ..Settings::default()
            },
            Event::live_start(&room, Path::new("download/主播/a.flv")),
        );
        let lines: Vec<Value> = fs::read_to_string(tmp.path().join("logs/events.jsonl"))?
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[0]["event"], "open");
        assert_eq!(lines[1]["event"], "close");
        assert_eq!(lines[2]["event"], "live_start");
        assert_eq!(lines[2]["room_id"], "123");
        Ok(())
    }

    #[test]
    fn rejects_remote_webhooks_and_missing_commands() {
        assert!(validate_webhook_url("https://example.invalid/hook").is_err());
        assert!(validate_webhook_url("http://192.168.1.1:8080/hook").is_err());
        assert!(validate_webhook_url("http://user:pass@127.0.0.1:8080/hook").is_err());
        assert!(validate_webhook_url("http://127.0.0.1:8080/hook").is_ok());
        let tmp = tempfile::tempdir().unwrap();
        assert!(validate_command_path(tmp.path(), "https://example.invalid/a.exe").is_err());
        assert!(validate_command_path(tmp.path(), "nonexistent.exe").is_err());
    }
}
