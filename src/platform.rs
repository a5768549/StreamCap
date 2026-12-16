//! Public, anonymous room lookup. `Err` means unknown, not offline: callers
//! must not stop an active recording on a transient API or schema failure.
mod bilibili;
mod douyin;
mod kuaishou;
mod sign;

use crate::config::Room;
use anyhow::{bail, ensure, Context, Result};
use reqwest::{header, Client, RequestBuilder, Response};
use serde_json::Value;
use std::time::Duration;
use url::Url;

pub const USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140.0.0.0 Safari/537.36";
const PENDING: &str = "将会在开播时获取";

// Do not derive Debug/Serialize: playback URLs and cookies are ephemeral.
#[derive(Clone, Default)]
pub struct Live {
    pub live: bool,
    pub real_id: String,
    pub url: String,
    pub rank: u8,
    pub web_rid: Option<String>,
    pub cookie: String,
    pub referer: Option<&'static str>,
}

#[derive(Debug, PartialEq)]
enum Target {
    Douyin(String),
    Profile(String),
    Short(String),
    Reflow(String),
    Kuaishou(String),
    Bilibili(String),
}

fn digits(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 32
        && s.bytes().all(|b| b.is_ascii_digit())
        && s.bytes().any(|b| b != b'0')
}

fn identifier(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 256
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'='))
}

fn extract_share_url(input: &str) -> Option<&str> {
    if !input.chars().any(|c| c.is_whitespace() || !c.is_ascii()) {
        return None;
    }
    let mut rest = input;
    while let Some(pos) = rest.find("https://").or_else(|| rest.find("http://")) {
        let candidate = &rest[pos..];
        let end = candidate
            .find(|c: char| {
                !c.is_ascii()
                    || c.is_whitespace()
                    || matches!(
                        c,
                        '"' | '\'' | '<' | '>' | ',' | ';' | ')' | ']' | '}' | '`'
                    )
            })
            .unwrap_or(candidate.len());
        let link = &candidate[..end];
        if let Ok(url) = Url::parse(link) {
            if matches!(
                url.host_str().unwrap_or_default(),
                "live.douyin.com"
                    | "www.douyin.com"
                    | "douyin.com"
                    | "www.iesdouyin.com"
                    | "v.douyin.com"
                    | "webcast.amemv.com"
                    | "webcast.douyin.com"
                    | "live.kuaishou.com"
                    | "live.bilibili.com"
            ) {
                return Some(link);
            }
        }
        rest = &candidate[end.max(1)..];
    }
    None
}

fn parse(input: &str, platform: &str) -> Result<Target> {
    let input = input.trim();
    ensure!(
        !input.is_empty() && input.len() <= 8192,
        "直播間輸入為空或過長"
    );
    let platform = platform.trim().to_ascii_lowercase();
    let platform = if platform == "auto" { "" } else { &platform };
    if platform == "kuaishou" && identifier(input) {
        return Ok(Target::Kuaishou(input.to_owned()));
    }
    if digits(input) {
        return match platform {
            "" | "douyin" => Ok(Target::Douyin(input.to_owned())),
            "bilibili" => Ok(Target::Bilibili(input.to_owned())),
            _ => bail!("不支援此平台"),
        };
    }
    // Share messages can contain a link surrounded by CJK text or instructions.
    let input = extract_share_url(input).unwrap_or(input);
    let url = if input.contains("://") {
        Url::parse(input)
    } else {
        Url::parse(&format!("https://{}", input.trim_start_matches('/')))
    }
    .context("直播間網址格式錯誤")?;
    ensure!(
        matches!(url.scheme(), "https" | "http")
            && url.username().is_empty()
            && url.password().is_none()
            && url.port().is_none(),
        "無效直播間網址"
    );
    let parts: Vec<_> = url.path().trim_matches('/').split('/').collect();
    let (expected, target) = match (url.host_str().unwrap_or_default(), parts.as_slice()) {
        ("live.douyin.com", [id]) if digits(id) => ("douyin", Target::Douyin((*id).into())),
        ("www.douyin.com" | "douyin.com", ["follow", "live", id]) if digits(id) => {
            ("douyin", Target::Douyin((*id).into()))
        }
        (
            "www.douyin.com" | "douyin.com" | "www.iesdouyin.com",
            ["user", id] | ["share", "user", id],
        ) if identifier(id) => ("douyin", Target::Profile((*id).into())),
        ("v.douyin.com", [key]) if identifier(key) => ("douyin", Target::Short((*key).into())),
        (
            "webcast.amemv.com" | "webcast.douyin.com" | "live.douyin.com" | "www.iesdouyin.com"
            | "www.douyin.com",
            [.., "reflow", id] | ["share", "live", id],
        ) if digits(id) => ("douyin", Target::Reflow((*id).into())),
        ("live.kuaishou.com", ["u", id]) if identifier(id) => {
            ("kuaishou", Target::Kuaishou((*id).into()))
        }
        ("live.bilibili.com", [id] | ["blanc", id] | ["h5", id]) if digits(id) => {
            ("bilibili", Target::Bilibili((*id).into()))
        }
        _ => bail!("不支援此直播間網址或 ID"),
    };
    ensure!(
        platform.is_empty() || platform == expected,
        "指定平台與網址不符"
    );
    Ok(target)
}

