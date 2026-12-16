//! Douyin audience WebSocket and video-adjacent XML archives.
mod gifts;
mod proto;
mod rich;
mod xml;

pub use xml::{fansclub_sidecar, rebuild, rebuild_gifts, rebuild_with_options, GiftStats};

use crate::platform::USER_AGENT;
use anyhow::{anyhow, bail, ensure, Context, Result};
use boa_engine::{Context as JsContext, Source};
use flate2::read::MultiGzDecoder;
use futures_util::{SinkExt, StreamExt};
use prost::Message as _;
use proto::{Envelope, PushFrame, Response};
use rand::Rng;
use serde_json::Value;
use std::io::Read;
use std::path::PathBuf;
use std::time::Duration;
use tokio::sync::{broadcast, mpsc, oneshot};
use tokio::time::{interval_at, sleep, timeout, Instant, MissedTickBehavior};
use tokio_tungstenite::tungstenite::{
    client::IntoClientRequest,
    http::header::{HeaderValue, COOKIE, ORIGIN, USER_AGENT as UA_HEADER},
    Message,
};
use tokio_util::sync::CancellationToken;
use url::Url;

const PUSH_URL: &str = "wss://webcast5-ws-web-lf.douyin.com/webcast/im/push/v2/";
const MAX_RESPONSE: u64 = 32 * 1024 * 1024;
const SEND_TIMEOUT: Duration = Duration::from_secs(10);

fn ms_stub(real_id: &str, uid: u64) -> String {
    let params = format!("live_id=1,aid=6383,version_code=180800,webcast_sdk_version=1.0.14-beta.0,room_id={real_id},sub_room_id=,sub_channel_id=,did_rule=3,user_unique_id={uid},device_platform=web,device_type=,ac=,identity=audience");
    format!("{:x}", md5::compute(params))
}

// Only the bundled SDK runs in Boa. No browser, host APIs, cookie or room text
// are exposed to the JS runtime. Give the parser its own stack on Windows.
async fn signed_url(real_id: &str) -> Result<Url> {
    let uid = rand::thread_rng().gen_range(7_300_000_000_000_000_000..8_000_000_000_000_000_000u64);
    let stub = ms_stub(real_id, uid);
    let (tx, rx) = oneshot::channel();
    std::thread::Builder::new()
        .name("danmu-sdk".into())
        .stack_size(32 * 1024 * 1024)
        .spawn(move || {
            let _ = tx.send(sign(&stub));
        })?;
    let signature = rx.await.context("彈幕簽名執行緒中止")??;
    let (browser, version) = USER_AGENT.split_once('/').unwrap_or(("Mozilla", "5.0"));
    let mut url = Url::parse(PUSH_URL)?;
    url.query_pairs_mut().extend_pairs([
        ("room_id", real_id),
        ("compress", "gzip"),
        ("version_code", "180800"),
        ("webcast_sdk_version", "1.0.14-beta.0"),
        ("live_id", "1"),
        ("did_rule", "3"),
        ("user_unique_id", &uid.to_string()),
        ("identity", "audience"),
        ("signature", &signature),
        ("aid", "6383"),
        ("device_platform", "web"),
        ("browser_language", "zh-CN"),
        ("browser_platform", "Win32"),
        ("browser_name", browser),
        ("browser_version", version),
    ]);
    Ok(url)
}

fn sign(stub: &str) -> Result<String> {
    let mut context = JsContext::default();
    context
        .runtime_limits_mut()
        .set_loop_iteration_limit(5_000_000);
    let script = format!(
        "var document={{}}, window={{}}, navigator={{userAgent:{}}};\n{}\nget_sign({});",
        serde_json::to_string(USER_AGENT)?,
        // Boa 0.20 inserts an extra semicolon before a standalone `;` on
        // the line after a function assignment, detaching the following else.
        regex::Regex::new(r"\}\r?\n[ \t]+;")?
            .replace_all(include_str!("../dylr/util/webmssdk.js"), "};"),
        serde_json::to_string(stub)?
    );
    let value = context
        .eval(Source::from_bytes(&script))
        .map_err(|e| anyhow!("彈幕 SDK：{e}"))?;
    let signature = value
        .as_string()
        .context("彈幕 SDK 未回傳簽名")?
        .to_std_string_escaped();
    ensure!(!signature.is_empty(), "彈幕 SDK 回傳空簽名");
    Ok(signature)
}

