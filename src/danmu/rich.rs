//! Decode the same badge fields for live recording, recovery and old sidecars.
use super::proto::{ChatMessage, CommonTextMessage, Image};
use prost::encoding::{decode_key, decode_varint, skip_field, WireType};
use prost::Message;
use regex::bytes::Regex;
use std::sync::LazyLock;

pub(super) const CHAT: &str = "WebcastChatMessage";
pub(super) const EMOJI: &str = "WebcastEmojiChatMessage";

static IMAGE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i-u)https?://[^\x00-\x20\x7f-\xff]+?\.(?:png|jpe?g|webp|gif)(?:\?[^\x00-\x20\x7f-\xff]*)?(?:~tplv-obj\.image)?").unwrap()
});
static EMOJI_IMAGE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?-u)https?://[^\x00-\x20\x7f-\xff]+?/obj/webcast/[0-9]+\.(?:png|webp|gif)")
        .unwrap()
});
static LEVEL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"fansclub_level.*?_([0-9]+)\.png|(?:fansclub_new_advanced(?:_gray)?|star_guard_advanced)_badge_([0-9]+)_xmp").unwrap()
});

fn images(data: &[u8]) -> impl Iterator<Item = &str> {
    IMAGE
        .find_iter(data)
        .filter_map(|m| std::str::from_utf8(m.as_bytes()).ok())
}

// 24/61/78 are undocumented User extensions. Walk only the requested
// length-delimited path, accepting repeated nodes and skipping unknown fields.
fn path_images<'a>(mut data: &'a [u8], path: &[u32], out: &mut Vec<&'a str>) {
    let Some((&field, rest)) = path.split_first() else {
        out.extend(images(data));
        return;
    };
    while let Ok((tag, wire)) = decode_key(&mut data) {
        if tag == field && wire == WireType::LengthDelimited {
            let Ok(len) = decode_varint(&mut data) else {
                break;
            };
            if len > data.len() as u64 {
                break;
            }
            let (value, remaining) = data.split_at(len as usize);
            path_images(value, rest, out);
            data = remaining;
        } else if skip_field(wire, tag, &mut data, Default::default()).is_err() {
            break;
        }
    }
}

fn club_badge(data: &[u8]) -> Option<&str> {
    let mut urls = Vec::new();
    for path in [&[2, 78, 1, 2, 1][..], &[2, 61, 1]] {
        urls.clear();
        path_images(data, path, &mut urls);
        if let Some(url) = urls
            .iter()
            .find(|s| {
                s.contains("star_guard_advanced_badge") || s.contains("fansclub_new_advanced_badge")
            })
            .or_else(|| urls.iter().find(|s| s.contains("fansclub")))
        {
            return Some(*url);
        }
    }
    urls.clear();
    path_images(data, &[2, 24, 1, 4, 1, 2, 1], &mut urls);
    images(data)
        .find(|s| s.contains("star_guard_advanced_badge"))
        .or_else(|| urls.get(1).or_else(|| urls.first()).copied())
        .or_else(|| images(data).find(|s| s.contains("fansclub")))
}

fn member_badge(data: &[u8]) -> Option<&str> {
    let mut urls = Vec::new();
    path_images(data, &[2, 61], &mut urls);
    urls.iter()
        .find(|s| s.contains("subscribe_new_3x"))
        .or_else(|| urls.iter().find(|s| s.contains("subscribe")))
        .copied()
        .or_else(|| images(data).find(|s| s.contains("subscribe")))
}

fn emoji_url(data: &[u8]) -> String {
    if let Some(url) = EMOJI_IMAGE.find(data) {
        return String::from_utf8_lossy(url.as_bytes()).into_owned();
    }
    images(data)
        .filter_map(|s| s.split(['?', '~']).next())
        .find(|s| {
            !["badge", "fansclub", "level", "subscribe"]
                .iter()
                .any(|word| s.contains(word))
                && [".png", ".gif", ".webp"].iter().any(|ext| s.ends_with(ext))
        })
        .unwrap_or_default()
        .to_owned()
}

#[derive(Default)]
pub(super) struct Chat {
    pub user: String,
    pub content: String,
    pub admin_badge: String,
    pub level_badge: String,
    pub fansclub_badge: String,
    pub member_badge: String,
    pub user_level: u64,
    pub fansclub_level: u64,
    pub fansclub_name: String,
    pub fansclub_font_color: String,
    pub badge_urls: String,
    pub emoji_url: Option<String>,
}

impl Chat {
    pub fn decode(method: &str, payload: &[u8]) -> Option<Self> {
        if payload.is_empty() {
            return None;
        }
        let mut chat = Self::default();
        let user = match method {
            CHAT => {
                let msg = ChatMessage::decode(payload).ok()?;
                chat.content = msg.content;
                if let Some(label) = msg.public_area_common.and_then(|area| area.user_label) {
                    chat.member_badge = label.url().to_owned();
                }
                msg.user
            }
            EMOJI => {
                let msg = CommonTextMessage::decode(payload).ok()?;
                chat.emoji_url = Some(emoji_url(payload));
                msg.user
            }
            _ => return None,
        }
        .unwrap_or_default();
        chat.user = user.nickname;
        chat.badge_urls = user
            .badges
            .iter()
            .map(Image::url)
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("|");
        for badge in &user.badges {
            let url = badge.url();
            let Some(info) = &badge.content else { continue };
            if info.alternative_text.contains("房管") && !url.is_empty() {
                chat.admin_badge = url.to_owned();
            }
            if info.level > 0 && chat.level_badge.is_empty() {
                chat.user_level = info.level;
                chat.level_badge = url.to_owned();
            }
            if badge.image_type == 7 || url.contains("fansclub") || url.contains("star_guard") {
                if !url.is_empty() {
                    chat.fansclub_badge = url.to_owned();
                }
                if !info.name.is_empty() {
                    chat.fansclub_name.clone_from(&info.name);
                }
                if !info.font_color.is_empty() {
                    chat.fansclub_font_color.clone_from(&info.font_color);
                }
            }
        }
        if let Some(url) = club_badge(payload) {
            chat.fansclub_badge = url.to_owned();
        }
        chat.fansclub_level = LEVEL
            .captures(chat.fansclub_badge.as_bytes())
            .and_then(|c| c.get(1).or_else(|| c.get(2)))
            .and_then(|m| std::str::from_utf8(m.as_bytes()).ok()?.parse().ok())
            .unwrap_or_default();
        if chat.member_badge.is_empty() {
            chat.member_badge = member_badge(payload).unwrap_or_default().to_owned();
        }
        Some(chat)
    }
}
