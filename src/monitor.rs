//! One owner per room, one FLV container per HTTP response. A failed state check is never an offline vote.
use crate::{
    config::{Room, Settings},
    hooks, library,
    platform::{self, Live},
    App,
};
use anyhow::{anyhow, ensure, Context, Result};
use chrono::Local;
use rand::Rng;
use reqwest::{Client, Response};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokio::{
    fs::{File, OpenOptions},
    io::{AsyncWriteExt, BufWriter},
    sync::Semaphore,
    task::JoinSet,
    time::{sleep, timeout, Instant},
};
use tokio_util::sync::CancellationToken;
use tracing::{info, warn};

#[derive(Clone, Debug)]
pub struct Status {
    pub state: &'static str,
    pub message: String,
    pub started: Option<i64>,
    pub path: Option<PathBuf>,
    pub updated: i64,
}
impl Status {
    fn new(state: &'static str, message: String) -> Self {
        Self {
            state,
            message,
            started: None,
            path: None,
            updated: Local::now().timestamp(),
        }
    }
    pub fn priority(&self) -> i32 {
        match self.state {
            "error" => 5,
            "restarting" => 4,
            "recovering" => 3,
            "connecting" => 2,
            "ok" => 1,
            _ => 0,
        }
    }
}
fn period(cfg: &Settings, important: bool) -> Duration {
    let (secs, offset) = if important {
        (
            cfg.important_check_period,
            cfg.important_check_period_random_offset,
        )
    } else {
        (cfg.check_period, cfg.check_period_random_offset)
    };
    Duration::from_secs_f64(secs.max(1) as f64 + rand::thread_rng().gen_range(0.0..=offset as f64))
}
struct Worker {
    app: App,
    room: Room,
    stop: CancellationToken,
    limit: Arc<Semaphore>,
    client: Client,
}
struct Running {
    room: Room,
    stop: CancellationToken,
}

