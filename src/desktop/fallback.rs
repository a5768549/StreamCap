//! Loopback-only browser WebUI fallback when WebView2 is unavailable (or via `streamcap-cli web`).
use super::assets::{lookup, METHODS};
use crate::App;
use anyhow::{Context, Result};
use axum::{
    body::Bytes,
    extract::{Path as AxumPath, State},
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
    Router,
};
use rand::RngCore;
use serde::Deserialize;
use serde_json::{json, Value};
use std::{net::SocketAddr, sync::Arc};
use tokio::{net::TcpListener, task::JoinHandle};
use tokio_util::sync::CancellationToken;

const CSP: &str = concat!(
    "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self'; ",
    "font-src 'self'; connect-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'"
);
const MAX_API_BODY: usize = 65536;

#[derive(Clone)]
struct WebState {
    app: App,
    token: Arc<str>,
    host: Arc<str>,
    origin: Arc<str>,
    stop: CancellationToken,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ApiCall {
    method: String,
    args: Vec<Value>,
}

fn random_token() -> String {
    let mut buf = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut buf);
    buf.iter().map(|b| format!("{b:02x}")).collect()
}

fn security_headers(mime: &'static str) -> [(header::HeaderName, &'static str); 5] {
    [
        (header::CONTENT_TYPE, mime),
        (header::CONTENT_SECURITY_POLICY, CSP),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        (header::X_FRAME_OPTIONS, "DENY"),
        (header::CACHE_CONTROL, "no-store"),
    ]
}

fn valid_origin(headers: &HeaderMap, state: &WebState) -> bool {
    let host_ok = headers
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|h| h == state.host.as_ref());
    let origin_ok = headers
        .get(header::ORIGIN)
        .and_then(|v| v.to_str().ok())
        .is_none_or(|o| o == state.origin.as_ref());
    let token_ok = headers
        .get("x-streamcap-token")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|t| t == state.token.as_ref());
    host_ok && origin_ok && token_ok
}

async fn index() -> Response {
    let raw =
        std::str::from_utf8(lookup("/index.html").expect("embedded index").1).expect("utf8 index");
    let injected = raw.replace(
        "<script defer src=\"app.js\"></script>",
        "<script src=\"/__bridge.js\"></script>\n    <script defer src=\"app.js\"></script>",
    );
    (security_headers("text/html; charset=utf-8"), injected).into_response()
}

async fn bridge_js(State(state): State<WebState>) -> Response {
    let script = format!(
        r#"(function(token,methods){{"use strict";if(window!==window.top)return;const api=Object.create(null);for(const method of methods){{api[method]=async(...args)=>{{const res=await fetch("/__api",{{method:"POST",headers:{{"Content-Type":"application/json","X-StreamCap-Token":token}},body:JSON.stringify({{method,args}})}});if(!res.ok)throw new Error("HTTP "+res.status);const data=await res.json();if(data.ok)return data.value;throw new Error(data.error||"API failed");}};}}Object.defineProperty(window,"pywebview",{{value:Object.freeze({{api:Object.freeze(api)}})}});window.addEventListener("DOMContentLoaded",()=>window.dispatchEvent(new Event("pywebviewready")),{{once:true}});}})({},{});"#,
        json!(state.token.as_ref()),
        json!(METHODS)
    );
    (security_headers("text/javascript; charset=utf-8"), script).into_response()
}

async fn static_file(path: &str) -> Response {
    match lookup(path) {
        Some((mime, bytes)) => (security_headers(mime), bytes).into_response(),
        None => (StatusCode::NOT_FOUND, "Not found").into_response(),
    }
}

async fn asset(AxumPath(key): AxumPath<String>) -> Response {
    static_file(&format!("/assets/{key}")).await
}

async fn api(State(state): State<WebState>, headers: HeaderMap, body: Bytes) -> Response {
    if !valid_origin(&headers, &state) {
        return (StatusCode::FORBIDDEN, "Forbidden").into_response();
    }
    if body.len() > MAX_API_BODY {
        return (StatusCode::PAYLOAD_TOO_LARGE, "Payload too large").into_response();
    }
    let Ok(call) = serde_json::from_slice::<ApiCall>(&body) else {
        return (StatusCode::BAD_REQUEST, "Invalid JSON").into_response();
    };
    if !METHODS.contains(&call.method.as_str()) {
        return (StatusCode::BAD_REQUEST, "Unsupported method").into_response();
    }
    let payload = match state.app.call(&call.method, call.args).await {
        Ok(value) => json!({ "ok": true, "value": value }),
        Err(err) => json!({ "ok": false, "error": err.to_string() }),
    };
    (
        security_headers("application/json; charset=utf-8"),
        payload.to_string(),
    )
        .into_response()
}

