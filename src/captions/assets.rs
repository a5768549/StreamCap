//! Built-in, cached, and strictly allowlisted HTTPS image resolution.
//! XML URLs are never arbitrary filesystem paths or unrestricted fetch targets.
//! Only verified PNGs rendered into our own output directory are passed to FFmpeg.
use super::text;
use anyhow::Result;
use image::{imageops, ImageFormat, ImageReader, Limits, RgbaImage};
use include_dir::{include_dir, Dir};
use regex::Regex;
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet},
    fs,
    io::Cursor,
    path::{Path, PathBuf},
    sync::LazyLock,
    time::Duration,
};
use url::Url;

static BADGES: Dir<'static> = include_dir!("$CARGO_MANIFEST_DIR/dylr/assets/douyin_badges");
static EMOJIS: Dir<'static> = include_dir!("$CARGO_MANIFEST_DIR/dylr/assets/douyin_emojis");

const MAX_REMOTE_BYTES: usize = 2 * 1024 * 1024;
const MAX_REMOTE_ATTEMPTS: usize = 256;

const ALLOWED_IMAGE_HOSTS: &[&str] = &[
    "douyinpic.com",
    "douyinstatic.com",
    "byteimg.com",
    "pstatp.com",
    "snssdk.com",
    "douyincdn.com",
    "hdslb.com",
    "ttemojis.org",
];

pub(super) fn default_allow_download() -> bool {
    if cfg!(test) {
        return false;
    }
    !env_offline_assets()
}

pub(crate) fn env_offline_assets() -> bool {
    matches!(
        std::env::var("STREAMCAP_OFFLINE_ASSETS").as_deref(),
        Ok("1" | "true" | "TRUE")
    ) || matches!(
        std::env::var("STREAMCAP_NO_ASSET_DOWNLOAD").as_deref(),
        Ok("1" | "true" | "TRUE")
    )
}

pub(super) fn is_allowed_image_url(raw: &str) -> bool {
    if raw.len() > 2048 {
        return false;
    }
    let Ok(url) = Url::parse(raw) else {
        return false;
    };
    if url.scheme() != "https"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
    {
        return false;
    }
    let Some(host) = url.host_str().map(str::to_ascii_lowercase) else {
        return false;
    };
    if host.parse::<std::net::IpAddr>().is_ok() {
        return false;
    }
    ALLOWED_IMAGE_HOSTS.iter().any(|allowed| {
        host == *allowed
            || host
                .strip_suffix(allowed)
                .is_some_and(|prefix| prefix.ends_with('.'))
    })
}

pub(super) fn emoji(token: &str) -> Option<&'static str> {
    Some(match token {
        "看" => "look.png",
        "捂脸" => "facepalm.png",
        "流泪" => "tear.png",
        "比心" => "heart-gesture.png",
        "酷拽" => "cool.png",
        "钱" => "money.png",
        "微笑" => "smile.png",
        "思考" => "thinking.png",
        "杀马特" => "strive.png",
        "发怒" => "angry.png",
        "呆无辜" => "innocent-daze.png",
        "疑问" => "confused.png",
        "打call" => "cheer.png",
        "躺平" => "lying-flat.png",
        "爱心" => "love-heart.png",
        "二哈" => "silly-husky.png",
        "干饭人" => "rice-person.png",
        "黑脸" => "black-face.png",
        "舔屏" => "lick-screen.png",
        "勾引" => "seduce.png",
        "坏笑" => "evil-grin.png",
        "做鬼脸" => "tongue-out.png",
        "好开心" => "pleasant.png",
        "噢买尬" => "oh-my-god.png",
        "憨笑" => "silly-laugh.png",
        "害羞" => "shy.png",
        "调皮" => "naughty.png",
        "发呆" => "daze.png",
        "尬笑" => "awkward-laugh.png",
        "龇牙" => "grin.png",
        "握手" => "handshake.png",
        "庆祝" => "celebrate.png",
        "耶" => "yeah.png",
        "啤酒" => "beer.png",
        _ => return None,
    })
}

fn identity(url: &str) -> String {
    url.split(['?', '#'])
        .next()
        .unwrap_or_default()
        .rsplit('/')
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase()
}