pub async fn supervise(app: App, client: Client) {
    let limit = Arc::new(Semaphore::new(app.store.read().cfg.check_threads));
    let mut running = HashMap::<String, Running>::new();
    let mut joins = JoinSet::new();
    let mut ids = HashMap::new();
    loop {
        let rooms = app.store.read().rooms.clone();
        for worker in running.values() {
            if !rooms.iter().any(|r| {
                r.auto_record
                    && r.id == worker.room.id
                    && r.source_id == worker.room.source_id
                    && r.name == worker.room.name
            }) {
                worker.stop.cancel();
            }
        }
        let mut stagger = 0u64;
        for room in rooms.into_iter().filter(|r| r.auto_record) {
            let id = room.id.clone();
            if running.contains_key(&id) {
                continue;
            }
            let stop = app.stop.child_token();
            let delay = if room.important {
                let d = stagger;
                stagger += 970;
                d
            } else {
                0
            };
            running.insert(
                id.clone(),
                Running {
                    room: room.clone(),
                    stop: stop.clone(),
                },
            );
            let worker = Worker {
                app: app.clone(),
                room,
                stop,
                client: client.clone(),
                limit: limit.clone(),
            };
            let handle = joins.spawn(async move { worker.run(delay).await });
            ids.insert(handle.id(), id);
        }
        tokio::select! {biased;
            _=app.stop.cancelled()=>break,
            Some(result)=joins.join_next_with_id(),if !joins.is_empty()=>{
                let key=match result{Ok((k,()))=>k,Err(e)=>{warn!("room worker exited: {e}");e.id()}};
                if let Some(id)=ids.remove(&key){running.remove(&id);app.status.write().remove(&id);app.services.finish(&id);}
            },
            _=app.changed.notified()=>{},
        }
    }
    while let Some(result) = joins.join_next().await {
        if let Err(e) = result {
            warn!("worker shutdown: {e}");
        }
    }
    app.status.write().clear();
}
impl Worker {
    fn set(&self, s: Status) {
        self.app.status.write().insert(self.room.id.clone(), s);
    }
    fn current(&self) -> Option<Room> {
        self.app
            .store
            .read()
            .rooms
            .iter()
            .find(|r| r.id == self.room.id && r.auto_record)
            .cloned()
    }
    fn delay(&self) -> Duration {
        let important = self.current().is_some_and(|r| r.important);
        period(&self.app.store.read().cfg, important)
    }
    async fn check(&self) -> Result<Live> {
        let room = self.current().context("room disabled")?;
        let _permit = if room.important {
            None
        } else {
            Some(self.limit.acquire().await?)
        };
        let start = Instant::now();
        let result = platform::check(&room).await;
        let wait = self.app.store.read().cfg.check_wait;
        if !room.important {
            tokio::time::sleep_until(start + Duration::from_secs_f64(wait)).await;
        }
        result
    }
    fn resolve_pending(&self, live: &Live) -> Result<bool> {
        if let Some(new) = live
            .web_rid
            .as_deref()
            .filter(|id| !id.is_empty() && *id != self.room.id)
        {
            ensure!(new.bytes().all(|v| v.is_ascii_digit()), "invalid web id");
            self.app.store.write().change_rooms(|rooms| {
                let room = rooms
                    .iter_mut()
                    .find(|r| r.id == self.room.id)
                    .context("room removed")?;
                room.id = new.into();
                room.source_id = new.into();
                room.source_url = Some(format!("https://live.douyin.com/{new}"));
                Ok(())
            })?;
            self.app.changed.notify_one();
            return Ok(true);
        }
        Ok(false)
    }
    async fn pause(&self, delay: Duration) -> bool {
        tokio::select! {_=self.stop.cancelled()=>false,_=sleep(delay)=>true}
    }
    async fn run(self, delay: u64) {
        if !self.pause(Duration::from_millis(delay)).await {
            return;
        }
        let mut last_data = None;
        let mut offline = 0u8;
        let mut retries = 0u32;
        let mut next = None;
        loop {
            if self.stop.is_cancelled() || self.current().is_none() {
                break;
            }
            let result = if let Some(v) = next.take() {
                Ok(v)
            } else {
                tokio::select! {biased;_=self.stop.cancelled()=>break,r=self.check()=>r}
            };
            let result = match result {
                Ok(v) => match self.resolve_pending(&v) {
                    Ok(true) => break,
                    Ok(false) => Ok(v),
                    Err(e) => Err(e),
                },
                Err(e) => Err(e),
            };
            let wait = match result {
                Ok(live) if live.live && !live.url.is_empty() => {
                    offline = 0;
                    let state = Status::new("connecting", String::new());
                    self.set(state);
                    match self.capture(&live).await {
                        Ok(End::Shutdown) => break,
                        Ok(End::Upgrade(v, at)) => {
                            next = Some(v);
                            last_data = Some(at);
                            continue;
                        }
                        Ok(End::Disconnected(at)) => {
                            last_data = Some(at);
                            retries = 0;
                            self.set(Status::new("recovering", "連線中斷，將切換新檔續錄".into()));
                            Duration::from_millis(500)
                        }
                        Err(err) => {
                            retries += 1;
                            let msg = format!("{err:#}");
                            warn!(room=%self.room.id,"{msg}");
                            self.set(Status::new("error", msg.clone()));
                            self.app
                                .emit_hook(hooks::Event::error(Some(&self.room), msg));
                            retry_delay(retries, self.delay())
                        }
                    }
                }
                Ok(v) if !v.live => {
                    retries = 0;
                    if let Some(at) = last_data {
                        if at.elapsed() >= Duration::from_secs(20) {
                            offline += 1;
                        }
                        if offline >= 3 {
                            last_data = None;
                            offline = 0;
                            let name = self.room.name.clone();
                            let lang = self.app.language();
                            tokio::task::spawn_blocking(move || {
                                let (title, body) = match lang.trim() {
                                    "zh-Hans" => {
                                        ("StreamCap", format!("主播 {name} 已下播，完成录制"))
                                    }
                                    "en" => (
                                        "StreamCap",
                                        format!("{name} went offline, recording finished"),
                                    ),
                                    _ => ("StreamCap", format!("主播 {name} 已下播，完成錄製")),
                                };
                                crate::desktop::notify(title, &body)
                            });
                            self.app.status.write().remove(&self.room.id);
                            self.delay()
                        } else {
                            self.set(Status::new("restarting", "正在確認直播狀態".into()));
                            Duration::from_secs(2)
                        }
                    } else {
                        self.app.status.write().remove(&self.room.id);
                        self.delay()
                    }
                }
                other => {
                    offline = 0;
                    retries += 1;
                    let msg = other
                        .err()
                        .map(|e| e.to_string())
                        .unwrap_or_else(|| "沒有可用的 FLV 直播源".into());
                    self.set(Status::new("error", msg.clone()));
                    self.app
                        .emit_hook(hooks::Event::error(Some(&self.room), msg));
                    if last_data.is_some() {
                        retry_delay(retries, self.delay())
                    } else {
                        self.delay()
                    }
                }
            };
            if !self.pause(wait).await {
                break;
            }
        }
    }
    async fn open(&self, url: &str, referer: Option<&str>) -> Result<(Response, Vec<u8>)> {
        let mut req = self.client.get(url);
        if let Some(referer) = referer {
            req = req.header(reqwest::header::REFERER, referer);
        }
        let mut response = req
            .send()
            .await
            .map_err(|e| e.without_url())?
            .error_for_status()
            .map_err(|e| e.without_url())?;
        let mut bytes = vec![];
        while bytes.len() < 9 {
            let chunk = response
                .chunk()
                .await
                .map_err(|e| e.without_url())?
                .context("empty stream")?;
            bytes.extend_from_slice(&chunk);
        }
        ensure!(bytes.starts_with(b"FLV\x01"), "not an FLV stream");
        Ok((response, bytes))
    }
    async fn capture(&self, live: &Live) -> Result<End> {
        let (mut response, first) = tokio::select! {biased;_=self.stop.cancelled()=>return Ok(End::Shutdown),r=timeout(Duration::from_secs(20),self.open(&live.url, live.referer))=>r.context("stream startup timeout")??};
        let root = self.app.download();
        let room = self.current().context("room disabled")?;
        let (path, raw_file) = reserve(&root, &room.name).await?;
        let mut file = BufWriter::with_capacity(64 * 1024, raw_file);
        let started = chrono::Utc::now();
        let mut state = Status::new("ok", String::new());
        state.started = Some(started.timestamp());
        state.path = Some(path.clone());
        self.set(state.clone());
        info!(room=%room.id,video=%path.display(),"recording");
        let child = self.stop.child_token();
        let chat = if room.record_danmu && room.platform == "douyin" && !live.real_id.is_empty() {
            Some(tokio::spawn(crate::danmu::record(
                live.real_id.clone(),
                live.cookie.clone(),
                path.clone(),
                started,
                child.clone(),
                self.app.services.overlay(),
            )))
        } else {
            None
        };
        let mut wrote_any = false;
        let outcome = async {
            file.write_all(&first).await?;
            // Publish live_start only after the FLV header is visible to other readers.
            file.flush().await?;
            wrote_any = true;
            self.app.emit_hook(hooks::Event::live_start(&room, &path));
            let mut last_chunk = Instant::now();
            self.app.services.feed(&room.id, &first);
            let mut refresh = Box::pin(self.upgrade(live.rank));
            let mut idle = Box::pin(sleep(Duration::from_secs(20)));
            loop {
                tokio::select! {biased;
                    _=self.stop.cancelled()=>break Ok(End::Shutdown),
                    new=&mut refresh=>break Ok(End::Upgrade(new, last_chunk)),
                    _=&mut idle=>break Ok(End::Disconnected(last_chunk)),
                    result=response.chunk()=>{
                        let Ok(Some(chunk))=result else{break Ok(End::Disconnected(last_chunk))};
                        if chunk.is_empty(){continue;}
                        last_chunk = Instant::now();
                        idle.as_mut().reset(last_chunk+Duration::from_secs(20));
                        file.write_all(&chunk).await?;self.app.services.feed(&room.id,&chunk);
                    }
                }
            }
        }
        .await;
        child.cancel();
        self.app.services.finish(&room.id);
        drop(response);
        let flushed = file.flush().await;
        if flushed.is_ok()
            && matches!(outcome, Ok(End::Disconnected(_)))
            && room.platform == "douyin"
        {
            let handle = file.into_inner().into_std().await;
            match tokio::task::spawn_blocking(move || crate::tail::finalize(handle)).await {
                Ok(Ok(0)) => (),
                Ok(Ok(removed)) => info!(room=%room.id,removed,"removed exact duplicate FLV tail"),
                Ok(Err(err)) => warn!("FLV tail check failed: {err}"),
                Err(err) => warn!("FLV tail task failed: {err}"),
            }
        } else {
            drop(file);
        }
        // A failed write can still leave usable data. Never delete on a metadata error.
        let empty = (!wrote_any || flushed.is_err())
            && tokio::fs::metadata(&path).await.is_ok_and(|m| m.len() == 0);
        let written = wrote_any && !empty;
        if empty {
            let _ = tokio::fs::remove_file(&path).await;
        }
        let chat_ok = if let Some(mut handle) = chat {
            match timeout(Duration::from_secs(5), &mut handle).await {
                Ok(Ok(Ok(()))) => true,
                Ok(Ok(Err(e))) => {
                    warn!("recording chat: {e}");
                    false
                }
                Ok(Err(e)) => {
                    warn!("chat task: {e}");
                    false
                }
                Err(_) => {
                    handle.abort();
                    let _ = handle.await;
                    warn!("chat close timed out");
                    false
                }
            }
        } else {
            false
        };
        info!(room=%room.id,"recording closed");
        if written {
            self.finalized(&room, &path, outcome.is_ok() && flushed.is_ok() && chat_ok);
        }
        flushed.context("flushing recording")?;
        outcome
    }
    fn finalized(&self, room: &Room, path: &Path, complete: bool) {
        // The API rejects active recordings. Release only this worker's finalized path.
        {
            let mut states = self.app.status.write();
            if states.get(&room.id).and_then(|s| s.path.as_deref()) != Some(path) {
                return;
            }
            states.remove(&room.id);
        }
        self.app.emit_hook(hooks::Event::live_end(room, path));
        let cfg = self.app.settings();
        if complete
            && cfg.auto_render_danmu
            && room.record_danmu
            && !self.stop.is_cancelled()
            && path.with_extension("xml").is_file()
        {
            if let Err(err) = self.app.submit_render(path, &cfg.auto_render_mode, false) {
                warn!(room=%room.id,"auto render skipped: {err:#}");
            }
        }
    }
    async fn upgrade(&self, rank: u8) -> Live {
        if rank >= 6 {
            return std::future::pending().await;
        }
        loop {
            sleep(self.delay().max(Duration::from_secs(15))).await;
            if let Ok(live) = self.check().await {
                if live.live && live.rank > rank && !live.url.is_empty() {
                    return live;
                }
            }
        }
    }
}
fn retry_delay(n: u32, normal: Duration) -> Duration {
    match n {
        1..=3 => Duration::from_secs(1),
        4 => Duration::from_secs(5),
        _ => normal,
    }
}
enum End {
    Shutdown,
    Disconnected(Instant),
    Upgrade(Live, Instant),
}
async fn reserve(root: &Path, name: &str) -> Result<(PathBuf, File)> {
    let dir = library::room_dir(root, name)?;
    let stamp = Local::now().format("%Y%m%d_%H%M%S").to_string();
    for idx in 0..10000 {
        let prefix = if idx == 0 {
            stamp.clone()
        } else {
            format!("{stamp}_{idx}")
        };
        if [".xml", "_gift.xml", "_all.xml", ".mp4"].iter().any(|ext| {
            dir.join(format!("{prefix}{ext}"))
                .symlink_metadata()
                .is_ok()
        }) {
            continue;
        }
        let path = dir.join(format!("{prefix}.flv"));
        match OpenOptions::new()
            .create_new(true)
            .read(true)
            .write(true)
            .open(&path)
            .await
        {
            Ok(file) => return Ok((path, file)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e.into()),
        }
    }
    Err(anyhow!("no unique recording path"))
}
#[cfg(test)]
mod tests {
    use super::*;
    use tokio::{io::AsyncReadExt, net::TcpListener};
    #[tokio::test]
    async fn finalized_source_is_released_before_auto_render() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let app = App::open(dir.path(), true)?;
        let room = Room {
            id: "9".into(),
            name: "auto".into(),
            record_danmu: true,
            ..Room::default()
        };
        let root = app.download();
        let path = library::room_dir(&root, &room.name)?.join("a.flv");
        std::fs::write(&path, b"FLV")?;
        std::fs::write(path.with_extension("xml"), b"<i/>")?;
        // Submit then cancel before yielding: the test does not execute any tool.
        let tools = dir.path().join("tools");
        std::fs::create_dir(&tools)?;
        for tool in ["ffmpeg", "ffprobe"] {
            std::fs::write(
                tools.join(format!("{tool}{}", std::env::consts::EXE_SUFFIX)),
                b"",
            )?;
        }
        {
            let mut db = app.store.write();
            db.cfg.auto_render_danmu = true;
            db.cfg.ffmpeg_path = "tools".into();
        }
        let w = Worker {
            app: app.clone(),
            room: room.clone(),
            stop: app.stop.child_token(),
            limit: Arc::new(Semaphore::new(1)),
            client: Client::new(),
        };
        let mut s = Status::new("ok", String::new());
        s.path = Some(path.clone());
        w.set(s);
        assert_eq!(
            app.submit_render(&path, "chat", false)
                .unwrap_err()
                .to_string(),
            "still recording"
        );
        w.finalized(&room, &path, true);
        assert_eq!(app.task(1)["status"], "running");
        app.shutdown().await;
        Ok(())
    }
    #[tokio::test]
    async fn split_header_eof_and_stop_are_isolated() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let app = App::open(temp.path(), true)?;
        let room = Room {
            id: "7".into(),
            name: "直播".into(),
            record_danmu: false,
            ..Room::default()
        };
        app.store.write().change_rooms(|r| {
            r.push(room.clone());
            Ok(())
        })?;
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let live = Live {
            live: true,
            url: format!("http://{}/", listener.local_addr()?),
            ..Default::default()
        };
        let stop = app.stop.child_token();
        let token = stop.clone();
        let server = tokio::spawn(async move {
            for i in 0..3 {
                let (mut s, _) = listener.accept().await.unwrap();
                let mut buf = [0; 4096];
                let _ = s.read(&mut buf).await.unwrap();
                s.write_all(b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n")
                    .await
                    .unwrap();
                if i == 0 {
                    s.write_all(b"<html>invalid").await.unwrap();
                    continue;
                }
                s.write_all(b"FL").await.unwrap();
                s.write_all(&[86, 1, 5, 0, 0, 0, 9, 0, 0, 0, 0, i])
                    .await
                    .unwrap();
                if i == 2 {
                    sleep(Duration::from_millis(150)).await;
                    token.cancel();
                    sleep(Duration::from_millis(50)).await;
                }
            }
        });
        let w = Worker {
            app: app.clone(),
            room,
            stop,
            limit: Arc::new(Semaphore::new(1)),
            client: Client::builder().no_proxy().build()?,
        };
        assert!(w.capture(&live).await.is_err());
        assert!(matches!(w.capture(&live).await?, End::Disconnected(_)));
        assert!(matches!(w.capture(&live).await?, End::Shutdown));
        server.await?;
        let videos = library::list(&app.download(), "")?;
        assert_eq!(videos.as_array().unwrap().len(), 2);
        let mut ends = vec![];
        for v in videos.as_array().unwrap() {
            let data = std::fs::read(v["path"].as_str().unwrap())?;
            assert_eq!(data.len(), 14);
            ends.push(data[13]);
        }
        ends.sort();
        assert_eq!(ends, [1, 2]);
        Ok(())
    }

    #[tokio::test]
    async fn open_sends_platform_referer_only_when_specified() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let app = App::open(temp.path(), true)?;
        let room = Room {
            id: "bilibili:1".into(),
            name: "B站測試".into(),
            platform: "bilibili".into(),
            record_danmu: false,
            ..Room::default()
        };
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let url = format!("http://{}/live.flv", listener.local_addr()?);
        let server = tokio::spawn(async move {
            let mut headers = Vec::new();
            for _ in 0..2 {
                let (mut s, _) = listener.accept().await.unwrap();
                let mut buf = [0u8; 4096];
                let n = s.read(&mut buf).await.unwrap();
                headers.push(String::from_utf8_lossy(&buf[..n]).into_owned());
                s.write_all(b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\nFLV\x01\x05\0\0\0\x09")
                    .await
                    .unwrap();
            }
            headers
        });
        let w = Worker {
            app,
            room,
            stop: CancellationToken::new(),
            limit: Arc::new(Semaphore::new(1)),
            client: Client::builder().no_proxy().no_gzip().build()?,
        };
        let _ = w.open(&url, Some("https://live.bilibili.com/")).await?;
        let _ = w.open(&url, None).await?;
        let seen = server.await?;
        assert!(seen[0]
            .to_ascii_lowercase()
            .contains("referer: https://live.bilibili.com/"));
        assert!(!seen[1].to_ascii_lowercase().contains("referer:"));
        Ok(())
    }

    #[tokio::test]
    async fn four_room_capture_with_relay_disabled_keeps_low_memory_and_exact_files() -> Result<()>
    {
        use sha2::{Digest, Sha256};

        fn flv_tag(kind: u8, prefix: &[u8], payload_len: usize) -> Vec<u8> {
            let len = prefix.len() + payload_len;
            let mut out = Vec::with_capacity(11 + len + 4);
            out.push(kind);
            out.extend(&((len as u32).to_be_bytes()[1..]));
            out.extend([0, 0, 0, 0, 0, 0, 0]);
            out.extend_from_slice(prefix);
            out.resize(11 + len, 0x3c);
            out.extend(((11 + len) as u32).to_be_bytes());
            out
        }

        // Build ~10 MiB valid FLV (> 8 MiB relay history cap per room).
        let mut payload = Vec::with_capacity(10 * 1024 * 1024 + 4096);
        payload.extend_from_slice(&[b'F', b'L', b'V', 1, 5, 0, 0, 0, 9, 0, 0, 0, 0]);
        payload.extend_from_slice(&flv_tag(9, &[0x17, 0, 1], 8));
        payload.extend_from_slice(&flv_tag(8, &[0xaf, 0, 2], 8));
        let key_tag = flv_tag(9, &[0x17, 1], 128 * 1024);
        let inter_tag = flv_tag(9, &[0x27, 1], 128 * 1024);
        for _ in 0..40 {
            payload.extend_from_slice(&key_tag);
            payload.extend_from_slice(&inter_tag);
        }
        // Add an odd-sized trailing tag so BufWriter final flush is proven.
        payload.extend_from_slice(&flv_tag(9, &[0x27, 1], 137));
        let expected_hash = format!("{:x}", Sha256::digest(&payload));
        let payload = Arc::new(payload);

        let temp = tempfile::tempdir()?;
        let app = App::open(temp.path(), true)?;
        assert!(!app.settings().relay_enable);

        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let url = format!("http://{}/live.flv", listener.local_addr()?);
        let server_payload = payload.clone();
        let server = tokio::spawn(async move {
            let mut tasks = JoinSet::new();
            for _ in 0..4 {
                let (mut sock, _) = listener.accept().await.unwrap();
                let data = server_payload.clone();
                tasks.spawn(async move {
                    let mut req_buf = [0u8; 1024];
                    let _ = sock.read(&mut req_buf).await;
                    sock.write_all(b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n")
                        .await
                        .unwrap();
                    for chunk in data.chunks(16 * 1024 + 31) {
                        sock.write_all(chunk).await.unwrap();
                    }
                    let _ = sock.shutdown().await;
                });
            }
            while let Some(res) = tasks.join_next().await {
                res.unwrap();
            }
        });

        let client = Client::builder().no_proxy().no_gzip().build()?;
        let limit = Arc::new(Semaphore::new(4));
        let mut workers = JoinSet::new();
        for idx in 1..=4 {
            let room = Room {
                id: format!("room_{idx}"),
                name: format!("房間{idx}"),
                record_danmu: false,
                ..Room::default()
            };
            app.store.write().change_rooms(|rooms| {
                rooms.push(room.clone());
                Ok(())
            })?;
            let worker = Worker {
                app: app.clone(),
                room,
                stop: app.stop.child_token(),
                limit: limit.clone(),
                client: client.clone(),
            };
            let live = Live {
                live: true,
                url: url.clone(),
                ..Default::default()
            };
            workers.spawn(async move { worker.capture(&live).await });
        }

        while let Some(res) = workers.join_next().await {
            assert!(matches!(res??, End::Disconnected(_)));
        }
        server.await?;

        let videos = library::list(&app.download(), "")?;
        let list = videos.as_array().unwrap();
        assert_eq!(list.len(), 4);
        for item in list {
            let file_bytes = std::fs::read(item["path"].as_str().unwrap())?;
            assert_eq!(file_bytes.len(), payload.len());
            let hash = format!("{:x}", Sha256::digest(&file_bytes));
            assert_eq!(hash, expected_hash);
        }
        app.shutdown().await;
        Ok(())
    }
    #[tokio::test]
    async fn http_eof_only_drops_identical_douyin_replay_and_keeps_metadata() -> Result<()> {
        fn tag(dst: &mut Vec<u8>, kind: u8, ts: u32, body: &[u8]) {
            dst.push(kind);
            dst.extend_from_slice(&(body.len() as u32).to_be_bytes()[1..]);
            dst.extend_from_slice(&ts.to_be_bytes()[1..]);
            dst.extend_from_slice(&[ts.to_be_bytes()[0], 0, 0, 0]);
            dst.extend_from_slice(body);
            dst.extend_from_slice(&(body.len() as u32 + 11).to_be_bytes());
        }
        let temp = tempfile::tempdir()?;
        let app = App::open(temp.path(), true)?;
        let room = Room {
            id: "test".into(),
            name: "replay".into(),
            platform: "douyin".into(),
            record_danmu: false,
            ..Room::default()
        };
        app.store.write().change_rooms(|rs| {
            rs.push(room.clone());
            Ok(())
        })?;
        let client = Client::builder().no_proxy().build()?;
        let w = Worker {
            app: app.clone(),
            room,
            stop: app.stop.child_token(),
            limit: Arc::new(Semaphore::new(1)),
            client,
        };
        let mut a = Vec::new();
        for i in 0..93 {
            let mut frame = vec![if i == 0 { 0x17 } else { 0x27 }, 1, 0, 0, 0];
            frame.resize(2600, 0x55);
            tag(&mut a, 9, 0x00ff_fff0 + 17 * i, &frame);
            if i < 71 {
                tag(&mut a, 8, 0x00ff_fff0 + 21 * i, &[0xaf, 1, 2]);
            }
        }
        let mut data = b"FLV\x01\x05\0\0\0\x09\0\0\0\0".to_vec();
        data.extend_from_slice(&a);
        tag(&mut data, 18, 0, b"\x02\0\x0aonMetaData\x03\0\0\x09");
        let clean = data.clone();
        data.extend_from_slice(&a);
        let src = temp.path().join("raw.flv");
        let dst = temp.path().join("clean.flv");
        std::fs::write(&src, &data)?;
        assert_eq!(crate::tail::repair(&src, Some(&dst))?, a.len() as u64);
        assert_eq!(std::fs::read(&src)?, data);
        assert_eq!(std::fs::read(&dst)?, clean);
        assert_eq!(crate::tail::repair(&dst, None)?, 0);
        assert!(crate::tail::repair(&src, Some(&dst)).is_err());
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let live = Live {
            live: true,
            url: format!("http://{}/test.flv", listener.local_addr()?),
            rank: 6,
            ..Default::default()
        };
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let _ = socket.read(&mut [0; 1024]).await.unwrap();
            socket
                .write_all(b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n")
                .await
                .unwrap();
            for chunk in data.chunks(8191) {
                socket.write_all(chunk).await.unwrap();
            }
            socket.shutdown().await.unwrap();
        });
        assert!(matches!(w.capture(&live).await?, End::Disconnected(_)));
        server.await?;
        let videos = library::list(&app.download(), "")?;
        assert_eq!(std::fs::read(videos[0]["path"].as_str().unwrap())?, clean);
        app.shutdown().await;
        Ok(())
    }
}
