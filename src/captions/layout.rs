//! Text metrics, wrapping and picture offsets in ASS PlayRes pixels.
use super::{
    assets::{emoji, Assets, Picture},
    Message, Mode,
};
use anyhow::Result;
use regex::Regex;
use std::sync::LazyLock;

pub(super) const LEFT: i32 = 40;
pub(super) const PAD_X: i32 = 18;
pub(super) const PAD_Y: i32 = 10;
pub(super) const BOTTOM: i32 = 60;
const RIGHT: i32 = 60;
const LINE: i32 = 40;
const NAME: &str = r"{\c&HFFE78C&}";
const WHITE: &str = r"{\c&H00FFFFFF&}";
static TOKEN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\[([^\[\]\s]{1,8})\]").unwrap());

pub(super) fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '\u{e000}'..='\u{f8ff}' | '\u{f0000}'..='\u{ffffd}' | '\u{100000}'..='\u{10fffd}' => (),
            '\n' => out.push_str(r"\N"),
            '\\' | '{' | '}' => {
                out.push('\\');
                out.push(c);
            }
            c if c.is_control() => (),
            _ => out.push(c),
        }
    }
    out
}

fn measure(s: &str, ascii: f64, wide: f64) -> f64 {
    s.chars()
        .map(|c| if c.is_ascii() { ascii } else { wide })
        .sum::<f64>()
        * 36.0
}

pub(super) fn width(text: &str) -> f64 {
    measure(text, 0.52, 0.70)
}
fn inline_width(text: &str) -> f64 {
    measure(text, 0.48, 0.61)
}

fn prefix(user: &str) -> String {
    if user.is_empty() {
        String::new()
    } else {
        format!("{user}: ")
    }
}

fn colored(prefix: &str, body: &str) -> String {
    if prefix.is_empty() {
        return escape(body);
    }
    format!("{NAME}{}{WHITE}{}", escape(prefix), escape(body))
}

pub(super) fn marquee_content(row: &Message) -> (String, f64) {
    let prefix = prefix(&row.user);
    let text = row.text.replace("\r\n", "\n").replace('\r', "\n");
    (colored(&prefix, &text), width(&format!("{prefix}{text}")))
}

// All bracket tokens are indivisible in plain mode, not only known emoji.
fn units(text: &str, mut emit: impl FnMut(&str) -> Result<()>) -> Result<()> {
    let mut pos = 0;
    let mut bytes = [0u8; 4];
    for token in TOKEN.find_iter(text) {
        for c in text[pos..token.start()].chars() {
            emit(c.encode_utf8(&mut bytes))?;
        }
        emit(token.as_str())?;
        pos = token.end();
    }
    for c in text[pos..].chars() {
        emit(c.encode_utf8(&mut bytes))?;
    }
    Ok(())
}

fn wrap(text: &str, max: i32, first: i32) -> Result<Vec<String>> {
    let mut lines = Vec::new();
    let mut line = String::new();
    let mut used = 0.0;
    units(text, |unit| {
        let cost = width(unit);
        let limit = if lines.is_empty() { first } else { max };
        if unit == "\n" || (!line.is_empty() && used + cost > limit as f64) {
            lines.push(std::mem::take(&mut line));
            used = 0.0;
        }
        if unit != "\n" {
            line.push_str(unit);
            used += cost;
        }
        Ok(())
    })?;
    if !line.is_empty() {
        lines.push(line);
    }
    Ok(lines)
}

#[derive(Default)]
pub(super) struct Bubble {
    pub text: String,
    pub width: i32,
    pub height: i32,
    pub offset: i32,
    // Relative to the padded content area, including the badge strip.
    pub pictures: Vec<(Picture, i32, i32)>,
}

impl Bubble {
    pub fn new(row: &Message, mode: Mode, screen: i32, assets: &mut Assets) -> Result<Self> {
        let strip = assets.strip(&row.badges)?;
        let offset = strip.as_ref().map_or(0, |p| p.width as i32 + 7);
        let max = (screen - LEFT - RIGHT - 2 * PAD_X - offset).max(1);
        let prefix = prefix(&row.user);
        let direct = if row.emoji.is_empty() {
            None
        } else {
            assets.standalone(&row.emoji)?
        };
        let mut bubble = if let Some(img) = direct {
            let mut b = Self::plain(&prefix, "", max)?;
            let x = measure(&prefix, 0.46, 0.58) as i32;
            b.height = b.height.max(img.height as i32);
            b.width = x + img.width as i32;
            let y = (b.height - img.height as i32) / 2;
            b.pictures.push((img, x, y));
            b
        } else {
            // An unknown standalone sticker must not leak its URL into the
            // video, or leave behind a blank bubble containing only a colon.
            let text = if row.text.is_empty() && !row.emoji.is_empty() {
                "[表情]"
            } else {
                &row.text
            };
            let text = text.replace("\r\n", "\n").replace('\r', "\n");
            if mode.rich()
                && TOKEN
                    .captures_iter(&text)
                    .any(|caps| emoji(&caps[1]).is_some())
            {
                Self::inline(&prefix, &text, max, assets)?
            } else {
                Self::plain(&prefix, &text, max)?
            }
        };
        if let Some(img) = strip {
            bubble.offset = offset;
            for (_, x, _) in &mut bubble.pictures {
                *x += offset;
            }
            let y = (bubble.height - img.height as i32) / 2;
            bubble.pictures.insert(0, (img, 0, y));
        }
        Ok(bubble)
    }