// Match the Python cache's MD5(url) naming, not a security-sensitive hash.
// Never use the original filename, an arbitrary extension or an XML directory.
fn legacy_name(url: &str) -> Option<String> {
    if !url.starts_with("https://") && !url.starts_with("http://") {
        return None;
    }
    let name = identity(url);
    let ext = match name.rsplit('.').next()? {
        ext @ ("jpg" | "jpeg" | "gif" | "webp") => ext,
        _ => "png",
    };
    Some(format!("{:x}.{ext}", md5::compute(url.as_bytes())))
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub(super) enum Asset {
    Builtin(String),
    Cached {
        key: String,
        url: String,
        fansclub_name: String,
        fansclub_font_color: String,
        fallback_builtin: Option<String>,
    },
}

fn badge_id(name: &str, kind: usize, attrs: &HashMap<String, String>) -> Option<String> {
    static GRADE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?:grade|level)_v?\d*[_-](\d+)").unwrap());
    static FANS: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?:badge|level_v6)[_-](\d+)").unwrap());
    let level = |field: &str, pattern: &Regex| {
        attrs
            .get(field)
            .and_then(|s| s.parse::<u8>().ok())
            .filter(|n| *n > 0)
            .or_else(|| pattern.captures(name)?[1].parse::<u8>().ok())
    };
    let stem = match kind {
        0 => format!("new_user_grade_level_v1_{}", level("user_level", &GRADE)?),
        1 => {
            let n = level("fansclub_level", &FANS)?;
            if name.contains("gray_badge") {
                format!("fansclub_new_advanced_gray_badge_{n}_xmp")
            } else {
                format!("fansclub_new_advanced_badge_{n}_xmp")
            }
        }
        2 => "webcast_admin_badge".into(),
        3 if name.contains("subscribe") => "subscribe_new_3x".into(),
        3 if name.contains("watch") => "userlabel_new_watch".into(),
        3 => "userlabel_new_chat".into(),
        _ => return None,
    };
    Some(format!("{stem}.png~tplv-obj.image"))
}

pub(super) fn badges(attrs: &HashMap<String, String>) -> Vec<Asset> {
    let mut seen = HashSet::new();
    let mut selected = [false; 4];
    let mut result = Vec::new();
    let primary = [
        "admin_badge",
        "level_badge",
        "fansclub_badge",
        "member_badge",
    ];
    let urls = primary
        .into_iter()
        .filter_map(|key| attrs.get(key).map(String::as_str))
        .chain(
            attrs
                .get("badge_urls")
                .into_iter()
                .flat_map(|s| s.split('|')),
        );
    let club_name = attrs
        .get("fansclub_name")
        .map(|s| s.trim().to_owned())
        .unwrap_or_default();
    let club_color = attrs
        .get("fansclub_font_color")
        .map(|s| s.trim().to_owned())
        .unwrap_or_default();

    for url in urls.map(str::trim).filter(|s| !s.is_empty()) {
        let name = identity(url);
        if name.contains("userlabel_regular_chat")
            || name.contains("userlabel_regular_watch")
            || !seen.insert(name.clone())
        {
            continue;
        }
        let kind = if name.contains("admin") {
            2
        } else if name.contains("subscribe") || name.contains("userlabel") {
            3
        } else if name.contains("fansclub") || name.contains("star_guard") {
            1
        } else if name.contains("grade_level") || name.contains("user_grade") {
            0
        } else {
            4
        };
        if kind < selected.len() && std::mem::replace(&mut selected[kind], true) {
            continue;
        }
        let local = badge_id(&name, kind, attrs)
            .into_iter()
            .chain([name.clone(), format!("{name}~tplv-obj.image")])
            .find(|id| BADGES.get_file(id).is_some());
        let is_text_fansclub = kind == 1 && name.contains("fansclub_level_v6");
        let asset = if is_text_fansclub && !club_name.is_empty() {
            match legacy_name(url) {
                Some(key) => Asset::Cached {
                    key,
                    url: url.to_owned(),
                    fansclub_name: club_name.clone(),
                    fansclub_font_color: club_color.clone(),
                    fallback_builtin: local,
                },
                None => match local {
                    Some(id) => Asset::Builtin(id),
                    None => continue,
                },
            }
        } else {
            match local {
                Some(id) => Asset::Builtin(id),
                None => match legacy_name(url) {
                    Some(key) => Asset::Cached {
                        key,
                        url: url.to_owned(),
                        fansclub_name: if kind == 1 {
                            club_name.clone()
                        } else {
                            String::new()
                        },
                        fansclub_font_color: if kind == 1 {
                            club_color.clone()
                        } else {
                            String::new()
                        },
                        fallback_builtin: None,
                    },
                    None => continue,
                },
            }
        };
        result.push((kind, asset));
        if result.len() == 16 {
            break;
        }
    }
    result.sort_by_key(|(kind, _)| *kind);
    result.into_iter().map(|(_, a)| a).collect()
}