fn room(platform: &str, source: &str, name: &str, preferred: &str) -> Room {
    let (id, url, user_sec_id) = match platform {
        "bilibili" => (
            format!("bilibili:{source}"),
            format!("https://live.bilibili.com/{source}"),
            None,
        ),
        "kuaishou" => (
            format!("kuaishou:{source}"),
            format!("https://live.kuaishou.com/u/{source}"),
            None,
        ),
        "douyin-profile" => (
            format!("{PENDING}{:x}", md5::compute(source)),
            format!("https://www.douyin.com/user/{source}"),
            Some(source.to_owned()),
        ),
        _ => (
            source.to_owned(),
            format!("https://live.douyin.com/{source}"),
            None,
        ),
    };
    let platform = if user_sec_id.is_some() {
        "douyin"
    } else {
        platform
    };
    let name = [preferred, name, source]
        .into_iter()
        .map(str::trim)
        .find(|n| !n.is_empty())
        .unwrap_or(source);
    Room {
        id,
        name: name.to_owned(),
        platform: platform.to_owned(),
        source_id: source.to_owned(),
        user_sec_id,
        source_url: Some(url),
        auto_record: true,
        record_danmu: platform == "douyin",
        important: false,
        ..Default::default()
    }
}

pub async fn resolve(input: &str, platform: &str, preferred_name: &str) -> Result<Room> {
    let mut target = parse(input, platform)?;
    if let Target::Short(key) = &target {
        target = douyin::short(key).await?;
    }
    if let Target::Reflow(id) = &target {
        target = Target::Douyin(douyin::reflow(id).await?);
    }
    match target {
        Target::Douyin(id) => {
            let name = douyin::name(&id, preferred_name).await?;
            Ok(room("douyin", &id, &name, preferred_name))
        }
        Target::Profile(sec) => {
            let (name, id) = douyin::profile(&sec).await?;
            Ok(match id {
                Some(id) => room("douyin", &id, &name, preferred_name),
                None => room("douyin-profile", &sec, &name, preferred_name),
            })
        }
        Target::Bilibili(id) => {
            let name = bilibili::name(&id).await?;
            Ok(room("bilibili", &id, &name, preferred_name))
        }
        Target::Kuaishou(id) => {
            let state = kuaishou::fetch(&id).await?;
            Ok(room("kuaishou", &id, &state.0, preferred_name))
        }
        _ => bail!("抖音分享連結未解析到直播間"),
    }
}

pub async fn check(room: &Room) -> Result<Live> {
    let raw = if room.source_id.is_empty() {
        &room.id
    } else {
        &room.source_id
    };
    let id = raw
        .strip_prefix(&format!("{}:", room.platform))
        .unwrap_or(raw);
    match room.platform.as_str() {
        "douyin" | "" if room.id.starts_with(PENDING) || !digits(id) => {
            let sec = room
                .user_sec_id
                .as_deref()
                .filter(|s| identifier(s))
                .context("待開播房間缺少用戶 ID")?;
            let (_, rid) = douyin::profile(sec).await?;
            let Some(rid) = rid else {
                return Ok(Live::default());
            };
            let mut live = douyin::check(&rid).await?;
            live.web_rid = Some(rid);
            Ok(live)
        }
        "douyin" | "" => douyin::check(id).await,
        "bilibili" if digits(id) => bilibili::check(id).await,
        "kuaishou" if identifier(id) => Ok(kuaishou::fetch(id).await?.1),
        _ => bail!("無效的平台或直播間 ID"),
    }
}

fn builder() -> reqwest::ClientBuilder {
    // Do not follow short-link redirects or forward headers to another host.
    let mut headers = header::HeaderMap::new();
    headers.insert(
        header::ACCEPT_LANGUAGE,
        header::HeaderValue::from_static("zh-CN,zh;q=0.8,zh-TW;q=0.7,en;q=0.3"),
    );
    Client::builder()
        .user_agent(USER_AGENT)
        .default_headers(headers)
        .https_only(true)
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(15))
}

