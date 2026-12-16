//! Independent HTTP endpoints. Recording never waits for a player, network
//! access or a child process. Keep parsing while disabled so a running room can
//! be enabled without starting a second authenticated upstream request.
mod flv;
mod listener;
mod wechat;

use crate::config::Settings;
use anyhow::{Context, Result};
use axum::{
    body::Body,
    extract::{Query, State},
    http::{header, StatusCode},
    response::{
        sse::{Event, KeepAlive, Sse},
        Html, IntoResponse, Response,
    },
    routing::{get, put},
    Router,
};
use flv::Feed;
use futures_util::StreamExt;
use parking_lot::Mutex;
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    convert::Infallible,
    net::{IpAddr, SocketAddr},
    path::Path,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Duration,
};
use tokio::{
    net::TcpListener,
    sync::{broadcast, Semaphore},
    task::JoinHandle,
};
use tokio_stream::wrappers::BroadcastStream;
use tokio_util::sync::CancellationToken;

const MAX_ROOMS: usize = 16;
const MAX_PLAYERS: usize = 32;
const FLV_HEADERS: [(header::HeaderName, &str); 2] = [
    (header::CONTENT_TYPE, "video/x-flv"),
    (header::CACHE_CONTROL, "no-store, no-cache"),
];

type Rooms = Arc<Mutex<Vec<(String, Feed)>>>;

#[derive(Clone)]
pub struct Services {
    rooms: Rooms,
    enabled: Arc<AtomicBool>,
    events: broadcast::Sender<Value>,
    wechat: Arc<Mutex<wechat::Channel>>,
    servers: Arc<tokio::sync::Mutex<[Option<Server>; 3]>>,
}

impl Default for Services {
    fn default() -> Self {
        Self {
            rooms: Default::default(),
            enabled: Default::default(),
            events: broadcast::channel(256).0,
            wechat: Arc::new(Mutex::new(wechat::Channel::new(
                ([127, 0, 0, 1], 8092).into(),
                false,
                wechat::ConfiguredSource::AutoPublic,
            ))),
            servers: Default::default(),
        }
    }
}

impl Services {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn overlay(&self) -> broadcast::Sender<Value> {
        self.events.clone()
    }

    pub fn wechat_status(&self) -> Value {
        self.wechat.lock().status()
    }

    pub fn refresh_wechat(&self) {
        self.wechat.lock().request_refresh();
    }

    pub fn active(&self, id: &str) -> bool {
        self.enabled.load(Ordering::Acquire) && find_feed(&self.rooms, Some(id)).is_some()
    }

    /// Call for every chunk of the FLV container, including the first header.
    pub fn feed(&self, id: &str, chunk: &[u8]) {
        if chunk.is_empty() || id.is_empty() || id.len() > 512 {
            return;
        }
        let feed = {
            let mut rooms = self.rooms.lock();
            if let Some((_, feed)) = rooms.iter().find(|(key, _)| key == id) {
                feed.clone()
            } else if rooms.len() < MAX_ROOMS && chunk[0] == b'F' {
                let feed = Feed::default();
                rooms.push((id.to_owned(), feed.clone()));
                feed
            } else {
                return;
            }
        };
        if !feed.push_with_state(chunk, true, || self.enabled.load(Ordering::Acquire)) {
            self.finish(id);
        }
    }

    /// Also call on reconnect: never concatenate different FLV containers.
    pub fn finish(&self, id: &str) {
        self.rooms.lock().retain(|(key, _)| key != id);
    }

    pub async fn configure(&self, cfg: &Settings, _ffmpeg: &Path) -> Result<()> {
        let relay = address(&cfg.relay_bind, cfg.relay_port)?;
        let overlay = address(&cfg.danmu_overlay_bind, cfg.danmu_overlay_port)?;
        let wx = address(&cfg.wechat_relay_bind, cfg.wechat_relay_port)?;
        let wx_source = if cfg.wechat_relay_enable {
            wechat::parse_configured_source(&cfg.wechat_relay_source)?
        } else {
            wechat::ConfiguredSource::AutoPublic
        };
        let requested = [
            cfg.relay_enable.then_some(relay),
            cfg.danmu_overlay_enable.then_some(overlay),
            cfg.wechat_relay_enable.then_some(wx),
        ];
        let mut running = self.servers.lock().await;
        let previous = running.each_ref().map(|s| s.as_ref().map(|s| s.addr));
        let previous_source = self.wechat.lock().configured();
        if let Err(error) = self.apply(&mut running, requested, wx_source.clone()).await {
            if let Err(rollback) = self.apply(&mut running, previous, previous_source).await {
                return Err(error.context(format!("restoring relay listeners failed: {rollback}")));
            }
            return Err(error);
        }
        if !cfg.relay_enable {
            for (_, feed) in self.rooms.lock().iter() {
                feed.clear_history();
            }
        }
        if cfg.wechat_relay_enable {
            self.wechat.lock().set_configured(wx_source);
        } else {
            *self.wechat.lock() = wechat::Channel::new(wx, false, wx_source);
        }
        Ok(())
    }