#[derive(Clone)]
pub(super) struct Picture {
    pub pixels: Option<std::sync::Arc<[u8]>>,
    pub path: PathBuf,
    pub width: u32,
    pub height: u32,
}

fn decode_image(bytes: &[u8]) -> Option<image::DynamicImage> {
    // Legacy .image assets can be PNG or WebP. Sniff the bytes with strict limits.
    let mut reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(4096);
    limits.max_image_height = Some(4096);
    limits.max_alloc = Some(64 * 1024 * 1024);
    reader.limits(limits);
    reader.decode().ok()
}

fn fetch_remote_image(url: &str, allow_loopback_http: bool) -> Option<Vec<u8>> {
    if !allow_loopback_http && !is_allowed_image_url(url) {
        return None;
    }
    let fetch = async {
        let mut builder = reqwest::Client::builder()
            .user_agent(crate::platform::USER_AGENT)
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(10));
        if !allow_loopback_http {
            builder = builder.https_only(true);
        } else {
            builder = builder.no_proxy();
        }
        let client = builder.build().ok()?;
        let mut resp = client
            .get(url)
            .header(reqwest::header::REFERER, "https://live.douyin.com/")
            .send()
            .await
            .ok()?;
        if !resp.status().is_success() {
            return None;
        }
        if resp
            .content_length()
            .is_some_and(|n| n > MAX_REMOTE_BYTES as u64)
        {
            return None;
        }
        let mut buf = Vec::new();
        while let Some(chunk) = resp.chunk().await.ok()? {
            if buf.len() + chunk.len() > MAX_REMOTE_BYTES {
                return None;
            }
            buf.extend_from_slice(&chunk);
        }
        (!buf.is_empty()).then_some(buf)
    };
    if let Ok(handle) = tokio::runtime::Handle::try_current() {
        tokio::task::block_in_place(|| handle.block_on(fetch))
    } else {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .ok()?
            .block_on(fetch)
    }
}

pub(super) struct Assets {
    resident: usize,
    pub(super) native: bool,
    output: PathBuf,
    collect_images: bool,
    allow_download: bool,
    #[cfg(test)]
    allow_loopback_http: bool,
    legacy: PathBuf,
    pictures: HashMap<(u32, Vec<Asset>), Option<Picture>>,
    failed_urls: HashSet<String>,
    remote_attempts: usize,
}

impl Assets {
    pub fn new(xml: &Path, ass: &Path, collect_images: bool, allow_download: bool) -> Result<Self> {
        let source = std::path::absolute(xml)?;
        let legacy = source
            .parent()
            .and_then(Path::parent)
            .unwrap_or(Path::new("."))
            .join(".cache");
        Ok(Self {
            resident: 0,
            native: false,
            output: ass.with_file_name("assets"),
            collect_images,
            allow_download: allow_download && !env_offline_assets(),
            #[cfg(test)]
            allow_loopback_http: false,
            legacy,
            pictures: HashMap::new(),
            failed_urls: HashSet::new(),
            remote_attempts: 0,
        })
    }

    pub fn inline(&mut self, name: &str) -> Result<Option<Picture>> {
        self.render(36, &[Asset::Builtin(name.into())])
    }

    pub fn standalone(&mut self, url: &str) -> Result<Option<Picture>> {
        let name = identity(url);
        let asset = if EMOJIS.get_file(&name).is_some() {
            Asset::Builtin(name)
        } else if let Some(key) = legacy_name(url) {
            Asset::Cached {
                key,
                url: url.to_owned(),
                fansclub_name: String::new(),
                fansclub_font_color: String::new(),
                fallback_builtin: None,
            }
        } else {
            return Ok(None);
        };
        self.render(48, &[asset])
    }

