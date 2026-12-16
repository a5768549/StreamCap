use std::path::PathBuf;
use std::time::{Duration, Instant};

use anyhow::{anyhow, ensure, Context, Result};
use serde::Deserialize;
use serde_json::{json, Value};
use tao::dpi::LogicalSize;
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy};
use tao::platform::run_return::EventLoopExtRunReturn;
use tao::window::{Icon, Theme, Window, WindowBuilder};
use tokio::runtime::Handle;
use wry::http::Request;
use wry::{NewWindowResponse, WebContext, WebViewBuilder, WebViewBuilderExtWindows};

use super::assets::METHODS;
use super::fallback;
use super::protocol::{serve, DOCUMENT_URL, START_URL};
use crate::App;

const TITLE: &str = "抖音录制";
const BACKGROUND: (u8, u8, u8, u8) = (11, 15, 20, 255);
const SMOKE_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Deserialize)]
#[serde(untagged, deny_unknown_fields)]
enum Message {
    Call {
        id: u64,
        method: String,
        args: Vec<Value>,
    },
    Smoke {
        smoke: String,
        detail: Option<String>,
    },
}

enum UiEvent {
    Reply { script: String, rooms: bool },
    Smoke(Result<()>),
}

fn parse_message(request: &Request<String>) -> Option<Message> {
    if request.uri() != DOCUMENT_URL || request.body().len() > 65536 {
        return None;
    }
    serde_json::from_str(request.body()).ok()
}

fn dispatch(
    request: Request<String>,
    app: &App,
    rt: &Handle,
    proxy: &EventLoopProxy<UiEvent>,
    smoke: bool,
) {
    match parse_message(&request) {
        Some(Message::Smoke {
            smoke: status,
            detail,
        }) if smoke => {
            let result = if status == "ready" {
                Ok(())
            } else {
                Err(anyhow!("WebView2 smoke: {}", detail.unwrap_or(status)))
            };
            let _ = proxy.send_event(UiEvent::Smoke(result));
        }
        Some(Message::Call { id, method, args }) => {
            let app = app.clone();
            let proxy = proxy.clone();
            rt.spawn(async move {
                let allowed =
                    METHODS.contains(&method.as_str()) && (!smoke || method.starts_with("get_"));
                let result = if allowed {
                    app.call(&method, args).await
                } else {
                    Err(anyhow!("Unsupported desktop API method"))
                };
                let rooms = method == "get_rooms" && result.as_ref().is_ok_and(Value::is_array);
                let payload = match result {
                    Ok(value) => json!({ "id": id, "ok": true, "value": value }),
                    Err(error) => json!({ "id": id, "ok": false, "value": error.to_string() }),
                };
                // Serialize as a JS string and parse as data, not an object literal.
                let encoded = Value::String(payload.to_string());
                let script = format!("window.__streamcapReply(JSON.parse({encoded}));");
                let _ = proxy.send_event(UiEvent::Reply { script, rooms });
            });
        }
        _ => {}
    }
}

fn confirm_close(window: &Window, language: &str) -> bool {
    let message = match language.trim() {
        "zh-Hant" => "確定要關閉並停止所有錄製嗎？",
        "zh-Hans" => "确定要关闭并停止所有录制吗？",
        _ => "Close the app and stop all recordings?",
    };
    rfd::MessageDialog::new()
        .set_parent(window)
        .set_title(TITLE)
        .set_description(message)
        .set_buttons(rfd::MessageButtons::YesNo)
        .set_level(rfd::MessageLevel::Warning)
        .show()
        == rfd::MessageDialogResult::Yes
}

fn icon() -> Option<Icon> {
    let image = image::load_from_memory(include_bytes!("../../logo.ico"))
        .ok()?
        .into_rgba8();
    let (width, height) = image.dimensions();
    Icon::from_rgba(image.into_raw(), width, height).ok()
}

