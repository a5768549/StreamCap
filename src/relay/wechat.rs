//! Opt-in only. Supports:
//! 1. Local input: PUT an FLV body to /ingest.flv on loopback.
//! 2. Explicit user-authorized source (`wechat_relay_source`): an HTTPS (or loopback HTTP)
//!    FLV URL or an explicit local `.flv` file configured by the user. No cookies, login
//!    stores, redirects, or private credentials are ever read or forwarded.
//! 3. Auto-selection (when no explicit source is configured): only public, unsigned media
//!    paths from recent local statistics; query parameters are never carried over.
use super::{listener::Peer, Feed, Http};
use anyhow::{bail, ensure, Result};
use axum::{
    body::Body,
    extract::{ConnectInfo, State},
    http::{header, HeaderMap, StatusCode, Uri},
};
use futures_util::StreamExt;
use parking_lot::Mutex;
use regex::bytes::Regex;
use serde_json::{json, Value};
use std::{
    fs::{self, File},
    io::{Read, Seek, SeekFrom},
    net::{IpAddr, SocketAddr},
    path::{Path, PathBuf},
    sync::{Arc, LazyLock},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::{
    sync::Notify,
    time::{interval, timeout, MissedTickBehavior},
};
use url::Url;

const IDLE: Duration = Duration::from_secs(12);
const WAITING: &str = "等待公开的视频号直播源、已配置的授权来源，或从本机 PUT FLV 到 /ingest.flv";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum ConfiguredSource {
    AutoPublic,
    Url { url: String, host: String },
    LocalFile(PathBuf),
}

pub(super) fn parse_configured_source(raw: &str) -> Result<ConfiguredSource> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(ConfiguredSource::AutoPublic);
    }
    ensure!(
        trimmed.len() <= 4096 && !trimmed.contains(['\r', '\n', '\0']),
        "無效的視頻號來源設定"
    );
    if trimmed.contains("://") {
        let url = Url::parse(trimmed)?;
        ensure!(
            url.username().is_empty() && url.password().is_none(),
            "視頻號來源網址不可包含帳密憑證"
        );
        let host = url.host_str().unwrap_or_default().to_ascii_lowercase();
        let loopback = host == "localhost"
            || host
                .trim_matches(['[', ']'])
                .parse::<IpAddr>()
                .is_ok_and(|ip| ip.is_loopback());
        match url.scheme() {
            "https" => Ok(ConfiguredSource::Url {
                url: url.into(),
                host,
            }),
            "http" if loopback => Ok(ConfiguredSource::Url {
                url: url.into(),
                host,
            }),
            _ => bail!("視頻號授權來源僅允許公開 HTTPS 或本機 loopback HTTP 串流"),
        }
    } else {
        let path = PathBuf::from(trimmed);
        ensure!(
            path.is_absolute() && (!cfg!(windows) || !trimmed.starts_with(['\\', '/'])),
            "請指定本機 FLV 絕對路徑"
        );
        let meta = fs::symlink_metadata(&path)?;
        ensure!(
            meta.is_file()
                && !meta.file_type().is_symlink()
                && path
                    .extension()
                    .and_then(|s| s.to_str())
                    .is_some_and(|e| e.eq_ignore_ascii_case("flv")),
            "本機視頻號輸入必須為已存在的 .flv 檔案"
        );
        Ok(ConfiguredSource::LocalFile(path))
    }
}

#[derive(Clone)]
pub(super) struct Channel {
    addr: SocketAddr,
    enabled: bool,
    inner: Arc<Mutex<Inner>>,
    refresh: Arc<Notify>,
}

#[derive(Default)]
struct Inner {
    manual: bool,
    configured: Option<ConfiguredSource>,
    active_host: String,
    active_mode: &'static str,
    feed: Option<Feed>,
    error: &'static str,
    last_exit: u64,
}

impl Channel {
    pub fn new(addr: SocketAddr, enabled: bool, configured: ConfiguredSource) -> Self {
        Self {
            addr,
            enabled,
            inner: Arc::new(Mutex::new(Inner {
                configured: Some(configured),
                ..Inner::default()
            })),
            refresh: Arc::new(Notify::new()),
        }
    }

    pub fn set_configured(&self, configured: ConfiguredSource) {
        let mut state = self.inner.lock();
        if state.configured.as_ref() != Some(&configured) {
            if !state.manual {
                state.active_host.clear();
                state.active_mode = "";
                state.feed = None;
            }
            state.configured = Some(configured);
            drop(state);
            self.refresh.notify_one();
        }
    }

    pub fn request_refresh(&self) {
        self.refresh.notify_one();
    }

    pub fn feed(&self) -> Option<Feed> {
        self.inner.lock().feed.clone().filter(Feed::ready)
    }