async fn shutdown(State(state): State<WebState>, headers: HeaderMap) -> StatusCode {
    if !valid_origin(&headers, &state) {
        return StatusCode::FORBIDDEN;
    }
    state.stop.cancel();
    StatusCode::NO_CONTENT
}

pub struct ServerHandle {
    pub addr: SocketAddr,
    pub url: String,
    pub stop: CancellationToken,
    pub task: JoinHandle<()>,
}

pub async fn start_server(app: App) -> Result<ServerHandle> {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .context("cannot bind loopback fallback UI server")?;
    let addr = listener.local_addr()?;
    let host: Arc<str> = addr.to_string().into();
    let origin: Arc<str> = format!("http://{addr}").into();
    let token: Arc<str> = random_token().into();
    let stop = CancellationToken::new();
    let state = WebState {
        app,
        token,
        host,
        origin,
        stop: stop.clone(),
    };
    let router = Router::new()
        .route("/", get(index))
        .route("/index.html", get(index))
        .route("/__bridge.js", get(bridge_js))
        .route("/styles.css", get(|| static_file("/styles.css")))
        .route("/app.js", get(|| static_file("/app.js")))
        .route("/assets/{*key}", get(asset))
        .route("/__api", post(api))
        .route("/__shutdown", post(shutdown))
        .with_state(state);
    let shutdown_signal = stop.clone();
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, router)
            .with_graceful_shutdown(shutdown_signal.cancelled_owned())
            .await;
    });
    let url = format!("http://{addr}/");
    Ok(ServerHandle {
        addr,
        url,
        stop,
        task,
    })
}

pub fn open_in_browser(url: &str) {
    let cmd = if cfg!(windows) {
        "explorer.exe"
    } else if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    let _ = std::process::Command::new(cmd).arg(url).spawn();
}

pub async fn run_cli_web(app: App, open_browser: bool) -> Result<()> {
    let server = start_server(app).await?;
    println!("StreamCap WebUI (fallback): {}", server.url);
    println!("Press Ctrl+C to stop.");
    if open_browser {
        open_in_browser(&server.url);
    }
    tokio::select! {
        res = tokio::signal::ctrl_c() => { res?; }
        _ = server.stop.cancelled() => {}
    }
    server.stop.cancel();
    let _ = server.task.await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn fallback_webui_serves_assets_and_enforces_token_and_origin() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let app = App::open(tmp.path(), true)?;
        let server = start_server(app).await?;
        let client = reqwest::Client::builder().no_proxy().build()?;

        let html = client.get(&server.url).send().await?.error_for_status()?;
        assert_eq!(html.headers()[header::CONTENT_SECURITY_POLICY], CSP);
        let html_text = html.text().await?;
        assert!(html_text.contains("/__bridge.js"));

        let bridge = client
            .get(format!("{}__bridge.js", server.url))
            .send()
            .await?
            .text()
            .await?;
        let token = bridge
            .rsplit("})(\"")
            .next()
            .and_then(|s| s.split('"').next())
            .context("missing token")?;
        assert_eq!(token.len(), 64);

        let api_url = format!("{}__api", server.url);
        let missing_token = client
            .post(&api_url)
            .json(&json!({"method":"get_rooms","args":[]}))
            .send()
            .await?;
        assert_eq!(missing_token.status(), StatusCode::FORBIDDEN);

        let bad_origin = client
            .post(&api_url)
            .header("X-StreamCap-Token", token)
            .header(header::ORIGIN, "https://evil.invalid")
            .json(&json!({"method":"get_rooms","args":[]}))
            .send()
            .await?;
        assert_eq!(bad_origin.status(), StatusCode::FORBIDDEN);

        let ok = client
            .post(&api_url)
            .header("X-StreamCap-Token", token)
            .json(&json!({"method":"get_rooms","args":[]}))
            .send()
            .await?
            .error_for_status()?
            .json::<Value>()
            .await?;
        assert_eq!(ok, json!({"ok": true, "value": []}));

        let close = client
            .post(format!("{}__shutdown", server.url))
            .header("X-StreamCap-Token", token)
            .send()
            .await?;
        assert_eq!(close.status(), StatusCode::NO_CONTENT);
        server.task.await?;
        Ok(())
    }
}
