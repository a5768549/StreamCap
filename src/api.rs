//! Typed state behind the existing desktop Promise API. No network control port.
use crate::{
    config::{Settings, Store},
    desktop, hooks,
    library::{self, Recording},
    monitor::{self, Status},
    platform,
    relay::Services,
    render,
};
use anyhow::{bail, ensure, Context, Result};
use chrono::Utc;
use parking_lot::{Mutex, RwLock};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};
use tokio::sync::{Notify, Semaphore};
use tokio_util::{sync::CancellationToken, task::TaskTracker};

#[derive(Clone)]
pub struct App(Arc<Inner>);
pub struct Inner {
    pub(crate) store: RwLock<Store>,
    pub(crate) services: Services,
    pub(crate) stop: CancellationToken,
    pub(crate) status: RwLock<HashMap<String, Status>>,
    pub(crate) changed: Notify,
    task_updated: Notify,
    settings_lock: tokio::sync::Mutex<()>,
    jobs: TaskTracker,
    tasks: Mutex<BTreeMap<u64, Value>>,
    rendering: Mutex<HashSet<PathBuf>>,
    sequence: AtomicU64,
    encoder: Semaphore,
    writable: bool,
    closed: AtomicBool,
}
impl std::ops::Deref for App {
    type Target = Inner;
    fn deref(&self) -> &Inner {
        &self.0
    }
}
fn string(args: &[Value], i: usize) -> &str {
    args.get(i).and_then(Value::as_str).unwrap_or("").trim()
}
fn flag(args: &[Value], i: usize) -> bool {
    args.get(i).and_then(Value::as_bool).unwrap_or(false)
}
fn port(args: &[Value], i: usize) -> Result<u16> {
    args.get(i)
        .and_then(|v| {
            v.as_u64()
                .and_then(|x| u16::try_from(x).ok())
                .or_else(|| v.as_str()?.parse().ok())
        })
        .filter(|p| *p > 0)
        .context("invalid port")
}
fn addresses(host: &str, port: u16, path: &str) -> Vec<Value> {
    let url = |ip: &str| format!("http://{ip}:{port}/{path}");
    if !matches!(host, "0.0.0.0" | "::" | "[::]") {
        let h = if host.contains(':') && !host.starts_with('[') {
            format!("[{host}]")
        } else {
            host.into()
        };
        return vec![json!({"type":"custom","url":url(&h)})];
    }
    let mut list =
        vec![json!({"type":"local","url":url(if host=="0.0.0.0"{"127.0.0.1"}else{"[::1]"})})];
    if host == "0.0.0.0" {
        for iface in if_addrs::get_if_addrs().unwrap_or_default() {
            if let std::net::IpAddr::V4(ip) = iface.ip() {
                if ip.is_loopback()
                    || ip.is_link_local()
                    || ip.is_unspecified()
                    || ip.is_multicast()
                    || matches!(ip.octets(), [198, 18 | 19, _, _])
                {
                    continue;
                }
                let item = json!({"type":"lan","url":url(&ip.to_string())});
                if !list.contains(&item) {
                    list.push(item);
                }
            }
        }
    }
    list
}
impl App {
    pub fn open(root: &Path, create: bool) -> Result<Self> {
        Ok(Self(Arc::new(Inner {
            store: RwLock::new(Store::open(root, create)?),
            services: Services::new(),
            stop: CancellationToken::new(),
            status: RwLock::new(HashMap::new()),
            changed: Notify::new(),
            task_updated: Notify::new(),
            settings_lock: Default::default(),
            jobs: TaskTracker::new(),
            tasks: Default::default(),
            rendering: Default::default(),
            sequence: AtomicU64::new(1),
            encoder: Semaphore::new(1),
            writable: create,
            closed: AtomicBool::new(false),
        })))
    }
    pub fn root(&self) -> PathBuf {
        self.store.read().root.clone()
    }
    pub fn emit_hook(&self, event: hooks::Event) {
        let root = self.root();
        let cfg = self.settings();
        hooks::emit(&root, &cfg, event);
    }
    pub fn language(&self) -> String {
        self.store.read().cfg.language.clone()
    }
    pub fn settings(&self) -> Settings {
        self.store.read().cfg.clone()
    }
    pub fn download(&self) -> PathBuf {
        let db = self.store.read();
        db.cfg.download(&db.root)
    }
    pub fn binary(&self, name: &str) -> PathBuf {
        let db = self.store.read();
        db.cfg.binary(&db.root, name)
    }
    pub async fn start(&self) -> Result<()> {
        let client = reqwest::Client::builder()
            .user_agent(platform::USER_AGENT)
            .no_gzip()
            .connect_timeout(Duration::from_secs(5))
            .build()?;
        if let Err(e) = self
            .services
            .configure(&self.settings(), &self.binary("ffmpeg"))
            .await
        {
            tracing::error!("relay startup: {e}");
        }
        self.jobs.spawn(monitor::supervise(self.clone(), client));
        Ok(())
    }
    pub async fn shutdown(&self) {
        self.stop.cancel();
        self.jobs.close();
        self.jobs.wait().await;
        self.services.shutdown().await;
        if self.writable && !self.closed.swap(true, Ordering::AcqRel) {
            hooks::emit_close(&self.root(), &self.settings()).await;
        }
    }
    fn rooms(&self) -> Value {
        let store = self.store.read();
        let status = self.status.read();
        let now = Utc::now().timestamp();
        Value::Array(store.rooms.iter().map(|room|{
            let started=status.get(&room.id).and_then(|s|s.started);
            json!({"id":room.id,"display_id":room.source_id,"name":room.name,"platform":room.platform,
            "auto_record":room.auto_record,"record_danmu":room.record_danmu,"important":room.important,
            "state":if started.is_some(){"正在录制"}else if room.auto_record{"未直播"}else{"未录制"},
            "recording_seconds":started.map(|v|(now-v).max(0)),"recording_started_at":started})
        }).collect())
    }
    fn runtime(&self) -> Value {
        let store = self.store.read();
        let status = self.status.read();
        let Some((id, s)) = status.iter().max_by_key(|(_, s)| (s.priority(), s.updated)) else {
            return json!({"level":"idle","label":"空闲","detail":"当前没有进行中的录制","updated_at":Utc::now().timestamp()});
        };
        let name = store
            .rooms
            .iter()
            .find(|r| r.id == *id)
            .map(|r| &r.name)
            .unwrap_or(id);
        let (level, label) = match s.state {
            "error" => ("error", "网络异常"),
            "restarting" => ("warn", "网络波动"),
            "recovering" => ("warn", "恢复中"),
            "connecting" => ("active", "连接中"),
            _ => ("ok", "网络稳定"),
        };
        let detail = if s.state == "ok" {
            format!(
                "录制中：{} 个房间",
                status.values().filter(|v| v.started.is_some()).count()
            )
        } else {
            format!("{name}：{}", s.message)
        };
        json!({"level":level,"label":label,"detail":detail,"updated_at":s.updated})
    }
    fn relay_status(&self) -> Value {
        let cfg = self.settings();
        let urls = addresses(&cfg.relay_bind, cfg.relay_port, "live.flv");
        let overlays = if cfg.danmu_overlay_enable {
            addresses(&cfg.danmu_overlay_bind, cfg.danmu_overlay_port, "overlay")
        } else {
            vec![]
        };
        let overlay = overlays
            .first()
            .and_then(|v| v["url"].as_str())
            .unwrap_or("");
        let rooms = self.rooms();
        let targets:Vec<_>=rooms.as_array().unwrap().iter().filter(|r|r["recording_started_at"].is_i64()).map(|r|{
            let id=r["id"].as_str().unwrap_or_default();let active=self.services.active(id);
            let suffix=format!("?room={}",url::form_urlencoded::byte_serialize(id.as_bytes()).collect::<String>());
            let room_urls:Vec<Value>=urls.iter().map(|v|json!({"type":v["type"],"url":format!("{}{suffix}",v["url"].as_str().unwrap_or_default())})).collect();
            json!({"id":id,"name":r["name"],"record_danmu":r["record_danmu"],"recording_started_at":r["recording_started_at"],"relay_active":active,"relay_url":room_urls[0]["url"],"relay_urls":room_urls,"overlay_url":if r["record_danmu"]==true{overlay}else{""}})
        }).collect();
        json!({"enable":cfg.relay_enable,"bind":cfg.relay_bind,"port":cfg.relay_port,"relay_url":urls[0]["url"],"relay_urls":urls,"overlay_enabled":cfg.danmu_overlay_enable,"overlay_bind":cfg.danmu_overlay_bind,"overlay_port":cfg.danmu_overlay_port,"overlay_url":overlay,"overlay_urls":overlays,"targets":targets})
    }
    async fn update_settings(&self, method: &str, args: &[Value]) -> Result<Value> {
        let _guard = self.settings_lock.lock().await;
        let previous = self.settings();
        let mut cfg = previous.clone();
        let a = |i| string(args, i);
        match method {
            "set_settings" => {
                ensure!(
                    matches!(a(0), "zh-Hans" | "zh-Hant" | "en"),
                    "invalid language"
                );
                cfg.language = a(0).into();
                cfg.download_dir = if a(1).is_empty() { "download" } else { a(1) }.into();
                cfg.validate()?;
                if cfg.download_dir != previous.download_dir {
                    ensure!(
                        self.rendering.lock().is_empty()
                            && !self.status.read().values().any(|s| s.started.is_some()),
                        "請先停止錄製與轉檔再變更儲存位置"
                    );
                    let dir = cfg.download(&self.store.read().root);
                    std::fs::create_dir_all(dir)?;
                }
                self.store.write().save_settings(cfg)?;
                return Ok(json!({"ok":true}));
            }
            "set_relay_settings" => {
                cfg.relay_enable = flag(args, 0);
                cfg.relay_bind = a(1).into();
                cfg.relay_port = port(args, 2)?;
                if let Some(b) = args.get(3).and_then(Value::as_bool) {
                    cfg.danmu_overlay_enable = b;
                }
            }
            "set_overlay_settings" => {
                cfg.danmu_overlay_bind = a(0).into();
                cfg.danmu_overlay_port = port(args, 1)?;
                if let Some(b) = args.get(2).and_then(Value::as_bool) {
                    cfg.danmu_overlay_enable = b;
                }
            }
            "set_wechat_relay_settings" => {
                cfg.wechat_relay_enable = flag(args, 0);
                cfg.wechat_relay_bind = a(1).into();
                cfg.wechat_relay_port = port(args, 2)?;
                if let Some(src) = args.get(3).and_then(Value::as_str) {
                    cfg.wechat_relay_source = src.trim().to_owned();
                }
            }
            "start_wechat_relay" => cfg.wechat_relay_enable = true,
            "stop_wechat_relay" => cfg.wechat_relay_enable = false,
            _ => bail!("invalid settings request"),
        }
        cfg.validate()?;
        let ffmpeg = self.binary("ffmpeg");
        let result = self
            .services
            .configure(&cfg, &ffmpeg)
            .await
            .and_then(|_| self.store.write().save_settings(cfg));
        if let Err(e) = result {
            if let Err(rollback) = self.services.configure(&previous, &ffmpeg).await {
                tracing::error!("relay rollback: {rollback}");
            }
            return Err(e);
        }
        let mut out = if method.contains("wechat") {
            self.services.wechat_status()
        } else {
            self.relay_status()
        };
        out["ok"] = true.into();
        Ok(out)
    }
    fn recording(&self, path: &Path) -> Result<Recording> {
        let rec = Recording::get(&self.download(), path)?;
        ensure!(
            !self
                .status
                .read()
                .values()
                .any(|s| s.path.as_deref() == Some(&rec.video)),
            "still recording"
        );
        Ok(rec)
    }
    pub fn submit_render(&self, path: &Path, mode: &str, force: bool) -> Result<u64> {
        let cfg = self.settings();
        self.submit_render_with_options(
            path,
            mode,
            force,
            cfg.show_ffmpeg_console,
            cfg.danmu_asset_download,
            "auto",
        )
    }
    pub fn submit_render_with_options(
        &self,
        path: &Path,
        mode: &str,
        force: bool,
        show_ffmpeg_console: bool,
        allow_asset_download: bool,
        engine: &str,
    ) -> Result<u64> {
        ensure!(
            matches!(
                mode,
                "chat" | "chat_image" | "chat_plain" | "marquee" | "chat_fx"
            ),
            "invalid mode"
        );
        ensure!(
            matches!(
                engine,
                "auto" | "benchmark" | "compat" | "native" | "nvenc" | "qsv" | "amf" | "cpu"
            ),
            "invalid engine"
        );
        let ffmpeg = self.binary("ffmpeg");
        let ffprobe = self.binary("ffprobe");
        ensure!(ffmpeg.is_file() && ffprobe.is_file(), "ffmpeg not found");
        let rec = self.recording(path)?;
        let mut running = self.rendering.lock();
        ensure!(!running.contains(&rec.video), "already rendering");
        ensure!(running.len() < 32, "render queue full");
        rec.prepare()?;
        let id = self.sequence.fetch_add(1, Ordering::Relaxed);
        let video = rec.video.clone();
        running.insert(video.clone());
        drop(running);
        let request = render::Request {
            video: rec.video,
            processing: rec.processing,
            output: rec.output,
            ffmpeg,
            ffprobe,
            mode: mode.into(),
            engine: engine.into(),
            force,
            show_ffmpeg_console,
            allow_asset_download,
            stop: self.stop.child_token(),
        };
        let app = self.clone();
        let started = Instant::now();
        self.tasks.lock().insert(id,json!({"status":"running","phase":"prepare","progress":0.0,"start":Utc::now().timestamp()}));
        self.jobs.spawn(async move {
            let result = async {
                let _permit = app.encoder.acquire().await?;
                ensure!(!app.stop.is_cancelled(), "cancelled");
                let state = app.clone();
                tokio::task::spawn_blocking(move || {
                    render::render(request, |phase, percent| {
                        if let Some(task) = state.tasks.lock().get_mut(&id) {
                            let next = percent
                                .max(task["progress"].as_f64().unwrap_or(0.0))
                                .clamp(0.0, 100.0);
                            if phase == "NV30" || phase.starts_with("h264_") || phase == "libx264" {
                                task["engine"] = phase.into();
                            }
                            task["phase"] = phase.into();
                            task["progress"] = ((next * 10.0).round() / 10.0).into();
                        }
                    })
                })
                .await?
            }
            .await;
            let mut result = match result {
                Ok(path) => json!({"ok":true,"path":path}),
                Err(e) => {
                    let msg = format!("{e:#}");
                    app.emit_hook(hooks::Event::error(None, format!("render: {msg}")));
                    json!({"ok":false,"error":msg})
                }
            };
            if let Some(engine) = app.task(id).get("engine") {
                result["engine"] = engine.clone();
            }
            result["status"] = "done".into();
            result["elapsed"] = started.elapsed().as_secs_f64().into();
            app.rendering.lock().remove(&video);
            let mut tasks = app.tasks.lock();
            tasks.insert(id, result);
            if tasks.len() > 128 {
                if let Some(key) = tasks
                    .iter()
                    .find(|(_, v)| v["status"] == "done")
                    .map(|(k, _)| *k)
                {
                    tasks.remove(&key);
                }
            }
            drop(tasks);
            app.task_updated.notify_waiters();
        });
        Ok(id)
    }
    pub fn task_notify(&self) -> &Notify {
        &self.task_updated
    }
    pub fn task(&self, id: u64) -> Value {
        self.tasks
            .lock()
            .get(&id)
            .cloned()
            .unwrap_or_else(|| json!({"status":"unknown"}))
    }
    pub async fn call(&self, method: &str, args: Vec<Value>) -> Result<Value> {
        ensure!(!self.stop.is_cancelled(), "shutting down");
        let result = self.dispatch(method, &args).await;
        match result {
            Err(e) if !method.starts_with("get_") => {
                Ok(json!({"ok":false,"error":format!("{e:#}")}))
            }
            other => other,
        }
    }
    async fn dispatch(&self, method: &str, args: &[Value]) -> Result<Value> {
        let a = |i| string(args, i);
        match method {
            "get_rooms" => Ok(self.rooms()),
            "get_runtime_status" => Ok(self.runtime()),
            "get_settings" => {
                let cfg = self.settings();
                Ok(json!({"language":cfg.language,"download_dir":cfg.download_dir}))
            }
            "get_relay_status" => Ok(self.relay_status()),
            "get_wechat_relay_status" => {
                let mut s = self.services.wechat_status();
                s["ok"] = true.into();
                Ok(s)
            }
            "refresh_wechat_relay" => {
                self.services.refresh_wechat();
                let mut s = self.services.wechat_status();
                s["ok"] = true.into();
                Ok(s)
            }
            "set_settings"
            | "set_overlay_settings"
            | "set_relay_settings"
            | "set_wechat_relay_settings"
            | "start_wechat_relay"
            | "stop_wechat_relay" => self.update_settings(method, args).await,
            "add_room" | "add_room_manual" => {
                let manual = method == "add_room_manual";
                let raw_input = if manual { a(1) } else { a(0) };
                ensure!(!raw_input.is_empty(), "empty");
                let mut r = if manual {
                    platform::resolve(raw_input, a(5), a(0)).await?
                } else {
                    platform::resolve(raw_input, "", "").await?
                };
                if manual {
                    r.auto_record = flag(args, 2);
                    r.record_danmu = flag(args, 3) && r.platform == "douyin";
                    r.important = flag(args, 4);
                }
                ensure!(
                    library::valid_room(&r.name),
                    "invalid folder name; enter another room name"
                );
                self.store.write().change_rooms(|v| {
                    v.push(r);
                    Ok(())
                })?;
                self.changed.notify_one();
                Ok(json!({"ok":true}))
            }
            "toggle_auto_record" | "toggle_record_danmu" | "toggle_important" | "remove_room" => {
                let found = self.store.write().change_rooms(|rooms| {
                    let Some(idx) = rooms.iter().position(|r| r.id == a(0)) else {
                        return Ok(false);
                    };
                    let room = &mut rooms[idx];
                    match method {
                        "toggle_auto_record" => room.auto_record = !room.auto_record,
                        "toggle_record_danmu" => {
                            room.record_danmu = !room.record_danmu && room.platform == "douyin"
                        }
                        "toggle_important" => room.important = !room.important,
                        _ => {
                            rooms.remove(idx);
                        }
                    }
                    Ok(true)
                })?;
                self.changed.notify_one();
                Ok(found.into())
            }
            "choose_download_dir" => {
                let dir = self.download();
                let path = tokio::task::spawn_blocking(move || desktop::choose_folder(&dir))
                    .await?
                    .context("cancel")?;
                Ok(json!({"ok":true,"path":path}))
            }
            "open_folder" | "open_download_folder" => {
                let mut dir = self.download();
                if method == "open_folder" {
                    dir = library::room_dir(&dir, a(0))?;
                } else {
                    std::fs::create_dir_all(&dir)?;
                }
                let cmd = if cfg!(windows) {
                    "explorer.exe"
                } else if cfg!(target_os = "macos") {
                    "open"
                } else {
                    "xdg-open"
                };
                let mut child = tokio::process::Command::new(cmd).arg(dir).spawn()?;
                tokio::spawn(async move {
                    let _ = child.wait().await;
                });
                Ok(true.into())
            }
            "get_recordings" => {
                let root = self.download();
                let filter = a(0).to_owned();
                tokio::task::spawn_blocking(move || library::list(&root, &filter)).await?
            }
            "delete_recording" => {
                let rec = self.recording(Path::new(a(0)))?;
                let busy = self.rendering.lock();
                ensure!(!busy.contains(&rec.video), "still rendering");
                let n = rec.delete()?;
                Ok(json!({"ok":true,"deleted":n}))
            }
            "render_danmu" => {
                let cfg = self.settings();
                let engine = if a(2).is_empty() { "auto" } else { a(2) };
                let id = self.submit_render_with_options(
                    Path::new(a(0)),
                    a(1),
                    true,
                    cfg.show_ffmpeg_console,
                    cfg.danmu_asset_download,
                    engine,
                )?;
                Ok(json!({"ok":true,"task_id":id.to_string()}))
            }
            "get_task" => Ok(self.task(a(0).parse().unwrap_or(0))),
            "test_system_notification" => {
                let lang = self.language();
                let ok = tokio::task::spawn_blocking(move || {
                    let body = match lang.trim() {
                        "zh-Hans" => "直播录制通知测试",
                        "en" => "Live recording notification test",
                        _ => "直播錄製通知測試",
                    };
                    desktop::notify("StreamCap", body)
                })
                .await?;
                Ok(json!({"ok":ok,"source":"windows"}))
            }
            _ => bail!("unknown API method"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn legacy_api_roundtrip() -> Result<()> {
        let dir = tempfile::tempdir()?;
        std::fs::write(
            dir.path().join("rooms.json"),
            r#"[{"id":7,"name":"測試","auto_record":false}]"#,
        )?;
        let app = App::open(dir.path(), true)?;
        assert_eq!(app.call("get_rooms", vec![]).await?[0]["id"], "7");
        assert_eq!(app.call("toggle_important", vec![json!("7")]).await?, true);
        assert_eq!(
            app.call("toggle_record_danmu", vec![json!("7")]).await?,
            true
        );
        assert_eq!(
            app.call("set_settings", vec![json!("zh-Hant"), json!("新資料夾")])
                .await?["ok"],
            true
        );
        assert_eq!(
            app.call(
                "set_settings",
                vec![json!("en"), json!("x\nrelay_enable=true")]
            )
            .await?["ok"],
            false
        );
        assert_eq!(
            app.call("delete_recording", vec![json!("../important.mp4")])
                .await?["ok"],
            false
        );
        assert_eq!(
            app.call(
                "add_room_manual",
                vec![
                    json!(""),
                    json!("   "),
                    json!(true),
                    json!(true),
                    json!(false),
                    json!("douyin")
                ]
            )
            .await?,
            json!({"ok": false, "error": "empty"})
        );
        app.start().await?;
        app.shutdown().await;
        drop(app);
        let s = Store::open(dir.path(), false)?;
        assert_eq!(s.cfg.language, "zh-Hant");
        assert!(s.rooms[0].important);
        assert!(!s.rooms[0].record_danmu);
        Ok(())
    }
}
