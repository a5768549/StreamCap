//! Optional SCR2 trailer. Keep playback-only notifications separate from gifts.
use super::{assets::Assets, Message};
use anyhow::{ensure, Result};
use image::{imageops, AnimationDecoder, ImageDecoder, ImageFormat};
use quick_xml::{events::Event, Reader};
use std::{
    collections::{HashMap, HashSet},
    fs::{self, File},
    io::{BufReader, Cursor, Write},
    path::Path,
};
use tokio_util::sync::CancellationToken;

struct Clip {
    w: u32,
    frames: Vec<(u32, Vec<u8>)>,
}
fn animation(data: &[u8], w: u32) -> Option<Clip> {
    if !(1..=256).contains(&w) {
        return None;
    }
    let input = Cursor::new(data);
    fn decode<'a>(decoder: impl ImageDecoder + AnimationDecoder<'a>, w: u32) -> Option<Clip> {
        let (x, y) = decoder.dimensions();
        if x == 0 || y == 0 || x > 1024 || y > 1024 {
            return None;
        }
        let mut frames = Vec::new();
        let mut end = 0u32;
        for item in decoder.into_frames().take(120) {
            let frame = item.ok()?;
            let (a, b) = frame.delay().numer_denom_ms();
            end += a.checked_div(b)?.clamp(20, 10000);
            let img = imageops::resize(frame.buffer(), w, 48, imageops::FilterType::Triangle);
            frames.push((end, img.into_raw()));
            if end >= 4000 {
                break;
            }
        }
        (frames.len() > 1).then_some(Clip { w, frames })
    }
    match image::guess_format(data).ok()? {
        ImageFormat::Gif => decode(image::codecs::gif::GifDecoder::new(input).ok()?, w),
        ImageFormat::WebP => {
            let d = image::codecs::webp::WebPDecoder::new(input).ok()?;
            if !d.has_animation() {
                return None;
            }
            decode(d, w)
        }
        ImageFormat::Png => {
            if !data.windows(4).take(2048).any(|b| b == b"acTL") {
                return None;
            }
            let d = image::codecs::png::PngDecoder::new(input).ok()?;
            let (x, y) = d.dimensions();
            if x > 1024 || y > 1024 || !d.is_apng().ok()? {
                return None;
            }
            let mut frames = Vec::new();
            let mut end = 0;
            for item in d.apng().ok()?.into_frames().take(120) {
                let fr = item.ok()?;
                let (a, b) = fr.delay().numer_denom_ms();
                end += a.checked_div(b)?.clamp(20, 10000);
                frames.push((
                    end,
                    imageops::resize(fr.buffer(), w, 48, imageops::FilterType::Triangle).into_raw(),
                ));
                if end >= 4000 {
                    break;
                }
            }
            (frames.len() > 1).then_some(Clip { w, frames })
        }
        _ => None,
    }
}
#[derive(Debug)]
struct Gift {
    at: u32,
    user: String,
    label: String,
    icon: String,
    count: u32,
}
fn clean(s: &str) -> String {
    s.chars()
        .filter(|c| !c.is_control() && !matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}'))
        .take(36)
        .collect::<String>()
        .trim()
        .to_owned()
}
fn parse(path: &Path, seconds: f64, stop: &CancellationToken) -> Result<Vec<Gift>> {
    let meta = fs::symlink_metadata(path)?;
    ensure!(
        meta.is_file() && meta.len() <= 32 * 1024 * 1024,
        "invalid gift file"
    );
    let mut reader = Reader::from_reader(BufReader::new(File::open(path)?));
    let mut buf = Vec::new();
    let mut gifts = Vec::new();
    let mut seen = HashSet::new();
    loop {
        ensure!(!stop.is_cancelled(), "cancelled");
        match reader.read_event_into(&mut buf)? {
            Event::Empty(e) | Event::Start(e)
                if matches!(e.name().as_ref(), b"gift" | b"light_gift") =>
            {
                let light = e.name().as_ref() == b"light_gift";
                let mut map = HashMap::new();
                for a in e.attributes() {
                    let a = a?;
                    let key = std::str::from_utf8(a.key.as_ref())?;
                    if matches!(
                        key,
                        "s" | "msg_id"
                            | "gift_id"
                            | "gift_name"
                            | "gift_icon"
                            | "user"
                            | "repeat_count"
                            | "combo_count"
                    ) {
                        map.insert(
                            key.to_string(),
                            a.decode_and_unescape_value(reader.decoder())?.into_owned(),
                        );
                    }
                }
                let get = |key: &str| map.get(key).map(String::as_str).unwrap_or("");
                if let Ok(s) = get("s").parse::<f64>() {
                    let msg = get("msg_id").parse::<i64>().unwrap_or(0);
                    let id = get("gift_id").parse::<u64>().unwrap_or(0);
                    let mut label = clean(get("gift_name"));
                    if (0.0..seconds).contains(&s)
                        && (id > 0 || !label.is_empty())
                        && (msg == 0 || seen.insert(msg))
                    {
                        if label.is_empty() {
                            label = format!("禮物 #{id}");
                        }
                        let count = if light {
                            0
                        } else {
                            ["repeat_count", "combo_count"]
                                .into_iter()
                                .filter_map(|key| get(key).parse::<u32>().ok())
                                .max()
                                .unwrap_or(1)
                                .max(1)
                        };
                        let user = if light {
                            String::new()
                        } else {
                            clean(get("user"))
                        };
                        gifts.push(Gift {
                            at: (s * 30. - 1e-7).ceil() as u32,
                            user,
                            label,
                            icon: get("gift_icon").chars().take(4096).collect(),
                            count,
                        });
                        ensure!(gifts.len() <= 50000, "too many gifts");
                    }
                }
            }
            Event::DocType(_) => anyhow::bail!("gift DTD not supported"),
            Event::Eof => break,
            _ => {}
        }
        buf.clear();
    }
    gifts.sort_by_key(|g| g.at);
    Ok(gifts)
}
fn events(xml: &Path, work: &Path, seconds: f64, stop: &CancellationToken) -> Result<Vec<Gift>> {
    let stem = xml.file_stem().unwrap_or_default().to_string_lossy();
    let gift = xml.with_file_name(format!("{stem}_gift.xml"));
    if gift.try_exists()? {
        let items = parse(&gift, seconds, stop)?;
        if !items.is_empty() {
            return Ok(items);
        }
    }
    let all = xml.with_file_name(format!("{stem}_all.xml"));
    if !all.try_exists()? {
        return Ok(Vec::new());
    }
    ensure!(
        fs::symlink_metadata(&all)?.is_file(),
        "invalid gift archive"
    );
    let recovered = work.with_file_name("recovered.xml");
    let stats = crate::danmu::rebuild_gifts(&all, &recovered, true)?;
    tracing::info!(
        "Recovered {} gift events from archive",
        stats.standard + stats.light
    );
    parse(&recovered, seconds, stop)
}
fn number(out: &mut impl Write, n: u32) -> Result<()> {
    out.write_all(&n.to_le_bytes())?;
    Ok(())
}
#[allow(clippy::too_many_arguments)]
pub(super) fn append(
    out: &mut impl Write,
    rows: &[Message],
    assets: &mut Assets,
    xml: &Path,
    work: &Path,
    seconds: f64,
    allow_download: bool,
    stop: &CancellationToken,
) -> Result<()> {
    let mut clips = Vec::new();
    let mut ids = HashMap::new();
    let mut links = Vec::new();
    let mut budget = 0;
    for (index, row) in rows.iter().enumerate().filter(|(_, m)| !m.emoji.is_empty()) {
        ensure!(!stop.is_cancelled(), "cancelled");
        if !ids.contains_key(&row.emoji) && budget < 48 * 1024 * 1024 && clips.len() < 1024 {
            let clip = assets
                .standalone(&row.emoji)?
                .and_then(|p| animation(&assets.motion_bytes(&row.emoji)?, p.width));
            let id = if let Some(clip) = clip {
                budget += clip.w as usize * 48 * 4 * clip.frames.len();
                if budget <= 48 * 1024 * 1024 && clips.len() < 1024 {
                    clips.push(clip);
                    Some(clips.len() as u32 - 1)
                } else {
                    tracing::warn!("Sticker budget reached, retaining first frame");
                    None
                }
            } else {
                None
            };
            ids.insert(row.emoji.clone(), id);
        }
        if let Some(&Some(id)) = ids.get(&row.emoji) {
            links.push((index as u32, id));
        }
    }
    number(out, clips.len() as u32)?;
    for clip in &clips {
        number(out, clip.w)?;
        number(out, clip.frames.len() as u32)?;
        for (end, pixels) in &clip.frames {
            number(out, *end)?;
            out.write_all(pixels)?;
        }
    }
    number(out, links.len() as u32)?;
    for (row, id) in &links {
        number(out, *row)?;
        number(out, *id)?;
    }
    let gifts = events(xml, work, seconds, stop)?;
    // Never refetch chat images in this pass. Gift icons share the normal
    // image allowlist/cache and stop starting requests after a short budget.
    let mut gift_assets = Assets::new(xml, work, true, allow_download)?;
    gift_assets.native = true;
    let started = std::time::Instant::now();
    let mut icons = HashMap::new();
    let mut bytes = 0;
    let mut records = Vec::new();
    for gift in &gifts {
        ensure!(!stop.is_cancelled(), "cancelled");
        let mut icon = 0;
        if !gift.icon.is_empty() {
            if started.elapsed() >= std::time::Duration::from_secs(12) {
                gift_assets.cache_only();
            }
            if let Some(p) = gift_assets.standalone(&gift.icon)? {
                if let Some(id) = icons.get(&p.path) {
                    icon = *id;
                } else if p.width <= 256 && bytes < 8 * 1024 * 1024 && icons.len() < 1024 {
                    if let Some(data) = p.pixels {
                        icon = icons.len() as u32 + 1;
                        icons.insert(p.path, icon);
                        bytes += data.len();
                        number(out, p.width)?;
                        out.write_all(&data)?;
                    }
                }
            }
        }
        for n in [
            gift.at,
            gift.count,
            icon,
            gift.user.len() as u32,
            gift.label.len() as u32,
        ] {
            number(&mut records, n)?;
        }
        records.extend(gift.user.as_bytes());
        records.extend(gift.label.as_bytes());
    }
    number(out, 0)?;
    number(out, gifts.len() as u32)?;
    out.write_all(&records)?;
    tracing::info!(
        "Motion: {} clips, {} animated rows, {} gifts, {} gift icons",
        clips.len(),
        links.len(),
        gifts.len(),
        icons.len()
    );
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ignores_sort_play_duplicate_and_untrusted_counts() -> Result<()> {
        let d = tempfile::tempdir()?;
        let p = d.path().join("g.xml");
        fs::write(
            &p,
            r#"<gifts><gift_event kind="sort" s="0"/><gift_event kind="play" s="1"/><gift s="2" gift_name="花" msg_id="7" user="A" repeat_count="3"/><gift s="2" gift_id="3" msg_id="7"/><light_gift s="0.5" gift_id="91" user="fake" field_2="9"/><gift s="NaN" gift_id="10"/></gifts>"#,
        )?;
        let v = parse(&p, 10., &CancellationToken::new())?;
        assert_eq!(v.len(), 2);
        assert_eq!(v[0].at, 15);
        assert_eq!(v[0].count, 0);
        assert!(v[0].user.is_empty());
        assert_eq!(v[1].count, 3);
        Ok(())
    }
}