    pub(super) fn cache_only(&mut self) {
        self.allow_download = false;
    }
    pub(super) fn motion_bytes(&mut self, url: &str) -> Option<Vec<u8>> {
        let key = legacy_name(url)?;
        self.read_or_download_cached(&key, url, false)
    }
    pub fn strip(&mut self, badges: &[Asset]) -> Result<Option<Picture>> {
        self.render(32, badges)
    }

    fn read_or_download_cached(&mut self, key: &str, url: &str, badge: bool) -> Option<Vec<u8>> {
        let dir = self.legacy.join(if badge { "badges" } else { "emoji" });
        let path = dir.join(key);
        if let Ok(meta) = fs::symlink_metadata(&path) {
            if meta.is_file() && meta.len() > 0 && meta.len() <= 8 * 1024 * 1024 {
                if let Ok(bytes) = fs::read(&path) {
                    return Some(bytes);
                }
            }
        }
        if !self.allow_download || self.remote_attempts >= MAX_REMOTE_ATTEMPTS {
            return None;
        }
        if self.failed_urls.contains(url) {
            return None;
        }
        #[cfg(test)]
        let loopback = self.allow_loopback_http;
        #[cfg(not(test))]
        let loopback = false;
        if !loopback && !is_allowed_image_url(url) {
            self.failed_urls.insert(url.to_owned());
            return None;
        }
        self.remote_attempts += 1;
        let Some(bytes) = fetch_remote_image(url, loopback) else {
            self.failed_urls.insert(url.to_owned());
            return None;
        };
        // Validate decode before caching to disk.
        if decode_image(&bytes).is_none() {
            self.failed_urls.insert(url.to_owned());
            return None;
        }
        if fs::create_dir_all(&dir).is_ok() {
            if let Ok(mut tmp) = tempfile::NamedTempFile::new_in(&dir) {
                use std::io::Write;
                if tmp.write_all(&bytes).is_ok() {
                    let _ = tmp.persist_noclobber(&path);
                }
            }
        }
        Some(bytes)
    }

    fn load(&mut self, asset: &Asset, height: u32) -> Option<RgbaImage> {
        let badge = height == 32;
        let original = match asset {
            Asset::Builtin(id) => {
                let dir = if badge { &BADGES } else { &EMOJIS };
                decode_image(dir.get_file(id)?.contents())?
            }
            Asset::Cached {
                key,
                url,
                fansclub_name,
                fansclub_font_color,
                fallback_builtin,
            } => {
                if let Some(bytes) = self.read_or_download_cached(key, url, badge) {
                    let decoded = decode_image(&bytes)?;
                    if badge && !fansclub_name.is_empty() && decoded.width() >= 120 {
                        image::DynamicImage::ImageRgba8(text::compose_fansclub_badge(
                            decoded.to_rgba8(),
                            fansclub_name,
                            fansclub_font_color,
                        ))
                    } else {
                        decoded
                    }
                } else if let Some(fallback) = fallback_builtin {
                    decode_image(BADGES.get_file(fallback)?.contents())?
                } else {
                    return None;
                }
            }
        };
        let width = (original.width() as f64 * height as f64 / original.height() as f64)
            .round_ties_even() as u32;
        if width > 1024 {
            return None;
        }
        if !self.collect_images {
            // The full ASS needs layout metrics only, not PNG pixels.
            return Some(RgbaImage::new(width.max(1), height));
        }
        Some(
            original
                .resize_exact(width.max(1), height, imageops::FilterType::Lanczos3)
                .to_rgba8(),
        )
    }

