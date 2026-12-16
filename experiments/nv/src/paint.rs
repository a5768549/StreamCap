//! Sparse plain and rich chat rendering. One reusable bottom-aligned band; only changes
//! are rasterized/uploaded. No draw calls into GDI, libass or helper processes.
use crate::{color, glyph::Fonts, xml::Message};
use anyhow::{ensure, Result};
use std::{
    ffi::c_void,
    panic::{catch_unwind, AssertUnwindSafe},
};
const LEFT: usize = 40;
const BOTTOM: usize = 60;
const PAD: usize = 18;
const NAME: [u8; 3] = [140, 231, 255];
const WHITE: [u8; 3] = [255; 3];
const LINE: usize = 40;
struct Row {
    chars: Vec<(char, bool)>,
    width: usize,
    offset: usize,
    images: Vec<crate::rich::Placed>,
    lines: usize,
}
fn layout(m: &Message, max: usize) -> Row {
    let mut chars = Vec::new();
    let mut widest = 0;
    let mut used = 0;
    let mut lines = 1;
    let limit = max * 100;
    let prefix = if m.user.is_empty() {
        String::new()
    } else {
        format!("{}: ", m.user)
    };
    let separate = prefix.chars().map(cost).sum::<usize>() > limit;
    let mut add = |chunk: &str, name: bool| {
        let n = chunk.chars().map(cost).sum::<usize>();
        if chunk == "\n" || (used > 0 && used + n > limit) {
            chars.push(('\n', false));
            lines += 1;
            used = 0;
        }
        if chunk != "\n" {
            used += n;
            widest = widest.max(used);
            chars.extend(chunk.chars().map(|c| (c, name)));
        }
    };
    let mut utf = [0; 4];
    for ch in prefix.chars() {
        add(ch.encode_utf8(&mut utf), true);
    }
    if separate {
        add("\n", false);
    }
    let mut text = m.text.as_str();
    while let Some(ch) = text.chars().next() {
        let mut n = ch.len_utf8();
        if ch == '[' {
            if let Some((idx, ']')) = text
                .char_indices()
                .skip(1)
                .take(9)
                .find(|(_, c)| c.is_whitespace() || *c == '[' || *c == ']')
            {
                if idx > 1 {
                    n = idx + 1;
                }
            }
        }
        add(&text[..n], false);
        text = &text[n..];
    }
    Row {
        chars,
        width: widest / 100 + 2 * PAD,
        offset: 0,
        images: Vec::new(),
        lines,
    }
}
fn cost(ch: char) -> usize {
    if ch.is_ascii() {
        1872
    } else {
        2520
    }
}
pub(crate) fn over(dst: &mut [u8; 4], rgb: [u8; 3], alpha: u8) {
    let a = alpha as u32;
    let inv = 255 - a;
    for (d, c) in dst.iter_mut().zip(rgb) {
        *d = ((u32::from(*d) * inv + u32::from(c) * a + 127) / 255) as u8;
    }
    dst[3] = (a + (u32::from(dst[3]) * inv + 127) / 255) as u8;
}
fn rounded(p: &mut [[u8; 4]], w: usize, top: usize, width: usize, h: usize) {
    for y in 0..h {
        let dy = 14.0 - (y.min(h - 1 - y) as f32 + 0.5).min(14.0);
        for x in 0..width.min(w - LEFT) {
            let dx = 14.0 - (x.min(width - 1 - x) as f32 + 0.5).min(14.0);
            let a = if dx == 0.0 || dy == 0.0 {
                87
            } else {
                (87.0 * (14.5 - (dx * dx + dy * dy).sqrt()).clamp(0.0, 1.0)).round() as u8
            };
            p[(top + y) * w + LEFT + x] = [a; 4];
        }
    }
}
pub struct Chat<'a> {
    fonts: Fonts<'a>,
    fallback: Vec<Fonts<'a>>,
    pub missing: std::collections::HashSet<char>,
    rows: Vec<Message>,
    pub scene: Option<crate::rich::Scene>,
    cleared: bool,
    next: usize,
    width: usize,
    height: usize,
    rgba: Vec<[u8; 4]>,
    packed: Vec<u8>,
    pub updates: usize,
    pub error: Option<anyhow::Error>,
}
impl<'a> Chat<'a> {
    pub fn new(
        bytes: &'a [u8],
        extra: &'a [Vec<u8>],
        rows: Vec<Message>,
        dims: (u16, u16),
    ) -> Result<Self> {
        let (width, height) = (dims.0 as usize, dims.1 as usize);
        ensure!(
            width >= 320
                && height >= 180
                && width <= 4096
                && height <= 4096
                && (width | height) & 1 == 0,
            "unsupported caption dimensions"
        );
        let face =
            ttf_parser::Face::parse(bytes, 0).map_err(|_| anyhow::anyhow!("invalid font"))?;
        let os = face.tables().os2;
        let units = f32::from(face.units_per_em());
        let height_units = os
            .map(|os| f32::from(os.windows_ascender()) - f32::from(os.windows_descender()))
            .filter(|s| *s > 0.0)
            .unwrap_or(units * 1.448);
        let fonts = Fonts::new(bytes, 36.0 * units / height_units)?;
        let mut fallback = Vec::new();
        for data in extra {
            let Ok(f) = ttf_parser::Face::parse(data, 0) else {
                continue;
            };
            let upem = f32::from(f.units_per_em());
            let size = f
                .tables()
                .os2
                .map(|t| f32::from(t.windows_ascender()) - f32::from(t.windows_descender()))
                .filter(|s| *s > 0.0)
                .unwrap_or(upem);
            fallback.push(Fonts::new(data, 36.0 * upem / size)?);
        }
        Ok(Self {
            fonts,
            fallback,
            missing: Default::default(),
            rows,
            scene: None,
            cleared: false,
            next: 0,
            width,
            height,
            rgba: Vec::new(),
            packed: Vec::new(),
            updates: 0,
            error: None,
        })
    }
    pub fn layout_rich(&mut self, scene: &mut crate::rich::Scene) -> Result<()> {
        for row in &mut scene.lines {
            crate::flow::arrange(row, self.width, self.height, |c| {
                if matches!(c, '\u{fe0e}' | '\u{fe0f}' | '\u{200d}' | '\u{200c}') {
                    return Ok(0.0);
                }
                let f = if self.fonts.supports(c) {
                    &mut self.fonts
                } else if let Some(f) = self.fallback.iter_mut().find(|f| f.supports(c)) {
                    f
                } else {
                    anyhow::bail!("unsupported rich glyph; use compatibility renderer")
                };
                Ok(f.glyph(c)?.advance)
            })?;
        }
        Ok(())
    }
    fn render(&mut self, frame: u32) -> Result<Option<usize>> {
        let fx = self.scene.as_ref().and_then(|s| s.effects.as_ref());
        let (end, expired, dirty) = if let Some(scene) = &self.scene {
            let end = self.next + scene.lines[self.next..].partition_point(|line| line.at <= frame);
            let expired = end > 0
                && end == scene.lines.len()
                && frame >= scene.lines[end - 1].at.saturating_add(3600 * 30);
            (
                end,
                expired,
                fx.is_some_and(|f| f.dirty(frame, &scene.lines, if expired { 0 } else { end })),
            )
        } else {
            let now = i64::from(frame) * 1000 / 30;
            (
                self.next + self.rows[self.next..].partition_point(|m| m.at_ms <= now),
                false,
                false,
            )
        };
        if end == self.next && self.cleared == expired && !dirty {
            return Ok(None);
        }
        self.next = end;
        self.cleared = expired;
        let first = if expired { end } else { end.saturating_sub(6) };
        let w = self.width;
        let h = self.height;
        let mut bottom = h - BOTTOM;
        let mut visible = Vec::with_capacity(6);
        let reserve = fx.map_or(0, |f| bottom - f.reserve(frame, bottom));
        for index in (first..end).rev() {
            let (row, rh) = if let Some(scene) = &self.scene {
                let line = &scene.lines[index];
                (
                    Row {
                        chars: line.chars.clone(),
                        width: line.width + line.offset + 2 * PAD,
                        lines: 0,
                        offset: line.offset,
                        images: line.images.clone(),
                    },
                    line.height + 20,
                )
            } else {
                let row = layout(&self.rows[index], w - LEFT - 60 - 2 * PAD);
                let rh = row.lines * LINE + 16;
                (row, rh)
            };
            if !visible.is_empty() && rh + reserve > bottom {
                break;
            }
            let top = bottom.saturating_sub(rh);
            visible.push((index, row, top, bottom - top));
            bottom = top.saturating_sub(6);
            if bottom == 0 {
                break;
            }
        }
        let y0 = fx.map_or_else(|| bottom.saturating_sub(4), |f| f.reserve(frame, bottom)) & !1;
        let band = h - y0;
        self.rgba.clear();
        self.rgba.resize(w * band, [0; 4]);
        for (index, row, top, rh) in visible {
            let y = top - y0;
            rounded(&mut self.rgba, w, y, row.width, rh);
            let origin = (LEFT + PAD + row.offset) as f32;
            let mut x = origin;
            let mut baseline = y as i32 + 39;
            let mut inline = row.images.iter().filter(|item| item.image.h == 36);
            for (c, name) in row.chars {
                if c == '\0' {
                    let pic = inline
                        .next()
                        .ok_or_else(|| anyhow::anyhow!("missing inline position"))?;
                    x = (LEFT + PAD + pic.x + pic.image.w + 3) as f32;
                    continue;
                }
                if c == '\n' {
                    x = origin;
                    baseline += if self.scene.is_some() { 40 } else { 36 };
                    continue;
                }
                if baseline > band as i32 + 36 {
                    break;
                }
                // Presentation selectors and join controls have no independent
                // ink. This is a mono outline renderer, not a color emoji shaper.
                if matches!(c, '\u{fe0e}' | '\u{fe0f}' | '\u{200d}' | '\u{200c}') {
                    continue;
                }
                let g = if self.fonts.supports(c) {
                    self.fonts.glyph(c)?
                } else if let Some(f) = self.fallback.iter_mut().find(|f| f.supports(c)) {
                    f.glyph(c)?
                } else {
                    self.missing.insert(c);
                    self.fonts.glyph(c)?
                };
                let gx = x.round() as i32 + g.left;
                let gy = baseline + g.top;
                x += g.advance;
                if g.w == 0 || gx >= w as i32 {
                    continue;
                }
                let rgb = if name { NAME } else { WHITE };
                for (sy, line) in g.mask.chunks_exact(g.w).take(g.h).enumerate() {
                    let yy = gy + sy as i32;
                    if !(0..band as i32).contains(&yy) {
                        continue;
                    }
                    let strip = &mut self.rgba[yy as usize * w..(yy as usize + 1) * w];
                    for (sx, &a) in line.iter().enumerate() {
                        if a != 0 {
                            // Keep the thin face advances; restore coverage lost
                            // to the area rasterizer on sub-pixel CJK strokes.
                            let a = (u16::from(a) * 3).div_ceil(2).min(255) as u8;
                            for dx in [-1, 1, 0] {
                                let xx = gx + sx as i32 + dx;
                                if let Some(px) = strip.get_mut(xx as usize) {
                                    over(px, rgb, a);
                                }
                            }
                        }
                    }
                }
            }
            for item in &row.images {
                let img = &item.image;
                // Same even chroma grid as FFmpeg overlay=yuv420.
                let ox = (LEFT + PAD + item.x) & !1;
                let (rgba, rise) = if let (Some(fx), Some(scene)) = (fx, &self.scene) {
                    fx.pixels(index, frame - scene.lines[index].at, img)
                } else {
                    (img.rgba.as_slice(), 0)
                };
                let oy = (y + 10 + item.y).saturating_sub(rise) & !1;
                for (dy, src) in rgba
                    .chunks_exact(img.w * 4)
                    .take(band.saturating_sub(oy))
                    .enumerate()
                {
                    let dest = &mut self.rgba[(oy + dy) * w..(oy + dy + 1) * w];
                    for (pix, c) in dest.iter_mut().skip(ox).zip(src.as_chunks::<4>().0) {
                        if c[3] != 0 {
                            over(pix, [c[0], c[1], c[2]], c[3]);
                        }
                    }
                }
            }
        }
        if let Some(fx) = fx {
            fx.draw(frame, &mut self.rgba, w, bottom - y0, &mut self.fonts)?;
        }
        color::pack(&self.rgba, w, band, &mut self.packed)?;
        self.updates += 1;
        Ok(Some(band))
    }
}
// The synchronous display callback uses this pointer only for the following
// upload; Rust retains ownership. A null data pointer means no change.
pub unsafe extern "C" fn paint(
    ctx: *mut c_void,
    frame: u32,
    buf: *mut *const u8,
    band: *mut u32,
) -> i32 {
    if ctx.is_null() || buf.is_null() || band.is_null() {
        return 0;
    }
    catch_unwind(AssertUnwindSafe(|| {
        let chat = unsafe { &mut *ctx.cast::<Chat<'_>>() };
        match chat.render(frame) {
            Ok(None) => 1,
            Ok(Some(h)) => {
                unsafe {
                    *buf = chat.packed.as_ptr();
                    *band = h as u32;
                }
                1
            }
            Err(e) => {
                chat.error = Some(e);
                0
            }
        }
    }))
    .unwrap_or(0)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn wraps_and_keeps_tokens() {
        let r = layout(
            &Message {
                user: String::new(),
                at_ms: 0,
                text: "你好[笑]".into(),
            },
            80,
        );
        assert_eq!(r.lines, 2);
        assert_eq!(
            r.chars.iter().map(|c| c.0).collect::<String>(),
            "你好\n[笑]"
        );
    }
    #[test]
    fn premultiplied() {
        let mut p = [87; 4];
        over(&mut p, NAME, 255);
        assert_eq!(p, [140, 231, 255, 255]);
    }
}