async fn client() -> Result<&'static Client> {
    static PUBLIC: tokio::sync::OnceCell<Client> = tokio::sync::OnceCell::const_new();
    Ok(PUBLIC
        .get_or_try_init(|| async { builder().build() })
        .await?)
}

async fn send(req: RequestBuilder) -> Result<Response> {
    Ok(req.send().await.map_err(reqwest::Error::without_url)?)
}

async fn bytes(req: RequestBuilder, max: usize) -> Result<Vec<u8>> {
    let mut res = send(req).await?;
    ensure!(
        res.status().is_success(),
        "直播平台回應 HTTP {}",
        res.status()
    );
    let mut bytes = Vec::new();
    while let Some(chunk) = res.chunk().await.map_err(reqwest::Error::without_url)? {
        ensure!(bytes.len() + chunk.len() <= max, "直播平台回應超過大小限制");
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

async fn json(req: RequestBuilder) -> Result<Value> {
    let body = bytes(req, 4 * 1024 * 1024).await?;
    serde_json::from_slice(&body).context("直播平台未回傳有效 JSON")
}

fn text(value: &Value) -> Option<String> {
    match value {
        Value::String(s) if !s.trim().is_empty() => Some(s.trim().to_owned()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

fn flv(value: &Value) -> Option<&str> {
    let link = value.as_str()?.trim();
    let url = Url::parse(link).ok()?;
    if !matches!(url.scheme(), "https" | "http")
        || url.domain().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.path().to_ascii_lowercase().ends_with(".m3u8")
    {
        return None;
    }
    Some(link)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_sources_and_normalizes_ids() {
        assert_eq!(parse(" 123 ", "").unwrap(), Target::Douyin("123".into()));
        assert_eq!(
            parse("123", "BILIBILI").unwrap(),
            Target::Bilibili("123".into())
        );
        assert_eq!(
            parse("//live.bilibili.com/123/?x=y", "auto").unwrap(),
            Target::Bilibili("123".into())
        );
        assert_eq!(
            parse("live.kuaishou.com/u/a-b_1#foo", "").unwrap(),
            parse("a-b_1", "kuaishou").unwrap()
        );
        assert_eq!(
            parse("https://douyin.com/user/MS4_a-1/?x=z", "").unwrap(),
            Target::Profile("MS4_a-1".into())
        );
        assert_eq!(
            parse("分享 https://v.douyin.com/Ab-c/ 複製", "").unwrap(),
            Target::Short("Ab-c".into())
        );
        assert_eq!(
            parse(
                "复制打开抖音，看看【主播的直播】https://v.douyin.com/Xy-9/直播间",
                ""
            )
            .unwrap(),
            Target::Short("Xy-9".into())
        );
        assert_eq!(
            parse("https://www.douyin.com/follow/live/888999?from=1", "").unwrap(),
            Target::Douyin("888999".into())
        );
        assert_eq!(
            parse("正在直播 https://live.bilibili.com/h5/54321 快來看", "").unwrap(),
            Target::Bilibili("54321".into())
        );
        assert_eq!(
            parse("https://webcast.amemv.com/reflow/999?foo=1", "douyin").unwrap(),
            Target::Reflow("999".into())
        );
    }

    #[test]
    fn rejects_ambiguous_or_foreign_urls() {
        for bad in [
            "",
            "0",
            "ftp://live.douyin.com/1",
            "live.douyin.com:8000/1",
            "https://evil@live.douyin.com/1",
            "https://live.douyin.com.evil.test/1",
            "https://example.org/reflow/1",
            "live.douyin.com/123x",
            "live.kuaishou.com/u/abc%2Fdef",
        ] {
            assert!(parse(bad, "").is_err(), "{bad}");
        }
        assert!(parse("live.bilibili.com/1", "douyin").is_err());
        assert!(parse("https://live.douyin.com/1", "bilibili").is_err());
    }

    #[test]
    fn room_identity_and_pending_defaults_match_legacy() {
        let p = room("douyin-profile", "MS4_abc", "test", " preferred ");
        assert!(p.id.starts_with(PENDING) && p.auto_record && p.record_danmu && !p.important);
        assert_eq!(p.user_sec_id.as_deref(), Some("MS4_abc"));
        assert_eq!(p.name, "preferred");
        assert_eq!(p.id, room("douyin-profile", "MS4_abc", "", "").id);
        let numeric_profile = room("douyin-profile", "123", "", "");
        assert!(numeric_profile.id.starts_with(PENDING));
        assert_eq!(numeric_profile.platform, "douyin");
        assert_eq!(numeric_profile.user_sec_id.as_deref(), Some("123"));
        let b = room("bilibili", "12", "", "");
        assert_eq!(
            (b.id.as_str(), b.name.as_str(), b.record_danmu),
            ("bilibili:12", "12", false)
        );
    }
}
