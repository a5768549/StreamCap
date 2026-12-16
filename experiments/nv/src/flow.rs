//! Pixel-based inline flow. Host line breaks are retained. Its estimates do
//! not describe glyph advances, so never snap the pen back to an estimated x.
use super::rich::Line;
use anyhow::{ensure, Context, Result};
pub fn arrange(
    row: &mut Line,
    width: usize,
    height: usize,
    mut advance: impl FnMut(char) -> Result<f32>,
) -> Result<()> {
    let limit = width
        .checked_sub(40 + 60 + 36 + row.offset)
        .context("badge strip too wide")?;
    ensure!(limit > 0, "no text area");
    let mut x = 0f32;
    let mut line = 0usize;
    let mut widest = 0usize;
    let mut chars = Vec::with_capacity(row.chars.len());
    let mut pics = row.images.iter_mut().filter(|p| p.image.h == 36);
    for (c, name) in row.chars.drain(..) {
        if c == '\n' {
            chars.push((c, name));
            line += 1;
            x = 0.;
            continue;
        }
        let mut image = if c == '\0' {
            Some(pics.next().context("missing inline image")?)
        } else {
            None
        };
        let step = if let Some(item) = image.as_ref() {
            (item.image.w + 6) as f32
        } else {
            advance(c)?
        };
        ensure!(step <= limit as f32, "item exceeds chat area");
        if x > 0. && x + step > limit as f32 {
            chars.push(('\n', false));
            line += 1;
            x = 0.;
        }
        if let Some(item) = image.take() {
            item.x = row.offset + x.ceil() as usize + 3;
            item.y = line * 40;
            x = x.ceil();
        }
        x += step;
        widest = widest.max(x.ceil() as usize);
        chars.push((c, name));
    }
    if let Some(sticker) = row.images.iter_mut().find(|p| p.image.h == 48) {
        ensure!(sticker.image.w + 6 <= limit, "sticker too wide");
        if x.ceil() as usize + sticker.image.w + 6 > limit {
            line += 1;
            x = 0.;
        }
        sticker.x = row.offset + x.ceil() as usize + 3;
        sticker.y = line * 40;
        widest = widest.max(sticker.x - row.offset + sticker.image.w + 3);
        row.height = line * 40 + 48;
    } else {
        row.height = line * 40 + 36;
    }
    if let Some(badge) = row.images.iter_mut().find(|p| p.image.h == 32) {
        badge.y = (row.height - 32) / 2;
    }
    ensure!(
        row.height + 20 <= height - 60,
        "bubble exceeds visible band"
    );
    row.chars = chars;
    row.width = widest.max(row.width.min(limit));
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::rich::{Placed, Sprite};
    use std::sync::Arc;
    #[test]
    fn never_rewinds_text_and_wraps_icons() -> Result<()> {
        let icon = Placed {
            image: Arc::new(Sprite {
                w: 36,
                h: 36,
                rgba: vec![],
            }),
            x: 0,
            y: 0,
        };
        let mut line = Line {
            at: 0,
            width: 80,
            height: 36,
            offset: 40,
            chars: "中文中文\0\0尾".chars().map(|c| (c, false)).collect(),
            images: vec![icon.clone(), icon],
        };
        arrange(&mut line, 338, 480, |_| Ok(26.))?;
        assert_eq!((line.images[0].x, line.images[0].y), (147, 0));
        assert_eq!((line.images[1].x, line.images[1].y), (43, 40));
        assert_eq!(line.height, 76);
        assert_eq!(line.chars[5].0, '\n');
        Ok(())
    }
}