    pub fn status(&self) -> Value {
        let state = self.inner.lock();
        let running =
            state.feed.as_ref().is_some_and(Feed::ready) || state.active_host == "local-file";
        let mode = if !running {
            "idle"
        } else if state.manual {
            "manual_ingest"
        } else if !state.active_mode.is_empty() {
            state.active_mode
        } else {
            "public_auto"
        };
        let source = running.then(|| {
            let title = match mode {
                "manual_ingest" => "本机 FLV 输入",
                "configured_source" => "用户授权来源",
                _ => "视频号直播",
            };
            json!({
                "live_id": "", "host": state.active_host, "path": "", "file": "", "file_mtime": 0,
                "title": title,
            })
        });
        let error = if !self.enabled || running {
            ""
        } else if state.error.is_empty() {
            WAITING
        } else {
            state.error
        };
        json!({
            "enable": self.enabled, "bind": self.addr.ip().to_string(), "port": self.addr.port(),
            "relay_url": format!("http://{}/live.flv", self.addr), "running": running,
            "source_mode": mode,
            "source": source, "current": source, "source_changed": false, "error": error,
            "last_exit_code": null, "last_exit_at": state.last_exit, "stderr_tail": [],
        })
    }

    fn manual(&self) -> Option<Publisher> {
        let mut state = self.inner.lock();
        if state.manual {
            return None;
        }
        state.manual = true;
        state.active_mode = "manual_ingest";
        state.active_host.clear();
        state.error = "";
        let feed = Feed::default();
        state.feed = Some(feed.clone());
        Some(Publisher {
            channel: self.clone(),
            feed,
        })
    }

    fn stop_auto(&self, error: &'static str) {
        let mut state = self.inner.lock();
        if !state.manual {
            state.feed = None;
            state.active_mode = "";
            state.active_host.clear();
            state.error = error;
            state.last_exit = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs();
        }
    }

    pub async fn follow(&self) {
        // Unit tests never resolve the live WeChat profile directory.
        #[cfg(test)]
        let root: Option<PathBuf> = None;
        #[cfg(not(test))]
        let root = std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .map(|path| path.join("Tencent/WeChat/1/kvcomm"));
        let Ok(https_client) = reqwest::Client::builder()
            .no_proxy()
            .no_gzip()
            .https_only(true)
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(5))
            .read_timeout(IDLE)
            .build()
        else {
            return;
        };
        let Ok(loopback_client) = reqwest::Client::builder()
            .no_proxy()
            .no_gzip()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(5))
            .read_timeout(IDLE)
            .build()
        else {
            return;
        };
        let mut clock = interval(Duration::from_secs(2));
        clock.set_missed_tick_behavior(MissedTickBehavior::Skip);
        let mut rejected: Option<(String, std::time::Instant)> = None;
        let mut selected: Option<String> = None;
        let mut download: Option<futures_util::future::BoxFuture<'_, ()>> = None;
        loop {
            let mut forced_refresh = false;
            tokio::select! {
                _ = self.refresh.notified() => {
                    rejected = None;
                    forced_refresh = true;
                }
                _ = clock.tick() => {}
                _ = async { download.as_mut().unwrap().await }, if download.is_some() => {
                    download = None;
                    rejected = selected.take().map(|key| (key, std::time::Instant::now() + Duration::from_secs(10)));
                    self.stop_auto("公开直播源或授权来源已断开，请刷新或使用本机 FLV 输入");
                    continue;
                }
            }
            let (manual, configured) = {
                let state = self.inner.lock();
                (
                    state.manual,
                    state
                        .configured
                        .clone()
                        .unwrap_or(ConfiguredSource::AutoPublic),
                )
            };
            if manual {
                if download.take().is_some() {
                    selected = None;
                }
                continue;
            }
            let target = match configured {
                ConfiguredSource::Url { url, host } => Some((
                    url.clone(),
                    SourceTarget::Http {
                        url,
                        host,
                        mode: "configured_source",
                    },
                )),
                ConfiguredSource::LocalFile(path) => {
                    Some((format!("file:{}", path.display()), SourceTarget::File(path)))
                }
                ConfiguredSource::AutoPublic => match &root {
                    Some(dir) => {
                        let dir = dir.clone();
                        tokio::task::spawn_blocking(move || latest(&dir))
                            .await
                            .unwrap_or_default()
                            .map(|url| {
                                let host = Url::parse(&url)
                                    .ok()
                                    .and_then(|u| u.host_str().map(str::to_owned))
                                    .unwrap_or_default();
                                (
                                    url.clone(),
                                    SourceTarget::Http {
                                        url,
                                        host,
                                        mode: "public_auto",
                                    },
                                )
                            })
                    }
                    None => None,
                },
            };
            let next_key = target.as_ref().map(|(k, _)| k.clone());
            if !forced_refresh && selected == next_key {
                continue;
            }
            if download.take().is_some() {
                self.stop_auto("");
            }
            selected = None;
            if let Some((key, source_target)) = target {
                if !forced_refresh
                    && rejected.as_ref().is_some_and(|(bad, until)| {
                        bad == &key && std::time::Instant::now() < *until
                    })
                {
                    continue;
                }
                selected = Some(key);
                download = Some(match source_target {
                    SourceTarget::Http { url, host, mode } => {
                        let client = if url.starts_with("http://") {
                            loopback_client.clone()
                        } else {
                            https_client.clone()
                        };
                        Box::pin(self.pull_http(client, url, host, mode))
                    }
                    SourceTarget::File(path) => Box::pin(self.pull_file(path)),
                });
            }
        }
    }

    async fn pull_http(
        &self,
        client: reqwest::Client,
        url: String,
        host: String,
        mode: &'static str,
    ) {
        let Ok(mut response) = client.get(url).send().await else {
            return;
        };
        if response.status() != StatusCode::OK {
            return;
        }
        let feed = Feed::default();
        while let Ok(Some(chunk)) = response.chunk().await {
            if !feed.push(&chunk, false, true) {
                break;
            }
            let mut state = self.inner.lock();
            if state.manual {
                break;
            }
            if feed.ready() && state.feed.is_none() {
                state.feed = Some(feed.clone());
                state.active_mode = mode;
                state.active_host.clone_from(&host);
                state.error = "";
            }
        }
    }

    async fn pull_file(&self, path: PathBuf) {
        use tokio::io::AsyncReadExt;
        let Ok(mut file) = tokio::fs::File::open(&path).await else {
            return;
        };
        let mut header = [0u8; 13];
        if file.read_exact(&mut header).await.is_err() || !header.starts_with(b"FLV\x01") {
            return;
        }
        {
            let mut state = self.inner.lock();
            if state.manual {
                return;
            }
            state.active_mode = "configured_source";
            state.active_host = "local-file".into();
            state.error = "";
        }
        // File readers get independent cursors; no file-sized allocation or truncated GOP.
        std::future::pending::<()>().await;
    }
    pub fn local_file(&self) -> Option<PathBuf> {
        let state = self.inner.lock();
        if state.manual || state.active_host != "local-file" {
            return None;
        }
        match state.configured.as_ref()? {
            ConfiguredSource::LocalFile(path) => Some(path.clone()),
            _ => None,
        }
    }
    pub fn configured(&self) -> ConfiguredSource {
        self.inner
            .lock()
            .configured
            .clone()
            .unwrap_or(ConfiguredSource::AutoPublic)
    }
}

