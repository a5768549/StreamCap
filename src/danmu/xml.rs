use super::gifts;
use super::proto::{Envelope, GiftMessage, Image};
use super::rich::{Chat, CHAT, EMOJI};
use anyhow::{ensure, Result};
use base64::{engine::general_purpose::STANDARD, Engine};
use quick_xml::{events::Event, Reader};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{BufReader, BufWriter, Write};
use std::path::Path;
use tokio::sync::broadcast;

const HEADER: &str = "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n";
const CHAT_HEADER: &str = "<?xml-stylesheet type=\"text/xsl\" href=\"#s\"?>\n<i>\n";

fn parent(file: &Path) -> &Path {
    file.parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
}

fn escape(s: &str, attribute: bool) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' if attribute => out.push_str("&quot;"),
            '\n' if attribute => out.push_str("&#10;"),
            '\r' => out.push_str("&#13;"),
            '\t' if attribute => out.push_str("&#9;"),
            '\t' | '\n' => out.push(ch),
            '\0'..='\x1f' | '\u{fffe}' | '\u{ffff}' => (),
            _ => out.push(ch),
        }
    }
    out
}

fn attr(s: &str) -> String {
    escape(s, true)
}

fn optional(out: &mut impl Write, key: &str, value: &str) -> std::io::Result<()> {
    if !value.is_empty() {
        write!(out, " {key}=\"{}\"", attr(value))?;
    }
    Ok(())
}

// Match round(seconds, 2) stringification in existing XML: 0.0, 1.0, 1.2, 1.23.
fn seconds(s: f64) -> String {
    let s = if s.is_finite() && s > 0.0 { s } else { 0.0 };
    let mut value = format!("{s:.2}");
    if value.ends_with('0') {
        value.pop();
    }
    value
}

impl Chat {
    fn write_xml(&self, out: &mut impl Write, t: i64, s: &str) -> std::io::Result<()> {
        write!(
            out,
            "  <d p=\"{s},1,25,16777215,{t},0,1602022773,0\" user=\"{}\"",
            attr(&self.user)
        )?;
        optional(out, "admin_badge", &self.admin_badge)?;
        optional(out, "level_badge", &self.level_badge)?;
        optional(out, "fansclub_badge", &self.fansclub_badge)?;
        optional(out, "member_badge", &self.member_badge)?;
        if self.user_level > 0 {
            write!(out, " user_level=\"{}\"", self.user_level)?;
        }
        if self.fansclub_level > 0 {
            write!(out, " fansclub_level=\"{}\"", self.fansclub_level)?;
        }
        optional(out, "fansclub_name", &self.fansclub_name)?;
        optional(out, "fansclub_font_color", &self.fansclub_font_color)?;
        optional(out, "badge_urls", &self.badge_urls)?;
        optional(
            out,
            "emoji_url",
            self.emoji_url.as_deref().unwrap_or_default(),
        )?;
        writeln!(out, ">{}</d>", escape(&self.content, false))
    }

    fn overlay(&self, room: &str, t: i64) -> Value {
        let mut row = json!({"room": room, "user": self.user, "content": self.content, "t": t});
        if let Some(url) = &self.emoji_url {
            row["emoji_url"] = json!(url);
        }
        row
    }
}

