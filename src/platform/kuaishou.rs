use super::{bytes, client, flv, text, Live};
use anyhow::{bail, ensure, Context, Result};
use serde::Deserialize;
use serde_json::Value;

pub(super) async fn fetch(id: &str) -> Result<(String, Live)> {
    let req = client()
        .await?
        .get(format!("https://live.kuaishou.com/u/{id}"));
    let body = bytes(req, 12 * 1024 * 1024)
        .await
        .context("快手直播頁查詢失敗")?;
    parse_page(std::str::from_utf8(&body).context("快手頁面編碼錯誤")?, id)
}

fn parse_page(html: &str, id: &str) -> Result<(String, Live)> {
    let (_, tail) = html
        .split_once("window.__INITIAL_STATE__")
        .context("快手頁面缺少直播資料")?;
    let script = tail
        .trim_start()
        .strip_prefix('=')
        .context("快手狀態資料格式錯誤")?
        .trim_start();
    let script = script
        .split_once("</script>")
        .map_or(script, |(json, _)| json);
    // Parse one JSON value, never evaluate page scripts. Some versions
    // append JS-only fields after the JSON liveStream/author pair.
    if let Ok(root) = Value::deserialize(&mut serde_json::Deserializer::from_str(script)) {
        let node = lookup(&root, id).context("快手頁面找不到該用戶的直播資料")?;
        return state(node, id);
    }
    let (_, tail) = script
        .split_once("{\"liveStream\"")
        .context("快手直播資料格式錯誤")?;
    let (body, _) = tail
        .split_once(",\"gameInfo\"")
        .context("快手直播欄位不完整")?;
    let node: Value = serde_json::from_str(&format!("{{\"liveStream\"{body}}}"))?;
    ensure!(matches_owner(&node, id), "快手頁面用戶與要求不符");
    state(&node, id)
}

fn matches_owner(node: &Value, id: &str) -> bool {
    let author = &node["author"];
    let aliases = ["principalId", "userId", "id", "kwaiId"];
    let mut identified = false;
    for alias in aliases.into_iter().filter_map(|key| text(&author[key])) {
        if alias == id {
            return true;
        }
        identified |=
            alias.bytes().all(|b| b.is_ascii_digit()) == id.bytes().all(|b| b.is_ascii_digit());
    }
    !identified
}

fn lookup<'a>(root: &'a Value, id: &str) -> Option<&'a Value> {
    // Recommendation lists can precede the actual room in serialized state.
    // Prefer the requested author; never treat a recommendation as the room.
    fn find<'a>(root: &'a Value, id: &str, allow_unidentified: bool) -> Option<&'a Value> {
        match root {
            Value::Object(map) if map.contains_key("liveStream") => {
                let author = &root["author"];
                let exact = ["principalId", "userId", "id", "kwaiId"]
                    .iter()
                    .any(|k| text(&author[*k]).as_deref() == Some(id));
                (exact || (allow_unidentified && matches_owner(root, id))).then_some(root)
            }
            Value::Object(map) => map.values().find_map(|v| find(v, id, allow_unidentified)),
            Value::Array(arr) if !allow_unidentified => arr.iter().find_map(|v| find(v, id, false)),
            _ => None,
        }
    }
    find(root, id, false).or_else(|| find(root, id, true))
}

fn number(value: &Value) -> u64 {
    value
        .as_u64()
        .or_else(|| value.as_str()?.parse().ok())
        .unwrap_or(0)
}

fn best_url(urls: &Value) -> Result<String> {
    let video = urls
        .get("h264")
        .or_else(|| urls.get("hevc"))
        .or_else(|| urls.get(0))
        .unwrap_or(urls);
    let reps = video["adaptationSet"]["representation"]
        .as_array()
        .context("快手缺少串流畫質清單")?;
    let mut best = None;
    for rep in reps {
        let Some(url) = flv(&rep["url"]) else {
            continue;
        };
        let score = (
            number(&rep["bitrate"]),
            number(&rep["width"]),
            number(&rep["height"]),
        );
        if best.is_none_or(|(prior, _)| score > prior) {
            best = Some((score, url));
        }
    }
    best.map(|(_, url)| url.to_owned())
        .context("快手直播中但無可用 FLV 串流")
}

fn state(node: &Value, id: &str) -> Result<(String, Live)> {
    let name = text(&node["author"]["name"]).unwrap_or_else(|| id.to_owned());
    let live = Live {
        real_id: id.to_owned(),
        ..Default::default()
    };
    let stream = &node["liveStream"];
    if stream.is_null() || stream["isLiving"] == false || node["author"]["living"] == false {
        return Ok((name, live));
    }
    ensure!(stream.is_object(), "快手直播狀態格式錯誤");
    let urls = &stream["playUrls"];
    if urls.is_null()
        || urls.as_object().is_some_and(|o| o.is_empty())
        || urls.as_array().is_some_and(|a| a.is_empty())
    {
        if stream["isLiving"] == true || node["author"]["living"] == true {
            bail!("快手直播中但播放清單為空");
        }
        return Ok((name, live));
    }
    let url = best_url(urls)?;
    Ok((
        name,
        Live {
            live: true,
            url,
            rank: 6,
            ..live
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_script_with_trailing_js_and_sorts_quality_numerically() {
        let html = r#"<script>window.__INITIAL_STATE__ = {"room":{"liveStream":{"playUrls":{"h264":{"adaptationSet":{"representation":[
            {"bitrate":9000,"url":""}, {"bitrate":"900","url":"https://example.test/low"},
            {"bitrate":"2000","width":720,"url":"https://example.test/mid"},
            {"bitrate":2000,"width":1080,"url":"https://example.test/high"}
        ]}}}},"author":{"name":"測試"},"gameInfo":null}};(function(){var s;</script>"#;
        let (name, live) = parse_page(html, "abc").unwrap();
        assert_eq!(name, "測試");
        assert_eq!(live.rank, 6);
        assert_eq!(live.url, "https://example.test/high");
        assert!(live.live);
        let urls =
            json!([{"adaptationSet":{"representation":[{"url":"https://example.test/one"}]}}]);
        assert_eq!(best_url(&urls).unwrap(), "https://example.test/one");
        let hevc = json!({"hevc":{"adaptationSet":{"representation":[{"bitrate":1500,"url":"https://example.test/hevc.flv"}]}}});
        assert_eq!(best_url(&hevc).unwrap(), "https://example.test/hevc.flv");
    }

    #[test]
    fn selects_requested_author_instead_of_recommendation() {
        let html = r#"window.__INITIAL_STATE__={"list":[{"liveStream":null,"author":{"name":"Wrong"}}],"room":{"liveStream":null,"author":{"principalId":"target","name":"Correct"}}}"#;
        assert_eq!(parse_page(html, "target").unwrap().0, "Correct");
        assert!(parse_page(html, "other").is_err());
    }

    #[test]
    fn differentiates_offline_from_unreadable_pages() {
        let offline = r#"window.__INITIAL_STATE__={"liveStream":null,"author":{"name":"A"},"gameInfo":undefined};"#;
        assert!(!parse_page(offline, "abc").unwrap().1.live);
        assert!(parse_page("<html>invalid</html>", "abc").is_err());
        assert!(parse_page(
            r#"window.__INITIAL_STATE__={"liveStream":{"isLiving":true}}"#,
            "abc"
        )
        .is_err());
    }
}