enum SourceTarget {
    Http {
        url: String,
        host: String,
        mode: &'static str,
    },
    File(PathBuf),
}

// RAII releases the exclusive publishing slot even if the peer drops the PUT.
struct Publisher {
    channel: Channel,
    feed: Feed,
}

impl Drop for Publisher {
    fn drop(&mut self) {
        let mut state = self.channel.inner.lock();
        state.manual = false;
        state.active_mode = "";
        state.active_host.clear();
        state.feed = None;
    }
}

pub(super) async fn ingest(
    State(state): State<Http>,
    ConnectInfo(Peer(peer)): ConnectInfo<Peer>,
    uri: Uri,
    headers: HeaderMap,
    body: Body,
) -> StatusCode {
    if !peer.ip().to_canonical().is_loopback()
        || uri.query().is_some()
        || [
            header::ORIGIN,
            header::COOKIE,
            header::AUTHORIZATION,
            header::PROXY_AUTHORIZATION,
        ]
        .iter()
        .any(|key| headers.contains_key(key))
    {
        return StatusCode::FORBIDDEN;
    }
    let Some(publisher) = state.wechat.and_then(|channel| channel.manual()) else {
        return StatusCode::CONFLICT;
    };
    let mut stream = body.into_data_stream();
    loop {
        tokio::select! {
            _ = state.stop.cancelled() => return StatusCode::SERVICE_UNAVAILABLE,
            chunk = timeout(IDLE, stream.next()) => match chunk {
                Ok(Some(Ok(bytes))) if publisher.feed.push(&bytes, false, true) => (),
                Ok(None) if publisher.feed.ready() => return StatusCode::NO_CONTENT,
                Err(_) => return StatusCode::REQUEST_TIMEOUT,
                _ => return StatusCode::BAD_REQUEST,
            }
        }
    }
}

