use super::{builder, client, digits, flv, json, parse, send, sign, text, Live, Target};
use anyhow::{bail, ensure, Context, Result};
use rand::{distributions::Alphanumeric, Rng};
use reqwest::{
    cookie::{CookieStore, Jar},
    header, Client,
};
use serde_json::Value;
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::sync::Mutex;
use url::Url;

const HOME: &str = "https://live.douyin.com/";
const ENTER: &str = "https://live.douyin.com/webcast/room/web/enter/";
const PROFILE: &str = "https://www.douyin.com/aweme/v1/web/user/profile/other/";
const DEVICE: &str = "cookie_enabled=true&screen_width=1920&screen_height=1080&browser_language=zh-CN&browser_platform=Win32&browser_name=Chrome&browser_version=140.0.0.0";

struct Session {
    client: Client,
    jar: Arc<Jar>,
    created: Instant,
    failures: std::sync::atomic::AtomicUsize,
}

impl Session {
    // Only share public visitor cookies with the Douyin websocket, not the
    // entire HTTP cookie jar or cookies from the user's installed browser.
    fn danmu_cookie(&self) -> String {
        let url = Url::parse(HOME).expect("static Douyin URL");
        let Some(header) = self.jar.cookies(&url) else {
            return String::new();
        };
        header
            .to_str()
            .unwrap_or_default()
            .split(';')
            .map(str::trim)
            .filter(|item| matches!(item.split_once('='), Some(("ttwid" | "__ac_nonce", _))))
            .collect::<Vec<_>>()
            .join("; ")
    }
}

async fn session() -> Result<Arc<Session>> {
    static SESSION: Mutex<Option<Arc<Session>>> = Mutex::const_new(None);
    let mut cached = SESSION.lock().await;
    if let Some(session) = cached.as_ref() {
        if session.created.elapsed() < Duration::from_secs(3600)
            && session.failures.load(std::sync::atomic::Ordering::Relaxed) < 5
        {
            return Ok(session.clone());
        }
    }
    let jar = Arc::new(Jar::default());
    let client = builder().cookie_provider(jar.clone()).build()?;
    let response = send(
        client
            .get(HOME)
            .header(header::ACCEPT, "text/html,*/*;q=0.8"),
    )
    .await
    .context("抖音匿名會話初始化失敗")?;
    ensure!(
        response.status().is_success() || response.status().is_redirection(),
        "抖音匿名會話 HTTP {}",
        response.status()
    );
    let session = Arc::new(Session {
        client,
        jar,
        created: Instant::now(),
        failures: Default::default(),
    });
    *cached = Some(session.clone());
    Ok(session)
}

fn success(data: &Value) -> Result<()> {
    if let Some(code) = data.get("status_code") {
        ensure!(
            text(code).as_deref() == Some("0"),
            "抖音查詢失敗，狀態碼 {code}"
        );
    }
    ensure!(data["status_msg"] != "系统繁忙，请稍后再试", "抖音系統繁忙");
    Ok(())
}

async fn api(
    url: &str,
    referer: &str,
    params: &str,
    token_len: usize,
) -> Result<(Value, Arc<Session>)> {
    let session = session().await?;
    let token: String = rand::thread_rng()
        .sample_iter(&Alphanumeric)
        .take(token_len)
        .map(char::from)
        .collect();
    let query = format!("{params}&msToken={token}");
    let signature = sign::sign(&query);
    let request = session
        .client
        .get(format!("{url}?{query}&a_bogus={signature}"))
        .header(header::REFERER, referer);
    let result = json(request).await.and_then(|data| {
        success(&data)?;
        ensure!(
            data["user"].is_object()
                || data["data"]["user"].is_object()
                || data["data"]["data"][0].is_object(),
            "抖音回應缺少房間或用戶資料"
        );
        Ok(data)
    });
    if result.is_err() {
        session
            .failures
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    } else {
        session
            .failures
            .store(0, std::sync::atomic::Ordering::Relaxed);
    }
    Ok((result?, session))
}

async fn enter(id: &str) -> Result<(Value, Arc<Session>)> {
    let query = format!("aid=6383&app_name=douyin_web&live_id=1&device_platform=web&language=zh-CN&enter_from=web_live&{DEVICE}&web_rid={id}&enter_source=&is_need_double_stream=false&insert_task_id=&live_reason=");
    api(ENTER, &format!("{HOME}{id}"), &query, 188)
        .await
        .context("抖音直播間查詢失敗")
}

pub(super) async fn name(id: &str, preferred: &str) -> Result<String> {
    let (root, _) = enter(id).await?;
    text(&root["data"]["user"]["nickname"])
        .or_else(|| text(&root["data"]["data"][0]["owner"]["nickname"]))
        .or_else(|| {
            let p = preferred.trim();
            (!p.is_empty()).then(|| p.to_owned())
        })
        .context("抖音回應缺少主播名稱")
}