pub fn run(app: App, rt: Handle) -> Result<()> {
    let smoke = std::env::var("STREAMCAP_UI_SMOKE").as_deref() == Ok("1");
    let deadline = smoke.then(|| Instant::now() + SMOKE_TIMEOUT);
    let mut events = EventLoopBuilder::<UiEvent>::with_user_event().build();
    let window = WindowBuilder::new()
        .with_title(TITLE)
        .with_theme(Some(Theme::Dark))
        .with_background_color(BACKGROUND)
        .with_inner_size(LogicalSize::new(1240.0, 760.0))
        .with_window_icon(icon())
        .with_visible(!smoke)
        .with_focused(!smoke)
        .build(&events)?;
    let profile = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("StreamCap")
        .join(if smoke { "WebView2Smoke" } else { "WebView2" });
    let mut context = WebContext::new(Some(profile));
    let bridge = format!(
        "{}({}, {}, {smoke});",
        include_str!("bridge.js"),
        json!(DOCUMENT_URL),
        json!(METHODS)
    );
    let backend = app.clone();
    let ipc_rt = rt.clone();
    let proxy = events.create_proxy();
    let webview = match WebViewBuilder::new_with_web_context(&mut context)
        .with_https_scheme(true)
        .with_theme(wry::Theme::Dark)
        .with_background_color(BACKGROUND)
        .with_focused(!smoke)
        .with_devtools(false)
        .with_browser_accelerator_keys(false)
        .with_default_context_menus(false)
        .with_drag_drop_handler(|_| true)
        .with_download_started_handler(|_, _| false)
        .with_new_window_req_handler(|_, _| NewWindowResponse::Deny)
        .with_navigation_handler(|url| url == DOCUMENT_URL)
        .with_custom_protocol("streamcap".into(), |_, request| serve(request))
        .with_initialization_script(bridge)
        .with_ipc_handler(move |request| dispatch(request, &backend, &ipc_rt, &proxy, smoke))
        .with_url(START_URL)
        .build(&window)
    {
        Ok(webview) => webview,
        Err(error) if !smoke => {
            tracing::warn!(%error, "WebView2 unavailable; launching local browser fallback UI");
            drop(window);
            let server = rt.block_on(fallback::start_server(app.clone()))?;
            fallback::open_in_browser(&server.url);
            let prompt = match app.language().trim() {
                "zh-Hant" => format!(
                    "偵測不到 WebView2，已啟動本機瀏覽器介面：\n{}\n\n按下「確定」將關閉介面並停止所有錄製。",
                    server.url
                ),
                "zh-Hans" => format!(
                    "未检测到 WebView2，已启动本地浏览器界面：\n{}\n\n点击“确定”将关闭界面并停止所有录制。",
                    server.url
                ),
                _ => format!(
                    "WebView2 is unavailable. Local browser UI started at:\n{}\n\nClick OK to close and stop all recordings.",
                    server.url
                ),
            };
            rfd::MessageDialog::new()
                .set_title(TITLE)
                .set_level(rfd::MessageLevel::Info)
                .set_description(prompt)
                .set_buttons(rfd::MessageButtons::Ok)
                .show();
            server.stop.cancel();
            let _ = rt.block_on(server.task);
            return Ok(());
        }
        Err(error) => return Err(error).context("Failed to create StreamCap WebView2"),
    };

    // run_return lets the caller shut down recordings before dropping Tokio.
    let mut rooms_ok = false;
    let mut outcome = None;
    let code = events.run_return(|event, _, control| {
        if outcome.is_some() {
            *control = ControlFlow::Exit;
            return;
        }
        *control = deadline.map_or(ControlFlow::Wait, ControlFlow::WaitUntil);
        if deadline.is_some_and(|end| Instant::now() >= end) {
            outcome = Some(Err(anyhow!(
                "WebView2 smoke timed out waiting for UI and get_rooms"
            )));
        } else {
            match event {
                Event::UserEvent(UiEvent::Reply { script, rooms }) => {
                    if let Err(error) = webview.evaluate_script(&script) {
                        tracing::warn!(%error, "Desktop IPC reply failed");
                        if smoke {
                            outcome =
                                Some(Err(anyhow!("WebView2 smoke IPC reply failed: {error}")));
                        }
                    } else {
                        rooms_ok |= rooms;
                    }
                }
                Event::UserEvent(UiEvent::Smoke(result)) => {
                    outcome = Some(result.and_then(|()| {
                        ensure!(rooms_ok, "WebView2 smoke did not receive rooms");
                        Ok(())
                    }));
                }
                Event::WindowEvent {
                    event: WindowEvent::CloseRequested,
                    ..
                } => {
                    if smoke {
                        outcome = Some(Err(anyhow!("WebView2 smoke interrupted")));
                    } else if confirm_close(&window, &app.language()) {
                        outcome = Some(Ok(()));
                    }
                }
                _ => {}
            }
        }
        if outcome.is_some() {
            *control = ControlFlow::Exit;
        }
    });
    ensure!(code == 0, "Desktop event loop failed: {code}");
    outcome.context("Desktop event loop ended unexpectedly")??;
    if smoke {
        tracing::info!("WebView2 smoke passed: embedded UI loaded and get_rooms resolved");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ipc_requires_exact_document_and_structured_call() {
        let body = r#"{"id":1,"method":"get_rooms","args":[]}"#;
        let message = |uri: &str, data: &str| {
            parse_message(&Request::builder().uri(uri).body(data.to_owned()).unwrap())
        };
        assert!(matches!(
            message(DOCUMENT_URL, body),
            Some(Message::Call { .. })
        ));
        for url in [
            "https://streamcap.localhost.evil/index.html",
            "https://streamcap.localhost/app.js",
            "http://streamcap.localhost/index.html",
            "https://streamcap.localhost/index.html?q",
            START_URL,
        ] {
            assert!(message(url, body).is_none());
        }
        assert!(message(DOCUMENT_URL, "not JSON").is_none());
        assert!(message(DOCUMENT_URL, &format!("{body}{}", " ".repeat(65536))).is_none());
    }

    #[test]
    fn bridge_exposes_the_frontends_api() {
        let js = include_str!("../../dylr/webui/app.js");
        let mut count = 0;
        for call in js.split("window.pywebview.api.").skip(1) {
            let method = call.split_once('(').unwrap().0;
            assert!(METHODS.contains(&method), "missing API: {method}");
            count += 1;
        }
        assert!(count > 0);
        assert_eq!(METHODS.len(), 26);
    }
}