fn write_gift(
    out: &mut impl Write,
    msg: GiftMessage,
    t: i64,
    s: &str,
    id: i64,
) -> std::io::Result<()> {
    let user = msg.user.unwrap_or_default();
    let gift = msg.gift.unwrap_or_default();
    write!(
        out,
        concat!(
            "  <gift t=\"{}\" s=\"{}\" user=\"{}\" gift_id=\"{}\" gift_name=\"{}\" ",
            "repeat_count=\"{}\" total_count=\"{}\" combo_count=\"{}\" diamond_count=\"{}\""
        ),
        t,
        s,
        attr(&user.nickname),
        msg.gift_id,
        attr(&gift.name),
        msg.repeat_count,
        msg.total_count,
        msg.combo_count,
        gift.diamond_count
    )?;
    optional(out, "gift_icon", gift.image.as_ref().map_or("", Image::url))?;
    optional(
        out,
        "avatar",
        user.avatar_thumb.as_ref().map_or("", Image::url),
    )?;
    writeln!(out, r#" msg_id="{id}" />"#)
}

/// Counts are messages, never a monetary total or a number of individual donations.
#[derive(serde::Serialize, Debug, Default, PartialEq, Eq)]
pub struct GiftStats {
    pub standard: usize,
    pub light: usize,
    pub play: usize,
    pub sort: usize,
    pub invalid: usize,
}

fn write_event(
    out: &mut impl Write,
    method: &str,
    bytes: &[u8],
    t: i64,
    s: &str,
    id: i64,
    stats: &mut GiftStats,
) -> std::io::Result<bool> {
    match gifts::decode(method, bytes) {
        Some(gifts::Event::Standard(gift)) => {
            write_gift(out, *gift, t, s, id)?;
            stats.standard += 1;
        }
        Some(gifts::Event::Light(gift)) => {
            write!(
                out,
                r#"  <light_gift t="{t}" s="{s}" msg_id="{id}" gift_id="{}""#,
                gift.gift_id
            )?;
            optional(out, "gift_name", &gift.name)?;
            optional(out, "gift_icon", &gift.icon)?;
            if let Some(value) = gift.diamond_count {
                write!(out, r#" diamond_count="{value}""#)?;
            }
            // No confirmed sender or combo semantics for this wire type.
            for (field, value) in [(2, gift.field_2), (3, gift.field_3), (10, gift.field_10)] {
                if let Some(value) = value {
                    write!(out, r#" field_{field}="{value}""#)?;
                }
            }
            writeln!(out, " />")?;
            stats.light += 1;
        }
        Some(kind) => {
            let label = if matches!(kind, gifts::Event::Play) {
                stats.play += 1;
                "play"
            } else {
                stats.sort += 1;
                "sort"
            };
            writeln!(
                out,
                r#"  <gift_event kind="{label}" t="{t}" s="{s}" msg_id="{id}" />"#
            )?;
        }
        None => {
            stats.invalid += 1;
            return Ok(false);
        }
    }
    Ok(true)
}

pub(super) struct Archive {
    room: String,
    chat: BufWriter<File>,
    all: BufWriter<File>,
    gifts: BufWriter<File>,
    stats: GiftStats,
}

impl Archive {
    pub fn open(video: &Path) -> Result<Self> {
        let dir = parent(video);
        fs::create_dir_all(dir)?;
        let create = |suffix: &str, header: &str| -> Result<_> {
            let mut name = video
                .file_stem()
                .ok_or_else(|| anyhow::anyhow!("影片缺少檔名"))?
                .to_owned();
            name.push(suffix);
            let mut file = BufWriter::new(File::create_new(dir.join(name))?);
            write!(file, "{HEADER}{header}")?;
            file.flush()?;
            Ok(file)
        };
        Ok(Self {
            room: dir
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned(),
            chat: create(".xml", CHAT_HEADER)?,
            all: create("_all.xml", "<messages>\n")?,
            gifts: create("_gift.xml", "<gifts>\n")?,
            stats: GiftStats::default(),
        })
    }

    pub fn append(
        &mut self,
        messages: Vec<Envelope>,
        t: i64,
        elapsed: f64,
        overlay: &broadcast::Sender<Value>,
    ) -> Result<()> {
        let s = seconds(elapsed);
        for msg in messages {
            writeln!(self.all, concat!("  <m t=\"{}\" s=\"{}\" method=\"{}\" msg_id=\"{}\" msg_type=\"{}\" ",
                "offset=\"{}\" need_wrds_store=\"{}\" wrds_version=\"{}\" wrds_sub_key=\"{}\">{}</m>"),
                t, s, attr(&msg.method), msg.msg_id, msg.msg_type, msg.offset,
                u8::from(msg.need_wrds_store), msg.wrds_version, attr(&msg.wrds_sub_key), STANDARD.encode(&msg.payload))?;
            if gifts::accepts(&msg.method) {
                write_event(
                    &mut self.gifts,
                    &msg.method,
                    &msg.payload,
                    t,
                    &s,
                    msg.msg_id,
                    &mut self.stats,
                )?;
            } else if let Some(chat) = Chat::decode(&msg.method, &msg.payload) {
                chat.write_xml(&mut self.chat, t, &s)?;
                let _ = overlay.send(chat.overlay(&self.room, t));
            }
        }
        self.all.flush()?;
        self.chat.flush()?;
        self.gifts.flush()?;
        Ok(())
    }

    pub fn finish(self) -> Result<()> {
        // Attempt every closing tag even if one of the files has an I/O error.
        if self.stats.invalid > 0 {
            tracing::warn!(
                invalid = self.stats.invalid,
                "Unrecognized gift payloads retained in raw archive"
            );
        }
        tracing::info!(?self.stats,"gift archive closed");
        let close =
            |mut file: BufWriter<File>, tag: &[u8]| file.write_all(tag).and_then(|_| file.flush());
        let all = close(self.all, b"</messages>");
        let chat = close(self.chat, b"</i>");
        let gifts = close(self.gifts, b"</gifts>");
        all.and(chat).and(gifts)?;
        Ok(())
    }
}

// Stream one message at a time. Old archives can be many GB; ignore bad
// base64/protobuf rows without discarding valid messages that follow them.
fn visit_payloads(
    all_xml: &Path,
    allow_truncated: bool,
    accepts: impl Fn(&str) -> bool,
    mut consume: impl FnMut(&str, &[u8], i64, f64, i64) -> Result<bool>,
) -> Result<usize> {
    let mut reader = Reader::from_reader(BufReader::new(File::open(all_xml)?));
    let mut buf = Vec::new();
    let mut encoded = Vec::new();
    let mut method = String::new();
    let mut msg_id = 0i64;
    let (mut t, mut s) = (0i64, 0.0f64);
    let mut count = 0;
    let (mut opened, mut closed) = (false, false);
    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) if e.name().as_ref() == b"messages" => {
                ensure!(!opened, "彈幕封存檔包含重複根節點");
                opened = true;
            }
            Ok(Event::Empty(e)) if e.name().as_ref() == b"messages" => {
                ensure!(!opened, "彈幕封存檔包含重複根節點");
                opened = true;
                closed = true;
            }
            Ok(Event::End(e)) if e.name().as_ref() == b"messages" => closed = true,
            Ok(Event::Start(e)) if e.name().as_ref() == b"m" => {
                ensure!(opened && !closed, "彈幕封存檔缺少 messages 根節點");
                method.clear();
                encoded.clear();
                msg_id = 0;
                t = 0;
                s = 0.0;
                for field in e.attributes() {
                    let field = field?;
                    let value = || field.decode_and_unescape_value(reader.decoder());
                    match field.key.as_ref() {
                        b"method" => method.push_str(&value()?),
                        b"s" => {
                            s = value()?
                                .parse()
                                .ok()
                                .filter(|x: &f64| x.is_finite())
                                .unwrap_or_default()
                        }
                        b"t" => t = value()?.parse().unwrap_or_default(),
                        b"msg_id" => msg_id = value()?.parse().unwrap_or_default(),
                        _ => (),
                    }
                }
            }
            Ok(Event::Text(e)) if accepts(&method) => encoded.extend_from_slice(&e),
            Ok(Event::CData(e)) if accepts(&method) => encoded.extend_from_slice(&e),
            Ok(Event::End(e)) if e.name().as_ref() == b"m" => {
                if accepts(&method) {
                    encoded.retain(|c| !c.is_ascii_whitespace());
                    while encoded.len() % 4 != 0 {
                        encoded.push(b'=');
                    }
                    let bytes = STANDARD.decode(&encoded).unwrap_or_default();
                    if consume(&method, &bytes, t, s, msg_id)? {
                        count += 1;
                    }
                }
                method.clear();
                encoded.clear();
            }
            Ok(Event::Eof) => break,
            Err(quick_xml::Error::Syntax(_)) if allow_truncated && opened && count > 0 => {
                tracing::warn!(position = reader.buffer_position(), "Truncated _all.xml");
                break;
            }
            Err(e) => return Err(e.into()),
            _ => (),
        }
        buf.clear();
    }
    ensure!(
        opened && (closed || (allow_truncated && count > 0)),
        "彈幕封存檔不完整，未覆蓋原檔"
    );
    Ok(count)
}

