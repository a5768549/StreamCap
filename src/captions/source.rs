//! Parse a recording once for all of its segments. No XML value names a file to open.
use super::{Message, Mode};
use anyhow::{bail, Context, Result};
use quick_xml::{events::Event, Reader};
use std::{
    collections::HashMap,
    fs::{self, File},
    io::BufReader,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::SystemTime,
};

type Attributes = HashMap<String, String>;
type Sidecar = HashMap<(i64, String, String), (String, String, String)>;

#[derive(PartialEq)]
struct Stamp {
    xml: PathBuf,
    mode: Mode,
    main: (u64, SystemTime),
    side: Option<(u64, SystemTime)>,
}

struct Cached {
    stamp: Stamp,
    rows: Arc<Vec<Message>>,
}

// Multiple workers can start adjacent segments together. In particular don't
// base64/protobuf-decode a large _all.xml for each 90 s chunk or each worker.
static LAST: Mutex<Option<Cached>> = Mutex::new(None);

fn stamp(path: &Path) -> std::io::Result<(u64, SystemTime)> {
    let meta = fs::metadata(path)?;
    Ok((meta.len(), meta.modified()?))
}

pub(super) fn load(xml: &Path, mode: Mode) -> Result<Arc<Vec<Message>>> {
    let xml = std::path::absolute(xml)?;
    let mut side_name = xml.file_stem().context("missing XML stem")?.to_owned();
    side_name.push("_all.xml");
    let side = xml.with_file_name(side_name);
    let key = Stamp {
        main: stamp(&xml).with_context(|| format!("open {}", xml.display()))?,
        side: if mode == Mode::Image {
            stamp(&side).ok()
        } else {
            None
        },
        xml,
        mode,
    };
    let mut cache = LAST.lock().unwrap_or_else(|err| err.into_inner());
    if let Some(hit) = cache.as_ref().filter(|entry| entry.stamp == key) {
        return Ok(Arc::clone(&hit.rows));
    }
    let badges = if key.side.is_some() {
        crate::danmu::fansclub_sidecar(&side).unwrap_or_else(|error| {
            tracing::warn!(%error, "Ignoring unreadable fansclub sidecar");
            Sidecar::new()
        })
    } else {
        Sidecar::new()
    };
    let rows = Arc::new(parse(&key.xml, mode, &badges)?);
    *cache = Some(Cached {
        stamp: key,
        rows: Arc::clone(&rows),
    });
    Ok(rows)
}

fn parse(path: &Path, mode: Mode, side: &Sidecar) -> Result<Vec<Message>> {
    let mut reader = Reader::from_reader(BufReader::new(File::open(path)?));
    reader.config_mut().expand_empty_elements = true;
    let mut buf = Vec::new();
    let mut rows = Vec::new();
    let mut attrs = Attributes::new();
    let mut text = String::new();
    let mut in_row = false;
    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(tag)) if tag.name().as_ref() == b"d" => {
                attrs.clear();
                text.clear();
                in_row = true;
                for item in tag.attributes() {
                    let attr = item?;
                    let key = std::str::from_utf8(attr.key.as_ref())?;
                    let keep = match key {
                        "user" | "p" => true,
                        "emoji_url" => mode.rich(),
                        "level_badge"
                        | "fansclub_badge"
                        | "admin_badge"
                        | "badge_urls"
                        | "member_badge"
                        | "user_level"
                        | "fansclub_level"
                        | "fansclub_name"
                        | "fansclub_font_color" => mode == Mode::Image,
                        _ => false,
                    };
                    if keep {
                        attrs.insert(
                            key.to_owned(),
                            attr.decode_and_unescape_value(reader.decoder())?
                                .into_owned(),
                        );
                    }
                }
            }
            Ok(Event::Text(t)) if in_row => text.push_str(&t.unescape()?),
            Ok(Event::CData(t)) if in_row => text.push_str(&t.decode()?),
            Ok(Event::End(tag)) if in_row && tag.name().as_ref() == b"d" => {
                in_row = false;
                if let Some(row) = message(&mut attrs, text.trim(), mode, side) {
                    rows.push(row);
                }
            }
            // A recording may be interrupted before the enclosing </i> (or
            // even the last </d>) is written. Only emit complete messages.
            Ok(Event::Eof) => break,
            Ok(Event::DocType(_)) => bail!("DTD is not supported in danmu XML"),
            Err(quick_xml::Error::Syntax(_)) if !rows.is_empty() => {
                tracing::warn!(position = reader.buffer_position(), "Truncated danmu XML");
                break;
            }
            Err(e) => return Err(e.into()),
            _ => {}
        }
        buf.clear();
    }
    // Preserve arrival order for messages with the same timestamp.
    rows.sort_by(|a, b| a.at.total_cmp(&b.at));
    Ok(rows)
}

fn message(attrs: &mut Attributes, text: &str, mode: Mode, side: &Sidecar) -> Option<Message> {
    let at: f64 = attrs.get("p")?.split(',').next()?.trim().parse().ok()?;
    if !at.is_finite() {
        return None;
    }
    let user = attrs.get("user").map_or("", |s| s.trim()).to_owned();
    let emoji = attrs.remove("emoji_url").unwrap_or_default();
    if text.is_empty() && (!mode.rich() || (user.is_empty() && emoji.is_empty())) {
        return None;
    }
    if !side.is_empty() {
        let key = ((at * 100.0).round() as i64, user.clone(), text.to_owned());
        // The old sidecar's display badge overrides the generic user badge.
        // Embedded advanced badges are icon-only; they contain no text area.
        if let Some((club_name, font_color, url)) = side.get(&key) {
            if !url.is_empty() {
                attrs.insert("fansclub_badge".into(), url.clone());
            }
            if !club_name.is_empty()
                && attrs
                    .get("fansclub_name")
                    .is_none_or(|existing| existing.trim().is_empty())
            {
                attrs.insert("fansclub_name".into(), club_name.clone());
            }
            if !font_color.is_empty()
                && attrs
                    .get("fansclub_font_color")
                    .is_none_or(|existing| existing.trim().is_empty())
            {
                attrs.insert("fansclub_font_color".into(), font_color.clone());
            }
        }
    }
    let badges = if mode == Mode::Image {
        super::assets::badges(attrs)
    } else {
        Vec::new()
    };
    Some(Message {
        at,
        user,
        text: text.to_owned(),
        emoji,
        badges,
    })
}