fn heartbeat() -> Message {
    Message::Binary(
        PushFrame {
            payload_type: "hb".into(),
            ..Default::default()
        }
        .encode_to_vec()
        .into(),
    )
}

fn unpack(bytes: &[u8]) -> Result<(Vec<Envelope>, Option<Message>)> {
    let frame = PushFrame::decode(bytes)?;
    let mut decoded = Vec::new();
    let payload = if frame.payload.starts_with(&[0x1f, 0x8b]) {
        MultiGzDecoder::new(frame.payload.as_slice())
            .take(MAX_RESPONSE + 1)
            .read_to_end(&mut decoded)?;
        decoded.as_slice()
    } else {
        frame.payload.as_slice()
    };
    ensure!(payload.len() as u64 <= MAX_RESPONSE, "彈幕封包過大");
    let response = Response::decode(payload)?;
    let ack = response.need_ack.then(|| {
        let ack = PushFrame {
            log_id: frame.log_id,
            payload_type: "ack".into(),
            payload: response.internal_ext.into_bytes(),
        };
        Message::Binary(ack.encode_to_vec().into())
    });
    Ok((response.messages, ack))
}

struct Batch {
    messages: Vec<Envelope>,
    received: chrono::DateTime<chrono::Utc>,
}

async fn session(
    url: Url,
    cookie: &str,
    retry: usize,
    output: &mpsc::Sender<Batch>,
    healthy: &mut bool,
) -> Result<()> {
    let mut req = url.as_str().into_client_request()?;
    let headers = req.headers_mut();
    headers.insert(UA_HEADER, HeaderValue::from_static(USER_AGENT));
    headers.insert(
        ORIGIN,
        HeaderValue::from_static("https://webcast5-ws-web-lf.douyin.com"),
    );
    if !cookie.is_empty() {
        let mut value = HeaderValue::from_str(cookie)?;
        value.set_sensitive(true);
        headers.insert(COOKIE, value);
    }
    let (ws, _) = timeout(
        Duration::from_secs(20),
        tokio_tungstenite::connect_async(req),
    )
    .await
    .context("彈幕連線逾時")?
    .map_err(|_| anyhow!("彈幕 WebSocket 連線失敗"))?;
    exchange_with_health(ws, retry, output, healthy).await
}

#[cfg(test)]
async fn exchange<S>(
    ws: tokio_tungstenite::WebSocketStream<S>,
    retry: usize,
    output: &mpsc::Sender<Batch>,
) -> Result<()>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    let mut healthy = false;
    exchange_with_health(ws, retry, output, &mut healthy).await
}

async fn exchange_with_health<S>(
    mut ws: tokio_tungstenite::WebSocketStream<S>,
    retry: usize,
    output: &mpsc::Sender<Batch>,
    healthy: &mut bool,
) -> Result<()>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    let start = Instant::now();
    let mut clock = interval_at(start + Duration::from_secs(1), Duration::from_secs(10));
    clock.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut last = None;
    loop {
        let reply = tokio::select! {
            _ = clock.tick() => {
                if last.is_none() && retry < 3 && start.elapsed() >= Duration::from_secs(30) {
                    bail!("未收到初始彈幕訊息");
                }
                if last.unwrap_or(start).elapsed() > Duration::from_secs(60) {
                    if start.elapsed() >= Duration::from_secs(30) {
                        *healthy = true;
                    }
                    bail!("彈幕連線閒置逾時");
                }
                Some(heartbeat())
            }
            incoming = ws.next() => match incoming.context("彈幕連線已中斷")?? {
                Message::Binary(bytes) => {
                    let received = chrono::Utc::now();
                    let (messages, ack) = match unpack(&bytes) {
                        Ok(frame) => frame,
                        Err(_) => {
                            tracing::warn!("略過無法解碼的彈幕封包");
                            continue;
                        }
                    };
                    if !messages.is_empty() {
                        *healthy = true;
                        last = Some(Instant::now());
                        output.send(Batch {messages, received}).await.map_err(|_| anyhow!("彈幕寫入已停止"))?;
                    }
                    ack
                }
                Message::Ping(payload) => Some(Message::Pong(payload)),
                Message::Close(_) => bail!("彈幕伺服器已關閉連線"),
                _ => None,
            }
        };
        if let Some(reply) = reply {
            timeout(SEND_TIMEOUT, ws.send(reply))
                .await
                .context("彈幕回應逾時")??;
        }
    }
}

