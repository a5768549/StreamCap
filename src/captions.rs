//! Offline-capable Douyin XML → ASS and pre-scaled image overlays for a video segment.
pub(crate) mod assets;
mod effects;
mod layout;
pub(crate) mod rich;
mod source;
#[cfg(test)]
mod tests;
mod text;

use anyhow::{ensure, Result};
use assets::{Asset, Assets};
use layout::{Bubble, BOTTOM, LEFT, PAD_X, PAD_Y};
use std::{
    collections::VecDeque,
    fs,
    io::{BufWriter, Write},
    path::{Path, PathBuf},
};

#[derive(Debug, Clone, PartialEq)]
pub struct Overlay {
    pub path: PathBuf,
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub start: f64,
    pub end: f64,
}

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Plain,
    Chat,
    Image,
    Marquee,
}

impl Mode {
    fn rich(self) -> bool {
        matches!(self, Self::Chat | Self::Image)
    }
}

struct Message {
    at: f64,
    user: String,
    text: String,
    emoji: String,
    badges: Vec<Asset>,
}

struct Segment {
    start: f64,
    end: f64,
    width: i32,
    height: i32,
    collect_images: bool,
}

/// Write a complete ASS file, even if the half-open absolute time interval
/// `[start, end)` has no events. Both the file and the returned overlays use
/// segment-relative seconds. The renderer can use the ASS parent as its cwd.
pub fn generate(
    xml: &Path,
    ass: &Path,
    width: u32,
    height: u32,
    mode: &str,
    start: f64,
    end: f64,
) -> Result<Vec<Overlay>> {
    generate_with_options(
        xml,
        ass,
        width,
        height,
        mode,
        start,
        end,
        assets::default_allow_download(),
    )
}

#[allow(clippy::too_many_arguments)]
pub fn generate_with_options(
    xml: &Path,
    ass: &Path,
    width: u32,
    height: u32,
    mode: &str,
    start: f64,
    end: f64,
    allow_download: bool,
) -> Result<Vec<Overlay>> {
    write_ass(
        xml,
        ass,
        width,
        height,
        mode,
        start..end,
        true,
        allow_download,
    )
}

/// Produce a full-length companion ASS without retaining every overlay event.
pub fn generate_full(
    xml: &Path,
    ass: &Path,
    width: u32,
    height: u32,
    mode: &str,
    end: f64,
) -> Result<()> {
    generate_full_with_options(
        xml,
        ass,
        width,
        height,
        mode,
        end,
        assets::default_allow_download(),
    )
}