fn visit(
    all_xml: &Path,
    allow_truncated: bool,
    mut consume: impl FnMut(Chat, i64, f64) -> Result<()>,
) -> Result<usize> {
    visit_payloads(
        all_xml,
        allow_truncated,
        |method| matches!(method, CHAT | EMOJI),
        |method, bytes, t, s, _| {
            if let Some(chat) = Chat::decode(method, bytes) {
                consume(chat, t, s)?;
                return Ok(true);
            }
            Ok(false)
        },
    )
}

/// New output only: a damaged archive must never overwrite a prior gift file.
pub fn rebuild_gifts(all_xml: &Path, output: &Path, allow_truncated: bool) -> Result<GiftStats> {
    ensure!(!output.try_exists()?, "output already exists");
    fs::create_dir_all(parent(output))?;
    let mut tmp = tempfile::NamedTempFile::new_in(parent(output))?;
    let mut out = BufWriter::new(tmp.as_file_mut());
    writeln!(out, "{HEADER}<gifts>")?;
    let mut stats = GiftStats::default();
    visit_payloads(
        all_xml,
        allow_truncated,
        gifts::accepts,
        |method, bytes, t, s, id| {
            write_event(&mut out, method, bytes, t, &seconds(s), id, &mut stats).map_err(Into::into)
        },
    )?;
    write!(out, "</gifts>")?;
    out.flush()?;
    drop(out);
    tmp.persist_noclobber(output)?;
    Ok(stats)
}
/// Recover a chat XML atomically so a broken input cannot truncate existing subtitles.
pub fn rebuild(all_xml: &Path, output: &Path) -> Result<usize> {
    rebuild_with_options(all_xml, output, false)
}

