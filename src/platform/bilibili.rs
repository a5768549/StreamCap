use super::{client, digits, flv, json, text, Live};
use anyhow::{bail, ensure, Context, Result};
use reqwest::header;
use serde_json::Value;

const BASE: &str = "https://api.live.bilibili.com";

fn data(mut root: Value) -> Result<Value> {
    ensure!(
        text(&root["code"]).as_deref() == Some("0"),
        "Bilibili 查詢失敗，狀態碼 {}",
        root["code"]
    );
    ensure!(root["data"].is_object(), "Bilibili 回應缺少資料");
    Ok(root["data"].take())
}

async fn get(path: &str, params: &[(&str, &str)]) -> Result<Value> {
    let req = client()
        .await?
        .get(format!("{BASE}{path}"))
        .query(params)
        .header(header::REFERER, "https://live.bilibili.com/");
    data(json(req).await?).with_context(|| format!("Bilibili {path} 查詢失敗"))
}

async fn init(id: &str) -> Result<Value> {
    get("/room/v1/Room/room_init", &[("id", id)]).await
}

pub(super) async fn name(id: &str) -> Result<String> {
    // Resolve a short alias, but keep the input alias in the saved room ID.
    let info = init(id).await?;
    state(&info)?;
    if let Some(uid) = text(&info["uid"]).filter(|s| digits(s)) {
        // An unavailable optional display-name endpoint does not invalidate
        // an otherwise valid room. This call is not needed on every poll.
        if let Ok(owner) = get("/live_user/v1/Master/info", &[("uid", &uid)]).await {
            if let Some(name) = text(&owner["info"]["uname"]) {
                return Ok(name);
            }
        }
    }
    Ok(id.to_owned())
}

fn state(info: &Value) -> Result<Live> {
    let real_id = text(&info["room_id"])
        .filter(|s| digits(s))
        .context("Bilibili 缺少房間 ID")?;
    let live = match text(&info["live_status"]).as_deref() {
        Some("1") => true,
        Some("0" | "2") => false, // 2 is a replay, not a live broadcast.
        _ => bail!("Bilibili 直播狀態缺失或無法判讀"),
    };
    Ok(Live {
        live,
        real_id,
        ..Default::default()
    })
}

fn play_url(play: &Value) -> Result<String> {
    let urls = play["durl"].as_array().context("Bilibili 缺少播放清單")?;
    let mut choices = urls.iter().filter_map(|item| flv(&item["url"]));
    let last = choices.clone().next_back();
    let url = choices
        .find(|link| !link.contains("gotcha"))
        .or(last)
        .context("Bilibili 直播中但無可用 FLV 串流")?;
    Ok(url.to_owned())
}

fn play_info_url(play: &Value) -> Result<String> {
    let streams = play["playurl_info"]["playurl"]["stream"]
        .as_array()
        .context("Bilibili v2 缺少串流清單")?;
    let mut candidates = Vec::new();
    for stream in streams {
        if stream["protocol_name"].as_str() != Some("http_stream") {
            continue;
        }
        let Some(formats) = stream["format"].as_array() else {
            continue;
        };
        for fmt in formats {
            if fmt["format_name"].as_str() != Some("flv") {
                continue;
            }
            let Some(codecs) = fmt["codec"].as_array() else {
                continue;
            };
            for codec in codecs {
                let Some(base_url) = codec["base_url"].as_str() else {
                    continue;
                };
                let Some(infos) = codec["url_info"].as_array() else {
                    continue;
                };
                for info in infos {
                    let Some(host) = info["host"].as_str() else {
                        continue;
                    };
                    let extra = info["extra"].as_str().unwrap_or_default();
                    let full = format!("{host}{base_url}{extra}");
                    let val = Value::String(full);
                    if let Some(valid) = flv(&val) {
                        candidates.push(valid.to_owned());
                    }
                }
            }
        }
    }
    let last = candidates.last().cloned();
    candidates
        .into_iter()
        .find(|link| !link.contains("gotcha"))
        .or(last)
        .context("Bilibili v2 直播中但無可用 FLV 串流")
}

pub(super) async fn check(id: &str) -> Result<Live> {
    let mut live = state(&init(id).await?)?;
    if live.live {
        let primary = match get(
            "/room/v1/Room/playUrl",
            &[("cid", &live.real_id), ("qn", "10000"), ("platform", "web")],
        )
        .await
        {
            Ok(play) => play_url(&play),
            Err(err) => Err(err),
        };
        live.url = match primary {
            Ok(url) => url,
            Err(_) => {
                let info = get(
                    "/xlive/web-room/v2/index/getRoomPlayInfo",
                    &[
                        ("room_id", &live.real_id),
                        ("no_playurl", "0"),
                        ("mask", "1"),
                        ("qn", "10000"),
                        ("platform", "web"),
                        ("protocol", "0,1"),
                        ("format", "0,1,2"),
                        ("codec", "0,1"),
                    ],
                )
                .await?;
                play_info_url(&info)?
            }
        };
        live.rank = 5; // ORIGIN
        live.referer = Some("https://live.bilibili.com/");
    }
    Ok(live)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn handles_alias_replay_and_api_errors() {
        let info = data(json!({"code":0, "data":{"room_id":12345,"live_status":"2"}})).unwrap();
        let live = state(&info).unwrap();
        assert_eq!(live.real_id, "12345");
        assert!(!live.live);
        assert!(state(&json!({"room_id":123})).is_err());
        assert!(data(json!({"code":-404})).is_err());
    }

    #[test]
    fn selects_first_regular_cdn_or_last_available_fallback() {
        let mut play =
            json!({"durl":[{"url":"https://gotcha.test/a"}, {"url":"https://gotcha.test/b"}]});
        assert_eq!(play_url(&play).unwrap(), "https://gotcha.test/b");
        play["durl"][0]["url"] = json!("https://example.test/main.flv");
        assert_eq!(play_url(&play).unwrap(), "https://example.test/main.flv");
        assert!(play_url(&json!({"durl":[{"url":"file:///tmp/test.flv"}]})).is_err());
    }

    #[test]
    fn parses_v2_play_info_flv_and_skips_hls() {
        let info = json!({
            "playurl_info": {
                "playurl": {
                    "stream": [
                        {
                            "protocol_name": "http_hls",
                            "format": [{"format_name": "fmp4", "codec": [{"base_url": "/a.m3u8", "url_info": [{"host": "https://hls.test", "extra": ""}]}]}]
                        },
                        {
                            "protocol_name": "http_stream",
                            "format": [{
                                "format_name": "flv",
                                "codec": [{
                                    "base_url": "/live-bvc/123.flv",
                                    "url_info": [
                                        {"host": "https://gotcha.test", "extra": "?k=1"},
                                        {"host": "https://cn-cdn.test", "extra": "?k=2"}
                                    ]
                                }]
                            }]
                        }
                    ]
                }
            }
        });
        assert_eq!(
            play_info_url(&info).unwrap(),
            "https://cn-cdn.test/live-bvc/123.flv?k=2"
        );
    }
}