    fn plain(prefix: &str, text: &str, max: i32) -> Result<Self> {
        let mut lines = Vec::new();
        let mut widest: f64 = 0.0;
        let prefix_width = width(prefix);
        let separate = prefix_width > max as f64;
        if separate {
            for line in wrap(prefix, max, max)? {
                widest = widest.max(width(&line));
                lines.push(format!("{NAME}{}", escape(&line)));
            }
        }
        let first = if separate {
            max
        } else {
            (max - prefix_width as i32).max(1)
        };
        let mut body = wrap(text, max, first)?;
        if body.is_empty() && !prefix.is_empty() && !separate {
            body.push(String::new());
        }
        for line in body {
            if lines.is_empty() {
                widest = widest.max(width(&format!("{prefix}{line}")));
                lines.push(colored(prefix, &line));
            } else {
                widest = widest.max(width(&line));
                let tag = if prefix.is_empty() { "" } else { WHITE };
                lines.push(format!("{tag}{}", escape(&line)));
            }
        }
        Ok(Self {
            text: lines.join(r"\N"),
            width: widest as i32,
            height: lines.len().max(1) as i32 * LINE - 4,
            ..Self::default()
        })
    }

    fn inline(prefix: &str, text: &str, max: i32, assets: &mut Assets) -> Result<Self> {
        let mut lines = Vec::new();
        let mut pics = Vec::new();
        let mut advances: Vec<(usize, usize, usize)> = Vec::new();
        let mut used = inline_width(prefix);
        let separate = used > max as f64;
        let mut line = prefix.to_owned();
        if separate {
            lines = wrap(prefix, max, max)?;
            line.clear();
            used = 0.0;
        }
        let name_lines = lines.len();
        let mut append = |unit: &str, img: Option<Picture>| {
            let cost = img
                .as_ref()
                .map_or_else(|| inline_width(unit), |p| p.width as f64);
            if unit == "\n" || (!line.is_empty() && used + cost > max as f64) {
                lines.push(std::mem::take(&mut line));
                used = 0.0;
            }
            if unit == "\n" {
                return;
            }
            if let Some(img) = img {
                pics.push((img, used as i32 + 7, lines.len() as i32 * LINE));
                let len = (cost / inline_width(" ")).ceil() as usize;
                advances.push((lines.len(), line.len(), len));
                line.push_str(&" ".repeat(len));
            } else {
                line.push_str(unit);
            }
            used += cost;
        };
        units(text, |unit| {
            if let Some(id) = unit
                .strip_prefix('[')
                .and_then(|s| s.strip_suffix(']'))
                .and_then(emoji)
            {
                if let Some(img) = assets.inline(id)? {
                    append(unit, Some(img));
                    return Ok(());
                }
            }
            let mut bytes = [0u8; 4];
            for c in unit.chars() {
                append(c.encode_utf8(&mut bytes), None);
            }
            Ok(())
        })?;
        if !line.is_empty() || lines.is_empty() {
            lines.push(line);
        }
        let mut widest = lines
            .iter()
            .map(|s| inline_width(s) as i32)
            .max()
            .unwrap_or_default();
        for (img, x, _) in &pics {
            widest = widest.max(x + img.width as i32);
        }
        let ass: Vec<_> = lines
            .iter()
            .enumerate()
            .map(|(i, raw)| {
                if prefix.is_empty() {
                    escape(raw)
                } else if i < name_lines {
                    format!("{NAME}{}", escape(raw))
                } else if !separate && i == 0 {
                    colored(prefix, raw.strip_prefix(prefix).unwrap_or(raw))
                } else {
                    format!("{WHITE}{}", escape(raw))
                }
            })
            .collect();
        let mut text = ass.join(r"\N");
        if assets.native {
            // Byte offsets are measured before escaping and always fall on UTF-8 boundaries.
            let mut out = String::new();
            let mut cursor = 0;
            for (i, raw) in lines.iter().enumerate() {
                if i > 0 {
                    out.push_str(r"\N");
                }
                let (name, rest) = if i < name_lines {
                    (raw.as_str(), "")
                } else if !separate && i == 0 {
                    (prefix, raw.strip_prefix(prefix).unwrap_or(raw))
                } else {
                    ("", raw.as_str())
                };
                if !name.is_empty() {
                    out.push_str(NAME);
                    out.push_str(&escape(name));
                    out.push_str(WHITE);
                }
                let mut pos = 0;
                while let Some(&(line, at, len)) = advances.get(cursor) {
                    if line != i {
                        break;
                    }
                    let index = at - name.len();
                    out.push_str(&escape(&rest[pos..index]));
                    out.push_str(r"\i");
                    pos = index + len;
                    cursor += 1;
                }
                out.push_str(&escape(&rest[pos..]));
            }
            text = out;
        }
        Ok(Self {
            text,
            width: widest,
            height: lines.len() as i32 * LINE - 4,
            pictures: pics,
            offset: 0,
        })
    }
}