pub fn rebuild_with_options(all_xml: &Path, output: &Path, allow_truncated: bool) -> Result<usize> {
    let source = all_xml.canonicalize()?;
    ensure!(
        output.canonicalize().ok().as_ref() != Some(&source),
        "不可覆蓋彈幕封存檔"
    );
    fs::create_dir_all(parent(output))?;
    let mut tmp = tempfile::NamedTempFile::new_in(parent(output))?;
    let mut out = BufWriter::new(tmp.as_file_mut());
    write!(out, "{HEADER}{CHAT_HEADER}")?;
    let count = visit(all_xml, allow_truncated, |chat, t, s| {
        chat.write_xml(&mut out, t, &seconds(s))?;
        Ok(())
    })?;
    // A syntactically closed archive can still contain only damaged payloads.
    // Even --force is not permission to erase good subtitles with an empty file.
    ensure!(
        count > 0 || !output.try_exists()?,
        "未救回任何彈幕，保留既有字幕"
    );
    write!(out, "</i>")?;
    out.flush()?;
    drop(out);
    tmp.persist(output)?;
    Ok(count)
}

type ClubMap = HashMap<(i64, String, String), (String, String, String)>;

/// Supplement older .xml rows that omitted club name/color/display badge.
pub fn fansclub_sidecar(all_xml: &Path) -> Result<ClubMap> {
    let mut map = HashMap::new();
    visit(all_xml, true, |chat, _, s| {
        if !chat.fansclub_name.is_empty() || !chat.fansclub_badge.is_empty() {
            map.insert(
                (
                    (s * 100.0).round() as i64,
                    chat.user.trim().to_owned(),
                    chat.content.trim().to_owned(),
                ),
                (
                    chat.fansclub_name,
                    chat.fansclub_font_color,
                    chat.fansclub_badge,
                ),
            );
        }
        Ok(())
    })?;
    Ok(map)
}