// Read just the tail of recent statistic files. Do not follow links or decode
// neighboring fields; keep neither the filename nor the original playback URI.
fn latest(root: &Path) -> Option<String> {
    let mut files = Vec::new();
    for entry in fs::read_dir(root).ok()?.flatten().take(4096) {
        if !entry
            .file_name()
            .to_string_lossy()
            .ends_with("input.statistic")
            || !entry.file_type().is_ok_and(|kind| kind.is_file())
        {
            continue;
        }
        if let Ok(at) = entry.metadata().and_then(|m| m.modified()) {
            if at.elapsed().is_ok_and(|age| age < Duration::from_secs(600)) {
                files.push((at, entry.path()));
            }
        }
    }
    files.sort_unstable_by_key(|(at, _)| std::cmp::Reverse(*at));
    files.into_iter().take(10).find_map(|(_, path)| {
        const LIMIT: u64 = 256 * 1024;
        let mut file = File::open(path).ok()?;
        let len = file.metadata().ok()?.len();
        file.seek(SeekFrom::Start(len.saturating_sub(LIMIT))).ok()?;
        let mut tail = Vec::new();
        file.take(LIMIT).read_to_end(&mut tail).ok()?;
        public_media(&tail)
    })
}

fn public_media(tail: &[u8]) -> Option<String> {
    static MATCH: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
        r#"(?-u)(?:^|[\x00-\x20,'"=])https?://([a-zA-Z0-9.-]{1,253})(/[a-zA-Z0-9_/-]{0,256}orig_[0-9]{1,32}_[a-zA-Z0-9_-]{1,128}\.flv)"#
    ).unwrap()
    });
    MATCH
        .captures_iter(tail)
        .filter_map(|cap| {
            if tail
                .get(cap.get(0)?.end())
                .is_some_and(|b| !matches!(*b, 0..=32 | b'?' | b',' | b'\'' | b'"'))
            {
                return None;
            }
            let host = std::str::from_utf8(&cap[1]).ok()?.to_ascii_lowercase();
            let path = std::str::from_utf8(&cap[2]).ok()?;
            let allowed = [
                "liveplay.myqcloud.com",
                "liveplay.qq.com",
                "liveplay.wxqcloud.com",
                "finder.video.qq.com",
            ];
            if host
                .split('.')
                .any(|s| s.is_empty() || s.len() > 63 || s.starts_with('-') || s.ends_with('-'))
                || !allowed.iter().any(|base| {
                    host == *base
                        || host
                            .strip_suffix(base)
                            .is_some_and(|prefix| prefix.ends_with('.'))
                })
            {
                return None;
            }
            Some(format!("https://{host}{path}"))
        })
        .last()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn synthetic_statistics_do_not_forward_queries_or_untrusted_hosts() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("synthetic-input.statistic");
        fs::write(&file, b"\x00http://liveplay.qq.com/room/orig_1_a.flv?ignored=1,\x00https://a.liveplay.myqcloud.com/orig_2_x.flv?ignored=2,extra\x00").unwrap();
        assert_eq!(
            latest(temp.path()).as_deref(),
            Some("https://a.liveplay.myqcloud.com/orig_2_x.flv")
        );
        for host in [
            "127.0.0.1",
            "notliveplay.qq.com",
            "liveplay.qq.com.invalid",
            "user@liveplay.qq.com",
            "liveplay.qq.com:80",
        ] {
            assert!(public_media(format!("https://{host}/orig_3_x.flv").as_bytes()).is_none());
        }
        assert!(public_media(b"https://liveplay.qq.com/orig_3_x.flv.exe").is_none());
    }

    #[test]
    fn configured_source_validation_allows_https_loopback_and_local_flv_only() {
        assert_eq!(
            parse_configured_source("").unwrap(),
            ConfiguredSource::AutoPublic
        );
        assert!(matches!(
            parse_configured_source("https://liveplay.qq.com/a.flv").unwrap(),
            ConfiguredSource::Url { .. }
        ));
        assert!(matches!(
            parse_configured_source("http://127.0.0.1:9000/a.flv").unwrap(),
            ConfiguredSource::Url { .. }
        ));
        for bad in [
            "http://example.invalid/a.flv",
            "https://user:pass@liveplay.qq.com/a.flv",
            "ftp://liveplay.qq.com/a.flv",
            "file:///C:/a.flv",
        ] {
            assert!(parse_configured_source(bad).is_err(), "{bad}");
        }
        let tmp = tempfile::tempdir().unwrap();
        let flv = tmp.path().join("local.flv");
        fs::write(&flv, b"FLV\x01").unwrap();
        assert_eq!(
            parse_configured_source(flv.to_str().unwrap()).unwrap(),
            ConfiguredSource::LocalFile(flv)
        );
        let txt = tmp.path().join("note.txt");
        fs::write(&txt, b"hi").unwrap();
        assert!(parse_configured_source(txt.to_str().unwrap()).is_err());
    }
}