    fn render(&mut self, height: u32, ids: &[Asset]) -> Result<Option<Picture>> {
        if ids.is_empty() {
            return Ok(None);
        }
        let key = (height, ids.to_owned());
        if let Some(hit) = self.pictures.get(&key) {
            return Ok(hit.clone());
        }
        let mut images = Vec::new();
        for id in ids {
            if let Some(img) = self.load(id, height) {
                images.push(img);
            }
        }
        if images.is_empty() {
            self.pictures.insert(key, None);
            return Ok(None);
        }
        let width =
            images.iter().map(RgbaImage::width).sum::<u32>() + (images.len() as u32 - 1) * 4;
        if !self.collect_images {
            let picture = Picture {
                pixels: None,
                path: PathBuf::new(),
                width,
                height,
            };
            self.pictures.insert(key, Some(picture.clone()));
            return Ok(Some(picture));
        }
        let mut strip = RgbaImage::new(width, height);
        let mut x = 0;
        for image in images {
            imageops::replace(&mut strip, &image, x, 0);
            x += image.width() as i64 + 4;
        }
        let mut digest = Sha256::new();
        digest.update(width.to_be_bytes());
        digest.update(height.to_be_bytes());
        digest.update(strip.as_raw());
        let path = self.output.join(format!("{:x}.png", digest.finalize()));
        if !self.native && !path.is_file() {
            fs::create_dir_all(&self.output)?;
            let mut tmp = tempfile::NamedTempFile::new_in(&self.output)?;
            strip.write_to(&mut tmp, ImageFormat::Png)?;
            // Parallel segment workers may finish the exact same PNG together.
            if let Err(err) = tmp.persist_noclobber(&path) {
                if !path.is_file() {
                    return Err(err.error.into());
                }
            }
        }
        if self.native {
            self.resident += strip.as_raw().len();
            anyhow::ensure!(
                self.resident <= 96 * 1024 * 1024,
                "native texture budget exceeded"
            );
        }
        let picture = Picture {
            pixels: self.native.then(|| std::sync::Arc::from(strip.into_raw())),
            path,
            width,
            height,
        };
        self.pictures.insert(key, Some(picture.clone()));
        Ok(Some(picture))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[test]
    fn image_url_allowlist_blocks_http_private_and_foreign_hosts() {
        for ok in [
            "https://p11-webcast.douyinpic.com/img/webcast/new_badge.png~tplv-obj.image",
            "https://p3-webcast.byteimg.com/obj/webcast/999.webp",
            "https://i0.hdslb.com/bfs/emote/1.png",
            "https://ttemojis.org/assets/images/douyin-emojis/smile.png",
        ] {
            assert!(is_allowed_image_url(ok), "{ok}");
        }
        for bad in [
            "http://p11-webcast.douyinpic.com/a.png",
            "https://127.0.0.1/a.png",
            "https://[::1]/a.png",
            "https://douyinpic.com.evil.test/a.png",
            "https://user@douyinpic.com/a.png",
            "https://douyinpic.com:8443/a.png",
            "file:///C:/Windows/win.ini",
        ] {
            assert!(!is_allowed_image_url(bad), "{bad}");
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn safe_remote_download_caches_valid_image_and_rejects_corrupt() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let xml = tmp.path().join("主播/01.xml");
        fs::create_dir_all(xml.parent().unwrap())?;
        fs::write(&xml, "<i/>")?;
        let ass = tmp.path().join("processing/01.ass");
        let png_bytes = include_bytes!("../../dylr/assets/douyin_emojis/love-heart.png");

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let server = tokio::spawn(async move {
            for _ in 0..2 {
                let (mut sock, _) = listener.accept().await.unwrap();
                let mut req = [0u8; 2048];
                let n = sock.read(&mut req).await.unwrap();
                let line = String::from_utf8_lossy(&req[..n]);
                if line.starts_with("GET /good.png") {
                    let hdr = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        png_bytes.len()
                    );
                    sock.write_all(hdr.as_bytes()).await.unwrap();
                    sock.write_all(png_bytes).await.unwrap();
                } else {
                    sock.write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Length: 7\r\nConnection: close\r\n\r\nnot-png",
                    )
                    .await
                    .unwrap();
                }
            }
        });

        let mut assets = Assets::new(&xml, &ass, true, true)?;
        assets.allow_loopback_http = true;
        let good_url = format!("http://{addr}/good.png");
        let bad_url = format!("http://{addr}/bad.png");
        let pic = assets.standalone(&good_url)?.expect("downloaded emoji");
        assert_eq!(pic.height, 48);
        assert!(assets.standalone(&bad_url)?.is_none());
        server.await?;

        // Second load must succeed purely offline from the written MD5 cache.
        let mut offline = Assets::new(&xml, &ass, true, false)?;
        let cached = offline.standalone(&good_url)?.expect("cached emoji");
        assert_eq!(cached.width, pic.width);
        let cache_file = tmp
            .path()
            .join(".cache/emoji")
            .join(legacy_name(&good_url).unwrap());
        assert!(cache_file.is_file());
        assert!(!tmp
            .path()
            .join(".cache/emoji")
            .join(legacy_name(&bad_url).unwrap())
            .exists());
        Ok(())
    }
}