    async fn apply(
        &self,
        servers: &mut [Option<Server>; 3],
        requested: [Option<SocketAddr>; 3],
        wx_source: wechat::ConfiguredSource,
    ) -> Result<()> {
        for (i, slot) in servers.iter_mut().enumerate() {
            if slot
                .as_ref()
                .is_some_and(|s| Some(s.addr) != requested[i] || s.task.is_finished())
            {
                if i == 0 {
                    self.enabled.store(false, Ordering::Release);
                }
                if let Some(mut server) = slot.take() {
                    server.stop().await;
                    if i == 2 {
                        *self.wechat.lock() = wechat::Channel::new(
                            server.addr,
                            false,
                            wechat::ConfiguredSource::AutoPublic,
                        );
                    }
                }
            }
        }
        // Reserve all sockets before enabling a source or publishing status.
        let mut pending = Vec::new();
        for (i, addr) in requested.into_iter().enumerate() {
            if let Some(addr) = addr.filter(|_| servers[i].is_none()) {
                let listener = TcpListener::bind(addr)
                    .await
                    .with_context(|| format!("cannot bind relay at {addr}"))?;
                pending.push((i, addr, listener));
            }
        }
        for (i, addr, listener) in pending {
            let stop = CancellationToken::new();
            let mut state = Http {
                rooms: self.rooms.clone(),
                events: self.events.clone(),
                wechat: None,
                stop: stop.clone(),
                clients: Arc::new(Semaphore::new(MAX_PLAYERS)),
            };
            let router = match i {
                0 => {
                    self.enabled.store(true, Ordering::Release);
                    player_routes()
                }
                1 => overlay_routes(),
                _ => {
                    let channel =
                        wechat::Channel::new(listener.local_addr()?, true, wx_source.clone());
                    *self.wechat.lock() = channel.clone();
                    state.wechat = Some(channel);
                    player_routes().route("/ingest.flv", put(wechat::ingest))
                }
            };
            let channel = state.wechat.clone();
            let app = router
                .with_state(state)
                .into_make_service_with_connect_info::<listener::Peer>();
            let force = CancellationToken::new();
            let listener = listener::Limited::new(listener, force.clone());
            let shutdown = stop.clone();
            let task = tokio::spawn(async move {
                let serving = axum::serve(listener, app)
                    .with_graceful_shutdown(shutdown.clone().cancelled_owned());
                let auto = async move {
                    if let Some(channel) = channel {
                        tokio::select! {
                            _ = shutdown.cancelled() => (),
                            _ = channel.follow() => (),
                        }
                    }
                };
                let _ = tokio::join!(async { serving.await }, auto);
            });
            servers[i] = Some(Server {
                addr,
                stop,
                force,
                task,
            });
        }
        Ok(())
    }

    pub async fn shutdown(&self) {
        let mut running = self.servers.lock().await;
        let _ = self
            .apply(
                &mut running,
                [None; 3],
                wechat::ConfiguredSource::AutoPublic,
            )
            .await;
        self.rooms.lock().clear();
    }
}

struct Server {
    addr: SocketAddr,
    stop: CancellationToken,
    force: CancellationToken,
    task: JoinHandle<()>,
}