pub fn generate_full_with_options(
    xml: &Path,
    ass: &Path,
    width: u32,
    height: u32,
    mode: &str,
    end: f64,
    allow_download: bool,
) -> Result<()> {
    write_ass(
        xml,
        ass,
        width,
        height,
        mode,
        0.0..end,
        false,
        allow_download,
    )?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn write_ass(
    xml: &Path,
    ass: &Path,
    width: u32,
    height: u32,
    mode: &str,
    range: std::ops::Range<f64>,
    collect_images: bool,
    allow_download: bool,
) -> Result<Vec<Overlay>> {
    let std::ops::Range { start, end } = range;
    ensure!(
        start.is_finite() && end.is_finite() && start >= 0.0 && end > start,
        "invalid caption segment"
    );
    ensure!(
        (1..=65535).contains(&width) && (1..=65535).contains(&height),
        "invalid caption dimensions"
    );
    let mode = match mode {
        "chat_plain" => Mode::Plain,
        "chat_image" | "chat_fx" => Mode::Image,
        "marquee" => Mode::Marquee,
        _ => Mode::Chat,
    };
    let rows = source::load(xml, mode)?;
    let segment = Segment {
        start,
        end,
        width: width as i32,
        height: height as i32,
        collect_images,
    };
    let dir = ass
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    fs::create_dir_all(dir)?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    let mut output = BufWriter::new(&mut tmp);
    writeln!(output, "[Script Info]\nScriptType: v4.00+\nPlayResX: {width}\nPlayResY: {height}\nWrapStyle: 2\nScaledBorderAndShadow: yes\n\n[V4+ Styles]\n\
        Format: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding\n\
        Style: Danmu,Noto Sans SC,36,&H00FFFFFF,&H000000FF,&H00000000,&H64000000,-1,0,0,0,100,100,0,0,1,0,0,2,20,20,20,1\n\n[Events]\n\
        Format: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text")?;
    let overlays = if mode == Mode::Marquee {
        segment.marquee(&rows, &mut output)?;
        Vec::new()
    } else {
        segment.chat(
            &rows,
            mode,
            &mut Assets::new(xml, ass, collect_images, allow_download)?,
            &mut output,
        )?
    };
    output.flush()?;
    drop(output);
    tmp.persist(ass)?;
    Ok(overlays)
}

fn timestamp(seconds: f64) -> String {
    let cs = (seconds * 100.0).round_ties_even() as u64;
    format!(
        "{}:{:02}:{:02}.{:02}",
        cs / 360000,
        cs / 6000 % 60,
        cs / 100 % 60,
        cs % 100
    )
}

fn rounded_rect(w: i32, h: i32) -> String {
    // Padding alone is already larger than the diameter (28 px).
    let (wr, wh, hr, hh) = (w - 14, w - 7, h - 14, h - 7);
    format!("m 14 0 l {wr} 0 b {wh} 0 {w} 7 {w} 14 l {w} {hr} b {w} {hh} {wh} {h} {wr} {h} l 14 {h} b 7 {h} 0 {hh} 0 {hr} l 0 14 b 0 7 7 0 14 0")
}

impl Segment {
    fn chat(
        &self,
        rows: &[Message],
        mode: Mode,
        assets: &mut Assets,
        out: &mut impl Write,
    ) -> Result<Vec<Overlay>> {
        const CHAT_LINES: usize = 6;
        const TAIL: f64 = 3600.0;
        let mut overlays = Vec::new();
        let mut window = VecDeque::with_capacity(CHAT_LINES);
        // Bring the last visible messages into the segment even if they were
        // sent hours earlier; lay out only this window and newly arriving rows.
        let first = rows
            .partition_point(|row| row.at <= self.start)
            .saturating_sub(CHAT_LINES);
        for (i, row) in rows.iter().enumerate().skip(first) {
            if row.at >= self.end {
                break;
            }
            if window.len() == CHAT_LINES {
                window.pop_front();
            }
            window.push_back(Bubble::new(row, mode, self.width, assets)?);
            let until = rows.get(i + 1).map_or(row.at + TAIL, |next| next.at);
            let start = row.at.max(self.start) - self.start;
            let end = until.min(self.end) - self.start;
            if end <= start {
                continue;
            }
            let event = format!(
                "Dialogue: 0,{},{},Danmu,,0,0,0,,",
                timestamp(start),
                timestamp(end)
            );
            let mut bottom = self.height - BOTTOM;
            for (index, line) in window.iter().rev().enumerate() {
                let h = line.height + 2 * PAD_Y;
                if index > 0 && bottom < h {
                    break;
                }
                let top = (bottom - h).max(0);
                let rect = rounded_rect(line.width + line.offset + 2 * PAD_X, h);
                writeln!(
                    out,
                    r"{event}{{\an7\pos({LEFT},{top})\p1\1c&HFFFFFF&\1a&HA8&\bord0\shad0}}{rect}"
                )?;
                let x = LEFT + PAD_X;
                let y = top + PAD_Y;
                for dx in [-1, 1, 0] {
                    writeln!(
                        out,
                        r"{event}{{\an7\pos({},{y})}}{}",
                        x + line.offset + dx,
                        line.text
                    )?;
                }
                if !self.collect_images {
                    bottom = top - 6;
                    continue;
                }
                for (img, ox, oy) in &line.pictures {
                    overlays.push(Overlay {
                        path: img.path.clone(),
                        x: x + ox,
                        y: y + oy,
                        width: img.width,
                        height: img.height,
                        start,
                        end,
                    });
                }
                bottom = top - 6;
            }
        }
        Ok(overlays)
    }

    fn marquee(&self, rows: &[Message], out: &mut impl Write) -> Result<()> {
        let mut available: f64 = 0.0;
        let y = (self.height - BOTTOM).max(36);
        for row in rows {
            // Queue is global to the recording, not reset at segment cuts.
            let at = row.at.max(available);
            if at >= self.end {
                break;
            }
            let (text, width) = layout::marquee_content(row);
            let duration = ((self.width as f64 + width + 40.0) / 120.0).clamp(4.0, 12.0);
            let until = at + duration;
            available = until + 0.1;
            if until <= self.start {
                continue;
            }
            let left = at.max(self.start);
            let right = until.min(self.end);
            // Interpolate the clipped endpoints too, otherwise \move starts
            // from the right edge a second time on every segment boundary.
            let from = self.width + 20;
            let to = -(width as i32) - 20;
            let x =
                |t: f64| (from as f64 + (to - from) as f64 * ((t - at) / duration)).round() as i32;
            let start = timestamp(left - self.start);
            let end = timestamp(right - self.start);
            for dx in [-1, 1, 0] {
                writeln!(
                    out,
                    r"Dialogue: 0,{start},{end},Danmu,,0,0,0,,{{\move({},{y},{},{y})}}{text}",
                    x(left) + dx,
                    x(right) + dx
                )?;
            }
        }
        Ok(())
    }
}