fn backoff_delay(failures: u32) -> Duration {
    match failures {
        0 => Duration::from_secs(1),
        1 => Duration::from_secs(1),
        2 => Duration::from_secs(2),
        3 => Duration::from_secs(4),
        4 => Duration::from_secs(8),
        5 => Duration::from_secs(15),
        _ => Duration::from_secs(30),
    }
}

async fn reconnect(
    real_id: &str,
    cookie: &str,
    output: mpsc::Sender<Batch>,
    stop: CancellationToken,
) -> Result<()> {
    let mut consecutive_failures = 0u32;
    let mut startup_retries = 0usize;
    loop {
        if stop.is_cancelled() || output.is_closed() {
            return Ok(());
        }
        let mut healthy = false;
        let step = async {
            let url = signed_url(real_id).await?;
            session(url, cookie, startup_retries, &output, &mut healthy).await
        }
        .await;
        if stop.is_cancelled() || output.is_closed() {
            return Ok(());
        }
        if let Err(error) = step {
            if healthy {
                consecutive_failures = 0;
                startup_retries = 0;
                tracing::info!(%error, "彈幕連線將重新建立");
            } else {
                consecutive_failures = consecutive_failures.saturating_add(1);
                startup_retries = startup_retries.saturating_add(1);
                tracing::warn!(attempt = consecutive_failures, %error, "彈幕連線中斷，將重試");
            }
            let wait = backoff_delay(consecutive_failures);
            tokio::select! {
                biased;
                _ = stop.cancelled() => return Ok(()),
                _ = sleep(wait) => {}
            }
        }
    }
}

fn elapsed_seconds(
    start: chrono::DateTime<chrono::Utc>,
    received: chrono::DateTime<chrono::Utc>,
) -> f64 {
    (received - start)
        .to_std()
        .unwrap_or_default()
        .as_secs_f64()
}

/// The caller cancels `stop` when the corresponding video stops. Keep a
/// single writer through all reconnects, and drain accepted batches on stop.
pub async fn record(
    real_id: String,
    cookie: String,
    video: PathBuf,
    started_at: chrono::DateTime<chrono::Utc>,
    stop: CancellationToken,
    overlay: broadcast::Sender<Value>,
) -> Result<()> {
    let (tx, mut rx) = mpsc::channel::<Batch>(8);
    let mut writer = tokio::task::spawn_blocking(move || -> Result<()> {
        let mut archive = xml::Archive::open(&video)?;
        while let Some(batch) = rx.blocking_recv() {
            let elapsed = elapsed_seconds(started_at, batch.received);
            if let Err(e) = archive.append(
                batch.messages,
                batch.received.timestamp_millis(),
                elapsed,
                &overlay,
            ) {
                let _ = archive.finish();
                return Err(e);
            }
        }
        archive.finish()
    });
    let result = tokio::select! {
        biased;
        _ = stop.cancelled() => Ok(()),
        done = &mut writer => return done?,
        result = reconnect(&real_id, &cookie, tx, stop.clone()) => result,
    };
    writer.await??;
    result
}

#[cfg(test)]
mod tests;
