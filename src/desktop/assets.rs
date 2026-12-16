//! Shared embedded WebUI assets and API method allowlist for both WebView2 and loopback fallback.
use include_dir::{include_dir, Dir};

pub const METHODS: &[&str] = &[
    "get_runtime_status",
    "get_rooms",
    "add_room",
    "add_room_manual",
    "toggle_auto_record",
    "toggle_record_danmu",
    "toggle_important",
    "remove_room",
    "open_folder",
    "open_download_folder",
    "choose_download_dir",
    "get_settings",
    "set_settings",
    "get_relay_status",
    "set_relay_settings",
    "set_overlay_settings",
    "get_wechat_relay_status",
    "set_wechat_relay_settings",
    "start_wechat_relay",
    "stop_wechat_relay",
    "refresh_wechat_relay",
    "get_recordings",
    "delete_recording",
    "render_danmu",
    "get_task",
    "test_system_notification",
];

// Embed only the frontend, not api.py, ui.py, or the developer's __pycache__.
static ASSETS: Dir<'_> = include_dir!("$CARGO_MANIFEST_DIR/dylr/webui/assets");

pub fn lookup(path: &str) -> Option<(&'static str, &'static [u8])> {
    let (mime, bytes): (_, &[u8]) = match path {
        "/index.html" => (
            "text/html; charset=utf-8",
            include_bytes!("../../dylr/webui/index.html"),
        ),
        "/styles.css" => (
            "text/css; charset=utf-8",
            include_bytes!("../../dylr/webui/styles.css"),
        ),
        "/app.js" => (
            "text/javascript; charset=utf-8",
            include_bytes!("../../dylr/webui/app.js"),
        ),
        other => {
            // Exact embedded keys only. Never decode URLs into filesystem paths.
            let key = other.strip_prefix("/assets/")?;
            let mime = match key {
                "logo.png" => "image/png",
                "platforms/bilibili.svg" | "platforms/douyin.svg" | "platforms/kuaishou.svg" => {
                    "image/svg+xml"
                }
                "mdi/css/materialdesignicons.min.css" => "text/css; charset=utf-8",
                "mdi/fonts/materialdesignicons-webfont.woff2" => "font/woff2",
                "mdi/fonts/materialdesignicons-webfont.woff" => "font/woff",
                "mdi/fonts/materialdesignicons-webfont.ttf" => "font/ttf",
                "mdi/fonts/materialdesignicons-webfont.eot" => "application/vnd.ms-fontobject",
                _ => return None,
            };
            (mime, ASSETS.get_file(key)?.contents())
        }
    };
    Some((mime, bytes))
}