impl Server {
    async fn stop(&mut self) {
        self.stop.cancel();
        if tokio::time::timeout(Duration::from_secs(1), &mut self.task)
            .await
            .is_err()
        {
            self.task.abort();
            let _ = (&mut self.task).await;
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.cancel();
        self.force.cancel();
    }
}

fn address(host: &str, port: u16) -> Result<SocketAddr> {
    let ip = match host.trim() {
        "localhost" | "" => IpAddr::from([127, 0, 0, 1]),
        host => host.trim_matches(['[', ']']).parse()?,
    };
    Ok(SocketAddr::new(ip, port))
}

fn find_feed(rooms: &Rooms, id: Option<&str>) -> Option<Feed> {
    rooms
        .lock()
        .iter()
        .find(|(key, feed)| id.is_none_or(|id| key == id) && feed.ready())
        .map(|(_, feed)| feed.clone())
}

#[derive(Clone)]
struct Http {
    rooms: Rooms,
    events: broadcast::Sender<Value>,
    wechat: Option<wechat::Channel>,
    clients: Arc<Semaphore>,
    stop: CancellationToken,
}

#[derive(Deserialize)]
struct Selection {
    #[serde(alias = "room_id", alias = "id")]
    room: Option<String>,
}

fn player_routes() -> Router<Http> {
    Router::new().route("/live.flv", get(player).head(|| async { FLV_HEADERS }))
}

async fn player(
    State(state): State<Http>,
    Query(query): Query<Selection>,
) -> Result<Response, StatusCode> {
    let permit = state
        .clients
        .try_acquire_owned()
        .map_err(|_| StatusCode::TOO_MANY_REQUESTS)?;
    if let Some(path) = state.wechat.as_ref().and_then(wechat::Channel::local_file) {
        use tokio::io::AsyncReadExt;
        let meta = tokio::fs::symlink_metadata(&path)
            .await
            .map_err(|_| StatusCode::NOT_FOUND)?;
        if !meta.is_file() {
            return Err(StatusCode::NOT_FOUND);
        }
        let file = tokio::fs::File::open(&path)
            .await
            .map_err(|_| StatusCode::NOT_FOUND)?;
        let stream =
            futures_util::stream::try_unfold((file, permit), |(mut file, permit)| async move {
                let mut buf = vec![0u8; 64 * 1024];
                let n = file.read(&mut buf).await?;
                buf.truncate(n);
                Ok::<_, std::io::Error>((n > 0).then_some((buf, (file, permit))))
            })
            .take_until(state.stop.cancelled_owned());
        return Ok((FLV_HEADERS, Body::from_stream(stream)).into_response());
    }
    let feed = match state.wechat {
        Some(channel) => channel.feed(),
        None => find_feed(&state.rooms, query.room.as_deref()),
    }
    .ok_or(StatusCode::SERVICE_UNAVAILABLE)?;
    let data = feed
        .stream()
        .take_until(state.stop.cancelled_owned())
        .map(move |chunk| {
            let _hold = &permit;
            chunk
        });
    Ok((FLV_HEADERS, Body::from_stream(data)).into_response())
}

fn overlay_routes() -> Router<Http> {
    Router::new()
        .route("/", get(page))
        .route("/overlay", get(page))
        .route("/overlay.html", get(page))
        .route("/danmu", get(danmu))
        .route("/danmu-stream", get(danmu))
}

async fn page() -> impl IntoResponse {
    ([
        (header::CACHE_CONTROL, "no-store, no-cache, must-revalidate, max-age=0"),
        (header::REFERRER_POLICY, "no-referrer"),
        (header::CONTENT_SECURITY_POLICY, "default-src 'none'; style-src 'unsafe-inline'; script-src 'unsafe-inline'; connect-src 'self'; img-src https:; base-uri 'none'"),
    ], Html(include_str!("../dylr/util/danmu_overlay.html")))
}

async fn danmu(State(state): State<Http>) -> Result<Response, StatusCode> {
    let permit = state
        .clients
        .try_acquire_owned()
        .map_err(|_| StatusCode::TOO_MANY_REQUESTS)?;
    let events = BroadcastStream::new(state.events.subscribe())
        .take_until(state.stop.cancelled_owned())
        .filter_map(move |msg| {
            let _hold = &permit;
            // A slow overlay can skip old events without breaking the SSE session.
            std::future::ready(
                msg.ok()
                    .and_then(chat)
                    .map(|event| Ok::<_, Infallible>(Event::default().data(event.to_string()))),
            )
        });
    Ok(Sse::new(events)
        .keep_alive(
            KeepAlive::new()
                .interval(Duration::from_secs(10))
                .text("ping"),
        )
        .into_response())
}

fn chat(data: Value) -> Option<Value> {
    // Only forward the overlay schema, never arbitrary upstream fields.
    let text = |key: &str, limit| {
        data[key]
            .as_str()
            .unwrap_or_default()
            .chars()
            .take(limit)
            .collect::<String>()
    };
    let mut event = json!({"room": text("room", 256), "user": text("user", 128), "content": text("content", 2048), "t": data["t"].as_u64()});
    if let Some(url) = data["emoji_url"]
        .as_str()
        .filter(|s| s.len() <= 2048)
        .and_then(|s| url::Url::parse(s).ok())
    {
        if url.scheme() == "https"
            && url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none()
            && url.port().is_none()
            && url.host_str().is_some_and(|host| {
                [
                    ".douyinpic.com",
                    ".douyinstatic.com",
                    ".byteimg.com",
                    ".pstatp.com",
                    ".hdslb.com",
                    ".douyincdn.com",
                ]
                .iter()
                .any(|suffix| host.ends_with(suffix))
            })
        {
            event["emoji_url"] = Value::String(url.to_string());
        }
    }
    (event["content"] != "" || event["emoji_url"].is_string()).then_some(event)
}

#[cfg(test)]
mod tests;