pub(super) async fn short(key: &str) -> Result<Target> {
    // Inspect Location; never issue an HTTP request to the returned URL.
    let url = format!("https://v.douyin.com/{key}/");
    let response = send(client().await?.get(url))
        .await
        .context("抖音短連結查詢失敗")?;
    ensure!(
        response.status().is_redirection(),
        "抖音短連結未重新導向，HTTP {}",
        response.status()
    );
    let location = response
        .headers()
        .get(header::LOCATION)
        .context("抖音短連結缺少 Location")?
        .to_str()?;
    parse(location, "douyin")
}

pub(super) async fn reflow(id: &str) -> Result<String> {
    let req = client()
        .await?
        .get("https://webcast.amemv.com/webcast/room/reflow/info/")
        .query(&[
            ("type_id", "0"),
            ("live_id", "1"),
            ("room_id", id),
            ("app_id", "1128"),
        ]);
    let root = json(req).await.context("抖音分享房間查詢失敗")?;
    success(&root)?;
    web_rid(&root["data"]["room"]).context("抖音分享連結缺少 web_rid")
}

fn web_rid(room: &Value) -> Option<String> {
    [&room["web_rid"], &room["owner"]["web_rid"], &room["webRid"]]
        .into_iter()
        .filter_map(text)
        .find(|s| digits(s))
}

fn profile_fields(user: &Value) -> Result<(String, Option<Target>)> {
    let name = text(&user["nickname"]).context("抖音用戶資料缺少名稱")?;
    if let Some(id) = web_rid(user) {
        return Ok((name, Some(Target::Douyin(id))));
    }
    let mut target = None;
    for field in ["room_data", "room", "live_room", "roomData"] {
        let data = &user[field];
        let decoded;
        let room = if let Some(s) = data.as_str().filter(|s| !s.is_empty()) {
            decoded = serde_json::from_str::<Value>(s).context("抖音用戶房間資料格式錯誤")?;
            &decoded
        } else {
            data
        };
        if let Some(rid) = web_rid(room) {
            return Ok((name, Some(Target::Douyin(rid))));
        }
        if target.is_none() {
            target = ["id_str", "room_id_str", "room_id", "id"]
                .iter()
                .filter_map(|key| text(&room[*key]))
                .find(|s| digits(s))
                .map(Target::Reflow);
        }
    }
    if target.is_none() {
        target = ["room_id_str", "room_id", "roomId"]
            .iter()
            .filter_map(|key| text(&user[*key]))
            .find(|s| digits(s))
            .map(Target::Reflow);
    }
    Ok((name, target))
}

pub(super) async fn profile(sec: &str) -> Result<(String, Option<String>)> {
    let query = format!("device_platform=webapp&aid=6383&channel=channel_pc_web&sec_user_id={sec}&pc_client_type=1&version_code=290100&version_name=29.1.0&{DEVICE}&browser_online=true&engine_name=Blink&engine_version=140.0.0.0&os_name=Windows&os_version=10&platform=PC");
    let (root, _) = api(
        PROFILE,
        &format!("https://www.douyin.com/user/{sec}"),
        &query,
        132,
    )
    .await
    .context("抖音用戶主頁查詢失敗")?;
    let user = root.get("user").unwrap_or(&root["data"]["user"]);
    let (name, target) = profile_fields(user)?;
    let rid = match target {
        Some(Target::Douyin(rid)) => Some(rid),
        Some(Target::Reflow(id)) => Some(reflow(&id).await?),
        _ => None,
    };
    Ok((name, rid))
}

fn stream(stream: &Value) -> Result<(String, u8)> {
    let flvs = &stream["flv_pull_url"];
    for (key, rank) in [
        ("FULL_HD1", 6),
        ("ORIGIN", 5),
        ("ORIGION", 5),
        ("HD1", 4),
        ("SD1", 3),
        ("SD2", 2),
    ] {
        if let Some(link) = flv(&flvs[key]) {
            return Ok((link.to_owned(), rank));
        }
    }
    if let Some(link) = flvs.as_object().and_then(|map| map.values().find_map(flv)) {
        return Ok((link.to_owned(), 0));
    }
    // Some room responses only expose the nested SDK stream_data JSON.
    let sdk = &stream["live_core_sdk_data"]["pull_data"]["stream_data"];
    let decoded;
    let data = if let Some(s) = sdk.as_str() {
        decoded = serde_json::from_str::<Value>(s).context("抖音 SDK 流格式錯誤")?;
        &decoded
    } else {
        sdk
    };
    for (key, rank) in [("uhd", 6), ("origin", 5), ("hd", 4), ("sd", 3), ("ld", 2)] {
        if let Some(link) = flv(&data["data"][key]["main"]["flv"]) {
            return Ok((link.to_owned(), rank));
        }
    }
    if let Some(link) = data["data"]
        .as_object()
        .and_then(|map| map.values().find_map(|entry| flv(&entry["main"]["flv"])))
    {
        return Ok((link.to_owned(), 0));
    }
    bail!("抖音直播中但無可用 FLV 串流")
}

fn state(data: &Value) -> Result<Live> {
    let item = &data["data"][0];
    let real_id = [&item["id_str"], &item["id"]]
        .into_iter()
        .filter_map(text)
        .find(|s| digits(s));
    match text(&item["status"]).as_deref() {
        Some("2") => {
            let (url, rank) = stream(&item["stream_url"])?;
            Ok(Live {
                live: true,
                real_id: real_id.context("抖音直播缺少房間 ID")?,
                url,
                rank,
                ..Default::default()
            })
        }
        Some("0" | "1" | "3" | "4") => Ok(Live {
            real_id: real_id.unwrap_or_default(),
            ..Default::default()
        }),
        _ => bail!("抖音直播狀態缺失或無法判讀"),
    }
}

pub(super) async fn check(id: &str) -> Result<Live> {
    let (root, session) = enter(id).await?;
    let mut live = state(&root["data"])?;
    if live.live {
        live.cookie = session.danmu_cookie();
    }
    Ok(live)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn picks_flv_in_legacy_quality_order_and_preserves_long_ids() {
        let data = json!({"data":[{"status":"2", "id_str":"1234567890123456789", "id":3,
            "stream_url":{"flv_pull_url":{"FULL_HD1":"", "ORIGION":"https://example.test/b.flv?x=1", "HD1":"https://example.test/c.flv"}}}]});
        let live = state(&data).unwrap();
        assert!(live.live);
        assert_eq!(live.real_id, "1234567890123456789");
        assert_eq!(live.rank, 5);
        assert_eq!(live.url, "https://example.test/b.flv?x=1");
        assert_eq!(
            stream(&json!({"flv_pull_url":{"UNKNOWN":"https://example.test/v"}}))
                .unwrap()
                .1,
            0
        );
        let sdk = json!({"data":{"uhd":{"main":{"flv":"https://example.test/v.flv"}}}});
        assert_eq!(
            stream(&json!({"live_core_sdk_data":{"pull_data":{"stream_data":sdk.to_string()}}}))
                .unwrap()
                .1,
            6
        );
        let sdk_other = json!({"data":{"md":{"main":{"flv":"https://example.test/md.flv"}}}});
        assert_eq!(
            stream(
                &json!({"live_core_sdk_data":{"pull_data":{"stream_data":sdk_other.to_string()}}})
            )
            .unwrap(),
            ("https://example.test/md.flv".into(), 0)
        );
    }

    #[test]
    fn profile_room_id_is_not_a_web_rid_and_cookie_stays_anonymous() {
        let user = json!({"nickname":"主播", "room":{"id_str":"111"}});
        assert_eq!(
            profile_fields(&user).unwrap().1,
            Some(Target::Reflow("111".into()))
        );
        let jar = Arc::new(Jar::default());
        let url = Url::parse(HOME).unwrap();
        jar.add_cookie_str("ttwid=public-token; Path=/", &url);
        jar.add_cookie_str("unrelated=test; Path=/", &url);
        let session = Session {
            client: builder().build().unwrap(),
            jar,
            created: Instant::now(),
            failures: Default::default(),
        };
        assert_eq!(session.danmu_cookie(), "ttwid=public-token");
    }

    #[test]
    fn distinguishes_errors_from_offline() {
        assert!(success(&json!({"status_code":500})).is_err());
        assert!(state(&json!({"data":[]})).is_err());
        assert!(state(&json!({"data":[{"status":2,"id":3}]})).is_err());
        assert!(!state(&json!({"data":[{"status":4}]})).unwrap().live);
    }

    #[test]
    fn profile_uses_web_rid_before_numeric_room_id() {
        let mut user = json!({"nickname":"主播", "room_id":0});
        assert_eq!(profile_fields(&user).unwrap().1, None);
        user["room_id"] = json!(123);
        assert_eq!(
            profile_fields(&user).unwrap().1,
            Some(Target::Reflow("123".into()))
        );
        user["room_data"] = json!(r#"{"owner":{"web_rid":"456"}}"#);
        assert_eq!(
            profile_fields(&user).unwrap().1,
            Some(Target::Douyin("456".into()))
        );
    }
}
